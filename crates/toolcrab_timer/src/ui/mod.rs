//! The timer section (popover and island) and its quick-strip item (gpui + gpui-component).
//! Every change goes through a command; the views redraw once a second only while drawn and a
//! timer runs. The model keeps the island activity's time current while a timer runs, and wakes
//! its observers when the quantised time left changes.

pub mod contract;
pub mod logic;

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    AnyView, App, ClickEvent, Context, Entity, SharedString, Subscription, SystemNotification,
    Task, Window, div, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, IconName, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_core::notice::{Detail, Notice};
use toolcrab_ui::clicks::{OnEachClick, OnFirstClick};
use toolcrab_ui::i18n::label_text;
use toolcrab_ui::permission::AskNotifications;
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::{Lucide, QuickItem, Section, ShowSection, icon_button, t, tn, tokens};

use crate::service::duration::parse_start;
use crate::service::timers::{MAX_TIMERS, State, Timer};
use crate::{TimerHandle, TimerSettings};
use logic::*;

/// Runs a command in the app; true when it succeeded. The app reports errors itself.
pub type Dispatch = Rc<dyn Fn(Command, &mut App) -> bool>;

pub const QUICK_ID: &str = "timer";
const TICK: Duration = Duration::from_secs(1);

/// The timers as a GPUI entity, redrawn on every change.
pub struct TimerModel {
    handle: TimerHandle,
    settings: TimerSettings,
    /// Updates the island activity once a second while a timer runs.
    ticker: Option<Task<()>>,
}

impl TimerModel {
    /// Create it once per app.
    pub fn new(handle: TimerHandle, cx: &mut App) -> Entity<Self> {
        let posts = posts_system_notifications(std::env::consts::OS);
        Self::with_permission(handle, posts, toolcrab_platform::request_notifications, cx)
    }

    /// [`Self::new`], where a notice no island showed becomes a system notification only if
    /// `posts`, asking for the permission to post through `ask`.
    ///
    /// Decision record: `docs/adr/0101-timer-notice-at-launch.md`.
    fn with_permission(
        handle: TimerHandle,
        posts: bool,
        ask: AskNotifications,
        cx: &mut App,
    ) -> Entity<Self> {
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
        handle.on_change(move || {
            let _ = sender.unbounded_send(());
        });
        let (unshown_sender, mut unshown) = futures::channel::mpsc::unbounded::<Notice>();
        handle.on_unshown(move |notice| {
            let _ = unshown_sender.unbounded_send(notice);
        });
        let post = toolcrab_ui::permission::post_when_answered(
            ask,
            |notice: Notice, allowed, error| {
                if !allowed && first_time(&NOTIFICATIONS_REFUSED) {
                    log::info!("{}", refusal_line(error.as_deref()));
                }
                system_notice(&notice)
            },
            cx,
        );
        let shared = handle.clone();
        cx.spawn(async move |_| {
            while let Some(notice) = unshown.next().await {
                if shared.shared().show_notice(notice.clone()) {
                    continue;
                }
                if !posts {
                    if first_time(&NO_SYSTEM_NOTIFICATION) {
                        log::info!(
                            "timer: no island to show \"Timer done\"; no system notification here"
                        );
                    }
                    continue;
                }
                post(notice);
            }
        })
        .detach();
        let model = cx.new(|_| Self {
            handle,
            settings: TimerSettings::default(),
            ticker: None,
        });
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                let alive = weak.update(cx, |model, cx| {
                    model.keep_activity(cx);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
        model
    }

    pub fn handle(&self) -> &TimerHandle {
        &self.handle
    }

    pub fn settings(&self) -> &TimerSettings {
        &self.settings
    }

    /// `[timer]` (the app sets it at start and after a change).
    pub fn set_settings(&mut self, settings: TimerSettings, cx: &mut Context<Self>) {
        self.handle.apply(&settings);
        self.settings = settings;
        cx.notify();
    }

    /// Starts the once-a-second activity update unless it runs; it ends with the last
    /// running timer.
    fn keep_activity(&mut self, cx: &mut Context<Self>) {
        if self.ticker.is_some() || !self.handle.shared().show_activity() {
            return;
        }
        let handle = self.handle.clone();
        self.ticker = Some(cx.spawn(async move |this, cx| {
            let mut mark = handle.shared().tray_mark();
            loop {
                cx.background_executor().timer(TICK).await;
                if !handle.shared().show_activity() {
                    break;
                }
                let now = handle.shared().tray_mark();
                if now != mark {
                    mark = now;
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
            }
            let _ = this.update(cx, |model, _| model.ticker = None);
        }));
    }

    /// The section's height before its view exists.
    pub fn wanted_height(&self) -> f32 {
        section_height(self.handle.shared().timers().len(), false)
    }
}

/// Whether a "Timer done" notice no island showed becomes a system notification on `os`
/// (`std::env::consts::OS`). Not on Windows: gpui shows one there only for an app with an
/// AppUserModelID, which Toolcrab does not set.
fn posts_system_notifications(os: &str) -> bool {
    os != "windows"
}

/// What the timer asks of system notifications on `os`
/// ([`toolcrab_ui::feature::FeatureUi::posts_notifications`]): nothing unless it is `running`
/// there; they are its only sign while no `island` is connected.
fn notifications_need(os: &str, running: bool, island: bool) -> Option<bool> {
    (running && posts_system_notifications(os)).then_some(!island)
}

/// The line logged the first time the system refuses the permission, with its `error` if any.
fn refusal_line(error: Option<&str>) -> String {
    let why = error.map_or_else(
        || "no error given".to_string(),
        |error| format!("\"{error}\""),
    );
    format!(
        "timer: the system did not grant Toolcrab notifications (granted=false, {why}); \
         \"Timer done\" is posted anyway and shows only if System Settings allows it"
    )
}

static NO_SYSTEM_NOTIFICATION: AtomicBool = AtomicBool::new(false);
static NOTIFICATIONS_REFUSED: AtomicBool = AtomicBool::new(false);

/// True the first time it is called with `flag`.
fn first_time(flag: &AtomicBool) -> bool {
    !flag.swap(true, Ordering::Relaxed)
}

/// The system notification for a "Timer done" notice no island showed: its text as the title,
/// its detail ("Tea · 25:00, …") as the body. One tag, so a newer one replaces the last where
/// the system can.
fn system_notice(notice: &Notice) -> SystemNotification {
    let body = match &notice.detail {
        Some(Detail::Text(label)) => label_text(label),
        _ => String::new(),
    };
    SystemNotification {
        tag: notice.kind.into(),
        title: label_text(&notice.text).into(),
        body: body.into(),
        actions: Vec::new(),
    }
}

fn command(name: &str, args: serde_json::Value) -> Command {
    Command::new(name, args)
}

/// Redraws the view in a second while a timer runs and the view is drawn.
fn tick_while_running<V: 'static>(running: bool, cx: &mut Context<V>) -> Option<Task<()>> {
    running.then(|| {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TICK).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
    })
}

pub fn section(
    model: Entity<TimerModel>,
    dispatch: Dispatch,
    window: &mut Window,
    cx: &mut App,
) -> Section {
    let view = cx.new(|cx| TimerSection::new(model, dispatch, window, cx));
    let height_view = view.clone();
    let focus_view = view.clone();
    Section {
        id: crate::ID,
        title_key: toolcrab_ui::key!("timer.section.title"),
        icon: Lucide::Timer.into(),
        view: AnyView::from(view),
        height: Rc::new(move |cx| {
            let view = height_view.read(cx);
            section_height(
                view.model.read(cx).handle.shared().timers().len(),
                view.hint.is_some(),
            )
        }),
        focus: Rc::new(move |window, cx| {
            let input = focus_view.read(cx).input.clone();
            input.update(cx, |state, cx| state.focus(window, cx));
        }),
        preferred_width: None,
    }
}

pub struct TimerSection {
    model: Entity<TimerModel>,
    dispatch: Dispatch,
    input: Entity<InputState>,
    /// The input's placeholder as last set; set again when the language changes.
    placeholder: String,
    /// Why the last start was refused.
    hint: Option<Hint>,
    _tick: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl TimerSection {
    fn new(
        model: Entity<TimerModel>,
        dispatch: Dispatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t!("timer.section.input_placeholder");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
        let subscriptions = vec![
            cx.observe(&model, |this, _, cx| {
                if this.hint == Some(Hint::ListFull) && !this.is_full(cx) {
                    this.hint = None;
                }
                cx.notify();
            }),
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.start_typed(cx),
                InputEvent::Change if this.hint.take().is_some() => cx.notify(),
                _ => {}
            }),
        ];
        Self {
            model,
            dispatch,
            input,
            placeholder,
            hint: None,
            _tick: None,
            _subscriptions: subscriptions,
        }
    }

