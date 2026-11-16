//! The quick strip above the tabs, in the popover and the island: the items the user chose
//! (`[popover] quick`, `[island] quick`), built from the running features, plus two that show
//! by themselves: the timer while a timer exists, the media controls while something plays.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::App;
use toolcrab_core::choice::{chosen, toggled};

use toolcrab_ui::{QuickItem, ShowSection, tokens};

use crate::{AudioUi, AwakeUi, Features, settings};

/// Every quick item with its title, in the order Settings lists them.
pub const ITEMS: [(&str, &str); 9] = [
    (toolcrab_audio::ui::OUTPUT_MUTE_ID, "Mute all sound"),
    (toolcrab_audio::ui::MIC_MUTE_ID, "Mute the microphone"),
    (toolcrab_awake::ui::QUICK_ID, "Keep the Mac awake"),
    (toolcrab_color::ui::QUICK_ID, "Pick a colour"),
    (toolcrab_monitor::ui::GPU_QUICK_ID, "GPU load"),
    (toolcrab_monitor::ui::MEMORY_QUICK_ID, "Memory use"),
    (toolcrab_timer::ui::QUICK_ID, "Timer"),
    (crate::media::QUICK_ID, "Media controls"),
    (toolcrab_audio::ui::OUTPUT_ID, "Output device"),
];

/// Shown when the config does not say: the first three, in this order (the colour picker and
/// the monitor indicators are added by choice).
pub const DEFAULT: [&str; 3] = [ITEMS[0].0, ITEMS[1].0, ITEMS[2].0];

/// Where a strip is shown; the config section that holds its `quick` list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Popover,
    Island,
}

impl Place {
    fn section(self) -> &'static str {
        match self {
            Place::Popover => "popover",
            Place::Island => "island",
        }
    }
}

/// The feature an item belongs to.
fn feature_of(id: &str) -> &str {
    id.split('.').next().unwrap_or(id)
}

/// The ids whose feature runs now.
fn available(cx: &App) -> Vec<&'static str> {
    let features = &cx.global::<Features>().0;
    ITEMS
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| features.is_running(feature_of(id)))
        .collect()
}

/// `[<place>] quick`, `None` when absent (a list that is not a list counts as absent).
fn configured(place: Place, cx: &App) -> Option<Vec<String>> {
    let section = settings::get(cx).other.get(place.section())?;
    let list = section.get("quick")?.as_array()?;
    Some(
        list.iter()
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect(),
    )
}

/// The media controls show by themselves this long after the last moment something played
/// (a paused browser closes its stream, and must still be resumable).
pub const MEDIA_HOLD: Duration = Duration::from_secs(10 * 60);

/// What makes an item show without being chosen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Activity {
    /// At least one timer exists (running, paused or done).
    pub timers: bool,
    /// The audio feature runs.
    pub audio: bool,
    /// An app plays now.
    pub playing: bool,
    /// The last moment an app was seen playing.
    pub played_at: Option<Instant>,
}

