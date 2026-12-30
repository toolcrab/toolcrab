//! The processes section (popover and island): a Ports / Processes switch, a filter field and
//! rows with an inline Stop confirm (gpui + gpui-component). A drawn section renews the
//! sampler's lease; rows hold their places while the pointer is over the list or one of them
//! shows an open stop.

pub mod contract;
pub mod logic;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, App, Context, Entity, Image, ImageFormat, ObjectFit, ScrollHandle,
    SharedString, Subscription, Task, Window, canvas, div, img, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use toolcrab_ui::attention::Tone;
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::failure_line::failure_line;
use toolcrab_ui::rows::Rows;
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::{Lucide, Section, icon_button, t, tokens};

use crate::ProcessesHandle;
use crate::service::list::{Filter, Port, Row, Sort, filter_ports, rows, top};
use crate::service::stop::{Phase, StopFlow};
use logic::*;

/// Saves the sub-view and the sort when the user switches them.
pub type OnChoice = Rc<dyn Fn(View, Sort, &mut App)>;

/// How often a running stop looks at its process.
const FLOW_TICK: Duration = Duration::from_millis(250);
const ICON_PIXELS: u32 = 40;

/// The processes state as a GPUI entity, redrawn on every new snapshot.
pub struct ProcessesModel {
    handle: ProcessesHandle,
    view: View,
    sort: Sort,
    /// App icons by app key; `None` while loading or when there is none.
    icons: HashMap<String, Option<Arc<Image>>>,
}

impl ProcessesModel {
    /// Creates the model and starts listening for snapshots. Create it once per app.
    pub fn new(handle: ProcessesHandle, cx: &mut App) -> Entity<Self> {
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
        handle.on_change(move || {
            let _ = sender.unbounded_send(());
        });
        let model = cx.new(|_| Self {
            handle,
            view: View::default(),
            sort: Sort::default(),
            icons: HashMap::new(),
        });
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                if weak.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
        .detach();
        model
    }

    pub fn handle(&self) -> &ProcessesHandle {
        &self.handle
    }

    /// The saved sub-view and sort.
    pub fn set_choice(&mut self, view: View, sort: Sort, cx: &mut Context<Self>) {
        (self.view, self.sort) = (view, sort);
        cx.notify();
    }

    /// The section's height for the last snapshot.
    pub fn wanted_height(&self) -> f32 {
        let snapshot = self.handle.shared().snapshot().unwrap_or_default();
        section_height(match self.view {
            View::Ports => snapshot.ports.len(),
            View::Processes => snapshot.processes.len().min(crate::DEFAULT_LIMIT),
        })
    }

    fn icon(&mut self, row: &Row, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        let bundle = row.app.clone()?;
        if let Some(icon) = self.icons.get(&bundle) {
            return icon.clone();
        }
        self.icons.insert(bundle.clone(), None);
        let pid = toolcrab_platform::Pid::try_from(row.pid).ok()?;
        cx.spawn(async move |model, cx| {
            let png = cx
                .background_executor()
                .spawn(async move { toolcrab_platform::app_icon_png(pid, ICON_PIXELS) })
                .await;
            let Some(png) = png else { return };
            let image = Arc::new(Image::from_bytes(ImageFormat::Png, png));
            let _ = model.update(cx, |model, cx| {
                model.icons.insert(bundle, Some(image));
                cx.notify();
            });
        })
        .detach();
        None
    }
}

pub fn section(
    model: Entity<ProcessesModel>,
    on_choice: OnChoice,
    window: &mut Window,
    cx: &mut App,
) -> Section {
    let view = cx.new(|cx| ProcessesSection::new(model, on_choice, window, cx));
    let height_view = view.clone();
    let focus_view = view.clone();
    Section {
        id: crate::ID,
        title_key: toolcrab_ui::key!("processes.section.title"),
        icon: Lucide::Cpu.into(),
        view: AnyView::from(view),
        height: Rc::new(move |cx| height_view.read(cx).wanted_height(cx)),
        focus: Rc::new(move |window, cx| {
            let input = focus_view.read(cx).input(cx);
            input.update(cx, |state, cx| state.focus(window, cx));
        }),
        preferred_width: None,
    }
}

