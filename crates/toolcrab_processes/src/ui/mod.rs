//! The processes section (popover and island): a Ports / Processes switch, a filter field and
//! rows with an inline Stop confirm (gpui + gpui-component). A drawn section renews the
//! sampler's lease; rows hold their places while the pointer is over the list or a stop runs.

pub mod contract;
pub mod logic;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, App, Context, Entity, Image, ImageFormat, ObjectFit, SharedString,
    Subscription, Task, Window, div, img, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use toolcrab_ui::clicks::first_click;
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
        height: Rc::new(move |cx| height_view.read(cx).model.read(cx).wanted_height()),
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
    /// Open stops, by process run.
    flows: Vec<StopFlow>,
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
            flows: Vec::new(),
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
        cx.notify();
    }

    fn cancel(&mut self, pid: i32, started_us: i64, cx: &mut Context<Self>) {
        self.flows
            .retain(|flow| !(flow.pid == pid && flow.started_us == started_us));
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
        cx.notify();
    }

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
                .tab_stop(true)
                .on_click(move |_, _, cx| {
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
                    .on_click(first_click(move |_, _, cx| {
                        entity.update(cx, |this, cx| {
                            this.update_flow(
                                pid,
                                started,
                                |flow, shared| flow.confirm(Instant::now(), shared),
                                cx,
                            )
                        })
                    }));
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
                let force = Button::new(id("force"))
                    .label(t!("processes.stop.force"))
                    .danger()
                    .xsmall()
                    .debug_selector(|| "processes-force".into())
                    .tab_stop(true)
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |this, cx| {
                            this.update_flow(pid, started, |flow, _| flow.offer_force(), cx)
                        })
                    });
                row.child(text(
                    force_offer_text(&flow.name, why.as_ref()),
                    theme.warning,
                ))
                .child(force)
                .child(cancel)
                .into_any_element()
            }
            Phase::Stopped { .. } => row
                .child(text(
                    t!("processes.stop.stopped", name = flow.name),
                    theme.success,
                ))
                .into_any_element(),
            Phase::Failed(reason) => row
                .child(text(reason_label(reason), theme.danger))
                .child(cancel.label(t!("processes.stop.ok")))
                .into_any_element(),
        }
    }

    /// A row: icon, title, values, and Stop (or why there is none).
    #[expect(
        clippy::too_many_arguments,
        reason = "a process and a port have different types, so each list passes the parts that both rows show"
    )]
    fn render_row(
        &self,
        key: String,
        process: (i32, i64, String),
        title: String,
        tooltip: String,
        values: Option<String>,
        icon: Option<Arc<Image>>,
        gone: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (pid, started, name) = process;
        if let Some(flow) = self
            .flows
            .iter()
            .find(|flow| flow.pid == pid && flow.started_us == started)
        {
            return self.render_flow(flow, cx);
        }
        let theme = cx.theme();
        let refusal = self
            .model
            .read(cx)
            .handle
            .shared()
            .refusal(pid, started, &name);
        let entity = cx.entity();
        let stop: AnyElement = match (gone, refusal) {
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
            .on_click(move |_, _, cx| {
                entity.update(cx, |this, cx| {
                    this.flows.push(StopFlow::ask(pid, started, name.clone()));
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
            .tab_stop(true)
            .on_click(move |_, _, cx| entity.update(cx, |this, cx| this.choose(target, sort, cx)))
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
                .tab_stop(true)
                .tooltip(toolcrab_ui::tooltip::text(sort_tooltip(next)))
                .on_click(move |_, _, cx| {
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
        let held = self.hovered || !self.flows.is_empty();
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
        MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext,
    };
    use toolcrab_platform::{ForceNeeded, Pid, StopMode};

    use crate::service::tests::{freeze, shared};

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

    #[gpui::test]
    fn a_double_click_on_force_asks_and_does_not_answer(cx: &mut TestAppContext) {
        let (shared, source) = shared();
        *source.polite_error.lock().unwrap() = Some(|| ForceNeeded.into());
        freeze(&shared);
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            ProcessesModel::new(ProcessesHandle { shared }, cx)
        });
        let (section, cx) = cx.add_window_view(|window, cx| {
            ProcessesSection::new(model, Rc::new(|_, _, _| {}), window, cx)
        });
        cx.run_until_parked();
        let place = |selector: &'static str, cx: &mut VisualTestContext| {
            cx.debug_bounds(selector).expect(selector)
        };
        let stop = place("processes-stop-11", cx);
        click_at(stop.center(), 1, cx);
        let confirm = place("processes-confirm", cx);
        assert!(confirm.right() <= stop.left(), "not under Stop");
        click_at(confirm.center(), 1, cx);
        let position = place("processes-force", cx).center();
        for click_count in [1, 2, 3] {
            click_at(position, click_count, cx);
            assert!(place("processes-confirm", cx).contains(&position));
            let phase = section.read_with(cx, |section, _| section.flows[0].phase.clone());
            assert_eq!(phase, Phase::Confirm { force: true }, "{click_count}");
            assert!(source.signals.lock().unwrap().is_empty(), "{click_count}");
        }
        click_at(position, 1, cx);
        assert_eq!(
            *source.signals.lock().unwrap(),
            [(Pid(11), StopMode::Force)]
        );
    }
}