    /// Whether the list takes no more timers.
    fn is_full(&self, cx: &App) -> bool {
        self.model.read(cx).handle.shared().timers().len() >= MAX_TIMERS
    }

    /// Starts a timer; the hint says why when the full list refuses it, else it goes away.
    fn start(&mut self, duration: Duration, label: Option<String>, cx: &mut Context<Self>) {
        let mut args = json!({ "duration": format!("{}s", duration.as_secs()) });
        if let Some(label) = label {
            args["label"] = json!(label);
        }
        let started = (self.dispatch)(command(crate::START, args), cx);
        self.hint = (!started && self.is_full(cx)).then_some(Hint::ListFull);
        cx.notify();
    }

    fn start_typed(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().to_string();
        match parse_start(&text) {
            Ok((duration, label)) => self.start(duration, label, cx),
            Err(error) => {
                self.hint = Some(Hint::Time(error));
                cx.notify();
            }
        }
    }

    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    fn render_row(&self, timer: &Timer, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let now = self.model.read(cx).handle.shared().now();
        let id = timer.id;
        let button = |name: &'static str,
                      icon: Lucide,
                      tooltip: String,
                      action: &'static str,
                      args: serde_json::Value| {
            let dispatch = self.dispatch.clone();
            let run = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                dispatch(command(action, args.clone()), cx);
            };
            let element = SharedString::from(format!("timer-{name}-{id}"));
            let selector = element.to_string();
            let button = icon_button(element, icon, tooltip)
                .debug_selector(move || selector)
                .tab_stop(true);
            if action == crate::ADD {
                button.on_each_click(run)
            } else {
                button.on_first_click(run)
            }
        };
        let target = json!({ "id": id });
        let mut buttons: Vec<gpui::AnyElement> = match timer.state {
            State::Running { .. } => vec![
                button(
                    "pause",
                    Lucide::Pause,
                    t!("timer.action.pause"),
                    crate::PAUSE,
                    target.clone(),
                )
                .into_any_element(),
                button(
                    "add",
                    Lucide::Plus,
                    t!("timer.action.add_minute"),
                    crate::ADD,
                    json!({ "id": id, "duration": "1m" }),
                )
                .into_any_element(),
                button(
                    "restart",
                    Lucide::RotateCcw,
                    t!("timer.action.restart"),
                    crate::RESTART,
                    target.clone(),
                )
                .into_any_element(),
                button(
                    "cancel",
                    Lucide::X,
                    t!("timer.action.cancel"),
                    crate::CANCEL,
                    target.clone(),
                )
                .into_any_element(),
            ],
            State::Paused { .. } => vec![
                button(
                    "resume",
                    Lucide::Play,
                    t!("timer.action.resume"),
                    crate::RESUME,
                    target.clone(),
                )
                .into_any_element(),
                button(
                    "add",
                    Lucide::Plus,
                    t!("timer.action.add_minute"),
                    crate::ADD,
                    json!({ "id": id, "duration": "1m" }),
                )
                .into_any_element(),
                button(
                    "restart",
                    Lucide::RotateCcw,
                    t!("timer.action.restart"),
                    crate::RESTART,
                    target.clone(),
                )
                .into_any_element(),
                button(
                    "cancel",
                    Lucide::X,
                    t!("timer.action.cancel"),
                    crate::CANCEL,
                    target.clone(),
                )
                .into_any_element(),
            ],
            State::Done { .. } => vec![
                div()
                    .flex_none()
                    .w(px(tokens::ICON_BUTTON))
                    .into_any_element(),
                div()
                    .flex_none()
                    .w(px(tokens::ICON_BUTTON))
                    .into_any_element(),
                button(
                    "restart",
                    Lucide::RotateCcw,
                    t!("timer.action.restart"),
                    crate::RESTART,
                    target.clone(),
                )
                .into_any_element(),
                button(
                    "dismiss",
                    Lucide::X,
                    t!("timer.action.dismiss"),
                    crate::DISMISS,
                    target.clone(),
                )
                .into_any_element(),
            ],
        };
        let (pin_command, pin_icon) = if timer.pinned {
            (crate::UNPIN, IconName::StarFill)
        } else {
            (crate::PIN, IconName::Star)
        };
        let dispatch = self.dispatch.clone();
        let pin = icon_button(
            SharedString::from(format!("timer-pin-{id}")),
            pin_icon,
            pin_tooltip(timer.pinned),
        )
        .debug_selector(move || format!("timer-pin-{id}"))
        .tab_stop(true)
        .on_first_click(move |_, _, cx| {
            dispatch(command(pin_command, json!({ "id": id })), cx);
        });
        buttons.insert(buttons.len() - 1, pin.into_any_element());
        let done = timer.is_done();
        let subtitle = done_ago(timer, now).unwrap_or_else(|| {
            if matches!(timer.state, State::Paused { .. }) {
                t!("timer.row.paused")
            } else {
                String::new()
            }
        });
        let fill = progress(timer, now);
        let label = title(timer);
        let full_label = label.clone();
        v_flex()
            .h(px(ROW_HEIGHT))
            .flex_none()
            .px_2()
            .justify_center()
            .gap_1()
            .rounded(px(tokens::RADIUS_CONTROL))
            .when(done, |this| this.bg(theme.warning.opacity(0.15)))
            .child(
                h_flex()
                    .gap(px(tokens::GAP))
                    .items_center()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .id(SharedString::from(format!("timer-label-{id}")))
                                    .text_size(px(tokens::TEXT_SMALL))
                                    .truncate()
                                    .child(label)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(toolcrab_ui::tooltip::text(&full_label))
                                            .build(window, cx)
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(tokens::TEXT_SMALL - 1.0))
                                    .text_color(theme.muted_foreground.opacity(0.8))
                                    .truncate()
                                    .child(subtitle),
                            ),
                    )
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .text_size(px(18.0))
                            .when(done, |this| this.text_color(theme.warning))
                            .child(row_time(timer, now)),
                    )
                    .children(buttons),
            )
            .child(
                div()
                    .h(px(3.0))
                    .w_full()
                    .rounded_full()
                    .bg(theme.muted)
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .bg(theme.primary)
                            .w(relative(fill)),
                    ),
            )
    }
}

