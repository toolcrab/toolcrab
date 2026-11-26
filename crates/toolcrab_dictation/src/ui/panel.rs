//! The recording panel: a small window at the bottom centre of the primary display while a
//! dictation records or awaits its text, with the buttons that finish or discard it. It never
//! takes the keyboard from the app the user dictates into.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, AppContext, Bounds, Context, Entity, FontFeatures, Global, IntoElement, ParentElement,
    Render, Styled, Subscription, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, div, point, px, size,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Icon, Root, Sizable, h_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_platform::AppId;
use toolcrab_ui::{Lucide, host, hotkeys, t};

use super::DictationModel;
use super::contract::dictation_settings;
use crate::commands::{DISCARD, STOP};
use crate::service::{Dictation, Snapshot, State};
use crate::{ID, Shared};

/// What the panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Recording,
    /// A dictation of this session waits for or runs its decoding.
    Transcribing,
}

/// The panel's size in points; wide enough for the time beside the question before a discard.
pub const SIZE: (f64, f64) = (400.0, 40.0);
/// Space between the panel and the bottom of the visible screen (above the Dock or taskbar).
pub const MARGIN: f64 = 24.0;
/// How often the level and the time are redrawn while recording.
const TICK: Duration = Duration::from_millis(60);
/// Bars of the level meter.
pub(super) const BARS: usize = 5;
/// Peaks this far below full scale (dB) show no bar.
const FLOOR_DB: f32 = -60.0;
/// A recording longer than this is discarded only after a second click.
const ASK_AFTER: Duration = Duration::from_secs(10);
/// How often the app in front is read while a dictation is busy.
const FRONT_POLL: Duration = Duration::from_millis(250);

/// Whether Cancel asks before discarding a recording that ran for `elapsed`.
pub fn asks_before_discard(elapsed: Duration) -> bool {
    elapsed > ASK_AFTER
}

/// The phase `snapshot` shows. A dictation picked up from an earlier run is never delivered
/// and one waiting for a model to download may wait long, so neither counts.
pub fn phase(snapshot: &Snapshot) -> Phase {
    if snapshot.recording.is_some() {
        Phase::Recording
    } else if snapshot.dictations.iter().any(decoding) {
        Phase::Transcribing
    } else {
        Phase::Idle
    }
}

fn decoding(dictation: &Dictation) -> bool {
    !dictation.recovered
        && match dictation.state {
            State::Transcribing => true,
            State::Pending => dictation.waiting.is_none(),
            _ => false,
        }
}

/// The app the busy dictation of `snapshot` was started in: the recording one, else the newest
/// one decoding; `None` when unknown or nothing is busy.
pub fn origin(snapshot: &Snapshot) -> Option<AppId> {
    let busy = match &snapshot.recording {
        Some(id) => snapshot.dictations.iter().find(|d| &d.id == id),
        None => snapshot.dictations.iter().find(|d| decoding(d)),
    };
    busy.and_then(|d| d.app.clone())
}

/// Whether the panel is up in `phase` for a dictation started in `origin`, with `front` the app
/// in front and Toolcrab itself active or not: only over the app the text goes to. An unknown
/// origin shows it always; an unknown front app hides nothing.
pub fn panel_visible(
    phase: Phase,
    origin: Option<&AppId>,
    front: Option<&AppId>,
    toolcrab_active: bool,
) -> bool {
    if phase == Phase::Idle {
        return false;
    }
    let Some(origin) = origin else {
        return true;
    };
    !toolcrab_active && front.is_none_or(|front| front == origin)
}

/// Whether the panel is shown in `phase` where overlay windows are `usable` and the session
/// knows `has_display`.
pub fn shown(phase: Phase, usable: bool, has_display: bool) -> bool {
    usable && has_display && phase != Phase::Idle
}

