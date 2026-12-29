//! The Homebrew section (gpui + gpui-component). In the main window (wide): "Updates N" with
//! Upgrade all, Update Homebrew and Refresh, a filter and a search, every installed top-level
//! package (dependencies on request), and a status card with the log. In the popover and the
//! island (narrow): the outdated top-level packages only and a compact card. Every action
//! asks first, inline, in the card's place.

pub mod contract;
pub mod logic;

use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, App, ClipboardItem, Context, Entity, FocusHandle, SharedString,
    Subscription, Task, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::spinner::Spinner;
use gpui_component::tag::Tag;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, IconName, Selectable, Sizable, h_flex, v_flex};
use toolcrab_ui::clicks::first_click;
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

    /// The narrow section's height for the state now.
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
        height: Rc::new(move |cx| height_view.read(cx).model.read(cx).wanted_height()),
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
            log_open: false,
            focus: cx.focus_handle(),
            _tick: None,
            _subscriptions: subscriptions,
        }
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
                            .on_click(|_, _, _| {
                                if let Err(error) = toolcrab_platform::open_url(BREW_URL) {
                                    log::error!("{error:#}");
                                }
                            }),
                    )
                    .child(
                        Button::new("homebrew-look-again")
                            .label(t!("homebrew.missing.look_again"))
                            .ghost()
                            .small()
                            .tab_stop(true)
                            .on_click(cx.listener(|this, _, _, cx| {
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
        .tab_stop(true)
        .disabled(busy)
        .on_click(cx.listener(|this, _, _, cx| {
            this.handle(cx).shared().refresh();
        }));
        let upgrade_all = Button::new("homebrew-upgrade-all")
            .label(t!("homebrew.header.upgrade_all"))
            .xsmall()
            .tab_stop(true)
            .disabled(busy || state.upgradable() == 0)
            .on_click(cx.listener(|this, _, _, cx| this.ask(Action::UpgradeAll, cx)));
        let update = self.wide.then(|| {
            Button::new("homebrew-update")
                .label(t!("homebrew.header.update"))
                .ghost()
                .xsmall()
                .tab_stop(true)
                .disabled(busy)
                .tooltip(toolcrab_ui::tooltip::text(t!(
                    "homebrew.header.update_tooltip"
                )))
                .on_click(cx.listener(|this, _, _, cx| this.ask(Action::Update, cx)))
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
                            .label(label)
                            .primary()
                            .xsmall()
                            .tab_stop(true)
                            .on_click(cx.listener(|this, _, _, cx| this.run(cx))),
                    )
                    .child(
                        Button::new("homebrew-confirm-cancel")
                            .label(t!("homebrew.action.cancel"))
                            .ghost()
                            .xsmall()
                            .tab_stop(true)
                            .on_click(cx.listener(|this, _, _, cx| {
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
                    .child(self.text(refusal_text(refusal), theme.danger).flex_1())
                    .child(
                        Button::new("homebrew-refusal-ok")
                            .label(t!("homebrew.action.ok"))
                            .ghost()
                            .xsmall()
                            .tab_stop(true)
                            .on_click(cx.listener(|this, _, _, cx| {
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
        if !self.wide {
            return Some(card.into_any_element());
        }
        let log = self.log_open.then(|| self.render_log(operation, cx));
        Some(
            v_flex()
                .flex_none()
                .gap(px(tokens::ROW_GAP))
                .child(card)
                .children(log)
                .into_any_element(),
        )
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
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                        if let Err(error) = toolcrab_platform::open_terminal() {
                            log::error!("{error:#}");
                        }
                    })
                    .into_any_element(),
            );
        }
        if self.wide {
            buttons.push(
                Button::new("homebrew-log")
                    .label(if self.log_open {
                        t!("homebrew.log.hide")
                    } else {
                        t!("homebrew.log.show")
                    })
                    .icon(if self.log_open {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .ghost()
                    .xsmall()
                    .tab_stop(true)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.log_open = !this.log_open;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if operation.running() {
            buttons.push(
                Button::new("homebrew-cancel")
                    .label(t!("homebrew.action.cancel"))
                    .ghost()
                    .xsmall()
                    .tab_stop(true)
                    .disabled(operation.cancelling)
                    .tooltip(toolcrab_ui::tooltip::text(t!(
                        "homebrew.card.cancel_tooltip"
                    )))
                    .on_click(cx.listener(|this, _, _, cx| this.handle(cx).shared().cancel()))
                    .into_any_element(),
            );
        } else {
            buttons.push(
                Button::new("homebrew-dismiss")
                    .label(t!("homebrew.action.ok"))
                    .ghost()
                    .xsmall()
                    .tab_stop(true)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.log_open = false;
                        this.handle(cx).shared().dismiss();
                    }))
                    .into_any_element(),
            );
        }
        buttons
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
                            .label(t!("homebrew.log.copy"))
                            .icon(IconName::Copy)
                            .ghost()
                            .xsmall()
                            .tab_stop(true)
                            .disabled(empty)
                            .on_click(move |_, _, cx| {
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
                            .label(t!("homebrew.log.clear"))
                            .ghost()
                            .xsmall()
                            .tab_stop(true)
                            .disabled(empty)
                            .on_click(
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
                    .on_click(first_click(
                        cx.listener(move |this, _, _, cx| this.ask(wanted.clone(), cx)),
                    ))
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
                .label(filter.label())
                .xsmall()
                .ghost()
                .selected(self.filter == filter)
                .tab_stop(true)
                .on_click(cx.listener(move |this, _, _, cx| {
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
                    .label(dependencies_label(self.listed_dependencies))
                    .xsmall()
                    .ghost()
                    .selected(self.dependencies)
                    .tab_stop(true)
                    .tooltip(toolcrab_ui::tooltip::text(t!(
                        "homebrew.filter.dependencies_tooltip"
                    )))
                    .on_click(cx.listener(|this, _, _, cx| {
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
            let tooltip = check_error_text(error);
            div()
                .id("homebrew-check-error")
                .flex_none()
                .child(self.text(tooltip.clone(), theme.danger))
                .tooltip(move |window, cx| {
                    Tooltip::new(toolcrab_ui::tooltip::text(tooltip.clone())).build(window, cx)
                })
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
    use gpui::{
        MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext,
    };

    use super::*;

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
    fn a_double_click_on_upgrade_asks_about_one_package(cx: &mut TestAppContext) {
        let shared = crate::service::tests::with_outdated(&["a", "b", "c", "d"]);
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            HomebrewModel::new(HomebrewHandle { shared }, cx)
        });
        let (section, cx) =
            cx.add_window_view(|window, cx| HomebrewSection::new(model, true, window, cx));
        cx.run_until_parked();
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