impl Render for TimerSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let placeholder = t!("timer.section.input_placeholder");
        if placeholder != self.placeholder {
            self.placeholder = placeholder.clone();
            self.input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
        let model = self.model.read(cx);
        let timers = model.handle.shared().timers();
        let presets = model.settings.presets();
        self._tick = tick_while_running(timers.iter().any(Timer::is_running), cx);
        let theme = cx.theme();
        let entity = cx.entity();
        let preset_row = h_flex()
            .h(px(PRESET_HEIGHT))
            .gap_1()
            .children(presets.into_iter().map(|minutes| {
                let entity = entity.clone();
                Button::new(SharedString::from(format!("timer-preset-{minutes}")))
                    .debug_selector(move || format!("timer-preset-{minutes}"))
                    .label(toolcrab_ui::i18n::minutes(minutes))
                    .small()
                    .tab_stop(true)
                    .tooltip(toolcrab_ui::tooltip::text(tn!(
                        "timer.section.preset_tooltip",
                        minutes
                    )))
                    .on_first_click(move |_, _, cx| {
                        entity.update(cx, |this, cx| {
                            this.start(Duration::from_secs(minutes * 60), None, cx)
                        });
                    })
            }));
        let start_entity = cx.entity();
        let input = v_flex()
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&self.input).small()))
                    .child(
                        Button::new("timer-start")
                            .debug_selector(|| "timer-start".into())
                            .label(t!("timer.section.start"))
                            .primary()
                            .small()
                            .tab_stop(true)
                            .on_first_click(move |_, _, cx| {
                                start_entity.update(cx, |this, cx| this.start_typed(cx))
                            }),
                    ),
            )
            .children(self.hint.as_ref().map(Hint::text).map(|hint| {
                div()
                    .debug_selector(|| "timer-hint".into())
                    .line_height(px(HINT_HEIGHT))
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(theme.danger)
                    .child(hint)
            }));
        let list = if timers.is_empty() {
            div()
                .h(px(tokens::EMPTY_STATE_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(theme.muted_foreground)
                .child(t!("timer.section.empty"))
                .into_any_element()
        } else {
            div()
                .id("timer-rows")
                .debug_selector(|| "timer-rows".into())
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(tokens::ROW_GAP))
                .overflow_y_chained()
                .children(timers.iter().map(|timer| self.render_row(timer, cx)))
                .into_any_element()
        };
        v_flex()
            .size_full()
            .gap(px(tokens::GAP))
            .child(preset_row)
            .child(input)
            .child(list)
    }
}

