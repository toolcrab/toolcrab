//! The Homebrew section (gpui + gpui-component). In the main window (wide): "Updates N" with
//! Upgrade all, Update Homebrew and Refresh, a filter and a search, every installed top-level
//! package (dependencies on request), and a status card with the log. In the popover and the
//! island (narrow): the outdated top-level packages only and a compact card. Every action
//! asks first, inline, in the card's place.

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
use toolcrab_ui::{Lucide, Presentation, Section, icon_button, tokens};

use crate::HomebrewHandle;
use crate::service::brew::{Action, Kind};
use crate::service::parse::Package;
use crate::service::{Brew, Operation, State};
use logic::*;

/// While an operation runs, the card's elapsed time is redrawn this often.
const TICK: Duration = Duration::from_secs(1);
/// The log's height in the main window.
const LOG_HEIGHT: f32 = 180.0;
const TERMINAL_APP: &str = "/System/Applications/Utilities/Terminal.app";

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
                // A burst of log lines is one redraw.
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
        let state = self.handle.shared().state();
        let rows = visible(&state.packages, Filter::Outdated, "", false).len();
        section_height(rows, state.operation.is_some())
    }
}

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
        title: "Homebrew",
        icon: Lucide::Package.into(),
        view: AnyView::from(view),
        height: Rc::new(move |cx| height_view.read(cx).model.read(cx).wanted_height()),
        focus: Rc::new(move |window, cx| {
            let section = focus_view.read(cx);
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
    filter: Filter,
    /// "Show dependencies" is on (the wide list only).
    dependencies: bool,
    /// The action waiting for its confirmation.
    confirm: Option<Action>,
    /// Why the last start was refused.
    refusal: Option<String>,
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
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(SEARCH_PLACEHOLDER));
        let subscriptions = vec![
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        Self {
            model,
            wide,
            search,
            filter: Filter::default(),
            dependencies: false,
            confirm: None,
            refusal: None,
            log_open: false,
            focus: cx.focus_handle(),
            _tick: None,
            _subscriptions: subscriptions,
        }
    }

    fn handle(&self, cx: &App) -> HomebrewHandle {
        self.model.read(cx).handle.clone()
    }

    fn ask(&mut self, action: Action, cx: &mut Context<Self>) {
        self.confirm = Some(action);
        self.refusal = None;
        cx.notify();
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if let Some(action) = self.confirm.take() {
            self.refusal = self
                .handle(cx)
                .shared()
                .start(action)
                .err()
                .map(|refusal| refusal.to_string());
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
            .child(NOT_INSTALLED)
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("homebrew-get")
                            .label("Get Homebrew at brew.sh")
                            .icon(IconName::ExternalLink)
                            .small()
                            .tab_stop(true)
                            .on_click(|_, _, _| {
                                if let Err(error) = toolcrab_platform::open_url(BREW_URL) {
                                    eprintln!("toolcrab: {error:#}");
                                }
                            }),
                    )
                    .child(
                        Button::new("homebrew-look-again")
                            .label("Look again")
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

    fn render_header(&self, state: &State, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let busy = state.busy();
        let count = state.upgradable_top_level();
        let refresh = icon_button("homebrew-refresh", IconName::RefreshCw, "Check for updates")
            .tab_stop(true)
            .disabled(busy)
            .on_click(cx.listener(|this, _, _, cx| {
                this.handle(cx).shared().refresh();
            }));
        let upgrade_all = Button::new("homebrew-upgrade-all")
            .label("Upgrade all")
            .xsmall()
            .tab_stop(true)
            // brew upgrades outdated dependencies too, even when no top-level package is.
            .disabled(busy || state.upgradable() == 0)
            .on_click(cx.listener(|this, _, _, cx| this.ask(Action::UpgradeAll, cx)));
        let update = self.wide.then(|| {
            Button::new("homebrew-update")
                .label("Update Homebrew")
                .ghost()
                .xsmall()
                .tab_stop(true)
                .disabled(busy)
                .tooltip("Fetch the newest package list (brew update)")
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
            .child(refresh)
            .children(update)
            .child(upgrade_all)
            .into_any_element()
    }

    /// The confirmation, the refusal, or the operation's status, in one place.
    fn render_card(&self, state: &State, cx: &Context<Self>) -> Option<AnyElement> {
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
                            .label("Cancel")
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
                    .child(self.text(refusal.clone(), theme.danger).flex_1())
                    .child(
                        Button::new("homebrew-refusal-ok")
                            .label("OK")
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
                self.text(operation.action.title(), theme.foreground)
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
        if operation.running() {
            buttons.push(
                Button::new("homebrew-cancel")
                    .label("Cancel")
                    .ghost()
                    .xsmall()
                    .tab_stop(true)
                    .disabled(operation.cancelling)
                    .tooltip("Stops brew; a package may be left half upgraded")
                    .on_click(cx.listener(|this, _, _, cx| this.handle(cx).shared().cancel()))
                    .into_any_element(),
            );
        }
        if operation.needs_terminal && !operation.running() {
            let command = operation.action.terminal_command();
            buttons.push(
                Button::new("homebrew-terminal")
                    .label("Open Terminal")
                    .icon(IconName::SquareTerminal)
                    .xsmall()
                    .tab_stop(true)
                    .tooltip(format!(
                        "It needs your password. Copies “{command}” and opens Terminal: paste it there."
                    ))
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                        if let Err(error) =
                            toolcrab_platform::open_file(std::path::Path::new(TERMINAL_APP))
                        {
                            eprintln!("toolcrab: {error:#}");
                        }
                    })
                    .into_any_element(),
            );
        }
        if self.wide {
            buttons.push(
                Button::new("homebrew-log")
                    .label(if self.log_open { "Hide log" } else { "Log" })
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
        if !operation.running() {
            buttons.push(
                Button::new("homebrew-dismiss")
                    .label("OK")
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

    fn render_log(&self, operation: &Operation, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let text = operation.log.text();
        let dropped = (operation.log.dropped > 0)
            .then(|| format!("… {} earlier lines not kept", operation.log.dropped));
        let lines: Vec<AnyElement> = dropped
            .into_iter()
            .chain(operation.log.lines().map(str::to_string))
            .map(|line| div().child(line).into_any_element())
            .collect();
        v_flex()
            .flex_none()
            .gap_1()
            .child(
                div()
                    .id("homebrew-log-lines")
                    .h(px(LOG_HEIGHT))
                    .p_2()
                    .overflow_y_scroll()
                    .rounded(px(tokens::RADIUS_CONTROL))
                    .border_1()
                    .border_color(theme.border)
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(tokens::TEXT_SMALL))
                    .children(lines),
            )
            .child(
                h_flex()
                    .gap_1()
                    .justify_end()
                    .child(
                        Button::new("homebrew-log-copy")
                            .label("Copy")
                            .icon(IconName::Copy)
                            .ghost()
                            .xsmall()
                            .tab_stop(true)
                            .disabled(operation.log.is_empty())
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                            }),
                    )
                    .child(
                        Button::new("homebrew-log-clear")
                            .label("Clear")
                            .ghost()
                            .xsmall()
                            .tab_stop(true)
                            .disabled(operation.log.is_empty())
                            .on_click(
                                cx.listener(|this, _, _, cx| this.handle(cx).shared().clear_log()),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_row(&self, package: &Package, busy: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let key = format!("{}-{}", package.kind.name(), package.full_name);
        let action: AnyElement = if package.pinned {
            div()
                .flex_none()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(theme.muted_foreground)
                .child("pinned")
                .into_any_element()
        } else if package.outdated() {
            let wanted = Action::Upgrade {
                name: package.full_name.clone(),
                kind: package.kind,
            };
            Button::new(SharedString::from(format!("homebrew-upgrade-{key}")))
                .label("Upgrade")
                .xsmall()
                .tab_stop(true)
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| this.ask(wanted.clone(), cx)))
                .into_any_element()
        } else {
            div().into_any_element()
        };
        let kind = Tag::secondary()
            .outline()
            .xsmall()
            .child(match package.kind {
                Kind::Formula => "formula",
                Kind::Cask => "cask",
            });
        let dependency = package.dependency.then(|| {
            Tag::secondary()
                .outline()
                .xsmall()
                .text_color(theme.muted_foreground)
                .child("dependency")
        });
        let tooltip = match &package.desc {
            Some(desc) => format!("{}\n{desc}", package.full_name),
            None => package.full_name.clone(),
        };
        h_flex()
            .id(SharedString::from(format!("homebrew-row-{key}")))
            .h(px(ROW_HEIGHT))
            .flex_none()
            .px_2()
            .gap(px(tokens::GAP))
            .items_center()
            .rounded(px(tokens::RADIUS_CONTROL))
            .hover(|this| this.bg(theme.secondary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(tokens::TEXT_BODY))
                    .child(package.name.clone()),
            )
            .child(kind)
            .children(dependency)
            .child(
                div()
                    .flex_none()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(theme.muted_foreground)
                    .child(version_text(package)),
            )
            .child(action)
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .into_any_element()
    }

    fn render_filters(&self, state: &State, cx: &Context<Self>) -> AnyElement {
        let buttons = Filter::ALL.map(|filter| {
            Button::new(SharedString::from(format!(
                "homebrew-filter-{}",
                filter.label()
            )))
            .label(filter.label())
            .xsmall()
            .ghost()
            .selected(self.filter == filter)
            .tab_stop(true)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.filter = filter;
                cx.notify();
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
                    .label(dependencies_label(dependency_count(
                        &state.packages,
                        self.filter,
                        &self.search.read(cx).value(),
                    )))
                    .xsmall()
                    .ghost()
                    .selected(self.dependencies)
                    .tab_stop(true)
                    .tooltip("Packages Homebrew installed only for other packages")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dependencies = !this.dependencies;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
}

impl Render for HomebrewSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = self.handle(cx);
        handle.shared().shown();
        let state = handle.shared().state();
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
        let error = state.check_error.clone().map(|error| {
            let tooltip = error.clone();
            div()
                .id("homebrew-check-error")
                .flex_none()
                .child(self.text(error, theme.danger))
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        });
        let busy = state.busy();
        let packages: Vec<&Package> = if self.wide {
            visible(
                &state.packages,
                self.filter,
                &self.search.read(cx).value(),
                self.dependencies,
            )
        } else {
            visible(&state.packages, Filter::Outdated, "", false)
        };
        let empty_text = if state.checked_at.is_none() {
            if state.check_error.is_some() {
                ""
            } else {
                WAITING_TEXT
            }
        } else if self.wide
            && (self.filter != Filter::Outdated || !self.search.read(cx).value().trim().is_empty())
        {
            NOTHING_MATCHES
        } else {
            UP_TO_DATE
        };
        let empty = (packages.is_empty() && !empty_text.is_empty()).then(|| {
            div()
                .h(px(ROW_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(muted)
                .child(empty_text)
        });
        let rows: Vec<AnyElement> = packages
            .iter()
            .map(|package| self.render_row(package, busy, cx))
            .collect();
        let list = div()
            .id("homebrew-list")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(tokens::ROW_GAP))
            .overflow_y_scroll()
            .children(rows)
            .children(empty);
        root.child(self.render_header(&state, cx))
            .children(error)
            .children(self.render_card(&state, cx))
            .children(self.wide.then(|| self.render_filters(&state, cx)))
            .child(list)
            .into_any_element()
    }
}
