//! The Homebrew section (gpui + gpui-component). In the main window (wide): "Updates N" with
//! Upgrade all, Update Homebrew and Refresh, a filter and a search, every installed top-level
//! package (dependencies on request), and a status card with the log. In the popover and the
//! island (narrow): the outdated top-level packages only and a compact card, with the reason and
//! the log under it after a failure. Every action asks first, inline, in the card's place.

pub mod contract;
pub mod logic;

use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, App, ClipboardItem, Context, Entity, FocusHandle, SharedString,
    Subscription, Task, Window, canvas, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::spinner::Spinner;
use gpui_component::tag::Tag;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, IconName, Selectable, Sizable, h_flex, v_flex};
use toolcrab_ui::attention::Tone;
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::failure_line::{FAILURE_LINE_HEIGHT, failure_line};
use toolcrab_ui::rows::Rows;
use toolcrab_ui::{Lucide, Presentation, Section, icon_button, t, tokens};

use crate::HomebrewHandle;
use crate::service::brew::Action;
use crate::service::parse::Package;
use crate::service::{Brew, Operation, Refusal, State};
use logic::*;

/// While an operation runs, the card's elapsed time is redrawn this often.
const TICK: Duration = Duration::from_secs(1);
/// The log's height in the main window.
const LOG_HEIGHT: f32 = 180.0;
/// A log line's usual height: gpui's default line height (1.618 em) of the small text.
const LOG_LINE_HEIGHT: f32 = tokens::TEXT_SMALL * 1.618;

/// The Homebrew state as a GPUI entity, redrawn on every change.
pub struct HomebrewModel {
    handle: HomebrewHandle,
}

impl HomebrewModel {
    /// Creates the model and starts listening for changes. Create it once per app.
    pub fn new(handle: HomebrewHandle, cx: &mut App) -> Entity<Self> {
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
        handle.on_change(move || {
            let _ = sender.unbounded_send(());
        });
        let model = cx.new(|_| Self { handle });
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                while changes.try_recv().is_ok() {}
                if weak.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
        .detach();
        model
    }

    pub fn handle(&self) -> &HomebrewHandle {
        &self.handle
    }

    /// The narrow section's height for the state now, without its failure sentences.
    pub fn wanted_height(&self) -> f32 {
        self.handle.shared().read(|state| {
            let rows = visible(&state.packages, Filter::Outdated, "", false).len();
            section_height(rows, state.operation.is_some())
        })
    }
}

/// Decision record: `docs/adr/0085-homebrew-processes.md`.
pub fn section(
    model: Entity<HomebrewModel>,
    presentation: Presentation,
    window: &mut Window,
    cx: &mut App,
) -> Section {
    let wide = presentation == Presentation::Window;
    let view = cx.new(|cx| HomebrewSection::new(model, wide, window, cx));
    let height_view = view.clone();
    let focus_view = view.clone();
    Section {
        id: crate::ID,
        title_key: toolcrab_ui::key!("homebrew.section.title"),
        icon: Lucide::Package.into(),
        view: AnyView::from(view),
        height: Rc::new(move |cx| height_view.read(cx).wanted_height(cx)),
        focus: Rc::new(move |window, cx| {
            let section = focus_view.read(cx);
            section.handle(cx).shared().shown();
            if section.wide {
                let search = section.search.clone();
                search.update(cx, |state, cx| state.focus(window, cx));
            } else {
                let focus = section.focus.clone();
                window.focus(&focus, cx);
            }
        }),
        preferred_width: None,
    }
}