/// The quick-strip item. Built while timers exist, it is a group: the time left of the nearest
/// timer (a click opens the Timer tab via `show_section`, when the panel has it), pause or
/// resume, and cancel (dismiss when done); once none is left, a muted "No timer" that opens
/// the Timer tab, as the widget. Built without timers, it is one button that starts
/// a timer of the default length, then pauses / resumes the nearest one.
pub fn quick_item(
    model: Entity<TimerModel>,
    dispatch: Dispatch,
    show_section: ShowSection,
    cx: &mut App,
) -> QuickItem {
    let timers = model.read(cx).handle.shared().timers().len();
    let view = cx.new(|cx| QuickTimer {
        _model: cx.observe(&model, |_, _, cx| cx.notify()),
        model,
        dispatch,
        show_section,
        group: timers > 0,
        panel: false,
        _tick: None,
    });
    QuickItem {
        id: QUICK_ID,
        title_key: toolcrab_ui::key!("timer.quick.title"),
        view: view.into(),
        shape: quick_item_shape(timers),
    }
}

/// The timer widget of the island's panel: the nearest timer's time (a click opens the Timer
/// tab), pause or resume and cancel (dismiss when done); without timers a muted "No timer"
/// that opens the Timer tab. It fills the widget.
pub fn widget(
    model: Entity<TimerModel>,
    dispatch: Dispatch,
    show_section: ShowSection,
    cx: &mut App,
) -> AnyView {
    cx.new(|cx| QuickTimer {
        _model: cx.observe(&model, |_, _, cx| cx.notify()),
        model,
        dispatch,
        show_section,
        group: true,
        panel: true,
        _tick: None,
    })
    .into()
}

struct QuickTimer {
    model: Entity<TimerModel>,
    dispatch: Dispatch,
    show_section: ShowSection,
    /// Laid out as a group: its width was fixed when it was built.
    group: bool,
    /// Drawn as the panel's widget: as wide as the widget.
    panel: bool,
    _tick: Option<Task<()>>,
    _model: Subscription,
}

fn action_command(action: QuickAction, default: Duration) -> Command {
    match action {
        QuickAction::Start => command(
            crate::START,
            json!({ "duration": format!("{}s", default.as_secs()) }),
        ),
        QuickAction::Pause(id) => command(crate::PAUSE, json!({ "id": id })),
        QuickAction::Resume(id) => command(crate::RESUME, json!({ "id": id })),
    }
}

impl Render for QuickTimer {
    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let shared = model.handle.shared();
        let timers = shared.timers();
        let now = shared.now();
        let default = model.settings.default_duration();
        self._tick = tick_while_running(timers.iter().any(Timer::is_running), cx);
        let (text, tooltip) = quick_text(&timers, now, default);
        let action = quick_action(&timers);
        let group = match quick_view(&timers, now, self.group) {
            QuickView::Button => None,
            QuickView::Group(group) => Some(group),
            QuickView::NoTimer => {
                let show_section = self.show_section.clone();
                let none = Button::new("widget-timer-none")
                    .debug_selector(|| "widget-timer-none".into())
                    .icon(Lucide::Timer)
                    .label(t!("timer.widget.none"))
                    .ghost()
                    .small()
                    .tab_stop(true)
                    .text_color(cx.theme().muted_foreground)
                    .tooltip(toolcrab_ui::tooltip::text(t!("timer.widget.none_tooltip")))
                    .on_first_click(move |_, window, cx| {
                        show_section(crate::ID, window, cx);
                    });
                return h_flex().size_full().child(none).into_any_element();
            }
        };
        let dispatch = self.dispatch.clone();
        let show_section = self.show_section.clone();
        let opens_tab = group.is_some();
        let (text, tooltip) = match &group {
            Some(group) => (group.text.clone(), group.tooltip.clone()),
            None => (text, tooltip),
        };
        let time = Button::new("quick-timer")
            .icon(Lucide::Timer)
            .ghost()
            .small()
            .tab_stop(true)
            .tooltip(toolcrab_ui::tooltip::text(
                toolcrab_ui::sortable::with_drag_hint(&tooltip),
            ))
            .when(!text.is_empty(), |this| this.label(text))
            .on_first_click(move |_, window, cx| {
                if opens_tab && show_section(crate::ID, window, cx) {
                    return;
                }
                dispatch(action_command(action, default), cx);
            });
        let buttons = group.map(|group| {
            let target = json!({ "id": group.id });
            let toggle = group.toggle.map(|toggle| {
                let (icon, tip) = match toggle {
                    QuickAction::Resume(_) => (Lucide::Play, t!("timer.action.resume")),
                    _ => (Lucide::Pause, t!("timer.action.pause")),
                };
                let dispatch = self.dispatch.clone();
                let toggle_id = SharedString::from(format!("quick-timer-toggle-{}", group.id));
                toolcrab_ui::quick_toggle(toggle_id, icon, false, false, tip)
                    .debug_selector(|| "quick-timer-toggle".into())
                    .on_first_click(move |_, _, cx| {
                        dispatch(action_command(toggle, default), cx);
                    })
            });
            let (name, tip) = match group.close {
                QuickClose::Cancel => (crate::CANCEL, t!("timer.action.cancel")),
                QuickClose::Dismiss => (crate::DISMISS, t!("timer.action.dismiss")),
            };
            let dispatch = self.dispatch.clone();
            let close_id = SharedString::from(format!("quick-timer-close-{}", group.id));
            let close = toolcrab_ui::quick_toggle(close_id, Lucide::X, false, false, tip)
                .debug_selector(|| "quick-timer-close".into())
                .on_first_click(move |_, _, cx| {
                    dispatch(command(name, target.clone()), cx);
                });
            (toggle, close)
        });
        let buttons = buttons.map(|(toggle, close)| {
            h_flex()
                .gap(px(tokens::QUICK_GAP))
                .children(toggle)
                .child(close)
        });
        if self.panel {
            return h_flex()
                .size_full()
                .justify_between()
                .gap(px(tokens::QUICK_GAP))
                .font_family(cx.theme().mono_font_family.clone())
                .child(div().min_w_0().child(time))
                .children(buttons)
                .into_any_element();
        }
        h_flex()
            .size_full()
            .gap(px(tokens::QUICK_GAP))
            .font_family(cx.theme().mono_font_family.clone())
            .child(div().flex_1().min_w_0().child(time))
            .children(buttons)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use gpui::{
        MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext,
    };
    use toolcrab_core::notice::{Glance, Notifier};
    use toolcrab_core::testing::TempDir;