pub struct ProcessesSection {
    model: Entity<ProcessesModel>,
    on_choice: OnChoice,
    ports_input: Entity<InputState>,
    processes_input: Entity<InputState>,
    /// The inputs' placeholders as last set (ports, processes); set again when the language
    /// changes.
    placeholders: (String, String),
    /// The rows drawn last; `true` marks a row whose process is gone (kept while held).
    shown_ports: Vec<(Port, bool)>,
    shown_rows: Vec<(Row, bool)>,
    ports_rows: Rows<PortKey>,
    /// `shown_ports` is out of date: a new snapshot, filter or hold since it was made.
    ports_stale: bool,
    /// Whether `shown_ports` was made while held.
    ports_held: bool,
    rows_scroll: ScrollHandle,
    /// Open stops, by process run.
    flows: Vec<StopFlow>,
    /// The port of the row an open stop was asked in, by process run; none for a stop asked in the
    /// Processes view.
    asked_ports: HashMap<(i32, i64), u16>,
    /// The heights of the drawn rows that say why a stop is not done, by process run.
    sentence_heights: HashMap<(i32, i64), f32>,
    /// The pointer is over the list.
    hovered: bool,
    _tick: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ProcessesSection {
    /// Decision record: `docs/adr/0090-process-lists-and-stop.md`.
    fn new(
        model: Entity<ProcessesModel>,
        on_choice: OnChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholders = (placeholder(View::Ports), placeholder(View::Processes));
        let ports_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholders.0.clone()));
        let processes_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholders.1.clone()));
        let subscriptions = vec![
            cx.observe(&model, |this, _, cx| {
                this.ports_stale = true;
                cx.notify();
            }),
            cx.subscribe(&ports_input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.shown_ports.clear();
                    this.ports_stale = true;
                    this.ports_rows.to_top();
                    cx.notify();
                }
            }),
            cx.subscribe(&processes_input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.shown_rows.clear();
                    cx.notify();
                }
            }),
        ];
        Self {
            model,
            on_choice,
            ports_input,
            processes_input,
            placeholders,
            shown_ports: Vec::new(),
            shown_rows: Vec::new(),
            ports_rows: Rows::new(px(ROW_HEIGHT + tokens::ROW_GAP)),
            ports_stale: true,
            ports_held: false,
            rows_scroll: ScrollHandle::new(),
            flows: Vec::new(),
            asked_ports: HashMap::new(),
            sentence_heights: HashMap::new(),
            hovered: false,
            _tick: None,
            _subscriptions: subscriptions,
        }
    }

    fn input(&self, cx: &App) -> Entity<InputState> {
        match self.model.read(cx).view {
            View::Ports => self.ports_input.clone(),
            View::Processes => self.processes_input.clone(),
        }
    }

    fn choose(&mut self, view: View, sort: Sort, cx: &mut Context<Self>) {
        self.shown_rows.clear();
        self.sentence_heights.clear();
        self.model
            .update(cx, |model, cx| model.set_choice(view, sort, cx));
        (self.on_choice)(view, sort, cx);
    }

    fn flow_mut(&mut self, pid: i32, started_us: i64) -> Option<&mut StopFlow> {
        self.flows
            .iter_mut()
            .find(|flow| flow.pid == pid && flow.started_us == started_us)
    }

    fn update_flow(
        &mut self,
        pid: i32,
        started_us: i64,
        change: impl FnOnce(&mut StopFlow, &crate::service::Shared),
        cx: &mut Context<Self>,
    ) {
        let handle = self.model.read(cx).handle.clone();
        if let Some(flow) = self.flow_mut(pid, started_us) {
            change(flow, handle.shared());
        }
        self.forget_gone_sentences();
        cx.notify();
    }

    fn cancel(&mut self, pid: i32, started_us: i64, cx: &mut Context<Self>) {
        self.flows
            .retain(|flow| !(flow.pid == pid && flow.started_us == started_us));
        self.asked_ports.remove(&(pid, started_us));
        self.forget_gone_sentences();
        cx.notify();
    }

    /// The index in `shown_ports` of the row that shows the stop of `run`.
    fn stop_row(&self, run: (i32, i64)) -> Option<usize> {
        stop_row(&self.shown_ports, run, self.asked_ports.get(&run).copied())
    }

    /// Drops the heights of the rows that show no sentence now.
    fn forget_gone_sentences(&mut self) {
        let flows = &self.flows;
        self.sentence_heights.retain(|run, _| {
            flows
                .iter()
                .any(|flow| (flow.pid, flow.started_us) == *run && shows_sentence(&flow.phase))
        });
    }

    /// The model's height, with the room that the rows with a sentence take above [`ROW_HEIGHT`].
    fn wanted_height(&self, cx: &App) -> f32 {
        let extra: f32 = self
            .sentence_heights
            .values()
            .map(|height| height - ROW_HEIGHT)
            .sum();
        self.model.read(cx).wanted_height() + extra
    }

    /// Keeps the drawn height of the row of `run` with a sentence, and scrolls the row into view
    /// when that height is new.
    fn sentence_drawn(&mut self, run: (i32, i64), height: f32, cx: &mut Context<Self>) {
        let flow = self.flow_mut(run.0, run.1);
        if !flow.is_some_and(|flow| shows_sentence(&flow.phase))
            || self.sentence_heights.insert(run, height) == Some(height)
        {
            return;
        }
        match self.model.read(cx).view {
            View::Ports => {
                if let Some(ix) = self.stop_row(run) {
                    self.ports_rows.reveal(ix);
                }
            }
            View::Processes => {
                let mut rows = self.shown_rows.iter();
                if let Some(ix) = rows.position(|(row, _)| (row.pid, row.started_us) == run) {
                    self.rows_scroll.scroll_to_item(ix);
                }
            }
        }
        cx.notify();
    }

    /// Looks at every running stop again; drops the finished ones.
    fn tick_flows(&mut self, cx: &mut Context<Self>) {
        let handle = self.model.read(cx).handle.clone();
        let now = Instant::now();
        for flow in &mut self.flows {
            flow.tick(now, handle.shared());
        }
        self.flows.retain(|flow| !flow.finished(now));
        let flows = &self.flows;
        self.asked_ports
            .retain(|run, _| flows.iter().any(|flow| (flow.pid, flow.started_us) == *run));
        self.forget_gone_sentences();
        cx.notify();
    }

    /// The row of the stop of `run` that says `text` whole and grows with it. The buttons stand
    /// beside the text, or under it when they leave it less than [`tokens::ROW_TEXT_MIN_WIDTH`].
    /// Tests find the row by `name`.
    ///
    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    fn sentence_row(
        entity: Entity<Self>,
        run: (i32, i64),
        name: &'static str,
        tone: Tone,
        text: String,
        buttons: Vec<Button>,
        cx: &App,
    ) -> AnyElement {
        let measure = canvas(
            move |bounds, window, cx| {
                let height = f32::from(bounds.size.height);
                if entity.read(cx).sentence_heights.get(&run) != Some(&height) {
                    window.defer(cx, move |_, cx| {
                        entity.update(cx, |this, cx| this.sentence_drawn(run, height, cx))
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        h_flex()
            .id(SharedString::from(format!("{name}-{}-{}", run.0, run.1)))
            .relative()
            .flex_none()
            .min_h(px(ROW_HEIGHT))
            .px_2()
            .py_1()
            .gap_1()
            .flex_wrap()
            .justify_end()
            .items_center()
            .debug_selector(|| name.into())
            .child(measure)
            .child(
                failure_line("processes-failure", tone, text, cx)
                    .flex_1()
                    .min_w(px(tokens::ROW_TEXT_MIN_WIDTH)),
            )
            .child(h_flex().flex_none().gap_1().children(buttons))
            .into_any_element()
    }

    /// The row of a stop in place of its process's row.
    ///
    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    fn render_flow(&self, flow: &StopFlow, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (pid, started) = (flow.pid, flow.started_us);
        let id = |name: &str| SharedString::from(format!("processes-{name}-{pid}-{started}"));
        let entity = cx.entity();
        let cancel = {
            let entity = entity.clone();
            Button::new(id("cancel"))
                .label(t!("processes.stop.cancel"))
                .ghost()
                .xsmall()
                .debug_selector(|| "processes-cancel".into())
                .tab_stop(true)
                .on_first_click(move |_, _, cx| {
                    entity.update(cx, |this, cx| this.cancel(pid, started, cx))
                })
        };
        let text = |text: String, color| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(color)
                .child(text)
        };
        let row = h_flex().h(px(ROW_HEIGHT)).px_2().gap_1().items_center();
        match &flow.phase {
            Phase::Confirm { force } => {
                let force = *force;
                let confirm = Button::new(id("confirm"))
                    .label(if force {
                        t!("processes.stop.force")
                    } else {
                        t!("processes.stop.stop")
                    })
                    .danger()
                    .xsmall()
                    .debug_selector(|| "processes-confirm".into())
                    .tab_stop(true)
                    .on_first_click(move |_, _, cx| {
                        entity.update(cx, |this, cx| {
                            this.update_flow(
                                pid,
                                started,
                                |flow, shared| flow.confirm(Instant::now(), shared),
                                cx,
                            )
                        })
                    });
                row.child(text(
                    stop_question(&flow.name, pid, force),
                    theme.foreground,
                ))
                .child(confirm)
                .child(cancel)
                .into_any_element()
            }
            Phase::Waiting { .. } => row
                .child(text(
                    t!("processes.stop.stopping", name = flow.name),
                    theme.muted_foreground,
                ))
                .into_any_element(),
            Phase::StillRunning(why) => {
                let section = entity.clone();
                let force = Button::new(id("force"))
                    .label(t!("processes.stop.force"))
                    .danger()
                    .xsmall()
                    .debug_selector(|| "processes-force".into())
                    .tab_stop(true)
                    .on_first_click(move |_, _, cx| {
                        entity.update(cx, |this, cx| {
                            this.update_flow(pid, started, |flow, _| flow.offer_force(), cx)
                        })
                    });
                Self::sentence_row(
                    section,
                    (pid, started),
                    "processes-still-running",
                    Tone::Warning,
                    force_offer_text(&flow.name, why.as_ref()),
                    vec![force, cancel],
                    cx,
                )
            }
            Phase::Stopped { .. } => row
                .child(text(
                    t!("processes.stop.stopped", name = flow.name),
                    theme.success,
                ))
                .into_any_element(),
            Phase::Failed(reason) => Self::sentence_row(
                entity,
                (pid, started),
                "processes-failed",
                Tone::Error,
                reason_label(reason),
                vec![cancel.label(t!("processes.stop.ok"))],
                cx,
            ),
        }
    }

    /// A row: icon, title, values, and Stop (or why there is none). `port` is the index of a port's
    /// row in `shown_ports`; `None` for a process's row. Of the port rows of a process that is
    /// being stopped one shows the stop, and the others have no Stop.
    ///
    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    #[expect(
        clippy::too_many_arguments,
        reason = "a process and a port have different types, so each list passes the parts that both rows show"
    )]
    fn render_row(
        &self,
        key: String,
        process: (i32, i64, String),
        port: Option<usize>,
        title: String,
        tooltip: String,
        values: Option<String>,
        icon: Option<Arc<Image>>,
        gone: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (pid, started, name) = process;
        let flow = self
            .flows
            .iter()
            .find(|flow| flow.pid == pid && flow.started_us == started);
        if let Some(flow) = flow
            && (port.is_none() || port == self.stop_row((pid, started)))
        {
            return self.render_flow(flow, cx);
        }
        let asked_port = port.map(|ix| self.shown_ports[ix].0.port);
        let theme = cx.theme();
        let refusal = self
            .model
            .read(cx)
            .handle
            .shared()
            .refusal(pid, started, &name);
        let entity = cx.entity();
        let stop: AnyElement = match (gone || flow.is_some(), refusal) {
            (true, _) => div().into_any_element(),
            (false, Some(reason)) => {
                let reason = reason_label(&reason);
                div()
                    .id(SharedString::from(format!("processes-locked-{key}")))
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(theme.muted_foreground)
                    .child("—")
                    .tooltip(move |window, cx| {
                        Tooltip::new(toolcrab_ui::tooltip::text(reason.clone())).build(window, cx)
                    })
                    .into_any_element()
            }
            (false, None) => icon_button(
                SharedString::from(format!("processes-stop-{key}")),
                Lucide::CircleStop,
                t!("processes.stop.tooltip", name = name, pid = pid),
            )
            .debug_selector(move || format!("processes-stop-{pid}"))
            .tab_stop(true)
            .on_first_click(move |_, _, cx| {
                entity.update(cx, |this, cx| {
                    this.flows.push(StopFlow::ask(pid, started, name.clone()));
                    this.asked_ports
                        .extend(asked_port.map(|port| ((pid, started), port)));
                    cx.notify();
                })
            })
            .into_any_element(),
        };
        let icon = match icon {
            Some(image) => img(image)
                .size(px(tokens::APP_ICON))
                .flex_none()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => div()
                .size(px(tokens::APP_ICON))
                .flex_none()
                .into_any_element(),
        };
        h_flex()
            .id(SharedString::from(format!("processes-row-{key}")))
            .h(px(ROW_HEIGHT))
            .flex_none()
            .px_2()
            .gap(px(tokens::GAP))
            .items_center()
            .rounded(px(tokens::RADIUS_CONTROL))
            .when(gone, |this| this.opacity(0.5))
            .hover(|this| this.bg(theme.secondary))
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(tokens::TEXT_BODY))
                    .child(title),
            )
            .children(values.map(|values| {
                div()
                    .flex_none()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(theme.muted_foreground)
                    .child(values)
            }))
            .child(
                div()
                    .flex_none()
                    .w(px(tokens::ICON_BUTTON))
                    .flex()
                    .justify_center()
                    .child(stop),
            )
            .tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(tooltip.clone())).build(window, cx)
            })
            .into_any_element()
    }

    /// Port row `ix` of `shown_ports`, with the gap under it but the last.
    fn render_port(&self, ix: usize, cx: &Context<Self>) -> AnyElement {
        let Some((port, gone)) = self.shown_ports.get(ix) else {
            return div().into_any_element();
        };
        let row = self.render_row(
            format!("{}-{}", port.port, port.pid),
            (port.pid, port.started_us, port.name.clone()),
            Some(ix),
            port_title(port),
            port_tooltip(port),
            None,
            None,
            *gone,
            cx,
        );
        div()
            .when(ix + 1 < self.shown_ports.len(), |this| {
                this.pb(px(tokens::ROW_GAP))
            })
            .child(row)
            .into_any_element()
    }

    /// Makes `shown_ports` again from the last snapshot, the filter and the hold.
    fn refresh_ports(&mut self, held: bool, cx: &App) {
        self.ports_stale = false;
        self.ports_held = held;
        let snapshot = self
            .model
            .read(cx)
            .handle
            .shared()
            .snapshot()
            .unwrap_or_default();
        let filter = Filter::parse(&self.ports_input.read(cx).value());
        let fresh = filter_ports(&snapshot.ports, &filter)
            .into_iter()
            .cloned()
            .collect();
        self.shown_ports = hold(&self.shown_ports, fresh, port_key, held);
        self.ports_rows.sync(
            self.shown_ports
                .iter()
                .map(|(port, _)| port_key(port))
                .collect(),
        );
    }
}