pub struct HomebrewSection {
    model: Entity<HomebrewModel>,
    /// The main window's layout.
    wide: bool,
    search: Entity<InputState>,
    /// The search's placeholder as last set; set again when the language changes.
    placeholder: String,
    filter: Filter,
    /// "Show dependencies" is on (the wide list only).
    dependencies: bool,
    /// The packages the list shows, made again when the state, the filter or the search change.
    listed: Vec<Package>,
    /// The dependencies the filter and the search keep (for "Show dependencies").
    listed_dependencies: usize,
    listed_stale: bool,
    rows: Rows<String>,
    /// The log's lines, kept at the end while it is.
    log_rows: Rows<(Instant, LogRow)>,
    /// The action waiting for its confirmation.
    confirm: Option<Action>,
    /// Why the last start was refused.
    refusal: Option<Refusal>,
    /// The height of the refusal's row as last drawn.
    refusal_height: f32,
    /// The height of the check's error as last drawn.
    error_height: f32,
    /// The height of what stands under the narrow card of a failed operation, as last drawn.
    failure_height: f32,
    log_open: bool,
    focus: FocusHandle,
    _tick: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl HomebrewSection {
    fn new(
        model: Entity<HomebrewModel>,
        wide: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t!("homebrew.filter.search_placeholder");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
        let subscriptions = vec![
            cx.observe(&model, |this, _, cx| {
                this.listed_stale = true;
                cx.notify();
            }),
            cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.relist(cx);
                }
            }),
        ];
        Self {
            model,
            wide,
            search,
            placeholder,
            filter: Filter::default(),
            dependencies: false,
            listed: Vec::new(),
            listed_dependencies: 0,
            listed_stale: true,
            rows: Rows::new(px(
                if wide { ROW_HEIGHT } else { NARROW_ROW_HEIGHT } + tokens::ROW_GAP
            )),
            log_rows: Rows::new(px(LOG_LINE_HEIGHT)),
            confirm: None,
            refusal: None,
            refusal_height: CARD_HEIGHT,
            error_height: FAILURE_LINE_HEIGHT,
            failure_height: FAILURE_LINE_HEIGHT,
            log_open: false,
            focus: cx.focus_handle(),
            _tick: None,
            _subscriptions: subscriptions,
        }
    }

    /// The model's height, with the room of the check's error, of a refusal, which stands in the
    /// card's place, and of what a failed operation shows under the card.
    ///
    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    fn wanted_height(&self, cx: &App) -> f32 {
        let model = self.model.read(cx);
        let height = model.wanted_height();
        model.handle.shared().read(|state| {
            if state.brew == Brew::Missing {
                return height;
            }
            let error = match state.check_error {
                Some(_) => self.error_height + tokens::GAP,
                None => 0.0,
            };
            let refusal = match (&self.refusal, &state.operation) {
                (None, _) => 0.0,
                (Some(_), None) => self.refusal_height + tokens::GAP,
                (Some(_), Some(_)) => self.refusal_height - CARD_HEIGHT,
            };
            let narrow_card = !self.wide && self.confirm.is_none() && self.refusal.is_none();
            let failure = match &state.operation {
                Some(operation) if narrow_card && explains_failure(operation) => {
                    self.failure_height + tokens::ROW_GAP
                }
                _ => 0.0,
            };
            height + error + refusal + failure
        })
    }

    /// Fills its parent, unseen, and keeps the parent's drawn height in the field that `field`
    /// picks.
    fn measure(field: fn(&mut Self) -> &mut f32, cx: &Context<Self>) -> impl IntoElement {
        let section = cx.weak_entity();
        canvas(
            move |bounds, window, cx| {
                let height = f32::from(bounds.size.height);
                window.defer(cx, move |_, cx| {
                    let _ = section.update(cx, |this, cx| {
                        if std::mem::replace(field(this), height) != height {
                            cx.notify();
                        }
                    });
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// The log's rows: `operation`'s keys, and following the end again for a new operation.
    fn sync_log(&mut self, operation: &Operation) {
        if self.log_rows.keys().first().map(|(started, _)| *started) != Some(operation.started) {
            self.log_rows.follow_tail();
        }
        self.log_rows.sync(log_keys(operation));
    }

    /// Log row `ix`: the line its key names, read from the state now.
    fn render_log_row(&self, ix: usize, cx: &App) -> AnyElement {
        let Some(&(started, row)) = self.log_rows.keys().get(ix) else {
            return div().into_any_element();
        };
        let text = self.handle(cx).shared().read(|state| {
            let operation = state.operation.as_ref().filter(|o| o.started == started)?;
            match row {
                LogRow::Dropped => Some(dropped_text(operation.log.dropped)),
                LogRow::Line(n) => operation.log.numbered(n).map(str::to_string),
                LogRow::Failure => operation.failure.as_ref().map(failure_text),
            }
        });
        div().children(text).into_any_element()
    }

    fn handle(&self, cx: &App) -> HomebrewHandle {
        self.model.read(cx).handle.clone()
    }

    /// After a new filter, search or dependencies switch: the list again, from its top.
    fn relist(&mut self, cx: &mut Context<Self>) {
        self.listed_stale = true;
        self.rows.to_top();
        cx.notify();
    }

    fn refresh_listed(&mut self, state: &State, cx: &App) {
        self.listed_stale = false;
        let search = self.search.read(cx).value();
        let listed = if self.wide {
            visible(&state.packages, self.filter, &search, self.dependencies)
        } else {
            visible(&state.packages, Filter::Outdated, "", false)
        };
        self.listed = listed.into_iter().cloned().collect();
        self.listed_dependencies = dependency_count(&state.packages, self.filter, &search);
        self.rows.sync(self.listed.iter().map(row_key).collect());
    }

    /// Listed row `ix`, with the gap under it but the last.
    fn render_listed(&self, ix: usize, busy: bool, cx: &Context<Self>) -> AnyElement {
        let Some(package) = self.listed.get(ix) else {
            return div().into_any_element();
        };
        div()
            .when(ix + 1 < self.listed.len(), |this| {
                this.pb(px(tokens::ROW_GAP))
            })
            .child(self.render_row(package, busy, cx))
            .into_any_element()
    }

    fn ask(&mut self, action: Action, cx: &mut Context<Self>) {
        self.confirm = Some(action);
        self.refusal = None;
        cx.notify();
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if let Some(action) = self.confirm.take() {
            self.refusal = self.handle(cx).shared().start(action).err();
        }
        cx.notify();
    }

    fn text(&self, text: impl Into<SharedString>, color: gpui::Hsla) -> gpui::Div {
        div()
            .min_w_0()
            .truncate()
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(color)
            .child(text.into())
    }

    fn render_missing(&self, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .gap(px(tokens::GAP))
            .items_center()
            .justify_center()
            .text_size(px(tokens::TEXT_BODY))
            .text_color(cx.theme().muted_foreground)
            .child(t!("homebrew.missing.text"))
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("homebrew-get")
                            .label(t!("homebrew.missing.get"))
                            .icon(IconName::ExternalLink)
                            .small()
                            .tab_stop(true)
                            .on_first_click(|_, _, _| {
                                if let Err(error) = toolcrab_platform::open_url(BREW_URL) {
                                    log::error!("{error:#}");
                                }
                            }),
                    )
                    .child(
                        Button::new("homebrew-look-again")
                            .debug_selector(|| "homebrew-look-again".into())
                            .label(t!("homebrew.missing.look_again"))
                            .ghost()
                            .small()
                            .tab_stop(true)
                            .on_first_click(cx.listener(|this, _, _, cx| {
                                this.handle(cx).shared().refresh();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Decision record: `docs/adr/0085-homebrew-processes.md`.
    fn render_header(&self, state: &State, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let busy = state.busy();
        let count = state.upgradable_top_level();
        let refresh = icon_button(
            "homebrew-refresh",
            IconName::RefreshCw,
            t!("homebrew.header.refresh_tooltip"),
        )
        .debug_selector(|| "homebrew-refresh".into())
        .tab_stop(true)
        .disabled(busy)
        .on_first_click(cx.listener(|this, _, _, cx| {
            this.handle(cx).shared().refresh();
        }));
        let upgrade_all = Button::new("homebrew-upgrade-all")
            .debug_selector(|| "homebrew-upgrade-all".into())
            .label(t!("homebrew.header.upgrade_all"))
            .xsmall()
            .tab_stop(true)
            .disabled(busy || state.upgradable() == 0)
            .on_first_click(cx.listener(|this, _, _, cx| this.ask(Action::UpgradeAll, cx)));
        let update = self.wide.then(|| {
            Button::new("homebrew-update")
                .debug_selector(|| "homebrew-update".into())
                .label(t!("homebrew.header.update"))
                .ghost()
                .xsmall()
                .tab_stop(true)
                .disabled(busy)
                .tooltip(toolcrab_ui::tooltip::text(t!(
                    "homebrew.header.update_tooltip"
                )))
                .on_first_click(cx.listener(|this, _, _, cx| this.ask(Action::Update, cx)))
        });
        let checked = (self.wide && !state.checking)
            .then_some(state.checked_at)
            .flatten()
            .map(|at| {
                let ago = SystemTime::now().duration_since(at).unwrap_or_default();
                self.text(checked_text(ago), theme.muted_foreground)
                    .flex_none()
            });
        h_flex()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .gap_1()
            .items_center()
            .child(
                div()
                    .text_size(px(tokens::TEXT_BODY))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(updates_title(count)),
            )
            .children(state.checking.then(|| Spinner::new().xsmall()))
            .child(div().flex_1())
            .children(checked)
            .children(update)
            .child(refresh)
            .child(upgrade_all)
            .into_any_element()
    }

    /// The confirmation, the refusal, or the operation's status, in one place.
    fn render_card(&mut self, state: &State, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let row = || {
            h_flex()
                .min_h(px(CARD_HEIGHT))
                .flex_none()
                .px_2()
                .gap_1()
                .items_center()
                .rounded(px(tokens::RADIUS_CONTROL))
                .bg(theme.secondary)
        };
        if let Some(action) = &self.confirm {
            let question = question(action, state.upgradable());
            let label = confirm_label(action);
            return Some(
                row()
                    .child(self.text(question, theme.foreground).flex_1())
                    .child(
                        Button::new("homebrew-confirm")
                            .debug_selector(|| "homebrew-confirm".into())
                            .label(label)
                            .primary()
                            .xsmall()
                            .tab_stop(true)
                            .on_first_click(cx.listener(|this, _, _, cx| this.run(cx))),
                    )
                    .child(
                        Button::new("homebrew-confirm-cancel")
                            .debug_selector(|| "homebrew-confirm-cancel".into())
                            .label(t!("homebrew.action.cancel"))
                            .ghost()
                            .xsmall()
                            .tab_stop(true)
                            .on_first_click(cx.listener(|this, _, _, cx| {
                                this.confirm = None;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        if let Some(refusal) = &self.refusal {
            return Some(
                row()
                    .relative()
                    .py_1()
                    .debug_selector(|| "homebrew-refusal-row".into())
                    .child(Self::measure(|this| &mut this.refusal_height, cx))
                    .child(
                        failure_line("homebrew-refusal", Tone::Error, refusal_text(refusal), cx)
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        Button::new("homebrew-refusal-ok")
                            .debug_selector(|| "homebrew-refusal-ok".into())
                            .label(t!("homebrew.action.ok"))
                            .ghost()
                            .xsmall()
                            .tab_stop(true)
                            .on_first_click(cx.listener(|this, _, _, cx| {
                                this.refusal = None;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        let operation = state.operation.as_ref()?;
        let card = row()
            .child(self.status_icon(operation, cx))
            .child(
                self.text(action_title(&operation.action), theme.foreground)
                    .flex_1(),
            )
            .child(
                self.text(result_text(operation), self.result_color(operation, cx))
                    .flex_none(),
            )
            .child(
                self.text(
                    elapsed_text(operation.elapsed(Instant::now())),
                    theme.muted_foreground,
                )
                .flex_none()
                .font_family(theme.mono_font_family.clone()),
            )
            .children(self.card_buttons(operation, cx));
        if !self.wide && !explains_failure(operation) {
            return Some(card.into_any_element());
        }
        let log = self.log_open.then(|| self.render_log(operation, cx));
        let under = if self.wide {
            log
        } else {
            Some(self.render_failure(operation, log, cx))
        };
        Some(
            v_flex()
                .flex_none()
                .gap(px(tokens::ROW_GAP))
                .child(card)
                .children(under)
                .into_any_element(),
        )
    }

    /// Under the narrow card of a failed operation: why brew could not run, the log's button and
    /// the open `log`.
    ///
    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    fn render_failure(
        &self,
        operation: &Operation,
        log: Option<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let reason = operation.failure.as_ref().map(failure_text);
        v_flex()
            .relative()
            .flex_none()
            .gap(px(tokens::ROW_GAP))
            .child(Self::measure(|this| &mut this.failure_height, cx))
            .children(reason.map(|text| failure_line("homebrew-failure", Tone::Error, text, cx)))
            .child(h_flex().justify_end().child(self.log_button(cx)))
            .children(log)
            .into_any_element()
    }

    fn status_icon(&self, operation: &Operation, cx: &Context<Self>) -> AnyElement {
        use crate::service::Phase;
        let theme = cx.theme();
        let icon = |name: IconName, color| {
            gpui_component::Icon::new(name)
                .xsmall()
                .text_color(color)
                .into_any_element()
        };
        match operation.phase {
            Phase::Running => Spinner::new().xsmall().into_any_element(),
            Phase::Succeeded => icon(IconName::CircleCheck, theme.success),
            Phase::Cancelled => icon(IconName::CircleX, theme.muted_foreground),
            Phase::Failed { .. } => icon(IconName::CircleX, theme.danger),
        }
    }

    fn result_color(&self, operation: &Operation, cx: &Context<Self>) -> gpui::Hsla {
        use crate::service::Phase;
        let theme = cx.theme();
        match operation.phase {
            Phase::Succeeded => theme.success,
            Phase::Failed { .. } => theme.danger,
            Phase::Running | Phase::Cancelled => theme.muted_foreground,
        }
    }

    fn card_buttons(&self, operation: &Operation, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut buttons = Vec::new();
        if operation.needs_terminal
            && !operation.running()
            && toolcrab_platform::capabilities().terminal.usable()
        {
            let command = operation.action.terminal_command();
            buttons.push(
                Button::new("homebrew-terminal")
                    .label(t!("homebrew.card.terminal"))
                    .icon(IconName::SquareTerminal)
                    .xsmall()
                    .tab_stop(true)
                    .tooltip(toolcrab_ui::tooltip::text(t!(
                        "homebrew.card.terminal_tooltip",
                        command = command
                    )))
                    .on_first_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                        if let Err(error) = toolcrab_platform::open_terminal() {
                            log::error!("{error:#}");
                        }
                    })
                    .into_any_element(),
            );
        }
        if self.wide {
            buttons.push(self.log_button(cx).into_any_element());
        }
        if operation.running() {
            buttons.push(
                Button::new("homebrew-cancel")
                    .debug_selector(|| "homebrew-cancel".into())
                    .label(t!("homebrew.action.cancel"))
                    .ghost()
                    .xsmall()
                    .tab_stop(true)
                    .disabled(operation.cancelling)
                    .tooltip(toolcrab_ui::tooltip::text(t!(
                        "homebrew.card.cancel_tooltip"
                    )))
                    .on_first_click(cx.listener(|this, _, _, cx| this.handle(cx).shared().cancel()))
                    .into_any_element(),
            );
        } else {
            buttons.push(
                Button::new("homebrew-dismiss")
                    .debug_selector(|| "homebrew-dismiss".into())
                    .label(t!("homebrew.action.ok"))
                    .ghost()
                    .xsmall()
                    .tab_stop(true)
                    .on_first_click(cx.listener(|this, _, _, cx| {
                        this.log_open = false;
                        this.handle(cx).shared().dismiss();
                    }))
                    .into_any_element(),
            );
        }
        buttons
    }

    /// Opens and closes the operation's log.
    fn log_button(&self, cx: &Context<Self>) -> Button {
        let (label, icon) = if self.log_open {
            (t!("homebrew.log.hide"), IconName::ChevronUp)
        } else {
            (t!("homebrew.log.show"), IconName::ChevronDown)
        };
        Button::new("homebrew-log")
            .debug_selector(|| "homebrew-log".into())
            .label(label)
            .icon(icon)
            .ghost()
            .xsmall()
            .tab_stop(true)
            .on_first_click(cx.listener(|this, _, _, cx| {
                this.log_open = !this.log_open;
                cx.notify();
            }))
    }

    fn render_log(&mut self, operation: &Operation, cx: &mut Context<Self>) -> AnyElement {
        self.sync_log(operation);
        let theme = cx.theme();
        let empty = operation.log.is_empty() && operation.failure.is_none();
        let copy_handle = self.handle(cx);
        v_flex()
            .flex_none()
            .gap_1()
            .child(
                self.log_rows
                    .list(cx.processor(|this, ix, _, cx| this.render_log_row(ix, cx)))
                    .h(px(LOG_HEIGHT))
                    .p_2()
                    .rounded(px(tokens::RADIUS_CONTROL))
                    .border_1()
                    .border_color(theme.border)
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(tokens::TEXT_SMALL)),
            )
            .child(
                h_flex()
                    .gap_1()
                    .justify_end()
                    .child(
                        Button::new("homebrew-log-copy")
                            .debug_selector(|| "homebrew-log-copy".into())
                            .label(t!("homebrew.log.copy"))
                            .icon(IconName::Copy)
                            .ghost()
                            .xsmall()
                            .tab_stop(true)
                            .disabled(empty)
                            .on_first_click(move |_, _, cx| {
                                let text = copy_handle.shared().read(|state| {
                                    state.operation.as_ref().map(Operation::transcript)
                                });
                                if let Some(text) = text {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                }
                            }),
                    )
                    .child(
                        Button::new("homebrew-log-clear")
                            .debug_selector(|| "homebrew-log-clear".into())
                            .label(t!("homebrew.log.clear"))
                            .ghost()
                            .xsmall()
                            .tab_stop(true)
                            .disabled(empty)
                            .on_first_click(
                                cx.listener(|this, _, _, cx| this.handle(cx).shared().clear_log()),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    fn render_row(&self, package: &Package, busy: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let key = row_key(package);
        let pinned = || {
            div()
                .flex_none()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(theme.muted_foreground)
                .child(t!("homebrew.row.pinned"))
        };
        let upgrade = |id: String| {
            Button::new(SharedString::from(id))
                .label(t!("homebrew.action.upgrade"))
                .xsmall()
        };
        let action: Option<AnyElement> = if package.pinned {
            Some(pinned().into_any_element())
        } else if package.outdated() {
            let wanted = Action::Upgrade {
                name: package.full_name.clone(),
                kind: package.kind,
            };
            Some(
                upgrade(format!("homebrew-upgrade-{key}"))
                    .tab_stop(true)
                    .disabled(busy)
                    .debug_selector(|| format!("homebrew-upgrade-{key}"))
                    .on_first_click(cx.listener(move |this, _, _, cx| this.ask(wanted.clone(), cx)))
                    .into_any_element(),
            )
        } else {
            None
        };
        let cell = || h_flex().row_start(1).col_start(1).justify_end();
        let action = div()
            .flex_none()
            .grid()
            .child(cell().invisible().child(pinned()))
            .child(
                cell()
                    .invisible()
                    .child(upgrade(format!("homebrew-upgrade-size-{key}"))),
            )
            .children(action.map(|action| cell().child(action)));
        let kind = Tag::secondary()
            .outline()
            .xsmall()
            .child(kind_label(package.kind));
        let dependency = package.dependency.then(|| {
            Tag::secondary()
                .outline()
                .xsmall()
                .text_color(theme.muted_foreground)
                .child(t!("homebrew.row.dependency"))
        });
        let tooltip = match &package.desc {
            Some(desc) => format!("{}\n{desc}", package.full_name),
            None => package.full_name.clone(),
        };
        let name = div()
            .min_w_0()
            .truncate()
            .text_size(px(tokens::TEXT_BODY))
            .child(package.name.clone());
        let version = div()
            .font_family(theme.mono_font_family.clone())
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(theme.muted_foreground)
            .child(version_text(package));
        let row = h_flex()
            .id(SharedString::from(format!("homebrew-row-{key}")))
            .h(px(if self.wide {
                ROW_HEIGHT
            } else {
                NARROW_ROW_HEIGHT
            }))
            .flex_none()
            .px_2()
            .gap(px(tokens::GAP))
            .items_center()
            .rounded(px(tokens::RADIUS_CONTROL))
            .hover(|this| this.bg(theme.secondary));
        let row = if self.wide {
            row.child(name.flex_1())
                .children(dependency)
                .child(kind)
                .child(version.flex_none())
        } else {
            row.child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap(px(tokens::GAP))
                            .items_center()
                            .child(name)
                            .child(kind.flex_none())
                            .children(dependency.map(|tag| tag.flex_none())),
                    )
                    .child(version.truncate()),
            )
        };
        row.child(action)
            .tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(tooltip.clone())).build(window, cx)
            })
            .into_any_element()
    }

    fn render_filters(&self, cx: &Context<Self>) -> AnyElement {
        let buttons = Filter::ALL.map(|filter| {
            Button::new(SharedString::from(format!("homebrew-filter-{filter:?}")))
                .debug_selector(move || format!("homebrew-filter-{filter:?}"))
                .label(filter.label())
                .xsmall()
                .ghost()
                .selected(self.filter == filter)
                .tab_stop(true)
                .on_first_click(cx.listener(move |this, _, _, cx| {
                    this.filter = filter;
                    this.relist(cx);
                }))
        });
        h_flex()
            .flex_none()
            .gap_1()
            .items_center()
            .children(buttons)
            .child(div().flex_1().child(Input::new(&self.search).small()))
            .child(
                Button::new("homebrew-dependencies")
                    .debug_selector(|| "homebrew-dependencies".into())
                    .label(dependencies_label(self.listed_dependencies))
                    .xsmall()
                    .ghost()
                    .selected(self.dependencies)
                    .tab_stop(true)
                    .tooltip(toolcrab_ui::tooltip::text(t!(
                        "homebrew.filter.dependencies_tooltip"
                    )))
                    .on_first_click(cx.listener(|this, _, _, cx| {
                        this.dependencies = !this.dependencies;
                        this.relist(cx);
                    })),
            )
            .into_any_element()
    }
}

/// A package's row, by kind and full name: unique and kept across checks.
fn row_key(package: &Package) -> String {
    format!("{}-{}", package.kind.name(), package.full_name)
}

impl Render for HomebrewSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let placeholder = t!("homebrew.filter.search_placeholder");
        if placeholder != self.placeholder {
            self.placeholder = placeholder.clone();
            self.search.update(cx, |search, cx| {
                search.set_placeholder(placeholder, window, cx)
            });
        }
        let handle = self.handle(cx);
        handle.shared().read(|state| self.render_state(state, cx))
    }
}

impl HomebrewSection {
    /// The section for `state`, read under the state's lock: nothing here may call
    /// [`crate::service::Shared`].
    fn render_state(&mut self, state: &State, cx: &mut Context<Self>) -> AnyElement {
        self._tick = state
            .operation
            .as_ref()
            .is_some_and(Operation::running)
            .then(|| {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TICK).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
            });
        let root = v_flex()
            .track_focus(&self.focus)
            .size_full()
            .gap(px(tokens::GAP));
        if state.brew == Brew::Missing {
            return root.child(self.render_missing(cx)).into_any_element();
        }
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let error = state.check_error.as_ref().map(|error| {
            let text = check_error_text(error);
            failure_line("homebrew-check-error", Tone::Error, text, cx)
                .relative()
                .child(Self::measure(|this| &mut this.error_height, cx))
        });
        let busy = state.busy();
        if self.listed_stale {
            self.refresh_listed(state, cx);
        }
        let empty_text = if state.checked_at.is_none() {
            if state.check_error.is_some() {
                String::new()
            } else {
                t!("homebrew.list.waiting")
            }
        } else if self.wide
            && (self.filter != Filter::Outdated || !self.search.read(cx).value().trim().is_empty())
        {
            t!("homebrew.list.nothing_matches")
        } else {
            t!("homebrew.list.up_to_date")
        };
        let list = if self.listed.is_empty() {
            let empty = (!empty_text.is_empty()).then(|| {
                div()
                    .h(px(ROW_HEIGHT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(muted)
                    .child(empty_text)
            });
            div().flex_1().min_h_0().children(empty).into_any_element()
        } else {
            self.rows
                .list(cx.processor(move |this, ix, _, cx| this.render_listed(ix, busy, cx)))
                .flex_1()
                .min_h_0()
                .into_any_element()
        };
        root.child(self.render_header(state, cx))
            .children(error)
            .children(self.render_card(state, cx))
            .children(self.wide.then(|| self.render_filters(cx)))
            .child(list)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use gpui::{
        Bounds, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext,
        VisualTestContext, size,
    };
    use toolcrab_ui::failure_line::failure_height;

    use super::*;
    use crate::service::brew::Output;
    use crate::service::parse::tests::OUTDATED;
    use crate::service::tests::{FakeRunner, ok, shared, wait_for, with_outdated};
    use crate::service::{CheckError, Shared, Worker};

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

    /// The section of the main window (`wide`) or of the island over `shared`.
    fn drawn(
        shared: Arc<Shared>,
        wide: bool,
        cx: &mut TestAppContext,
    ) -> (Entity<HomebrewSection>, &mut VisualTestContext) {
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            HomebrewModel::new(HomebrewHandle { shared }, cx)
        });
        let (section, cx) =
            cx.add_window_view(|window, cx| HomebrewSection::new(model, wide, window, cx));
        cx.run_until_parked();
        (section, cx)
    }

    /// The section of the main window over `shared`.
    fn wide(
        shared: Arc<Shared>,
        cx: &mut TestAppContext,
    ) -> (Entity<HomebrewSection>, &mut VisualTestContext) {
        drawn(shared, true, cx)
    }

    /// The width of the section in the narrowest island.
    const NARROWEST: f32 = 276.0;

    /// The island's section at its narrowest, as tall as it wants to be.
    fn narrowest(
        shared: Arc<Shared>,
        cx: &mut TestAppContext,
    ) -> (Entity<HomebrewSection>, &mut VisualTestContext) {
        let (section, cx) = drawn(shared, false, cx);
        fit(&section, cx);
        (section, cx)
    }

    /// Gives the window the height the section wants, as the island does.
    fn fit(section: &Entity<HomebrewSection>, cx: &mut VisualTestContext) -> f32 {
        for _ in 0..2 {
            let height = wanted(section, cx);
            cx.simulate_resize(size(px(NARROWEST), px(height)));
            cx.run_until_parked();
        }
        wanted(section, cx)
    }

    fn wanted(section: &Entity<HomebrewSection>, cx: &mut VisualTestContext) -> f32 {
        section.read_with(cx, |section, cx| section.wanted_height(cx))
    }

    fn place(selector: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
        cx.debug_bounds(selector).expect(selector)
    }

    /// A state whose last check failed because brew printed `stderr`, over a list with one
    /// outdated package.
    fn failed_check(stderr: &str) -> (Arc<Shared>, Arc<FakeRunner>, Worker) {
        let (shared, runner) = shared();
        let worker = Worker::start(shared.clone()).unwrap();
        shared.refresh();
        wait_for("the first check", || {
            let state = shared.state();
            !state.checking && state.checked_at.is_some()
        });
        *runner.outdated.lock().unwrap() = Output {
            code: Some(1),
            stderr: stderr.into(),
            ..Output::default()
        };
        shared.refresh();
        wait_for("the failed check", || {
            let state = shared.state();
            !state.checking && state.check_error.is_some()
        });
        (shared, runner, worker)
    }

    /// The line `id` holds `sentence` whole: as tall as measured at its width. Its lines.
    fn whole(id: &'static str, sentence: &str, cx: &mut VisualTestContext) -> usize {
        let line = place(id, cx);
        let measured = cx.update(|_, cx| failure_height(sentence, line.size.width.into(), cx));
        assert_eq!(f32::from(line.size.height), measured, "{sentence}");
        assert!(line.right() <= px(NARROWEST), "{line:?}");
        (measured / FAILURE_LINE_HEIGHT) as usize
    }

    #[gpui::test]
    fn a_check_error_shows_brews_words_whole_and_the_section_grows(cx: &mut TestAppContext) {
        let said = "Error: Failure while executing; `git fetch --quiet origin` exited with 128.\n\
                    fatal: unable to access the repository: Could not resolve host\n\
                    Check your network, then run the command again.\n\
                    a fourth line";
        let (failed, _, _failed_worker) = failed_check(said);
        let (short, _, _short_worker) = failed_check("");
        let (section, cx) = narrowest(short.clone(), cx);
        let sentence = check_error_text(&short.state().check_error.unwrap());
        let few = whole("homebrew-check-error", &sentence, cx);
        let low = wanted(&section, cx);
        let button = "homebrew-upgrade-formula-fetcher";
        let before = place(button, cx);

        let (section, cx) = narrowest(failed.clone(), cx);
        let sentence = check_error_text(&failed.state().check_error.unwrap());
        assert!(sentence.contains("run the command again.") && !sentence.contains("fourth"));
        let lines = whole("homebrew-check-error", &sentence, cx);
        assert!(lines > few + 2, "{lines} lines, {few} without the quote");
        let extra = (lines - few) as f32 * FAILURE_LINE_HEIGHT;
        assert_eq!(wanted(&section, cx), low + extra);
        let after = place(button, cx);
        assert_eq!(after.top(), before.top() + px(extra));
        assert_eq!((after.left(), after.size), (before.left(), before.size));
        assert!(place("homebrew-check-error", cx).bottom() <= after.top());
        assert!(after.bottom() <= px(low + extra));
    }

    #[gpui::test]
    fn a_check_that_works_again_gives_the_room_of_its_error_back(cx: &mut TestAppContext) {
        let (shared, runner, _worker) = failed_check("");
        let (section, cx) = narrowest(shared.clone(), cx);
        let with_error = wanted(&section, cx);
        let error = f32::from(place("homebrew-check-error", cx).size.height);
        let plain = section.read_with(cx, |section, cx| section.model.read(cx).wanted_height());
        assert_eq!(with_error, plain + error + tokens::GAP);
        *runner.outdated.lock().unwrap() = ok(OUTDATED);
        shared.set_on_change(Arc::new(|| ()));
        shared.refresh();
        wait_for("the good check", || shared.state().check_error.is_none());
        section.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(cx.debug_bounds("homebrew-check-error").is_none());
        assert_eq!(wanted(&section, cx), plain);
    }

    #[gpui::test]
    fn a_refusal_shows_its_whole_sentence_and_the_section_grows(cx: &mut TestAppContext) {
        let long = Refusal::BadName("a-tap/with-a-long-name/and-a-package@1.2".repeat(2));
        for (refusal, least, most) in [(Refusal::Busy, 1, 2), (long, 3, 9)] {
            let shared = with_outdated(&["a", "b"]);
            let (section, cx) = narrowest(shared.clone(), cx);
            let before = wanted(&section, cx);
            let button = place("homebrew-upgrade-formula-a", cx);
            section.update(cx, |section, cx| {
                section.refusal = Some(refusal.clone());
                cx.notify();
            });
            cx.run_until_parked();
            let height = fit(&section, cx);
            let lines = whole("homebrew-refusal", &refusal_text(&refusal), cx);
            assert!((least..=most).contains(&lines), "{lines} lines");
            let line = place("homebrew-refusal", cx);
            let row = place("homebrew-refusal-row", cx);
            let ok = place("homebrew-refusal-ok", cx);
            assert!(row.top() <= line.top() && line.bottom() <= row.bottom());
            assert!(line.right() <= ok.left() && ok.right() <= row.right());
            let tall = f32::from(row.size.height);
            assert_eq!(tall == CARD_HEIGHT, lines == 1, "{tall}, {lines} lines");
            assert_eq!(height, before + tall + tokens::GAP);
            let moved = place("homebrew-upgrade-formula-a", cx);
            assert_eq!(moved.top(), button.top() + px(tall + tokens::GAP));
            assert_eq!((moved.left(), moved.size), (button.left(), button.size));

            shared.start(Action::UpgradeAll).unwrap();
            assert_eq!(wanted(&section, cx), height, "in the card's place");
            click_at(ok.center(), 1, cx);
            let card = before + CARD_HEIGHT + tokens::GAP;
            assert_eq!(wanted(&section, cx), card, "OK gives the room back");
        }
    }

    /// An "Upgrade all" that has ended, cancelled at its start with `cancel`, over a list with one
    /// outdated package; `set` prepares the brew that runs it.
    fn ended(set: impl Fn(&FakeRunner), cancel: bool) -> (Arc<Shared>, Worker) {
        let (shared, runner) = shared();
        set(&runner);
        shared.start(Action::UpgradeAll).unwrap();
        if cancel {
            shared.cancel();
        }
        let worker = Worker::start(shared.clone()).unwrap();
        wait_for("the end of the upgrade and its check", || {
            let state = shared.state();
            !state.busy() && state.checked_at.is_some()
        });
        (shared, worker)
    }

    fn not_allowed(runner: &FakeRunner) {
        *runner.stream_error.lock().unwrap() = Some(std::io::ErrorKind::PermissionDenied);
    }

    #[gpui::test]
    fn a_failed_upgrade_says_why_in_the_narrow_section_and_opens_its_log(cx: &mut TestAppContext) {
        let button = "homebrew-upgrade-formula-fetcher";
        let (done, _done_worker) = ended(|_| (), false);
        let (section, cx) = narrowest(done, cx);
        let plain = wanted(&section, cx);
        let row = place(button, cx);

        let exits = |runner: &FakeRunner| *runner.code.lock().unwrap() = Some(1);
        let (exit, _exit_worker) = ended(exits, false);
        let (refused, _refused_worker) = ended(not_allowed, false);
        for (shared, says_why) in [(exit, false), (refused, true)] {
            let (section, cx) = narrowest(shared.clone(), cx);
            let failure = shared.state().operation.unwrap().failure;
            assert_eq!(failure.is_some(), says_why);
            match &failure {
                Some(failure) => {
                    let lines = whole("homebrew-failure", &failure_text(failure), cx);
                    assert!((2..=4).contains(&lines), "{lines} lines");
                    let reason = place("homebrew-failure", cx);
                    assert!(place("homebrew-dismiss", cx).bottom() <= reason.top());
                    assert!(reason.bottom() <= place("homebrew-log", cx).top());
                }
                None => assert!(cx.debug_bounds("homebrew-failure").is_none()),
            }
            let grown = |section: &Entity<HomebrewSection>, cx: &mut VisualTestContext| {
                let height = fit(section, cx);
                let moved = place(button, cx);
                assert_eq!(moved.top() - row.top(), px(height - plain));
                assert_eq!((moved.left(), moved.size), (row.left(), row.size));
                assert!(moved.bottom() <= px(height));
                height
            };
            let closed = grown(&section, cx);
            let log = place("homebrew-log", cx);
            assert!(closed > plain && log.right() <= px(NARROWEST));
            click_at(log.center(), 1, cx);
            assert!(grown(&section, cx) > closed + LOG_HEIGHT);
            let copy = place("homebrew-log-copy", cx);
            assert!(log.bottom() <= copy.top() && copy.bottom() <= place(button, cx).top());
            click_at(at("homebrew-log", cx), 1, cx);
            assert_eq!(grown(&section, cx), closed);

            section.update(cx, |section, cx| section.ask(Action::UpgradeAll, cx));
            cx.run_until_parked();
            let asked = wanted(&section, cx);
            assert_eq!(asked, plain, "a question in the card's place");
            click_at(at("homebrew-confirm-cancel", cx), 1, cx);
            click_at(at("homebrew-dismiss", cx), 1, cx);
            assert_eq!(wanted(&section, cx), plain - CARD_HEIGHT - tokens::GAP);
        }
    }

    #[gpui::test]
    fn only_a_failed_operation_adds_to_the_narrow_card(cx: &mut TestAppContext) {
        let (done, _done_worker) = ended(|_| (), false);
        let (cancelled, _cancelled_worker) = ended(not_allowed, true);
        let failure = cancelled.state().operation.unwrap().failure;
        assert!(failure.is_some(), "a cancelled operation can keep one");
        let running = with_outdated(&["fetcher"]);
        running.start(Action::UpgradeAll).unwrap();
        for shared in [done, cancelled, running] {
            let (section, cx) = narrowest(shared, cx);
            for absent in ["homebrew-failure", "homebrew-log"] {
                assert!(cx.debug_bounds(absent).is_none(), "{absent}");
            }
            let plain = section.read_with(cx, |section, cx| section.model.read(cx).wanted_height());
            assert_eq!(wanted(&section, cx), plain);
        }
    }

    /// The failure sentences of the section in one language, with the OK of a refusal.
    struct Sentences(&'static str);

    impl Render for Sentences {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            use toolcrab_ui::{i18n::text_in, key};
            let refusal = text_in(self.0, key!("homebrew.refusal.not_installed"), &[]);
            let ok = text_in(self.0, key!("homebrew.action.ok"), &[]);
            let ok = Button::new("ok").label(ok).ghost().xsmall();
            let error = check_error_text_in(self.0, &long_error());
            v_flex()
                .w(px(NARROWEST))
                .child(
                    h_flex()
                        .px_2()
                        .gap_1()
                        .child(
                            failure_line("refusal", Tone::Error, refusal, cx)
                                .flex_1()
                                .min_w_0(),
                        )
                        .child(ok),
                )
                .child(failure_line("error", Tone::Error, error, cx))
        }
    }

    fn long_error() -> CheckError {
        CheckError::Failed {
            command: "outdated".into(),
            code: Some(1),
            signal: None,
            detail: "Error: no network, try again later. ".repeat(4),
        }
    }

    #[gpui::test]
    fn the_failure_sentences_fit_the_narrowest_island_in_every_language(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        for language in toolcrab_ui::i18n::LANGUAGES {
            let code = language.code;
            let (_, cx) = cx.add_window_view(|_, _| Sentences(code));
            cx.run_until_parked();
            let error = check_error_text_in(code, &long_error());
            assert!(whole("error", &error, cx) >= 4, "{code}");
            let refusal = place("refusal", cx);
            assert!(refusal.size.width >= px(NARROWEST * 0.6), "{code}");
            assert!(refusal.size.height <= px(4.0 * FAILURE_LINE_HEIGHT));
        }
    }

    fn at(button: &'static str, cx: &mut VisualTestContext) -> Point<Pixels> {
        cx.debug_bounds(button).expect(button).center()
    }

    /// Whether `button` is drawn and lies at `position`.
    fn lies_at(button: &'static str, position: Point<Pixels>, cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds(button)
            .is_some_and(|bounds| bounds.contains(&position))
    }

    /// `button` takes no click of a row that began elsewhere, and its own first click, which
    /// `taken` sees.
    fn takes_only_a_first_click(
        button: &'static str,
        cx: &mut VisualTestContext,
        taken: impl Fn(&mut VisualTestContext) -> bool,
    ) {
        let position = at(button, cx);
        for click_count in [2, 3] {
            click_at(position, click_count, cx);
            assert!(!taken(cx), "{button}, click {click_count}");
        }
        click_at(position, 1, cx);
        assert!(taken(cx), "{button}, its own click");
    }

    /// A finished upgrade with a log, its worker asleep.
    fn finished() -> (Arc<Shared>, Worker) {
        let (shared, _) = shared();
        let worker = Worker::start(shared.clone()).unwrap();
        shared.start(Action::UpgradeAll).unwrap();
        wait_for("the end of the upgrade and its check", || {
            let state = shared.state();
            !state.busy() && state.checked_at.is_some()
        });
        (shared, worker)
    }

    #[gpui::test]
    fn a_double_click_on_a_confirm_starts_it_and_presses_nothing_on_the_card(
        cx: &mut TestAppContext,
    ) {
        let shared = with_outdated(&["a", "b"]);
        let (section, cx) = wide(shared.clone(), cx);
        click_at(at("homebrew-upgrade-formula-a", cx), 1, cx);
        let position = at("homebrew-confirm", cx);
        for click_count in [1, 2, 3] {
            click_at(position, click_count, cx);
            let operation = shared.state().operation.expect("it started");
            assert!(operation.running() && !operation.cancelling);
            assert!(lies_at("homebrew-log", position, cx), "the card's button");
            let open = section.read_with(cx, |section, _| section.log_open);
            assert!(!open, "{click_count}");
        }
    }

    #[gpui::test]
    fn a_double_click_on_the_cancel_of_a_question_presses_nothing_beneath(cx: &mut TestAppContext) {
        let shared = with_outdated(&["a", "b"]);
        let (section, cx) = wide(shared.clone(), cx);
        click_at(at("homebrew-upgrade-all", cx), 1, cx);
        let position = at("homebrew-confirm-cancel", cx);
        for click_count in [1, 2, 3] {
            click_at(position, click_count, cx);
            assert!(lies_at("homebrew-dependencies", position, cx));
            section.read_with(cx, |section, _| {
                assert!(section.confirm.is_none());
                assert!(!section.dependencies, "{click_count}");
            });
        }
        assert!(shared.state().operation.is_none());
    }

    #[gpui::test]
    fn a_double_click_on_a_toggle_changes_it_once(cx: &mut TestAppContext) {
        let shared = with_outdated(&["a"]);
        shared.start(Action::UpgradeAll).unwrap();
        let (section, cx) = wide(shared, cx);
        let both = |cx: &mut VisualTestContext| {
            section.read_with(cx, |section, _| (section.log_open, section.dependencies))
        };
        for (button, after) in [
            ("homebrew-log", (true, false)),
            ("homebrew-dependencies", (true, true)),
            ("homebrew-log", (false, true)),
            ("homebrew-dependencies", (false, false)),
        ] {
            for click_count in [1, 2, 3] {
                click_at(at(button, cx), click_count, cx);
                assert_eq!(both(cx), after, "{button}, click {click_count}");
            }
        }
    }

    #[gpui::test]
    fn the_buttons_of_the_header_and_the_filters_take_only_a_first_click(cx: &mut TestAppContext) {
        let shared = with_outdated(&["a", "b"]);
        let (section, cx) = wide(shared.clone(), cx);
        for (button, action) in [
            ("homebrew-upgrade-all", Action::UpgradeAll),
            ("homebrew-update", Action::Update),
        ] {
            takes_only_a_first_click(button, cx, |cx| {
                section.read_with(cx, |section, _| section.confirm == Some(action.clone()))
            });
        }
        takes_only_a_first_click("homebrew-filter-Casks", cx, |cx| {
            section.read_with(cx, |section, _| section.filter == Filter::Casks)
        });
        takes_only_a_first_click("homebrew-refresh", cx, |_| shared.state().checking);
    }

    #[gpui::test]
    fn the_buttons_of_the_card_take_only_a_first_click(cx: &mut TestAppContext) {
        let shared = with_outdated(&["a", "b"]);
        let (section, cx) = wide(shared.clone(), cx);
        click_at(at("homebrew-upgrade-all", cx), 1, cx);
        assert!(shared.refresh());
        takes_only_a_first_click("homebrew-confirm", cx, |cx| {
            section.read_with(cx, |section, _| section.refusal == Some(Refusal::Busy))
        });
        takes_only_a_first_click("homebrew-refusal-ok", cx, |cx| {
            section.read_with(cx, |section, _| section.refusal.is_none())
        });

        let shared = with_outdated(&["a", "b"]);
        shared.start(Action::UpgradeAll).unwrap();
        let (_, cx) = wide(shared.clone(), cx);
        takes_only_a_first_click("homebrew-cancel", cx, |_| {
            shared.state().operation.unwrap().cancelling
        });
    }

    #[gpui::test]
    fn the_buttons_of_a_finished_upgrade_take_only_a_first_click(cx: &mut TestAppContext) {
        let (shared, _worker) = finished();
        let (_, cx) = wide(shared.clone(), cx);
        click_at(at("homebrew-log", cx), 1, cx);
        takes_only_a_first_click("homebrew-log-copy", cx, |cx| {
            cx.read_from_clipboard().is_some()
        });
        takes_only_a_first_click("homebrew-log-clear", cx, |_| {
            shared.state().operation.unwrap().log.is_empty()
        });
        takes_only_a_first_click("homebrew-dismiss", cx, |_| {
            shared.state().operation.is_none()
        });
    }

    #[gpui::test]
    fn look_again_takes_only_a_first_click(cx: &mut TestAppContext) {
        let (shared, runner) = shared();
        *runner.brew.lock().unwrap() = None;
        let _worker = Worker::start(shared.clone()).unwrap();
        wait_for("the look for brew", || shared.state().brew == Brew::Missing);
        let (_, cx) = wide(shared.clone(), cx);
        let asked = Arc::new(AtomicBool::new(false));
        let changed = asked.clone();
        shared.set_on_change(Arc::new(move || changed.store(true, Ordering::SeqCst)));
        takes_only_a_first_click("homebrew-look-again", cx, |_| asked.load(Ordering::SeqCst));
    }

    #[gpui::test]
    fn a_double_click_on_upgrade_asks_about_one_package(cx: &mut TestAppContext) {
        let shared = with_outdated(&["a", "b", "c", "d"]);
        let (section, cx) = wide(shared, cx);
        let position = cx
            .debug_bounds("homebrew-upgrade-formula-c")
            .expect("the button of c")
            .center();
        let asked = |cx: &mut VisualTestContext| {
            section.read_with(cx, |section, _| match &section.confirm {
                Some(Action::Upgrade { name, .. }) => name.clone(),
                _ => String::new(),
            })
        };
        for click_count in [1, 2, 3] {
            click_at(position, click_count, cx);
            assert_eq!(asked(cx), "c", "{click_count}");
            let own = cx.debug_bounds("homebrew-upgrade-formula-c").unwrap();
            assert!(!own.contains(&position), "the question moved the rows");
        }
    }
}