    use crate::service::duration::DurationError;
    use crate::service::store::Store;
    use crate::service::tests::rig;
    use crate::service::timers::tests::at;

    /// A model over a rig whose island is `notifier`, a store loaded, and timers of 5 s
    /// labelled `labels` that have just ended; the app holds the identity system notifications
    /// need.
    fn ended_without_island(
        labels: &[&str],
        notifier: &Notifier,
        dir: &TempDir,
        cx: &mut TestAppContext,
    ) {
        ended_asking(labels, notifier, dir, true, |answer| answer(true, None), cx);
    }

    /// `ended_without_island` on a system that posts notifications only if `posts`, asking for
    /// the permission to post them through `ask`.
    fn ended_asking(
        labels: &[&str],
        notifier: &Notifier,
        dir: &TempDir,
        posts: bool,
        ask: AskNotifications,
        cx: &mut TestAppContext,
    ) {
        let rig = rig();
        rig.shared.set_notifier(notifier.clone());
        let handle = TimerHandle {
            shared: rig.shared.clone(),
        };
        cx.update(|cx| {
            cx.set_app_identity("dev.toolcrab.test", "Toolcrab");
            TimerModel::with_permission(handle, posts, ask, cx);
        });
        rig.shared.load(Store::new(dir.path().to_path_buf()));
        for label in labels {
            rig.shared
                .change(|timers, now| {
                    timers.start(Duration::from_secs(5), Some((*label).into()), now)
                })
                .unwrap();
        }
        rig.clock.set(at(5));
        rig.shared.change(|_, _| Ok(())).unwrap();
    }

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