/// The ids shown: the chosen ones that are `available`, in their order, then the automatic
/// ones not chosen (the timer, then the media controls) while `activity` asks for them.
pub fn decide(
    configured: Option<&[String]>,
    available: &[&'static str],
    activity: Activity,
    now: Instant,
) -> Vec<&'static str> {
    let mut ids = chosen(configured, &DEFAULT, available);
    let media = activity.audio
        && (activity.playing
            || activity
                .played_at
                .is_some_and(|at| now.saturating_duration_since(at) <= MEDIA_HOLD));
    for (id, on) in [
        (toolcrab_timer::ui::QUICK_ID, activity.timers),
        (crate::media::QUICK_ID, media),
    ] {
        if on && available.contains(&id) && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

fn activity(cx: &App) -> Activity {
    let timers = !cx
        .global::<crate::timer::TimerUi>()
        .0
        .read(cx)
        .handle()
        .shared()
        .timers()
        .is_empty();
    let audio = cx.global::<AudioUi>().0.read(cx);
    Activity {
        timers,
        audio: cx.global::<Features>().0.is_running("audio"),
        playing: audio.apps().iter().any(|app| app.playing),
        played_at: audio.played_at(),
    }
}

/// The ids shown at `place`, in order.
pub fn shown(place: Place, cx: &App) -> Vec<&'static str> {
    decide(
        configured(place, cx).as_deref(),
        &available(cx),
        activity(cx),
        Instant::now(),
    )
}

/// Whether `id` is chosen for `place` (its feature may be off).
pub fn is_chosen(place: Place, id: &str, cx: &App) -> bool {
    chosen(configured(place, cx).as_deref(), &DEFAULT, &[id]).contains(&id)
}

/// Shows or hides `id` at `place`: writes `[<place>] quick` and applies it (the island at
/// once; the popover at its next opening, as opening Settings closes it).
pub fn set_chosen(place: Place, id: &str, on: bool, cx: &mut App) {
    let list = toggled(configured(place, cx).as_deref(), &DEFAULT, id, on);
    settings::update(cx, |settings| {
        settings.set_key(place.section(), "quick", list)
    });
    if place == Place::Island {
        crate::island::reload(cx);
    }
}

/// Saves the order after a drag of the shown items `shown` at `place` (nothing is written
/// when nothing changed). Chosen but hidden ids (their feature is off) keep their places.
pub fn set_order(place: Place, shown: &[gpui::SharedString], cx: &mut App) {
    let current: Vec<String> =
        configured(place, cx).unwrap_or_else(|| DEFAULT.iter().map(|id| id.to_string()).collect());
    let list = saved_order(&current, shown);
    if list != current {
        settings::update(cx, |settings| {
            settings.set_key(place.section(), "quick", list)
        });
    }
}

/// `current` with the chosen ids of `shown` in their new order. Automatic items that are not
/// chosen are left out, so dragging one never chooses it.
fn saved_order(current: &[String], shown: &[gpui::SharedString]) -> Vec<String> {
    let shown: Vec<String> = shown
        .iter()
        .map(|id| id.to_string())
        .filter(|id| current.contains(id))
        .collect();
    toolcrab_ui::sortable::merge_subset(current, &shown)
}

/// The width item `id` takes, with or without `timers` (the timer item is a group then).
fn width(id: &str, timers: bool) -> f32 {
    match id {
        toolcrab_timer::ui::QUICK_ID => toolcrab_timer::ui::logic::quick_item_width(timers.into()),
        crate::media::QUICK_ID => crate::media::group_width(),
        toolcrab_monitor::ui::GPU_QUICK_ID | toolcrab_monitor::ui::MEMORY_QUICK_ID => {
            toolcrab_monitor::ui::logic::indicator_width()
        }
        _ => tokens::QUICK_TOGGLE_WIDTH,
    }
}

/// The widths `build` gives the items `ids` now, for the height functions.
pub fn widths(ids: &[&str], cx: &App) -> Vec<f32> {
    let timers = activity(cx).timers;
    ids.iter().map(|id| width(id, timers)).collect()
}

/// The views of `ids`, in that order. `show_section` opens a tab of the panel they sit in.
pub fn build(ids: &[&str], show_section: ShowSection, cx: &mut App) -> Vec<QuickItem> {
    let mut items: Vec<QuickItem> = Vec::new();
    if ids.iter().any(|id| feature_of(id) == "audio") {
        let model = cx.global::<AudioUi>().0.clone();
        items.extend(toolcrab_audio::ui::quick_items(model.clone(), cx));
        items.push(toolcrab_audio::ui::output_quick_item(model, cx));
    }
    if ids.contains(&toolcrab_awake::ui::QUICK_ID) {
        let handle = cx.global::<AwakeUi>().0.clone();
        items.push(toolcrab_awake::ui::quick_item(
            handle,
            Rc::new(crate::dispatch),
            cx,
        ));
    }
    if ids.iter().any(|id| feature_of(id) == "monitor") {
        let model = cx.global::<crate::monitor::MonitorUi>().0.clone();
        items.extend(toolcrab_monitor::ui::quick_items(model, cx));
    }
    if ids.contains(&crate::media::QUICK_ID) {
        items.push(crate::media::quick_item(cx));
    }
    if ids.contains(&toolcrab_timer::ui::QUICK_ID) {
        let model = cx.global::<crate::timer::TimerUi>().0.clone();
        items.push(toolcrab_timer::ui::quick_item(
            model,
            Rc::new(crate::dispatch),
            show_section,
            cx,
        ));
    }
    if ids.contains(&toolcrab_color::ui::QUICK_ID) {
        items.push(toolcrab_color::ui::quick_item(
            Rc::new(crate::dispatch),
            Rc::new(crate::color::close_panels),
            cx,
        ));
    }
    let mut ordered = Vec::new();
    for id in ids {
        if let Some(index) = items.iter().position(|item| item.id == *id) {
            ordered.push(items.swap_remove(index));
        }
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_item_belongs_to_a_feature_and_the_default_is_all_in_order() {
        assert_eq!(feature_of("audio.output_mute"), "audio");
        assert_eq!(feature_of("awake.keep"), "awake");
        assert_eq!(
            DEFAULT,
            ["audio.output_mute", "audio.mic_mute", "awake.keep"]
        );
        for id in DEFAULT {
            assert_eq!(width(id, true), tokens::QUICK_TOGGLE_WIDTH, "{id}");
        }
        assert_eq!(feature_of("color.pick"), "color");
        assert!(!DEFAULT.contains(&"color.pick"), "chosen by the user only");
        for id in ["monitor.gpu", "monitor.memory"] {
            assert!(
                !DEFAULT.contains(&id) && ITEMS.iter().any(|(item, _)| *item == id),
                "{id}"
            );
            assert_eq!(feature_of(id), "monitor");
        }
        assert!(ITEMS.iter().any(|(id, _)| *id == "color.pick"));
    }

    const TIMER: &str = toolcrab_timer::ui::QUICK_ID;
    const MEDIA: &str = crate::media::QUICK_ID;
    const MUTE: &str = toolcrab_audio::ui::OUTPUT_MUTE_ID;

    fn all() -> Vec<&'static str> {
        ITEMS.iter().map(|(id, _)| *id).collect()
    }

    fn list(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn playing_at(at: Option<Instant>) -> Activity {
        Activity {
            audio: true,
            played_at: at,
            ..Activity::default()
        }
    }

    #[test]
    fn without_activity_only_the_chosen_items_show() {
        let now = Instant::now();
        assert_eq!(decide(None, &all(), Activity::default(), now), DEFAULT);
        assert_eq!(
            decide(Some(&[]), &all(), Activity::default(), now),
            Vec::<&str>::new(),
            "an empty list means none"
        );
        assert_eq!(
            decide(Some(&list(&[TIMER])), &all(), Activity::default(), now),
            [TIMER],
            "ticked and no timer: shown as today"
        );
    }

    #[test]
    fn a_timer_adds_the_timer_item_at_the_end_once() {
        let now = Instant::now();
        let timers = Activity {
            timers: true,
            ..Activity::default()
        };
        let mut expected = DEFAULT.to_vec();
        expected.push(TIMER);
        assert_eq!(decide(None, &all(), timers, now), expected);
        assert_eq!(
            decide(Some(&list(&[TIMER, MUTE])), &all(), timers, now),
            [TIMER, MUTE],
            "ticked and automatic: once, at its saved place"
        );
        let without_timer: Vec<&str> = all().into_iter().filter(|id| *id != TIMER).collect();
        assert_eq!(
            decide(Some(&list(&[MUTE])), &without_timer, timers, now),
            [MUTE],
            "the timer feature is off"
        );
    }

    #[test]
    fn media_shows_while_playing_and_for_ten_minutes_after() {
        let start = Instant::now();
        let playing = Activity {
            audio: true,
            playing: true,
            ..Activity::default()
        };
        assert_eq!(decide(Some(&[]), &all(), playing, start), [MEDIA]);
        let long_ago = start;
        let now = start + Duration::from_secs(3600);
        assert_eq!(
            decide(
                Some(&[]),
                &all(),
                Activity {
                    played_at: Some(long_ago),
                    ..playing
                },
                now
            ),
            [MEDIA],
            "plays now: an old instant does not matter"
        );
        for (after, shown) in [
            (Duration::ZERO, true),
            (Duration::from_secs(5 * 60), true),
            (MEDIA_HOLD, true),
            (MEDIA_HOLD + Duration::from_millis(1), false),
        ] {
            let ids = decide(Some(&[]), &all(), playing_at(Some(start)), start + after);
            assert_eq!(ids.contains(&MEDIA), shown, "{after:?} after it played");
        }
        assert!(
            decide(Some(&[]), &all(), playing_at(None), start).is_empty(),
            "never played"
        );
        assert!(
            decide(
                Some(&[]),
                &all(),
                playing_at(Some(start + Duration::from_secs(1))),
                start
            )
            .contains(&MEDIA),
            "an instant after now (clock skew) counts as just now"
        );
    }

    #[test]
    fn without_the_audio_or_media_feature_media_never_shows_by_itself() {
        let now = Instant::now();
        let off = Activity {
            audio: false,
            playing: true,
            played_at: Some(now),
            ..Activity::default()
        };
        assert!(decide(Some(&[]), &all(), off, now).is_empty());
        assert_eq!(
            decide(Some(&list(&[MEDIA])), &all(), off, now),
            [MEDIA],
            "chosen media stays without audio"
        );
        let without_media: Vec<&str> = all().into_iter().filter(|id| *id != MEDIA).collect();
        let on = Activity { audio: true, ..off };
        assert!(decide(Some(&[]), &without_media, on, now).is_empty());
    }

    #[test]
    fn both_automatic_items_come_after_the_chosen_ones_timer_first() {
        let now = Instant::now();
        let both = Activity {
            timers: true,
            audio: true,
            playing: true,
            played_at: None,
        };
        assert_eq!(
            decide(Some(&list(&[MUTE])), &all(), both, now),
            [MUTE, TIMER, MEDIA]
        );
        assert_eq!(
            decide(Some(&list(&[MEDIA, MUTE])), &all(), both, now),
            [MEDIA, MUTE, TIMER],
            "a chosen one keeps its place, the other goes last"
        );
    }

    #[test]
    fn dragging_an_automatic_item_never_chooses_it() {
        let shown = |ids: &[&str]| -> Vec<gpui::SharedString> {
            ids.iter()
                .map(|id| gpui::SharedString::from(id.to_string()))
                .collect()
        };
        let current = list(&[MUTE, "audio.mic_mute"]);
        assert_eq!(
            saved_order(&current, &shown(&[TIMER, "audio.mic_mute", MUTE])),
            list(&["audio.mic_mute", MUTE]),
            "the chosen ones take the new order, the timer is not added"
        );
        assert_eq!(
            saved_order(&current, &shown(&[MUTE, "audio.mic_mute", MEDIA])),
            current,
            "only the automatic one moved: nothing changes"
        );
        let with_timer = list(&[TIMER, MUTE]);
        assert_eq!(
            saved_order(&with_timer, &shown(&[MUTE, TIMER])),
            list(&[MUTE, TIMER]),
            "a ticked timer is reordered as before"
        );
        assert_eq!(saved_order(&[], &shown(&[TIMER])), Vec::<String>::new());
    }

    #[test]
    fn widths_match_the_built_items() {
        use toolcrab_timer::ui::logic::{quick_item_width, quick_width};
        assert_eq!(width(TIMER, false), quick_width(), "the single button");
        assert_eq!(width(TIMER, true), quick_item_width(1), "the group");
        assert!(width(TIMER, true) > width(TIMER, false));
        assert_eq!(width(MEDIA, false), crate::media::group_width());
        assert_eq!(
            width(toolcrab_monitor::ui::GPU_QUICK_ID, false),
            toolcrab_monitor::ui::logic::indicator_width()
        );
        assert_eq!(
            width(toolcrab_awake::ui::QUICK_ID, true),
            tokens::QUICK_TOGGLE_WIDTH
        );
        let strip = [width(MUTE, true), width(TIMER, true), width(MEDIA, true)];
        assert_eq!(
            toolcrab_ui::quick_rows(&strip, strip.iter().sum::<f32>() + 2.0 * tokens::QUICK_GAP),
            1
        );
        assert_eq!(
            toolcrab_ui::quick_rows(
                &strip,
                strip.iter().sum::<f32>() + 2.0 * tokens::QUICK_GAP - 1.0
            ),
            2,
            "the media group wraps as one"
        );
    }
}