/// Whether the row of a stop in `phase` says why the stop is not done.
fn shows_sentence(phase: &Phase) -> bool {
    matches!(phase, Phase::StillRunning(_) | Phase::Failed(_))
}

type PortKey = (u16, i32, i64);

fn port_key(port: &Port) -> PortKey {
    (port.port, port.pid, port.started_us)
}

impl Render for ProcessesSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let placeholders = (placeholder(View::Ports), placeholder(View::Processes));
        if placeholders != self.placeholders {
            self.placeholders = placeholders.clone();
            self.ports_input.update(cx, |input, cx| {
                input.set_placeholder(placeholders.0, window, cx)
            });
            self.processes_input.update(cx, |input, cx| {
                input.set_placeholder(placeholders.1, window, cx)
            });
        }
        let handle = self.model.read(cx).handle.clone();
        handle.shared().keep_sampling();
        self._tick = self.flows.iter().any(StopFlow::watching).then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FLOW_TICK).await;
                let _ = this.update(cx, |this, cx| this.tick_flows(cx));
            })
        });
        let (view, sort) = {
            let model = self.model.read(cx);
            (model.view, model.sort)
        };
        let entity = cx.entity();
        let switch_button = |target: View| {
            let entity = entity.clone();
            Button::new(SharedString::from(format!(
                "processes-view-{}",
                target.name()
            )))
            .label(view_label(target))
            .xsmall()
            .ghost()
            .selected(view == target)
            .debug_selector(move || format!("processes-view-{}", target.name()))
            .tab_stop(true)
            .on_first_click(move |_, _, cx| {
                entity.update(cx, |this, cx| this.choose(target, sort, cx))
            })
        };
        let sort_button = (view == View::Processes).then(|| {
            let entity = entity.clone();
            let next = match sort {
                Sort::Cpu => Sort::Memory,
                Sort::Memory => Sort::Cpu,
            };
            Button::new("processes-sort")
                .label(sort_label(sort))
                .icon(Lucide::ArrowDownWideNarrow)
                .xsmall()
                .ghost()
                .debug_selector(|| "processes-sort".into())
                .tab_stop(true)
                .tooltip(toolcrab_ui::tooltip::text(sort_tooltip(next)))
                .on_first_click(move |_, _, cx| {
                    entity.update(cx, |this, cx| this.choose(View::Processes, next, cx))
                })
        });
        let header = h_flex()
            .h(px(SWITCH_HEIGHT))
            .gap_1()
            .items_center()
            .child(switch_button(View::Ports))
            .child(switch_button(View::Processes))
            .child(div().flex_1())
            .children(sort_button);
        let input = Input::new(&self.input(cx)).small();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        if !handle.shared().has_snapshot() {
            return v_flex()
                .size_full()
                .gap(px(tokens::GAP))
                .child(header)
                .child(input)
                .child(
                    div()
                        .text_size(px(tokens::TEXT_SMALL))
                        .text_color(muted)
                        .child(t!("processes.section.waiting")),
                )
                .into_any_element();
        }
        let held = self.hovered
            || match view {
                View::Ports => shows_a_stop(&self.shown_ports, &self.flows, |port| {
                    (port.pid, port.started_us)
                }),
                View::Processes => shows_a_stop(&self.shown_rows, &self.flows, |row| {
                    (row.pid, row.started_us)
                }),
            };
        let on_hover = cx.listener(|this, hovered: &bool, _, cx| {
            if this.hovered != *hovered {
                this.hovered = *hovered;
                cx.notify();
            }
        });
        let empty = || {
            div()
                .h(px(ROW_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(muted)
                .child(empty_text(view))
        };
        let list = match view {
            View::Ports => {
                if self.ports_stale || self.ports_held != held {
                    self.refresh_ports(held, cx);
                }
                let body = if self.shown_ports.is_empty() {
                    empty().into_any_element()
                } else {
                    self.ports_rows
                        .list(cx.processor(|this, ix, _, cx| this.render_port(ix, cx)))
                        .flex_1()
                        .min_h_0()
                        .into_any_element()
                };
                div()
                    .id("processes-list")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .on_hover(on_hover)
                    .child(body)
                    .into_any_element()
            }
            View::Processes => {
                let snapshot = handle.shared().snapshot().unwrap_or_default();
                let filter = Filter::parse(&self.processes_input.read(cx).value());
                let fresh = top(
                    rows(&snapshot.processes, true),
                    sort,
                    &filter,
                    crate::DEFAULT_LIMIT,
                );
                self.shown_rows = hold(
                    &self.shown_rows,
                    fresh,
                    |row| (row.pid, row.started_us),
                    held,
                );
                let shown = self.shown_rows.clone();
                let rows: Vec<AnyElement> = shown
                    .iter()
                    .map(|(row, gone)| {
                        let icon = self.model.update(cx, |model, cx| model.icon(row, cx));
                        let tooltip = process_tooltip(row);
                        self.render_row(
                            format!("{}-{}", row.pid, row.started_us),
                            (row.pid, row.started_us, row.name.clone()),
                            None,
                            row_title(row),
                            tooltip,
                            Some(format!(
                                "{}  {}",
                                row.cpu_percent.map_or_else(
                                    || "—".to_string(),
                                    toolcrab_ui::i18n::percent_fine
                                ),
                                toolcrab_ui::i18n::bytes(row.resident)
                            )),
                            icon,
                            *gone,
                            cx,
                        )
                    })
                    .collect();
                let empty = rows.is_empty().then(empty);
                div()
                    .id("processes-list")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(tokens::ROW_GAP))
                    .on_hover(on_hover)
                    .overflow_y_chained()
                    .track_scroll(&self.rows_scroll)
                    .children(rows)
                    .children(empty)
                    .into_any_element()
            }
        };
        v_flex()
            .size_full()
            .gap(px(tokens::GAP))
            .child(header)
            .child(input)
            .child(list)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Bounds, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext,
        VisualTestContext, size,
    };
    use std::cell::RefCell;
    use toolcrab_platform::{ForceNeeded, ListeningPort, Pid, StopMode};
    use toolcrab_ui::failure_line::{FAILURE_LINE_HEIGHT, failure_height};

    use crate::service::stop::Reason;
    use crate::service::tests::{FakeSource, freeze, shared};

    /// The press and the release number `click_count` of a row of clicks, at `position`.
    fn click_at(position: Point<Pixels>, click_count: usize, cx: &mut VisualTestContext) {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    /// What the section gave its `on_choice`.
    type Choices = Rc<RefCell<Vec<(View, Sort)>>>;

    /// A section in a window over frozen readings, whose polite stops end with `error`.
    fn drawn(
        error: Option<fn() -> anyhow::Error>,
        cx: &mut TestAppContext,
    ) -> (
        Entity<ProcessesSection>,
        Arc<FakeSource>,
        Choices,
        &mut VisualTestContext,
    ) {
        drawn_with_ports(error, &[], cx)
    }

    /// Such a section, with processes that listen on `more` (port, pid) too.
    fn drawn_with_ports<'a>(
        error: Option<fn() -> anyhow::Error>,
        more: &[(u16, u32)],
        cx: &'a mut TestAppContext,
    ) -> (
        Entity<ProcessesSection>,
        Arc<FakeSource>,
        Choices,
        &'a mut VisualTestContext,
    ) {
        let (shared, source) = shared();
        *source.polite_error.lock().unwrap() = error;
        let more = more.iter().map(|&(port, pid)| ListeningPort {
            port,
            address: "127.0.0.1".into(),
            pid: Pid(pid),
        });
        source.sockets.lock().unwrap().extend(more);
        freeze(&shared);
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            ProcessesModel::new(ProcessesHandle { shared }, cx)
        });
        let choices = Choices::default();
        let on_choice = {
            let choices = choices.clone();
            Rc::new(move |view, sort, _: &mut App| choices.borrow_mut().push((view, sort)))
        };
        let (section, cx) =
            cx.add_window_view(|window, cx| ProcessesSection::new(model, on_choice, window, cx));
        cx.run_until_parked();
        (section, source, choices, cx)
    }

    fn place(selector: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
        cx.debug_bounds(selector).expect(selector)
    }

    fn phases(section: &Entity<ProcessesSection>, cx: &VisualTestContext) -> Vec<Phase> {
        section.read_with(cx, |section, _| {
            let phases = section.flows.iter().map(|flow| flow.phase.clone());
            phases.collect()
        })
    }

    fn denied() -> anyhow::Error {
        std::io::Error::from(std::io::ErrorKind::PermissionDenied).into()
    }

    #[gpui::test]
    fn a_double_click_on_force_asks_and_does_not_answer(cx: &mut TestAppContext) {
        let (section, source, _, cx) = drawn(Some(|| ForceNeeded.into()), cx);
        let stop = place("processes-stop-11", cx);
        click_at(stop.center(), 1, cx);
        let confirm = place("processes-confirm", cx);
        assert!(confirm.right() <= stop.left(), "not under Stop");
        click_at(confirm.center(), 1, cx);
        let position = place("processes-force", cx).center();
        for click_count in [1, 2, 3] {
            click_at(position, click_count, cx);
            assert!(place("processes-confirm", cx).contains(&position));
            assert_eq!(
                phases(&section, cx),
                [Phase::Confirm { force: true }],
                "{click_count}"
            );
            assert!(source.signals.lock().unwrap().is_empty(), "{click_count}");
        }
        click_at(position, 1, cx);
        assert_eq!(
            *source.signals.lock().unwrap(),
            [(Pid(11), StopMode::Force)]
        );
    }

    #[gpui::test]
    fn a_double_click_on_the_first_confirm_does_not_go_on_to_force(cx: &mut TestAppContext) {
        let (section, _, _, cx) = drawn(Some(|| ForceNeeded.into()), cx);
        click_at(place("processes-stop-11", cx).center(), 1, cx);
        click_at(place("processes-confirm", cx).center(), 1, cx);
        let force = place("processes-force", cx).center();
        click_at(force, 2, cx);
        assert!(matches!(phases(&section, cx)[..], [Phase::StillRunning(_)]));
        click_at(force, 1, cx);
        assert_eq!(phases(&section, cx), [Phase::Confirm { force: true }]);
    }

    #[gpui::test]
    fn a_double_click_on_stop_or_cancel_counts_once(cx: &mut TestAppContext) {
        let (section, _, _, cx) = drawn(None, cx);
        let position = place("processes-stop-11", cx).center();
        let ask = Phase::Confirm { force: false };
        click_at(position, 1, cx);
        assert!(
            place("processes-cancel", cx).contains(&position),
            "Cancel comes under the pointer"
        );
        click_at(position, 2, cx);
        assert_eq!(phases(&section, cx), [ask], "the question stays");
        click_at(position, 1, cx);
        assert!(phases(&section, cx).is_empty());
        assert!(place("processes-stop-11", cx).contains(&position));
        for click_count in [2, 3] {
            click_at(position, click_count, cx);
            assert!(phases(&section, cx).is_empty(), "{click_count}: asks again");
        }
    }

    #[gpui::test]
    fn a_double_click_on_the_view_or_the_sort_switches_once(cx: &mut TestAppContext) {
        let (_, _, choices, cx) = drawn(None, cx);
        let view = place("processes-view-processes", cx).center();
        for click_count in [1, 2] {
            click_at(view, click_count, cx);
        }
        assert_eq!(choices.take(), [(View::Processes, Sort::Cpu)]);
        let sort = place("processes-sort", cx).center();
        for click_count in [1, 2, 3] {
            click_at(sort, click_count, cx);
        }
        assert_eq!(choices.take(), [(View::Processes, Sort::Memory)]);
        click_at(sort, 1, cx);
        assert_eq!(choices.take(), [(View::Processes, Sort::Cpu)]);
    }

    /// The width of the section in the narrowest island.
    const NARROWEST: f32 = 276.0;

    #[gpui::test]
    fn a_failed_row_shows_its_whole_sentence_and_the_section_grows(cx: &mut TestAppContext) {
        let (section, _, _, cx) = drawn(Some(denied), cx);
        cx.simulate_resize(size(px(NARROWEST), px(400.0)));
        cx.run_until_parked();
        let before = section.read_with(cx, |section, cx| section.wanted_height(cx));
        let next = place("processes-stop-12", cx).top();
        click_at(place("processes-stop-11", cx).center(), 1, cx);
        click_at(place("processes-confirm", cx).center(), 1, cx);
        let [Phase::Failed(reason)] = &phases(&section, cx)[..] else {
            panic!("not failed");
        };
        let sentence = reason_label(reason);
        let text = place("processes-failure-text", cx);
        let row = place("processes-failed", cx);
        let ok = place("processes-cancel", cx);
        let lines = cx.update(|window, _| {
            let width = f32::from(text.size.width);
            toolcrab_ui::wrapped_lines(&sentence, px(tokens::TEXT_SMALL), width, window)
        });
        assert!(lines >= 3, "{lines} lines");
        assert!(
            text.size.height >= px(tokens::TEXT_SMALL) * lines as f32,
            "{lines} lines in {text:?}"
        );
        assert!(row.top() <= text.top() && text.bottom() <= row.bottom());
        assert!(text.right() <= ok.left() && ok.right() <= row.right());
        assert!(row.right() <= px(NARROWEST));
        let extra = row.size.height - px(ROW_HEIGHT);
        let pushed = place("processes-stop-12", cx).top() - next;
        assert!((pushed - extra).abs() < px(1.0), "{pushed:?} {extra:?}");
        let grown = section.read_with(cx, |section, cx| section.wanted_height(cx));
        assert!((grown - before - f32::from(extra)).abs() < 1.0);
        click_at(ok.center(), 1, cx);
        assert!(phases(&section, cx).is_empty());
        let after = section.read_with(cx, |section, cx| section.wanted_height(cx));
        assert_eq!(after, before, "OK gives the room back");
    }

    #[gpui::test]
    fn a_short_failure_keeps_the_height_of_a_row(cx: &mut TestAppContext) {
        let (section, _, _, cx) = drawn(None, cx);
        let before = section.read_with(cx, |section, cx| section.wanted_height(cx));
        section.update(cx, |section, cx| {
            let mut flow = StopFlow::ask(11, 1_011, "node");
            flow.phase = Phase::Failed(Reason::Ended);
            section.flows.push(flow);
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(place("processes-failed", cx).size.height, px(ROW_HEIGHT));
        let after = section.read_with(cx, |section, cx| section.wanted_height(cx));
        assert_eq!(after, before);
    }

    #[gpui::test]
    fn the_force_stop_row_shows_its_whole_reason_and_the_section_grows(cx: &mut TestAppContext) {
        let (section, _, _, cx) = drawn(Some(|| ForceNeeded.into()), cx);
        cx.simulate_resize(size(px(NARROWEST), px(400.0)));
        cx.run_until_parked();
        let before = section.read_with(cx, |section, cx| section.wanted_height(cx));
        let next = place("processes-stop-12", cx).top();
        click_at(place("processes-stop-11", cx).center(), 1, cx);
        click_at(place("processes-confirm", cx).center(), 1, cx);
        assert!(matches!(phases(&section, cx)[..], [Phase::StillRunning(_)]));
        let sentence = force_offer_text("node", Some(&Reason::ForceNeeded));
        let line = place("processes-failure", cx);
        let measured = cx.update(|_, cx| failure_height(&sentence, line.size.width.into(), cx));
        assert!(measured > FAILURE_LINE_HEIGHT, "more than one line");
        assert_eq!(f32::from(line.size.height), measured);
        let row = place("processes-still-running", cx);
        let force = place("processes-force", cx);
        let cancel = place("processes-cancel", cx);
        assert!(row.top() <= line.top() && line.bottom() <= row.bottom());
        assert!(line.right() <= force.left() && force.right() <= cancel.left());
        assert_eq!(cancel.right(), row.right() - px(8.0), "at the row's edge");
        assert!(row.right() <= px(NARROWEST));
        let extra = row.size.height - px(ROW_HEIGHT);
        let pushed = place("processes-stop-12", cx).top() - next;
        assert!((pushed - extra).abs() < px(1.0), "{pushed:?} {extra:?}");
        let height = |cx: &mut VisualTestContext| {
            section.read_with(cx, |section, cx| section.wanted_height(cx))
        };
        assert!((height(cx) - before - f32::from(extra)).abs() < 1.0);
        click_at(force.center(), 1, cx);
        assert_eq!(phases(&section, cx), [Phase::Confirm { force: true }]);
        assert_eq!(height(cx), before, "the question gives the room back");
        assert_eq!(place("processes-stop-12", cx).top(), next);
    }

    #[gpui::test]
    fn a_process_that_ends_gives_the_room_of_its_force_stop_row_back(cx: &mut TestAppContext) {
        let (section, _, _, cx) = drawn(Some(|| ForceNeeded.into()), cx);
        cx.simulate_resize(size(px(NARROWEST), px(400.0)));
        cx.run_until_parked();
        let height = |cx: &mut VisualTestContext| {
            section.read_with(cx, |section, cx| section.wanted_height(cx))
        };
        let before = height(cx);
        section.update(cx, |section, cx| {
            let mut flow = StopFlow::ask(11, 1, "node");
            flow.phase = Phase::StillRunning(Some(Reason::ForceNeeded));
            section.flows.push(flow);
            section.sentence_heights.insert((11, 1), 62.0);
            assert_eq!(section.wanted_height(cx), before + 62.0 - ROW_HEIGHT);
            section.tick_flows(cx);
        });
        assert!(matches!(phases(&section, cx)[..], [Phase::Stopped { .. }]));
        assert_eq!(height(cx), before);
    }

    #[gpui::test]
    fn a_short_force_stop_row_keeps_the_height_of_a_row(cx: &mut TestAppContext) {
        let (section, _, _, cx) = drawn(None, cx);
        let before = section.read_with(cx, |section, cx| section.wanted_height(cx));
        section.update(cx, |section, cx| {
            let mut flow = StopFlow::ask(11, 1_011, "node");
            flow.phase = Phase::StillRunning(None);
            section.flows.push(flow);
            cx.notify();
        });
        cx.run_until_parked();
        let row = place("processes-still-running", cx);
        assert_eq!(row.size.height, px(ROW_HEIGHT));
        let after = section.read_with(cx, |section, cx| section.wanted_height(cx));
        assert_eq!(after, before);
    }

    /// The Force stop row with the words of one language.
    struct ForceRow(Entity<ProcessesSection>, &'static str);

    impl Render for ForceRow {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            use toolcrab_ui::{i18n::text_in, key};
            let text = |key| text_in(self.1, key, &[]);
            let why = text(key!("processes.reason.force_needed"));
            let button = |name: &'static str, label| {
                Button::new(name)
                    .label(label)
                    .xsmall()
                    .debug_selector(move || name.into())
            };
            let buttons = vec![
                button("force", text(key!("processes.stop.force"))),
                button("cancel", text(key!("processes.stop.cancel"))),
            ];
            v_flex()
                .w(px(NARROWEST))
                .child(ProcessesSection::sentence_row(
                    self.0.clone(),
                    (11, 1_011),
                    "row",
                    Tone::Warning,
                    why,
                    buttons,
                    cx,
                ))
        }
    }

    #[gpui::test]
    fn the_force_stop_row_fits_the_narrowest_island_in_every_language(cx: &mut TestAppContext) {
        let (section, _, _, _) = drawn(None, cx);
        let mut layouts = std::collections::HashSet::new();
        for language in toolcrab_ui::i18n::LANGUAGES {
            let code = language.code;
            let (_, cx) = cx.add_window_view(|_, _| ForceRow(section.clone(), code));
            cx.run_until_parked();
            let (row, line) = (place("row", cx), place("processes-failure", cx));
            let words = place("processes-failure-text", cx);
            assert!(row.contains(&line.origin) && line.bottom() <= row.bottom());
            assert_eq!(words.size.height, line.size.height, "{code}");
            let least = px(tokens::ROW_TEXT_MIN_WIDTH);
            assert!(line.size.width >= least, "{code}");
            assert!(row.size.height <= px(4.0 * ROW_HEIGHT), "{code}: {row:?}");
            let (force, cancel) = (place("force", cx), place("cancel", cx));
            let beside = line.right() <= force.left();
            assert!(beside || line.bottom() <= force.top(), "{code}: {force:?}");
            assert!(force.right() <= cancel.left(), "{code}");
            assert_eq!(cancel.right(), px(NARROWEST - 8.0), "{code}");
            assert!(cancel.bottom() <= row.bottom(), "{code}");
            layouts.insert(beside);
        }
        assert_eq!(layouts.len(), 2, "beside the text and under it");
    }

    #[gpui::test]
    fn a_failure_at_the_lower_edge_scrolls_into_view(cx: &mut TestAppContext) {
        let force_needed = || ForceNeeded.into();
        let errors: [(fn() -> anyhow::Error, _); 2] = [
            (denied, "processes-failed"),
            (force_needed, "processes-still-running"),
        ];
        for (error, name) in errors {
            for view in [View::Ports, View::Processes] {
                let (section, _, _, cx) = drawn(Some(error), cx);
                section.update(cx, |section, cx| section.choose(view, Sort::Cpu, cx));
                cx.run_until_parked();
                let last = "processes-stop-12";
                let edge = place(last, cx).bottom() + px(4.0);
                cx.simulate_resize(size(px(NARROWEST), edge));
                cx.run_until_parked();
                click_at(place(last, cx).center(), 1, cx);
                click_at(place("processes-confirm", cx).center(), 1, cx);
                let row = place(name, cx);
                let at = format!("{view:?}, {name}: {row:?} {edge:?}");
                assert!(row.size.height > px(ROW_HEIGHT), "{at}");
                assert!(row.bottom() <= edge + px(1.0), "{at}");
            }
        }
    }

    /// From the top of a port row to the top of the next one.
    const ROW_STEP: Pixels = px(ROW_HEIGHT + tokens::ROW_GAP);

    /// Stops process 11 from the row at `stop` and returns the place of its sentence.
    fn fail_to_stop(
        section: &Entity<ProcessesSection>,
        stop: Point<Pixels>,
        cx: &mut VisualTestContext,
    ) -> Bounds<Pixels> {
        click_at(stop, 1, cx);
        assert_eq!(place("processes-confirm", cx).center().y, stop.y, "asks");
        click_at(place("processes-confirm", cx).center(), 1, cx);
        let phases = phases(section, cx);
        assert!(matches!(phases[..], [Phase::Failed(_)]), "{phases:?}");
        let row = place("processes-failed", cx);
        assert!(row.size.height > px(ROW_HEIGHT), "{row:?}");
        row
    }

    #[gpui::test]
    fn a_process_on_two_ports_says_its_sentence_once_under_the_clicked_row(
        cx: &mut TestAppContext,
    ) {
        for clicked in [1, 0] {
            let (section, _, _, cx) = drawn_with_ports(Some(denied), &[(3001, 11)], cx);
            cx.simulate_resize(size(px(NARROWEST), px(600.0)));
            cx.run_until_parked();
            let height = |cx: &mut VisualTestContext| {
                section.read_with(cx, |section, cx| section.wanted_height(cx))
            };
            let (before, next) = (height(cx), place("processes-stop-12", cx).top());
            let mut stop = place("processes-stop-11", cx).center();
            assert_eq!(place("processes-stop-12", cx).center().y - stop.y, ROW_STEP);
            if clicked == 0 {
                stop.y -= ROW_STEP;
            }
            let row = fail_to_stop(&section, stop, cx);
            let top = stop.y - px(ROW_HEIGHT / 2.0);
            assert!((row.top() - top).abs() < px(1.0), "{clicked}: {row:?}");
            let extra = row.size.height - px(ROW_HEIGHT);
            let pushed = place("processes-stop-12", cx).top() - next;
            assert!((pushed - extra).abs() < px(1.0), "{clicked}: {pushed:?}");
            let grown = height(cx) - before;
            assert!((grown - f32::from(pushed)).abs() < 1.0, "{clicked}");
            assert_eq!(section.read_with(cx, |section, _| section.flows.len()), 1);
            click_at(place("processes-cancel", cx).center(), 1, cx);
            assert_eq!(height(cx), before);
            assert_eq!(place("processes-stop-12", cx).top(), next);
        }
    }

    #[gpui::test]
    fn a_stop_that_no_port_row_began_shows_once_and_its_room_is_counted_once(
        cx: &mut TestAppContext,
    ) {
        let (section, _, _, cx) = drawn_with_ports(None, &[(3001, 11)], cx);
        cx.simulate_resize(size(px(NARROWEST), px(600.0)));
        cx.run_until_parked();
        let height = |cx: &mut VisualTestContext| {
            section.read_with(cx, |section, cx| section.wanted_height(cx))
        };
        let (before, next) = (height(cx), place("processes-stop-12", cx).top());
        section.update(cx, |section, cx| {
            let mut flow = StopFlow::ask(11, 1_011, "node");
            flow.phase = Phase::StillRunning(Some(Reason::ForceNeeded));
            section.flows.push(flow);
            cx.notify();
        });
        cx.run_until_parked();
        let row = place("processes-still-running", cx);
        assert!(row.size.height > px(ROW_HEIGHT), "{row:?}");
        let pushed = f32::from(place("processes-stop-12", cx).top() - next);
        let grown = height(cx) - before;
        assert!((grown - pushed).abs() < 1.0, "room {grown}, drawn {pushed}");
        assert!(cx.debug_bounds("processes-stop-11").is_none(), "one stop");
    }

    #[gpui::test]
    fn a_sentence_scrolls_to_the_clicked_row_of_its_process(cx: &mut TestAppContext) {
        let between = (4000..4020).map(|port| (port, 12));
        let more: Vec<_> = between.chain([(9229, 11)]).collect();
        let (section, _, _, cx) = drawn_with_ports(Some(denied), &more, cx);
        cx.simulate_resize(size(px(NARROWEST), px(260.0)));
        section.update(cx, |section, cx| {
            section.ports_rows.reveal(section.shown_ports.len() - 1);
            cx.notify();
        });
        cx.run_until_parked();
        let stop = place("processes-stop-11", cx).center();
        let row = fail_to_stop(&section, stop, cx);
        assert!(row.bottom() <= px(261.0), "{row:?}");
        assert!(row.top() > place("processes-stop-12", cx).top(), "{row:?}");
    }

    #[gpui::test]
    fn a_sentence_moves_to_a_port_that_is_left_when_the_clicked_one_closes(
        cx: &mut TestAppContext,
    ) {
        let (section, source, _, cx) = drawn_with_ports(Some(denied), &[(9229, 11)], cx);
        cx.simulate_resize(size(px(NARROWEST), px(600.0)));
        cx.run_until_parked();
        let height = |cx: &mut VisualTestContext| {
            section.read_with(cx, |section, cx| section.wanted_height(cx))
        };
        let stop = place("processes-stop-11", cx).center();
        let row = fail_to_stop(&section, stop, cx);
        let between = place("processes-stop-12", cx);
        assert!(row.top() > between.bottom());
        let grown = height(cx);
        source.sockets.lock().unwrap().retain(|s| s.port != 9229);
        section.update(cx, |section, cx| {
            section.model.update(cx, |model, cx| {
                freeze(model.handle.shared());
                cx.notify();
            });
        });
        cx.run_until_parked();
        let moved = place("processes-failed", cx);
        assert!(moved.bottom() <= place("processes-stop-12", cx).top());
        assert_eq!(moved.size.height, row.size.height);
        assert_eq!(height(cx), grown - ROW_HEIGHT, "a port less, one sentence");
    }

    /// Asks to stop `pid` of the fake system, with the pointer off the list.
    fn ask_to_stop(section: &Entity<ProcessesSection>, pid: i32, cx: &mut VisualTestContext) {
        section.update(cx, |section, cx| {
            assert!(!section.hovered);
            let flow = StopFlow::ask(pid, 1_000 + i64::from(pid), "node");
            section.flows.push(flow);
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn show(section: &Entity<ProcessesSection>, view: View, cx: &mut VisualTestContext) {
        section.update(cx, |section, cx| section.choose(view, Sort::Cpu, cx));
        cx.run_until_parked();
    }

    /// Takes a new snapshot of the fake system and draws it.
    fn sample_again(section: &Entity<ProcessesSection>, cx: &mut VisualTestContext) {
        section.update(cx, |section, cx| {
            section.model.update(cx, |model, cx| {
                freeze(model.handle.shared());
                cx.notify();
            });
        });
        cx.run_until_parked();
    }

    fn listen(source: &FakeSource, port: u16, pid: u32) {
        source.sockets.lock().unwrap().push(ListeningPort {
            port,
            address: "127.0.0.1".into(),
            pid: Pid(pid),
        });
    }

    fn ports(section: &Entity<ProcessesSection>, cx: &VisualTestContext) -> Vec<(u16, bool)> {
        section.read_with(cx, |section, _| {
            let ports = section.shown_ports.iter();
            ports.map(|(port, gone)| (port.port, *gone)).collect()
        })
    }

    #[gpui::test]
    fn a_question_in_the_processes_view_does_not_hold_the_ports(cx: &mut TestAppContext) {
        let (section, source, _, cx) = drawn(None, cx);
        show(&section, View::Processes, cx);
        ask_to_stop(&section, 13, cx);
        assert!(cx.debug_bounds("processes-confirm").is_some());
        show(&section, View::Ports, cx);
        assert!(cx.debug_bounds("processes-confirm").is_none());
        assert_eq!(ports(&section, cx), [(3000, false), (8080, false)]);
        source.sockets.lock().unwrap().retain(|s| s.port != 8080);
        listen(&source, 5173, 12);
        sample_again(&section, cx);
        assert_eq!(ports(&section, cx), [(3000, false), (5173, false)]);
        show(&section, View::Processes, cx);
        assert!(
            cx.debug_bounds("processes-confirm").is_some(),
            "the question waits in its view"
        );
    }

    #[gpui::test]
    fn a_question_holds_the_ports_that_show_it(cx: &mut TestAppContext) {
        let (section, source, _, cx) = drawn(None, cx);
        ask_to_stop(&section, 11, cx);
        source.sockets.lock().unwrap().retain(|s| s.port != 3000);
        listen(&source, 2000, 12);
        for _ in 0..2 {
            sample_again(&section, cx);
            assert_eq!(ports(&section, cx), [(3000, true), (8080, false)]);
            assert!(cx.debug_bounds("processes-confirm").is_some());
        }
        section.update(cx, |section, cx| section.cancel(11, 1_011, cx));
        cx.run_until_parked();
        assert_eq!(ports(&section, cx), [(2000, false), (8080, false)]);
    }

    #[gpui::test]
    fn a_question_holds_the_processes_that_show_it(cx: &mut TestAppContext) {
        let (section, source, _, cx) = drawn(None, cx);
        show(&section, View::Processes, cx);
        ask_to_stop(&section, 13, cx);
        let pids = |cx: &VisualTestContext| -> Vec<i32> {
            section.read_with(cx, |section, _| {
                section.shown_rows.iter().map(|(row, _)| row.pid).collect()
            })
        };
        let before = pids(cx);
        assert!(before.contains(&13));
        let new = crate::service::tests::sample(14, 1, "vite", 0);
        source.processes.lock().unwrap().insert(0, new);
        for _ in 0..2 {
            sample_again(&section, cx);
            assert_eq!(pids(cx), before);
        }
        section.update(cx, |section, cx| section.cancel(13, 1_013, cx));
        cx.run_until_parked();
        assert!(pids(cx).contains(&14));
    }
}