    /// Double-clicks the button that `selector` names for the timer in front, in the view that
    /// `view` makes over three timers of 5 s, `done` or running: it takes one timer, though the
    /// next one's button lies there then, and a click of its own takes the next one.
    fn double_click_takes_one(
        dir: &TempDir,
        done: bool,
        selector: fn(u32) -> String,
        view: fn(Entity<TimerModel>, Dispatch, &mut Window, &mut App) -> AnyView,
        cx: &mut TestAppContext,
    ) {
        let rig = rig();
        let handle = TimerHandle {
            shared: rig.shared.clone(),
        };
        rig.shared.load(Store::new(dir.path().to_path_buf()));
        for label in ["a", "b", "c"] {
            rig.shared
                .change(|timers, now| timers.start(Duration::from_secs(5), Some(label.into()), now))
                .unwrap();
        }
        if done {
            rig.clock.set(at(5));
            rig.shared.change(|_, _| Ok(())).unwrap();
        }
        let shared = rig.shared.clone();
        let dispatch: Dispatch = Rc::new(move |command, _| {
            let expected = if done { crate::DISMISS } else { crate::CANCEL };
            assert_eq!(command.name, expected);
            let id = u32::try_from(command.args["id"].as_u64().unwrap()).unwrap();
            let taken = shared.change(|timers, _| match done {
                true => timers.dismiss(id),
                false => timers.cancel(id),
            });
            taken.is_ok()
        });
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            TimerModel::with_permission(handle, false, |answer| answer(true, None), cx)
        });
        let (_, cx) = cx.add_window_view(|window, cx| Shown(view(model, dispatch, window, cx)));
        cx.run_until_parked();
        let button = |cx: &mut VisualTestContext| {
            let front = rig.shared.timers()[0].id;
            let selector: &'static str = selector(front).leak();
            cx.debug_bounds(selector).expect(selector)
        };
        let position = button(cx).center();
        for click_count in [1, 2, 3] {
            click_at(position, click_count, cx);
            assert_eq!(rig.shared.timers().len(), 2, "{click_count}");
            assert!(button(cx).contains(&position), "the next timer's button");
        }
        click_at(position, 1, cx);
        assert_eq!(rig.shared.timers().len(), 1);
    }

    struct Shown(AnyView);

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    #[gpui::test]
    fn a_double_click_on_cancel_or_dismiss_takes_one_timer(cx: &mut TestAppContext) {
        let view = |model, dispatch, window: &mut Window, cx: &mut App| {
            AnyView::from(cx.new(|cx| TimerSection::new(model, dispatch, window, cx)))
        };
        let dir = TempDir::new("timer-double-click-cancel");
        double_click_takes_one(&dir, false, |id| format!("timer-cancel-{id}"), view, cx);
        let dir = TempDir::new("timer-double-click-dismiss");
        double_click_takes_one(&dir, true, |id| format!("timer-dismiss-{id}"), view, cx);
    }

    #[gpui::test]
    fn a_double_click_on_the_quick_close_takes_one_timer(cx: &mut TestAppContext) {
        for (done, name) in [(false, "timer-quick-cancel"), (true, "timer-quick-dismiss")] {
            double_click_takes_one(
                &TempDir::new(name),
                done,
                |_| "quick-timer-close".into(),
                |model, dispatch, _, cx| widget(model, dispatch, Rc::new(|_, _, _| false), cx),
                cx,
            );
        }
    }

    #[gpui::test]
    fn a_double_click_on_the_quick_pause_pauses_one_timer(cx: &mut TestAppContext) {
        let dir = TempDir::new("timer-quick-pause");
        let rig = rig();
        let handle = TimerHandle {
            shared: rig.shared.clone(),
        };
        rig.shared.load(Store::new(dir.path().to_path_buf()));
        for seconds in [5, 6, 7] {
            let time = Duration::from_secs(seconds);
            let start =
                |timers: &mut crate::service::timers::Timers, now| timers.start(time, None, now);
            rig.shared.change(start).unwrap();
        }
        let shared = rig.shared.clone();
        let dispatch: Dispatch = Rc::new(move |command, _| {
            assert_eq!(command.name, crate::PAUSE);
            let id = u32::try_from(command.args["id"].as_u64().unwrap()).unwrap();
            shared.change(|timers, now| timers.pause(id, now)).is_ok()
        });
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            TimerModel::with_permission(handle, false, |answer| answer(true, None), cx)
        });
        let (_, cx) = cx
            .add_window_view(|_, cx| Shown(widget(model, dispatch, Rc::new(|_, _, _| false), cx)));
        cx.run_until_parked();
        let position = cx.debug_bounds("quick-timer-toggle").unwrap().center();
        let running = || {
            let timers = rig.shared.timers();
            timers.iter().filter(|timer| timer.is_running()).count()
        };
        for click_count in [1, 2, 3] {
            click_at(position, click_count, cx);
            assert_eq!(running(), 2, "{click_count}");
        }
        click_at(position, 1, cx);
        assert_eq!(running(), 1);
    }

    /// The section over `rig`, with the names of the commands it sent, which change the timers.
    fn section_over<'a>(
        rig: &crate::service::tests::Rig,
        dir: &TempDir,
        cx: &'a mut TestAppContext,
    ) -> (
        Entity<TimerSection>,
        Rc<RefCell<Vec<String>>>,
        &'a mut VisualTestContext,
    ) {
        rig.shared.load(Store::new(dir.path().to_path_buf()));
        let handle = TimerHandle {
            shared: rig.shared.clone(),
        };
        let sent = Rc::<RefCell<Vec<String>>>::default();
        let (log, shared) = (sent.clone(), rig.shared.clone());
        let dispatch: Dispatch = Rc::new(move |command, _| {
            let id = command.args["id"].as_u64().unwrap_or_default() as u32;
            let changed = shared.change(|timers, now| match command.name.as_str() {
                crate::START => timers.start(Duration::from_secs(300), None, now).map(drop),
                crate::PAUSE => timers.pause(id, now),
                crate::RESUME => timers.resume(id, now),
                crate::RESTART => timers.restart(id, now),
                crate::PIN => timers.set_pinned(id, true, now),
                crate::UNPIN => timers.set_pinned(id, false, now),
                crate::ADD => {
                    assert_eq!(command.args["duration"], "1m");
                    timers.add(id, 60_000, now)
                }
                other => Err(format!("unexpected {other}")),
            });
            if command.name == crate::START && changed.is_err() {
                return false;
            }
            changed.unwrap();
            log.borrow_mut().push(command.name);
            true
        });
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            TimerModel::with_permission(handle, false, |answer| answer(true, None), cx)
        });
        let (section, cx) =
            cx.add_window_view(|window, cx| TimerSection::new(model, dispatch, window, cx));
        cx.run_until_parked();
        (section, sent, cx)
    }

    fn center(selector: String, cx: &mut VisualTestContext) -> Point<Pixels> {
        let selector: &'static str = selector.leak();
        cx.debug_bounds(selector).expect(selector).center()
    }

    #[gpui::test]
    fn each_fast_click_on_add_gives_its_timer_a_minute(cx: &mut TestAppContext) {
        let dir = TempDir::new("timer-add-clicks");
        let rig = rig();
        let (_, _, cx) = section_over(&rig, &dir, cx);
        let start = |timers: &mut crate::service::timers::Timers, now| {
            timers.start(Duration::from_secs(60), None, now)
        };
        let one = rig.shared.change(start).unwrap();
        let two = rig.shared.change(start).unwrap();
        cx.run_until_parked();
        let minutes = || {
            let timers = rig.shared.timers();
            [one, two].map(|id| {
                let timer = timers.iter().find(|timer| timer.id == id).unwrap();
                timer.remaining(rig.shared.now()).as_secs() / 60
            })
        };
        let [add_one, add_two] = [one, two].map(|id| center(format!("timer-add-{id}"), cx));
        for click_count in [1, 2, 3] {
            click_at(add_one, click_count, cx);
            assert_eq!(minutes(), [1 + click_count as u64, 1]);
        }
        click_at(add_two, 4, cx);
        assert_eq!(minutes(), [4, 1], "the row began on the other timer");
        click_at(add_two, 1, cx);
        assert_eq!(minutes(), [4, 2]);

        click_at(center(format!("timer-pause-{one}"), cx), 1, cx);
        click_at(add_one, 2, cx);
        assert_eq!(minutes(), [4, 2], "the row began on Pause");
        for click_count in [1, 2] {
            click_at(add_one, click_count, cx);
            assert_eq!(minutes(), [4 + click_count as u64, 2], "a paused timer");
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_button_of_a_row_acts_once(cx: &mut TestAppContext) {
        let dir = TempDir::new("timer-row-clicks");
        let rig = rig();
        let (_, sent, cx) = section_over(&rig, &dir, cx);
        let id = rig
            .shared
            .change(|timers, now| timers.start(Duration::from_secs(60), None, now))
            .unwrap();
        cx.run_until_parked();
        for (button, command) in [
            ("pause", crate::PAUSE),
            ("resume", crate::RESUME),
            ("restart", crate::RESTART),
            ("pin", crate::PIN),
            ("pin", crate::UNPIN),
        ] {
            let position = center(format!("timer-{button}-{id}"), cx);
            for click_count in [1, 2, 3] {
                click_at(position, click_count, cx);
                assert_eq!(*sent.borrow(), [command], "click {click_count}");
            }
            sent.borrow_mut().clear();
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_preset_or_on_start_starts_one_timer(cx: &mut TestAppContext) {
        let dir = TempDir::new("timer-start-clicks");
        let rig = rig();
        let (section, _, cx) = section_over(&rig, &dir, cx);
        section.update_in(cx, |section, window, cx| {
            section
                .input
                .update(cx, |input, cx| input.set_value("5m", window, cx));
        });
        for (count, button) in [(1, "timer-preset-5"), (2, "timer-start")] {
            let position = center(button.into(), cx);
            for click_count in [1, 2, 3] {
                click_at(position, click_count, cx);
                assert_eq!(rig.shared.timers().len(), count, "{button}, {click_count}");
            }
        }
    }

    /// Starts timers of five minutes until the list holds as many as it can.
    fn fill(rig: &crate::service::tests::Rig, cx: &mut VisualTestContext) {
        while rig.shared.timers().len() < MAX_TIMERS {
            rig.shared
                .change(|timers, now| timers.start(Duration::from_secs(300), None, now))
                .unwrap();
        }
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_start_with_a_full_list_says_why(cx: &mut TestAppContext) {
        let dir = TempDir::new("timer-full-list");
        let rig = rig();
        let (section, sent, cx) = section_over(&rig, &dir, cx);
        fill(&rig, cx);
        let hint = |cx: &mut VisualTestContext| {
            section.read_with(cx, |it, _| it.hint.as_ref().map(Hint::text))
        };
        assert_eq!(hint(cx), None, "a full list alone is no refusal");
        let why = Some("The limit is 20 timers. Remove one first.".to_string());
        click_at(center("timer-preset-5".into(), cx), 1, cx);
        assert_eq!(rig.shared.timers().len(), MAX_TIMERS);
        assert!(sent.borrow().is_empty(), "the start was refused");
        assert_eq!(hint(cx), why, "a refused preset says why");

        section.update_in(cx, |section, window, cx| {
            section
                .input
                .update(cx, |input, cx| input.set_value("5m", window, cx));
            section.hint = None;
        });
        click_at(center("timer-start".into(), cx), 1, cx);
        assert_eq!(hint(cx), why, "a refused typed time says why");
    }

    #[gpui::test]
    fn the_full_list_hint_goes_once_a_row_goes(cx: &mut TestAppContext) {
        let dir = TempDir::new("timer-full-hint-goes");
        let rig = rig();
        let (section, _, cx) = section_over(&rig, &dir, cx);
        fill(&rig, cx);
        let shown = |cx: &mut VisualTestContext| section.read_with(cx, |it, _| it.hint.is_some());
        click_at(center("timer-preset-5".into(), cx), 1, cx);
        assert!(shown(cx));
        let id = rig.shared.timers()[0].id;
        rig.shared
            .change(|timers, now| timers.pause(id, now))
            .unwrap();
        cx.run_until_parked();
        assert!(shown(cx), "the list is still full");
        rig.shared.change(|timers, _| timers.cancel(id)).unwrap();
        cx.run_until_parked();
        assert!(!shown(cx), "a row is free");
        click_at(center("timer-preset-5".into(), cx), 1, cx);
        assert_eq!(rig.shared.timers().len(), MAX_TIMERS);
        assert!(!shown(cx), "the start worked");
    }

    #[gpui::test]
    fn a_wrapped_hint_pushes_the_rows_down(cx: &mut TestAppContext) {
        let dir = TempDir::new("timer-wrapped-hint");
        let rig = rig();
        let (section, _, cx) = section_over(&rig, &dir, cx);
        rig.shared
            .change(|timers, now| timers.start(Duration::from_secs(300), None, now))
            .unwrap();
        let mut show = |hint: Hint, height: f32| {
            cx.simulate_resize(gpui::size(px(308.0), px(height)));
            section.update(cx, |section, cx| {
                section.hint = Some(hint);
                cx.notify();
            });
            cx.run_until_parked();
            ["timer-hint", "timer-rows"].map(|name| cx.debug_bounds(name).expect(name))
        };
        for height in [600.0, 130.0] {
            let [hint, rows] = show(Hint::Time(DurationError::NotANumber("".into())), height);
            assert_eq!(hint.size.height, px(HINT_HEIGHT), "one line");
            assert_eq!(rows.top() - hint.top(), px(HINT_HEIGHT + tokens::GAP));
            let long = Hint::Time(DurationError::UnitOrder("5m1h".repeat(5)));
            let [hint, rows] = show(long, height);
            assert!(
                hint.bottom() <= rows.top(),
                "the hint ends at {:?}, the rows start at {:?}",
                hint.bottom(),
                rows.top()
            );
            assert_eq!(hint.size.height, px(2.0 * HINT_HEIGHT), "two lines");
        }
    }

    #[gpui::test]
    fn a_double_click_on_no_timer_opens_the_tab_once(cx: &mut TestAppContext) {
        let handle = TimerHandle {
            shared: rig().shared,
        };
        let opened = Rc::new(RefCell::new(0));
        let count = opened.clone();
        let show: ShowSection = Rc::new(move |id, _, _| {
            assert_eq!(id, crate::ID);
            *count.borrow_mut() += 1;
            true
        });
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            TimerModel::with_permission(handle, false, |answer| answer(true, None), cx)
        });
        let (_, cx) =
            cx.add_window_view(|_, cx| Shown(widget(model, Rc::new(|_, _| false), show, cx)));
        cx.run_until_parked();
        let position = center("widget-timer-none".into(), cx);
        for click_count in [1, 2, 3] {
            click_at(position, click_count, cx);
            assert_eq!(*opened.borrow(), 1, "{click_count}");
        }
    }

    #[gpui::test]
    fn a_done_notice_no_island_shows_becomes_one_system_notification(cx: &mut TestAppContext) {
        let dir = TempDir::new("timer-system-notice");
        ended_without_island(&["tea", "eggs"], &Notifier::default(), &dir, cx);
        cx.run_until_parked();
        assert_eq!(
            cx.shown_system_notifications(),
            [SystemNotification {
                tag: crate::service::DONE_NOTICE.into(),
                title: "2 timers done".into(),
                body: "tea · 0:05, eggs · 0:05".into(),
                actions: Vec::new(),
            }]
        );
    }

    thread_local! {
        /// The answers `ask_later` holds back, as the system does while its prompt is up.
        static PENDING: std::cell::RefCell<Vec<toolcrab_platform::NotificationAnswer>> =
            std::cell::RefCell::default();
    }

    fn ask_later(answer: toolcrab_platform::NotificationAnswer) {
        PENDING.with(|pending| pending.borrow_mut().push(answer));
    }

    fn answer_all(allowed: bool) -> usize {
        let pending = PENDING.with(|pending| std::mem::take(&mut *pending.borrow_mut()));
        let count = pending.len();
        for answer in pending {
            answer(
                allowed,
                (!allowed).then(|| "Notifications are not allowed".into()),
            );
        }
        count
    }

    #[gpui::test]
    fn the_notice_waits_for_the_permission_prompt_and_is_posted_once_allowed(
        cx: &mut TestAppContext,
    ) {
        let dir = TempDir::new("timer-notice-prompt");
        ended_asking(&["tea"], &Notifier::default(), &dir, true, ask_later, cx);
        cx.run_until_parked();
        assert!(
            cx.shown_system_notifications().is_empty(),
            "nothing is posted while the prompt is up"
        );
        assert_eq!(answer_all(true), 1, "asked once for the one notice");
        cx.run_until_parked();
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].body.as_ref(), "tea · 0:05");
    }

    #[gpui::test]
    fn a_refused_permission_still_posts_after_the_answer(cx: &mut TestAppContext) {
        let dir = TempDir::new("timer-notice-refused");
        ended_asking(&["tea"], &Notifier::default(), &dir, true, ask_later, cx);
        cx.run_until_parked();
        assert!(
            cx.shown_system_notifications().is_empty(),
            "nothing is posted before the answer"
        );
        assert_eq!(answer_all(false), 1);
        cx.run_until_parked();
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].body.as_ref(), "tea · 0:05");
    }

    #[test]
    fn the_refusal_line_gives_the_system_error_or_says_there_was_none() {
        assert_eq!(
            refusal_line(Some("Notifications are not allowed for this application")),
            "timer: the system did not grant Toolcrab notifications (granted=false, \
             \"Notifications are not allowed for this application\"); \"Timer done\" is posted \
             anyway and shows only if System Settings allows it"
        );
        assert!(refusal_line(None).contains("(granted=false, no error given)"));
        assert!(
            !refusal_line(None).contains("no \"Timer done\""),
            "it never says the notice was dropped"
        );
    }

    #[gpui::test]
    fn a_system_that_posts_none_asks_no_permission_and_posts_nothing(cx: &mut TestAppContext) {
        let dir = TempDir::new("timer-notice-none");
        ended_asking(
            &["tea", "eggs"],
            &Notifier::default(),
            &dir,
            false,
            ask_later,
            cx,
        );
        cx.run_until_parked();
        assert_eq!(answer_all(true), 0, "no permission prompt");
        cx.run_until_parked();
        assert!(cx.shown_system_notifications().is_empty());
    }

    #[gpui::test]
    fn an_island_connected_meanwhile_gets_the_notice_instead(cx: &mut TestAppContext) {
        let dir = TempDir::new("timer-late-island");
        let notifier = Notifier::default();
        ended_without_island(&["tea"], &notifier, &dir, cx);
        let got: Arc<Mutex<Vec<Glance>>> = Arc::default();
        let sink = got.clone();
        notifier.connect(Box::new(move |glance| sink.lock().unwrap().push(glance)));
        cx.run_until_parked();
        assert!(cx.shown_system_notifications().is_empty());
        let notices = got
            .lock()
            .unwrap()
            .iter()
            .filter(|glance| matches!(glance, Glance::Notice(_)))
            .count();
        assert_eq!(notices, 1);
    }

    #[test]
    fn only_windows_gets_no_system_notification() {
        assert!(posts_system_notifications("macos"));
        assert!(posts_system_notifications("linux"));
        assert!(!posts_system_notifications("windows"));
    }

    #[test]
    fn notifications_are_needed_only_where_posted_without_an_island() {
        for os in ["macos", "linux"] {
            assert_eq!(notifications_need(os, true, false), Some(true), "{os}");
            assert_eq!(
                notifications_need(os, true, true),
                Some(false),
                "{os}: the island shows it"
            );
            for island in [true, false] {
                assert_eq!(notifications_need(os, false, island), None, "{os}: off");
            }
        }
        for (running, island) in [(true, false), (true, true), (false, false)] {
            assert_eq!(notifications_need("windows", running, island), None);
        }
    }

    #[test]
    fn a_line_is_logged_only_the_first_time() {
        let flag = AtomicBool::new(false);
        assert!(first_time(&flag));
        assert!(!first_time(&flag));
        assert!(!first_time(&flag), "nor any time after");
        assert!(
            first_time(&AtomicBool::new(false)),
            "another flag has its own first time"
        );
    }

    #[test]
    fn the_system_notification_takes_the_notice_text_and_an_empty_body_without_labels() {
        let notice = toolcrab_core::notice::Notice::new(
            crate::service::DONE_NOTICE,
            toolcrab_core::notice::Glyph::Timer,
            toolcrab_core::notice::Label::key("timer.notice.done"),
        );
        let shown = system_notice(&notice);
        assert_eq!(
            (shown.title.as_ref(), shown.body.as_ref()),
            ("Timer done", "")
        );
        let shown = system_notice(&notice.detail("Tea"));
        assert_eq!(shown.body.as_ref(), "Tea");
    }
}