/// `elapsed` as `m:ss`, or `h:mm:ss` from an hour on; rounded down.
pub fn elapsed_text(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Which of `n` bars a `level` (linear peak, `0.0..=1.0`) lights, on a dB scale from
/// `FLOOR_DB` to full scale; past full scale lights all, a missing or broken level none.
pub fn bars(level: f32, n: usize) -> Vec<bool> {
    let shown = if level.is_finite() && level > 0.0 {
        ((20.0 * level.log10() - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (0..n).map(|i| shown > i as f32 / n as f32).collect()
}

/// The panel while a dictation is busy; its window only while it is up.
#[derive(Default)]
struct Panel {
    window: Option<WindowHandle<Root>>,
    /// Outlives a hidden window, so the question before a discard survives a switch of apps.
    view: Option<Entity<PanelView>>,
    origin: Option<AppId>,
    /// The app in front, last read.
    front: Option<AppId>,
    /// Reads the app in front.
    watch: Option<Task<()>>,
    /// A failure to open or place it was logged; later ones are not.
    logged: bool,
}

impl Global for Panel {}

/// Opens and closes the panel with `model`'s phase for the rest of the app's life. Call once.
pub fn install(model: Entity<DictationModel>, shared: Arc<Shared>, cx: &mut App) {
    cx.set_global(Panel::default());
    sync(&model, &shared, cx);
    cx.observe(&model, move |model, cx| sync(&model, &shared, cx))
        .detach();
}

fn sync(model: &Entity<DictationModel>, shared: &Arc<Shared>, cx: &mut App) {
    let phase = model.read(cx).phase;
    let usable = toolcrab_platform::capabilities().overlay_windows.usable();
    if !shown(phase, usable, true) {
        let panel = std::mem::take(cx.global_mut::<Panel>());
        cx.global_mut::<Panel>().logged = panel.logged;
        if let Some(window) = panel.window {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
        return;
    }
    if cx.global::<Panel>().view.is_none() {
        let origin = shared.read_snapshot(origin).flatten();
        let view = cx.new(|cx| PanelView::new(model.clone(), shared.clone(), cx));
        let followed = model.clone();
        let watch = cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(FRONT_POLL).await;
                // Off the main thread: on X11 this asks the X server.
                let front = cx
                    .background_executor()
                    .spawn(async { toolcrab_platform::frontmost_app() })
                    .await;
                cx.update(|cx| {
                    cx.global_mut::<Panel>().front = front;
                    place(followed.read(cx).phase, cx);
                });
            }
        });
        let panel = cx.global_mut::<Panel>();
        panel.front = origin.clone();
        (panel.view, panel.origin, panel.watch) = (Some(view), origin, Some(watch));
    }
    place(phase, cx);
}

/// Opens or hides the panel's window as `panel_visible` says now.
fn place(phase: Phase, cx: &mut App) {
    let panel = cx.global::<Panel>();
    let visible = panel_visible(
        phase,
        panel.origin.as_ref(),
        panel.front.as_ref(),
        toolcrab_platform::this_app_is_active(),
    );
    match (visible, panel.window.is_some(), panel.view.clone()) {
        (false, true, _) => {
            if let Some(window) = cx.global_mut::<Panel>().window.take() {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        }
        (true, false, Some(view)) => {
            let Some(display) = toolcrab_platform::displays().into_iter().next() else {
                return;
            };
            match open_window(display.visible, view, cx) {
                Ok(window) => cx.global_mut::<Panel>().window = Some(window),
                Err(error) => {
                    let panel = cx.global_mut::<Panel>();
                    if !panel.logged {
                        panel.logged = true;
                        eprintln!("toolcrab: cannot show the dictation panel: {error:#}");
                    }
                }
            }
        }
        _ => {}
    }
}

/// Opens the panel showing `view` at the bottom centre of `visible`; a window that cannot be
/// placed is closed again.
fn open_window(
    visible: toolcrab_platform::ScreenRect,
    view: Entity<PanelView>,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<Root>> {
    let frame = toolcrab_platform::bottom_centre(visible, SIZE, MARGIN);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(frame.x as f32), px(frame.y as f32)),
            size(px(frame.width as f32), px(frame.height as f32)),
        ))),
        titlebar: None,
        kind: WindowKind::PopUp,
        focus: false,
        show: true,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let window = cx.open_window(options, |window, cx| {
        // The root paints the theme background over the whole window; the corners stay clear.
        cx.new(|cx| Root::new(view, window, cx).bg(gpui::transparent_black()))
    })?;
    let placed = window
        .update(cx, |_, window, _| {
            toolcrab_platform::set_panel_frame(window, frame)
        })
        .and_then(|placed| placed);
    if let Err(error) = placed {
        let _ = window.update(cx, |_, window, _| window.remove_window());
        return Err(error);
    }
    Ok(window)
}

