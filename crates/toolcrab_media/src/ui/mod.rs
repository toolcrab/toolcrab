//! The media buttons: the quick-strip group and the island panel's widget. Whether something
//! plays comes from the installed [`toolcrab_ui::playback`] source; without one the state is
//! unknown, as with the audio feature off.

pub mod contract;

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{App, Context, Entity, Subscription, Task, Window, div, px};
use gpui_component::ActiveTheme;
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::clicks::{OnEachClick as _, OnFirstClick as _};
use toolcrab_ui::playback::{PlaybackSource, PlayingApp};
use toolcrab_ui::{Lucide, QuickItem, QuickKind, QuickShape, host, t, tokens};

use crate::{NEXT, PLAY_PAUSE, PREVIOUS, QUICK_ID};

/// One of the three buttons: id, icon, the key of its tooltip and the command it runs (the
/// play button's tooltip comes from [`play_action`]).
pub const BUTTONS: [(&str, Lucide, &str, &str); 3] = [
    (
        "quick-media-previous",
        Lucide::SkipBack,
        toolcrab_ui::key!("media.button.previous"),
        PREVIOUS,
    ),
    (
        "quick-media-play",
        Lucide::Play,
        toolcrab_ui::key!("media.button.play_pause"),
        PLAY_PAUSE,
    ),
    (
        "quick-media-next",
        Lucide::SkipForward,
        toolcrab_ui::key!("media.button.next"),
        NEXT,
    ),
];

pub fn group_width() -> f32 {
    3.0 * tokens::QUICK_TOGGLE_WIDTH + 2.0 * tokens::QUICK_GAP
}

pub fn quick_shape() -> QuickShape {
    QuickShape {
        kind: QuickKind::Group,
        width: group_width(),
    }
}

/// Whether Toolcrab may send the media keys now.
fn keys_allowed() -> bool {
    !toolcrab_platform::media_keys_need_accessibility()
        || toolcrab_platform::accessibility_granted()
}

/// The permission of the media keys; a fake in tests.
#[derive(Clone, Copy)]
struct Permission {
    /// Whether the keys may be sent now.
    allowed: fn() -> bool,
    /// Asks the user for it.
    ask: fn(&mut App),
}

const PERMISSION: Permission = Permission {
    allowed: keys_allowed,
    ask: |cx| toolcrab_ui::permission::ask(toolcrab_ui::permission::Asked::Accessibility, cx),
};

/// The tooltip of a button: its action, or why it is dimmed.
pub fn tooltip(action: &str, allowed: bool) -> String {
    if allowed {
        toolcrab_ui::sortable::with_drag_hint(action)
    } else {
        t!("media.needs_access")
    }
}

/// How long a click's guess at the play state holds without news from the playback source.
pub const OPTIMISTIC_FOR: Duration = Duration::from_secs(5);

/// How long the middle button keeps Pause after the last app stopped sounding, so a quiet
/// passage does not flip it to Play.
pub const QUIET_FOR: Duration = Duration::from_secs(3);

/// Whether an app sounds: measured sound when it is known, else an open output stream (which
/// a browser keeps open for a while after a pause).
pub fn sounds(app: &PlayingApp) -> bool {
    app.audible.unwrap_or(app.playing)
}

/// Whether the audio counts as playing at `now`: an app sounded less than [`QUIET_FOR`] before,
/// `last_sounded` being the last moment one was seen sounding.
pub fn plays(last_sounded: Option<Instant>, now: Instant) -> bool {
    last_sounded.is_some_and(|at| now.saturating_duration_since(at) < QUIET_FOR)
}

/// Whether the audio counts as playing at `now` given `apps`; moves `last_sounded` to `now`
/// when one of them sounds.
pub fn hear(last_sounded: &mut Option<Instant>, apps: &[PlayingApp], now: Instant) -> bool {
    if apps.iter().any(sounds) {
        *last_sounded = Some(now);
    }
    plays(*last_sounded, now)
}

/// The apps the play button's tooltip names: those that sound, else those with an open stream.
pub fn tooltip_apps(apps: &[PlayingApp]) -> Vec<&str> {
    let names = |keep: fn(&PlayingApp) -> bool| -> Vec<&str> {
        apps.iter()
            .filter(|app| keep(app))
            .map(|app| app.name.as_str())
            .collect()
    };
    let sounding = names(sounds);
    if sounding.is_empty() {
        names(|app| app.playing)
    } else {
        sounding
    }
}

/// `names` without repeats, in their order.
fn each_once<'a>(names: &[&'a str]) -> Vec<&'a str> {
    let mut once: Vec<&str> = Vec::new();
    for name in names {
        if !once.contains(name) {
            once.push(name);
        }
    }
    once
}

/// A click's guess at the play state, shown until the playback source catches up.
#[derive(Clone, Copy, Debug)]
pub struct Optimistic {
    /// Whether something plays after the click.
    pub playing: bool,
    /// When the click happened.
    pub at: Instant,
    /// Whether the source said something plays at the click.
    pub seen: bool,
}

/// Whether the middle button shows Pause; `None` with the audio feature off. `audio` is
/// whether the audio counts as playing ([`plays`]). A click's guess wins until the audio state
/// differs from the one seen at the click or [`OPTIMISTIC_FOR`] passes.
pub fn shows_pause(
    audio: Option<bool>,
    optimistic: Option<Optimistic>,
    now: Instant,
) -> Option<bool> {
    let audio = audio?;
    Some(match optimistic {
        Some(guess)
            if guess.seen == audio && now.saturating_duration_since(guess.at) < OPTIMISTIC_FOR =>
        {
            guess.playing
        }
        _ => audio,
    })
}

/// What a click on the play button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayVerb {
    Play,
    Pause,
    /// The audio feature is off: the state is unknown.
    Toggle,
}

/// The play button's action for `verb`, naming `playing` (each once, in their order; the
/// names are the apps' own).
pub fn play_action(verb: PlayVerb, playing: &[&str]) -> String {
    match (verb, each_once(playing).as_slice()) {
        (PlayVerb::Play, []) => t!("media.play.play"),
        (PlayVerb::Pause, []) => t!("media.play.pause"),
        (PlayVerb::Toggle, []) => t!("media.button.play_pause"),
        (PlayVerb::Play, names) => t!("media.play.play_apps", apps = names.join(", ")),
        (PlayVerb::Pause, names) => t!("media.play.pause_apps", apps = names.join(", ")),
        (PlayVerb::Toggle, names) => t!("media.play.toggle_apps", apps = names.join(", ")),
    }
}

/// The quick-strip item: previous, play / pause and next in one group (it drags as one).
pub fn quick_item(cx: &mut App) -> QuickItem {
    QuickItem {
        id: QUICK_ID,
        title_key: toolcrab_ui::key!("media.quick.title"),
        view: buttons(false, cx).into(),
        shape: quick_shape(),
    }
}

/// The media widget of the island's panel: the three buttons after the name of the app that
/// sounds (the play button's apps); it fills the widget.
pub fn widget(cx: &mut App) -> gpui::AnyView {
    buttons(true, cx).into()
}

/// The widget's text: the apps [`tooltip_apps`] names, each once, or that nothing plays.
pub fn widget_text(apps: &[&str]) -> String {
    let names = each_once(apps);
    if names.is_empty() {
        t!("media.widget.nothing_plays")
    } else {
        names.join(", ")
    }
}

/// Decision record: `docs/adr/0087-media-buttons-drawn-state.md`.
fn buttons(named: bool, cx: &mut App) -> Entity<MediaButtons> {
    let source = toolcrab_ui::playback::source(cx);
    cx.new(|cx| {
        let view = cx.weak_entity();
        let observed = source.as_ref().and_then(|source| {
            source.observe(
                Rc::new(move |cx: &mut App| {
                    let _ = view.update(cx, |this: &mut MediaButtons, cx| {
                        if let Some(plays) = this.audio_playing(cx)
                            && this.optimistic.is_some_and(|guess| guess.seen != plays)
                        {
                            this.optimistic = None;
                        }
                        cx.notify();
                    });
                }),
                cx,
            )
        });
        let drawn_at = source
            .as_ref()
            .and_then(|source| Instant::now().checked_sub(source.shown_within()))
            .unwrap_or_else(Instant::now);
        MediaButtons {
            _source: observed,
            source,
            optimistic: None,
            _expire: None,
            last_sounded: None,
            drawn_at,
            hear_task: None,
            named,
            permission: PERMISSION,
        }
    })
}