/// The feature's hotkey as the settings page shows it; `None` without one.
pub(super) fn hotkey(cx: &App) -> Option<String> {
    if toolcrab_ui::i18n::words().desktop_assigns_hotkeys {
        return hotkeys::assigned(hotkeys::status(cx), ID).key;
    }
    hotkeys::shown_text(&dictation_settings(cx).hotkey)
}

fn dispatch(name: &'static str, cx: &mut App) {
    host::dispatch(Command::new(name, json!({})), cx);
}

struct PanelView {
    model: Entity<DictationModel>,
    shared: Arc<Shared>,
    /// Redraws the level and the time; only while recording.
    tick: Option<Task<()>>,
    /// The phase last followed, to drop `confirming` when it changes.
    phase: Phase,
    /// Cancel was clicked on a long recording: the panel asks before discarding it.
    confirming: bool,
    _model: Subscription,
}

impl PanelView {
    fn new(model: Entity<DictationModel>, shared: Arc<Shared>, cx: &mut Context<Self>) -> Self {
        let observed = cx.observe(&model, |view, _, cx| {
            view.follow(cx);
            cx.notify();
        });
        let phase = model.read(cx).phase;
        let mut view = Self {
            model,
            shared,
            tick: None,
            phase,
            confirming: false,
            _model: observed,
        };
        view.follow(cx);
        view
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let phase = self.model.read(cx).phase;
        if phase != self.phase {
            self.phase = phase;
            self.confirming = false;
        }
        if phase != Phase::Recording {
            self.tick = None;
        } else if self.tick.is_none() {
            self.tick = Some(cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if view.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            }));
        }
    }

    fn recording(&self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = cx.theme();
        let (lit, unlit) = (theme.foreground, theme.border);
        let meter = h_flex().h(px(14.0)).gap(px(2.0)).items_end().children(
            bars(self.shared.level().unwrap_or(0.0), BARS)
                .into_iter()
                .enumerate()
                .map(|(i, on)| {
                    div()
                        .w(px(3.0))
                        .h(px(6.0 + 2.0 * i as f32))
                        .rounded(px(1.0))
                        .bg(if on { lit } else { unlit })
                }),
        );
        let time = div()
            .w(px(52.0))
            .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
            .child(elapsed_text(self.shared.elapsed().unwrap_or_default()));
        let row = h_flex().flex_1().gap_2().items_center().child(
            Icon::from(Lucide::MicAudioLines)
                .small()
                .text_color(cx.theme().danger),
        );
        if self.confirming {
            return row
                .child(time)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(t!("dictation.panel.delete_question")),
                )
                .child(
                    Button::new("dictation-panel-delete")
                        .danger()
                        .small()
                        .label(t!("dictation.panel.delete"))
                        .on_click(|_, _, cx| dispatch(DISCARD, cx)),
                )
                .child(
                    Button::new("dictation-panel-keep")
                        .ghost()
                        .small()
                        .label(t!("dictation.panel.keep"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.confirming = false;
                            cx.notify();
                        })),
                );
        }
        let done_tooltip = match hotkey(cx) {
            Some(keys) => format!("{} ({keys})", t!("dictation.panel.done_tooltip")),
            None => t!("dictation.panel.done_tooltip"),
        };
        row.child(meter)
            .child(time)
            .child(div().flex_1())
            .child(
                Button::new("dictation-panel-done")
                    .primary()
                    .small()
                    .label(t!("dictation.panel.done"))
                    .tooltip(toolcrab_ui::tooltip::text(done_tooltip))
                    .on_click(|_, _, cx| dispatch(STOP, cx)),
            )
            .child(
                Button::new("dictation-panel-cancel")
                    .ghost()
                    .small()
                    .label(t!("dictation.panel.cancel"))
                    .tooltip(toolcrab_ui::tooltip::text(t!(
                        "dictation.panel.cancel_tooltip"
                    )))
                    .on_click(cx.listener(|view, _, _, cx| {
                        if asks_before_discard(view.shared.elapsed().unwrap_or_default()) {
                            view.confirming = true;
                            cx.notify();
                        } else {
                            dispatch(DISCARD, cx);
                        }
                    })),
            )
    }

    fn transcribing(&self, cx: &mut Context<Self>) -> gpui::Div {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .flex_1()
            .gap_2()
            .items_center()
            .child(Spinner::new().small().color(muted))
            .child(
                div()
                    .text_color(muted)
                    .child(t!("dictation.panel.transcribing")),
            )
    }
}

impl Render for PanelView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.model.read(cx).phase {
            Phase::Recording => self.recording(cx),
            Phase::Transcribing | Phase::Idle => self.transcribing(cx),
        };
        let theme = cx.theme();
        h_flex()
            .size_full()
            .px_3()
            .items_center()
            .rounded(px(12.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_sm()
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{Waiting, dictation};

    fn with(state: State, waiting: Option<Waiting>, recovered: bool) -> Snapshot {
        let mut one = dictation::start(&[], "a".into(), 0, None).unwrap();
        (one.state, one.waiting, one.recovered) = (state, waiting, recovered);
        Snapshot {
            recording: (state == State::Recording).then(|| "a".into()),
            dictations: vec![one],
            ..Snapshot::default()
        }
    }

    #[test]
    fn the_phase_follows_the_recording_and_the_decoding_of_this_session() {
        assert_eq!(phase(&Snapshot::default()), Phase::Idle, "nothing");
        assert_eq!(
            phase(&with(State::Recording, None, false)),
            Phase::Recording
        );
        assert_eq!(
            phase(&with(State::Pending, None, false)),
            Phase::Transcribing
        );
        assert_eq!(
            phase(&with(State::Transcribing, None, false)),
            Phase::Transcribing
        );
        assert_eq!(phase(&with(State::Done, None, false)), Phase::Idle);
        assert_eq!(phase(&with(State::Failed, None, false)), Phase::Idle);
        assert_eq!(
            phase(&with(State::Pending, Some(Waiting::NoModel), false)),
            Phase::Idle,
            "waits for a model"
        );
        assert_eq!(
            phase(&with(State::Pending, Some(Waiting::Downloading), false)),
            Phase::Idle
        );
        assert_eq!(
            phase(&with(State::Transcribing, None, true)),
            Phase::Idle,
            "from an earlier run"
        );
    }

    #[test]
    fn a_recording_wins_over_an_earlier_dictation_still_decoding() {
        let mut snapshot = with(State::Transcribing, None, false);
        let mut next = dictation::start(&[], "b".into(), 1, None).unwrap();
        next.state = State::Recording;
        snapshot.dictations.insert(0, next);
        snapshot.recording = Some("b".into());
        assert_eq!(phase(&snapshot), Phase::Recording);
    }

    #[test]
    fn the_panel_shows_only_while_busy_where_an_overlay_can_be_placed() {
        assert!(shown(Phase::Recording, true, true));
        assert!(shown(Phase::Transcribing, true, true));
        assert!(!shown(Phase::Idle, true, true));
        for phase in [Phase::Recording, Phase::Transcribing] {
            assert!(!shown(phase, false, true), "no overlay windows");
            assert!(!shown(phase, true, false), "no display known");
            assert!(!shown(phase, false, false));
        }
    }

    #[test]
    fn the_panel_is_up_only_over_the_app_the_dictation_started_in() {
        let (a, b) = (AppId::bundle("a"), AppId::bundle("b"));
        for phase in [Phase::Recording, Phase::Transcribing] {
            assert!(panel_visible(phase, Some(&a), Some(&a), false), "{phase:?}");
            assert!(
                !panel_visible(phase, Some(&a), Some(&b), false),
                "another app"
            );
            assert!(
                !panel_visible(phase, Some(&a), Some(&a), true),
                "Toolcrab's own window in front"
            );
            assert!(!panel_visible(phase, Some(&a), Some(&b), true));
            assert!(
                panel_visible(phase, Some(&a), None, false),
                "an unknown front app hides nothing"
            );
            for front in [None, Some(&a)] {
                for active in [false, true] {
                    assert!(
                        panel_visible(phase, None, front, active),
                        "an unknown origin: always up"
                    );
                }
            }
        }
        for origin in [None, Some(&a)] {
            for front in [None, Some(&a), Some(&b)] {
                for active in [false, true] {
                    assert!(!panel_visible(Phase::Idle, origin, front, active));
                }
            }
        }
    }

    #[test]
    fn the_origin_is_the_recording_dictations_app_else_the_newest_decoding_one() {
        let (a, b) = (AppId::bundle("a"), AppId::bundle("b"));
        assert_eq!(origin(&Snapshot::default()), None);
        let mut snapshot = with(State::Transcribing, None, false);
        snapshot.dictations[0].app = Some(a.clone());
        assert_eq!(origin(&snapshot), Some(a.clone()), "decoding");
        let mut next = dictation::start(&[], "b".into(), 1, Some(b.clone())).unwrap();
        next.state = State::Recording;
        snapshot.dictations.insert(0, next);
        snapshot.recording = Some("b".into());
        assert_eq!(origin(&snapshot), Some(b), "the recording wins");
        let mut done = with(State::Done, None, false);
        done.dictations[0].app = Some(a);
        assert_eq!(origin(&done), None, "nothing busy");
        let mut unknown = with(State::Recording, None, false);
        unknown.dictations[0].app = None;
        assert_eq!(origin(&unknown), None);
    }

    #[test]
    fn the_elapsed_time_rounds_down_and_grows_an_hour_field() {
        let text = |ms: u64| elapsed_text(Duration::from_millis(ms));
        assert_eq!(text(0), "0:00");
        assert_eq!(text(999), "0:00", "rounded down");
        assert_eq!(text(1_000), "0:01");
        assert_eq!(text(59_999), "0:59");
        assert_eq!(text(60_000), "1:00");
        assert_eq!(text(605_000), "10:05");
        assert_eq!(text(3_599_999), "59:59");
        assert_eq!(text(3_600_000), "1:00:00");
        assert_eq!(text(3_661_000), "1:01:01");
        assert_eq!(text(36_000_000 + 59_000), "10:00:59");
    }

    #[test]
    fn the_meter_lights_bars_on_a_decibel_scale() {
        let lit = |level: f32| bars(level, 5).iter().filter(|on| **on).count();
        assert_eq!(bars(0.0, 5), [false; 5], "silence");
        assert_eq!(lit(1e-4), 0, "below the floor");
        assert_eq!(lit(0.001), 0, "at the floor");
        assert_eq!(lit(0.0012), 1, "just above the floor");
        assert_eq!(lit(0.1), 4, "-20 dB");
        assert_eq!(lit(0.5), 5, "-6 dB");
        assert_eq!(bars(1.0, 5), [true; 5], "full scale");
        assert_eq!(bars(3.0, 5), [true; 5], "past full scale");
        assert_eq!(lit(f32::NAN), 0);
        assert_eq!(lit(f32::INFINITY), 0);
        assert_eq!(lit(-0.5), 0);
        assert!(bars(0.5, 0).is_empty(), "no bars");
    }

    #[test]
    fn the_lit_bars_are_always_the_lowest_ones() {
        for step in 0..=100 {
            let shown = bars(step as f32 / 100.0, BARS);
            let lit = shown.iter().take_while(|on| **on).count();
            assert!(shown[lit..].iter().all(|on| !on), "{step}: {shown:?}");
        }
    }

    #[test]
    fn cancel_asks_only_after_ten_seconds() {
        assert!(!asks_before_discard(Duration::ZERO));
        assert!(!asks_before_discard(Duration::from_millis(9_999)));
        assert!(!asks_before_discard(Duration::from_secs(10)), "exactly ten");
        assert!(asks_before_discard(Duration::from_millis(10_001)));
        assert!(asks_before_discard(Duration::from_secs(3_600)));
    }

    #[test]
    fn the_panel_fits_a_small_screen_above_its_bottom() {
        let visible = toolcrab_platform::ScreenRect {
            x: 0.0,
            y: 25.0,
            width: 1280.0,
            height: 775.0,
        };
        let frame = toolcrab_platform::bottom_centre(visible, SIZE, MARGIN);
        assert_eq!((frame.width, frame.height), SIZE);
        assert_eq!(frame.x, 440.0);
        assert_eq!(frame.y + frame.height, 800.0 - MARGIN);
        assert!((36.0..=40.0).contains(&SIZE.1));
    }
}