struct MediaButtons {
    /// What plays; `None` while no feature installed a source.
    source: Option<Rc<dyn PlaybackSource>>,
    _source: Option<Subscription>,
    /// The last click's guess, cleared when the audio state changes.
    optimistic: Option<Optimistic>,
    /// Redraws when the guess runs out.
    _expire: Option<Task<()>>,
    /// The last moment an app was seen sounding.
    last_sounded: Option<Instant>,
    /// When the group was last drawn; it holds the meters' lease only while drawn.
    drawn_at: Instant,
    /// Re-reads the apps while drawn; ends when the group is not, the next draw starts it again.
    hear_task: Option<Task<()>>,
    /// Shows the name of the app that sounds before the buttons (the panel's widget).
    named: bool,
    permission: Permission,
}

impl MediaButtons {
    /// `audible` is measured, not reported: re-read on the source's timer while drawn.
    fn hear_while_shown(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.source.clone() else {
            return;
        };
        if self.hear_task.is_some() {
            return;
        }
        self.hear_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(source.refresh_every()).await;
                let shown = this.update(cx, |this: &mut MediaButtons, cx| {
                    let shown = source.on_screen(this.drawn_at.elapsed());
                    if shown {
                        source.refresh(cx);
                    } else {
                        this.hear_task = None;
                    }
                    shown
                });
                if !matches!(shown, Ok(true)) {
                    return;
                }
            }
        }));
    }

    /// The apps the source sees now; none without a source.
    fn apps(&self, cx: &App) -> Vec<PlayingApp> {
        self.source
            .as_ref()
            .map(|source| source.apps(cx))
            .unwrap_or_default()
    }

    /// Whether the audio counts as playing ([`plays`]), `None` while the source does not run.
    fn audio_playing(&mut self, cx: &App) -> Option<bool> {
        let source = self.source.as_ref()?;
        if !source.running(cx) {
            return None;
        }
        Some(hear(
            &mut self.last_sounded,
            &source.apps(cx),
            Instant::now(),
        ))
    }

    /// The play / pause key went out: show the opposite at once, the source reports late.
    fn clicked(&mut self, cx: &mut Context<Self>) {
        let audio = self.audio_playing(cx);
        let now = Instant::now();
        let (Some(seen), Some(pause)) = (audio, shows_pause(audio, self.optimistic, now)) else {
            return;
        };
        self.optimistic = Some(Optimistic {
            playing: !pause,
            at: now,
            seen,
        });
        self._expire = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OPTIMISTIC_FOR).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
        cx.notify();
    }
}

impl Render for MediaButtons {
    /// Decision record: `docs/adr/0087-media-buttons-drawn-state.md`.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Permission { allowed, ask } = self.permission;
        let allowed = allowed();
        self.drawn_at = Instant::now();
        self.hear_while_shown(cx);
        let audio = self.audio_playing(cx);
        if audio.is_some()
            && let Some(source) = &self.source
        {
            source.keep_metering(cx);
        }
        let (play_icon, verb) = match shows_pause(audio, self.optimistic, Instant::now()) {
            Some(true) => (Lucide::Pause, PlayVerb::Pause),
            Some(false) => (Lucide::Play, PlayVerb::Play),
            None => (Lucide::Play, PlayVerb::Toggle),
        };
        let all = self.apps(cx);
        let apps = tooltip_apps(&all);
        let play = play_action(verb, &apps);
        let name = self.named.then(|| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(tokens::TEXT_SMALL))
                .when(apps.is_empty(), |this| {
                    this.text_color(cx.theme().muted_foreground)
                })
                .child(widget_text(&apps))
        });
        let view = cx.entity().downgrade();
        let place = usize::from(self.named);
        div()
            .flex()
            .items_center()
            .when(self.named, |this| this.size_full())
            .gap(px(tokens::QUICK_GAP))
            .when(!allowed, |this| this.opacity(0.5))
            .children(name)
            .children(BUTTONS.map(|(id, icon, action, command)| {
                let (icon, action) = if command == PLAY_PAUSE {
                    (play_icon, play.clone())
                } else {
                    (icon, t!(action))
                };
                let view = view.clone();
                let button = toolcrab_ui::quick_toggle((id, place), icon, false, false, "")
                    .tooltip(toolcrab_ui::tooltip::text(tooltip(&action, allowed)))
                    .debug_selector(|| id.into());
                let send = move |cx: &mut App| host::dispatch(Command::new(command, json!({})), cx);
                if !allowed {
                    button.on_first_click(move |_, _, cx| ask(cx))
                } else if command == PLAY_PAUSE {
                    button.on_first_click(move |_, _, cx| {
                        if send(cx) {
                            let _ = view.update(cx, |this, cx| this.clicked(cx));
                        }
                    })
                } else {
                    button.on_each_click(move |_, _, cx| {
                        send(cx);
                    })
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        Global, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext,
    };
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::quiet_host;

    use super::*;

    /// The commands the buttons ran, and "ask" for each request for the permission.
    #[derive(Default)]
    struct Ran(Vec<String>);

    impl Global for Ran {}

    /// The quick strip's group and the panel's widget in one window, as the island shows them.
    struct Both(Entity<MediaButtons>, Entity<MediaButtons>);

    impl Render for Both {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let widget = div()
                .debug_selector(|| "widget".into())
                .w(px(300.))
                .h(px(40.))
                .child(self.1.clone());
            div().child(self.0.clone()).child(widget)
        }
    }

    fn both(allowed: fn() -> bool, cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(Host {
                dispatch: |command, cx| {
                    cx.default_global::<Ran>().0.push(command.name);
                    true
                },
                ..quiet_host()
            });
        });
        let (_, cx) = cx.add_window_view(|_, cx| {
            let [group, widget] = [false, true].map(|named| {
                let view = buttons(named, cx);
                view.update(cx, |view, _| {
                    view.permission = Permission {
                        allowed,
                        ask: |cx| cx.default_global::<Ran>().0.push("ask".into()),
                    };
                });
                view
            });
            Both(group, widget)
        });
        cx.run_until_parked();
        cx
    }

    /// What the click number `click_count` of a row of clicks at `position` ran.
    fn click_at(
        position: gpui::Point<gpui::Pixels>,
        click_count: usize,
        cx: &mut VisualTestContext,
    ) -> Vec<String> {
        let button = MouseButton::Left;
        cx.simulate_event(MouseDownEvent {
            button,
            position,
            click_count,
            ..Default::default()
        });
        cx.simulate_event(MouseUpEvent {
            button,
            position,
            click_count,
            ..Default::default()
        });
        cx.run_until_parked();
        cx.update(|_, cx| std::mem::take(&mut cx.default_global::<Ran>().0))
    }

    /// The centre of button `at` of [`BUTTONS`] in the group and in the widget.
    fn places(at: usize, cx: &mut VisualTestContext) -> [gpui::Point<gpui::Pixels>; 2] {
        let in_widget = cx.debug_bounds(BUTTONS[at].0).unwrap().center();
        let step = tokens::QUICK_TOGGLE_WIDTH + tokens::QUICK_GAP;
        let half = tokens::QUICK_TOGGLE_WIDTH / 2.0;
        let in_group = gpui::point(px(at as f32 * step + half), px(half));
        assert!(!cx.debug_bounds("widget").unwrap().contains(&in_group));
        [in_group, in_widget]
    }

    #[gpui::test]
    fn each_fast_click_on_previous_and_next_skips_a_track(cx: &mut TestAppContext) {
        let cx = both(|| true, cx);
        for (at, command) in [(0, PREVIOUS), (2, NEXT)] {
            for position in places(at, cx) {
                for click_count in [1, 2, 3] {
                    assert_eq!(click_at(position, click_count, cx), [command]);
                }
            }
        }
    }

    #[gpui::test]
    fn a_row_of_clicks_that_began_on_another_button_skips_no_track(cx: &mut TestAppContext) {
        let cx = both(|| true, cx);
        let [next_in_group, next_in_widget] = places(2, cx);
        let [play, _] = places(1, cx);
        for (began, ran) in [(play, PLAY_PAUSE), (next_in_group, NEXT)] {
            assert_eq!(click_at(began, 1, cx), [ran]);
            for click_count in [2, 3] {
                let ran = click_at(next_in_widget, click_count, cx);
                assert!(ran.is_empty(), "{click_count}: {ran:?}");
            }
        }
    }

    #[gpui::test]
    fn a_double_click_on_play_counts_once(cx: &mut TestAppContext) {
        let cx = both(|| true, cx);
        for position in places(1, cx) {
            for _row in 0..2 {
                assert_eq!(click_at(position, 1, cx), [PLAY_PAUSE]);
                assert!(click_at(position, 2, cx).is_empty());
                assert!(click_at(position, 3, cx).is_empty());
            }
        }
    }

    #[gpui::test]
    fn a_double_click_without_the_permission_asks_once_and_sends_nothing(cx: &mut TestAppContext) {
        let cx = both(|| false, cx);
        for at in 0..BUTTONS.len() {
            for position in places(at, cx) {
                assert_eq!(click_at(position, 1, cx), ["ask"]);
                assert!(click_at(position, 2, cx).is_empty());
            }
        }
    }

    const NEEDS_ACCESS: &str = "Allow Accessibility to use the media buttons";

    #[test]
    fn the_group_has_three_buttons_and_dims_without_permission() {
        let actions: Vec<String> = BUTTONS.iter().map(|(_, _, action, _)| t!(action)).collect();
        assert_eq!(actions, ["Previous", "Play / Pause", "Next"]);
        assert_eq!(
            group_width(),
            3.0 * tokens::QUICK_TOGGLE_WIDTH + 2.0 * tokens::QUICK_GAP
        );
        assert_eq!(quick_shape().kind, QuickKind::Group);
        assert_eq!(quick_shape().width, group_width());
        assert_eq!(tooltip("Next", false), NEEDS_ACCESS);
        assert!(tooltip("Next", true).starts_with("Next"));
    }

    #[test]
    fn the_widget_names_the_sounding_apps_once_or_says_nothing_plays() {
        assert_eq!(widget_text(&[]), "Nothing plays");
        assert_eq!(
            widget_text(&[""]),
            "",
            "an app without a name is not made up"
        );
        assert_eq!(widget_text(&["Music"]), "Music");
        assert_eq!(
            widget_text(&["Music", "Google Chrome", "Music"]),
            "Music, Google Chrome"
        );
        let apps = [
            app("Google Chrome", true, Some(false)),
            app("Music", true, Some(true)),
        ];
        assert_eq!(
            widget_text(&tooltip_apps(&apps)),
            "Music",
            "the one that sounds"
        );
    }

    #[test]
    fn the_play_tooltip_names_each_playing_app_once() {
        use PlayVerb::*;
        assert_eq!(play_action(Play, &[]), "Play", "nothing plays");
        assert_eq!(play_action(Pause, &[]), "Pause");
        assert_eq!(
            play_action(Pause, &["Google Chrome"]),
            "Pause — Google Chrome"
        );
        assert_eq!(play_action(Play, &["Music"]), "Play — Music");
        assert_eq!(
            play_action(Pause, &["Music", "Google Chrome", "Music"]),
            "Pause — Music, Google Chrome"
        );
        assert_eq!(play_action(Toggle, &[]), "Play / Pause");
        assert_eq!(play_action(Toggle, &["Music"]), "Play / Pause — Music");
        let long = "A".repeat(300);
        assert_eq!(
            play_action(Pause, &[long.as_str()]),
            format!("Pause — {long}"),
            "a long app name is kept whole"
        );
        assert_eq!(
            tooltip(&play_action(Pause, &["Music"]), false),
            NEEDS_ACCESS,
            "without permission the names give way"
        );
    }

    fn guess(playing: bool, seen: bool, at: Instant) -> Option<Optimistic> {
        Some(Optimistic { playing, at, seen })
    }

    #[test]
    fn without_a_click_the_icon_follows_the_audio() {
        let now = Instant::now();
        assert_eq!(shows_pause(Some(true), None, now), Some(true));
        assert_eq!(shows_pause(Some(false), None, now), Some(false));
    }

    #[test]
    fn with_the_audio_feature_off_there_is_no_state_even_after_a_click() {
        let at = Instant::now();
        assert_eq!(shows_pause(None, None, at), None);
        assert_eq!(shows_pause(None, guess(true, false, at), at), None);
    }

    #[test]
    fn a_click_flips_the_icon_at_once() {
        let at = Instant::now();
        assert_eq!(
            shows_pause(Some(false), guess(true, false, at), at),
            Some(true),
            "click while nothing plays shows Pause"
        );
        assert_eq!(
            shows_pause(Some(true), guess(false, true, at), at),
            Some(false),
            "click while playing shows Play"
        );
    }

    #[test]
    fn the_guess_holds_just_under_five_seconds_and_not_at_five() {
        let at = Instant::now();
        let click = guess(false, true, at);
        let ms = Duration::from_millis(1);
        assert_eq!(
            shows_pause(Some(true), click, at + OPTIMISTIC_FOR - ms),
            Some(false)
        );
        assert_eq!(
            shows_pause(Some(true), click, at + OPTIMISTIC_FOR),
            Some(true)
        );
        assert_eq!(
            shows_pause(Some(true), click, at + OPTIMISTIC_FOR + ms),
            Some(true)
        );
    }

    #[test]
    fn a_change_of_the_audio_state_ends_the_guess_before_the_timeout() {
        let at = Instant::now();
        let soon = at + Duration::from_millis(300);
        assert_eq!(
            shows_pause(Some(false), guess(false, true, at), soon),
            Some(false),
            "pause confirmed"
        );
        assert_eq!(
            shows_pause(Some(true), guess(true, true, at), soon),
            Some(true),
            "a guess equal to the audio changes nothing"
        );
        assert_eq!(
            shows_pause(Some(false), guess(true, true, at), soon),
            Some(false),
            "the audio says otherwise: it wins"
        );
    }

    fn app(name: &str, playing: bool, audible: Option<bool>) -> PlayingApp {
        PlayingApp {
            name: name.into(),
            playing,
            audible,
        }
    }

    #[test]
    fn measured_sound_wins_over_an_open_stream() {
        assert!(!sounds(&app("A", false, None)), "nothing known, no stream");
        assert!(
            sounds(&app("A", true, None)),
            "unmeasured: the stream counts"
        );
        assert!(
            !sounds(&app("A", true, Some(false))),
            "open stream, measured silent"
        );
        assert!(!sounds(&app("A", false, Some(false))));
        assert!(sounds(&app("A", true, Some(true))));
        assert!(
            sounds(&app("A", false, Some(true))),
            "measured sound counts even as the stream closes"
        );
    }

    #[test]
    fn one_sounding_app_is_enough_and_the_tooltip_names_only_it() {
        let apps = [
            app("Google Chrome", true, Some(false)),
            app("Music", true, Some(true)),
        ];
        assert!(apps.iter().any(sounds));
        assert_eq!(tooltip_apps(&apps), ["Music"]);
        let silent = [app("Google Chrome", true, Some(false))];
        assert!(!silent.iter().any(sounds));
        assert_eq!(
            tooltip_apps(&silent),
            ["Google Chrome"],
            "none sounds: the open streams, as before"
        );
        assert!(tooltip_apps(&[app("Music", false, Some(false))]).is_empty());
        assert!(tooltip_apps(&[]).is_empty());
    }

    #[test]
    fn pause_turns_to_play_only_after_three_quiet_seconds() {
        let at = Instant::now();
        let ms = Duration::from_millis(1);
        assert!(!plays(None, at), "never sounded");
        assert!(plays(Some(at), at));
        assert!(plays(Some(at), at + QUIET_FOR - ms));
        assert!(
            !plays(Some(at), at + QUIET_FOR),
            "at three seconds it is over"
        );
        assert!(!plays(Some(at), at + QUIET_FOR + ms));
        assert!(
            plays(Some(at + ms), at),
            "a clock before the sound keeps it"
        );
    }

    /// The icon without a click: Pause (`Some(true)`) or Play.
    fn look(last: &mut Option<Instant>, apps: &[PlayingApp], now: Instant) -> Option<bool> {
        shows_pause(Some(hear(last, apps, now)), None, now)
    }

    #[test]
    fn a_quiet_passage_keeps_pause() {
        let start = Instant::now();
        let s = |secs: f32| start + Duration::from_secs_f32(secs);
        let loud = [app("Music", true, Some(true))];
        let quiet = [app("Music", true, Some(false))];
        let mut last = None;
        assert_eq!(look(&mut last, &loud, s(0.0)), Some(true));
        assert_eq!(look(&mut last, &quiet, s(1.0)), Some(true));
        assert_eq!(look(&mut last, &quiet, s(2.0)), Some(true), "silent 2 s");
        assert_eq!(look(&mut last, &loud, s(2.5)), Some(true), "sound again");
        assert_eq!(
            look(&mut last, &quiet, s(5.4)),
            Some(true),
            "the quiet count started over"
        );
        assert_eq!(look(&mut last, &quiet, s(5.5)), Some(false));
    }

    #[test]
    fn a_keyboard_pause_shows_play_while_the_stream_stays_open() {
        let start = Instant::now();
        let s = |secs: u64| start + Duration::from_secs(secs);
        let mut last = None;
        let playing = [app("Google Chrome", true, Some(true))];
        let paused = [app("Google Chrome", true, Some(false))];
        assert_eq!(look(&mut last, &playing, s(0)), Some(true));
        assert_eq!(
            look(&mut last, &paused, s(1)),
            Some(true),
            "within the hold"
        );
        assert_eq!(
            look(&mut last, &paused, s(3)),
            Some(false),
            "3 s after the last sound"
        );
        assert_eq!(
            look(&mut last, &playing, s(4)),
            Some(true),
            "play from the keyboard shows Pause at once"
        );
    }

    #[test]
    fn unmeasured_streams_keep_the_old_rule() {
        let now = Instant::now();
        let mut last = None;
        assert_eq!(
            look(&mut last, &[app("Music", true, None)], now),
            Some(true)
        );
        let mut last = None;
        assert_eq!(
            look(&mut last, &[app("Music", false, None)], now),
            Some(false)
        );
        let mut last = None;
        assert_eq!(look(&mut last, &[], now), Some(false), "no apps");
    }

    #[test]
    fn a_click_guess_ends_when_the_new_signal_changes() {
        let at = Instant::now();
        let s = |secs: u64| at + Duration::from_secs(secs);
        let click = guess(false, true, at);
        assert_eq!(
            shows_pause(Some(plays(Some(at), s(2))), click, s(2)),
            Some(false)
        );
        assert_eq!(
            shows_pause(Some(plays(Some(at), s(3))), click, s(3)),
            Some(false)
        );
        assert_eq!(
            shows_pause(Some(plays(Some(s(4)), s(5))), click, s(5)),
            Some(true)
        );
    }

    #[test]
    fn a_clock_before_the_click_keeps_the_guess() {
        let now = Instant::now();
        let at = now + Duration::from_secs(1);
        assert_eq!(
            shows_pause(Some(true), guess(false, true, at), now),
            Some(false)
        );
    }
}
