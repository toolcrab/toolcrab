//! The quick strip above the tabs, in the popover and the island: the items the user chose
//! (`[popover] quick`, `[island] quick`), built from the running features, plus some that show
//! by themselves: the timer while a timer exists, the media controls while something plays
//! (in the island, not while its widget panel shows them), and in the island the attention
//! indicator while something needs attention (the popover has its own row for it).

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::App;
use serde_json::json;
use toolcrab_core::choice::{chosen, toggled};
use toolcrab_core::setting::{Kind, SettingSpec};

use toolcrab_ui::{QuickItem, QuickShape, ShowSection};

use crate::{AudioUi, AwakeUi, Features, settings};

/// Every quick item with the key of its title (the one its `QuickItem` has), in the order
/// Settings lists them; look the title up when drawn (`item_label`).
pub const ITEMS: [(&str, &str); 10] = [
    (
        toolcrab_audio::ui::OUTPUT_MUTE_ID,
        toolcrab_ui::key!("audio.quick.output_mute.title"),
    ),
    (
        toolcrab_audio::ui::MIC_MUTE_ID,
        toolcrab_ui::key!("audio.quick.mic_mute.title"),
    ),
    (
        toolcrab_awake::ui::QUICK_ID,
        toolcrab_ui::key!("awake.quick.title"),
    ),
    (
        toolcrab_clipboard::ui::PRIVACY_QUICK_ID,
        toolcrab_ui::key!("clipboard.quick.privacy.title"),
    ),
    (
        toolcrab_color::ui::QUICK_ID,
        toolcrab_ui::key!("color.quick.pick.title"),
    ),
    (
        toolcrab_monitor::ui::GPU_QUICK_ID,
        toolcrab_ui::key!("monitor.quick.gpu.title"),
    ),
    (
        toolcrab_monitor::ui::MEMORY_QUICK_ID,
        toolcrab_ui::key!("monitor.quick.memory.title"),
    ),
    (
        toolcrab_timer::ui::QUICK_ID,
        toolcrab_ui::key!("timer.quick.title"),
    ),
    (
        crate::media::QUICK_ID,
        toolcrab_ui::key!("media.quick.title"),
    ),
    (
        toolcrab_audio::ui::OUTPUT_ID,
        toolcrab_ui::key!("audio.quick.output.title"),
    ),
];

/// The title of quick item `id` in the current language, as Settings lists it; `None` for an
/// id that is not in `ITEMS`.
pub fn item_label(id: &str) -> Option<String> {
    ITEMS
        .iter()
        .find(|(item, _)| *item == id)
        .map(|(_, key)| toolcrab_ui::t!(key))
}

/// Shown when the config does not say: the first four, in this order (the colour picker, the
/// monitor indicators and the output device are added by choice). A saved list is kept as it
/// is: an item added to this list later is ticked by hand there.
pub const DEFAULT: [&str; 4] = [ITEMS[0].0, ITEMS[1].0, ITEMS[2].0, ITEMS[3].0];

/// Where a strip is shown; the config section that holds its `quick` list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Popover,
    Island,
}

impl Place {
    pub(crate) fn section(self) -> &'static str {
        match self {
            Place::Popover => "popover",
            Place::Island => "island",
        }
    }
}

/// The key of the chosen items in the section of a `Place`.
pub(crate) const KEY: &str = "quick";

/// `[<place>] quick` for the settings registry.
pub fn setting(place: Place) -> SettingSpec {
    let (label, page) = match place {
        Place::Popover => ("Quick strip in the menu-bar panel", "General"),
        Place::Island => ("Quick strip in the island", "Island"),
    };
    SettingSpec::new(
        place.section(),
        KEY,
        label,
        Kind::List {
            members: Some(ITEMS.map(|(id, _)| id).to_vec()),
        },
        json!(DEFAULT),
        "The quick-strip buttons, in order (the timer and the media controls also show by \
         themselves).",
    )
    .page(page)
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
    let list = section.get(KEY)?.as_array()?;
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
    /// The island's widget panel shows the timer / the media controls, so the strip does not
    /// add them by itself (chosen ones stay).
    pub timer_in_panel: bool,
    pub media_in_panel: bool,
    /// Something needs attention and this strip shows the indicator for it (the island).
    pub attention: bool,
}

/// The ids shown: the chosen ones that are `available`, in their order, then the automatic
/// ones not chosen (the timer, then the media controls) while `activity` asks for them, and
/// last the attention indicator, which belongs to no feature.
pub fn decide(
    configured: Option<&[String]>,
    available: &[&'static str],
    activity: Activity,
    now: Instant,
) -> Vec<&'static str> {
    let mut ids = chosen(configured, &DEFAULT, available);
    let media = !activity.media_in_panel
        && activity.audio
        && (activity.playing
            || activity
                .played_at
                .is_some_and(|at| now.saturating_duration_since(at) <= MEDIA_HOLD));
    for (id, on) in [
        (
            toolcrab_timer::ui::QUICK_ID,
            activity.timers && !activity.timer_in_panel,
        ),
        (crate::media::QUICK_ID, media),
    ] {
        if on && available.contains(&id) && !ids.contains(&id) {
            ids.push(id);
        }
    }
    if activity.attention {
        ids.push(crate::attention::QUICK_ID);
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
        timer_in_panel: false,
        media_in_panel: false,
        attention: false,
    }
}

/// The ids shown at `place`, in order.
pub fn shown(place: Place, cx: &App) -> Vec<&'static str> {
    let mut activity = activity(cx);
    if place == Place::Island {
        use crate::widgets::Widget;
        let panel = crate::widgets::shown_now(crate::widgets::Place::Island, cx);
        let in_panel = |widget: Widget| panel.iter().any(|(shown, _)| *shown == widget);
        activity.timer_in_panel = in_panel(Widget::Timer);
        activity.media_in_panel = in_panel(Widget::Media);
        activity.attention = crate::attention::current(cx).count() > 0;
    }
    decide(
        configured(place, cx).as_deref(),
        &available(cx),
        activity,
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
    settings::update(cx, |settings| settings.set_key(place.section(), KEY, list));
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
        settings::update(cx, |settings| settings.set_key(place.section(), KEY, list));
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

/// The shape item `id` has, with or without `timers` (the timer item is a group then).
fn shape(id: &str, timers: bool) -> QuickShape {
    match id {
        toolcrab_timer::ui::QUICK_ID => toolcrab_timer::ui::logic::quick_item_shape(timers.into()),
        crate::media::QUICK_ID => crate::media::quick_shape(),
        crate::attention::QUICK_ID => crate::attention::quick_shape(),
        toolcrab_monitor::ui::GPU_QUICK_ID | toolcrab_monitor::ui::MEMORY_QUICK_ID => {
            toolcrab_monitor::ui::logic::indicator_shape()
        }
        _ => QuickShape::TOGGLE,
    }
}

/// The shapes `build` gives the items `ids` now, for the height functions.
pub fn shapes(ids: &[&str], cx: &App) -> Vec<QuickShape> {
    let timers = activity(cx).timers;
    ids.iter().map(|id| shape(id, timers)).collect()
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
    if ids.contains(&crate::attention::QUICK_ID) {
        items.push(crate::attention::quick_item(cx));
    }
    if ids.contains(&toolcrab_clipboard::ui::PRIVACY_QUICK_ID) {
        let model = cx.global::<crate::ClipboardUi>().0.clone();
        items.push(toolcrab_clipboard::ui::privacy_quick_item(model, cx));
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
            [
                "audio.output_mute",
                "audio.mic_mute",
                "awake.keep",
                "clipboard.privacy"
            ]
        );
        for id in DEFAULT {
            assert_eq!(shape(id, true), QuickShape::TOGGLE, "{id}");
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
    const PRIVACY: &str = toolcrab_clipboard::ui::PRIVACY_QUICK_ID;

    #[test]
    fn privacy_mode_is_a_default_next_to_keep_awake_and_needs_the_clipboard() {
        let now = Instant::now();
        let idle = Activity::default();
        assert_eq!(feature_of(PRIVACY), "clipboard");
        assert_eq!(DEFAULT[2..], ["awake.keep", PRIVACY], "next to keep awake");
        assert_eq!(decide(None, &all(), idle, now), DEFAULT, "no saved list");
        assert_eq!(
            decide(Some(&list(&[MUTE, "awake.keep"])), &all(), idle, now),
            [MUTE, "awake.keep"],
            "a saved list stays as saved: no migration"
        );
        assert_eq!(
            decide(Some(&list(&[PRIVACY, MUTE])), &all(), idle, now),
            [PRIVACY, MUTE],
            "chosen: shown at its saved place"
        );
        let without_clipboard: Vec<&str> = all()
            .into_iter()
            .filter(|id| feature_of(id) != "clipboard")
            .collect();
        assert_eq!(
            decide(None, &without_clipboard, idle, now),
            DEFAULT[..3],
            "the clipboard feature is off: the default lacks it"
        );
        assert_eq!(
            decide(Some(&list(&[PRIVACY, MUTE])), &without_clipboard, idle, now),
            [MUTE],
            "the clipboard feature is off: a chosen one is hidden"
        );
        assert_eq!(
            toggled(None, &DEFAULT, PRIVACY, false),
            list(&DEFAULT[..3]),
            "unticking it from the defaults writes the rest"
        );
        assert_eq!(
            toggled(Some(&list(&[MUTE])), &DEFAULT, PRIVACY, true),
            list(&[MUTE, PRIVACY]),
            "ticking it in a saved list adds it last"
        );
    }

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
            ..Activity::default()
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
    fn an_automatic_item_the_widget_panel_shows_stays_out_of_the_strip() {
        let now = Instant::now();
        let both = Activity {
            timers: true,
            audio: true,
            playing: true,
            ..Activity::default()
        };
        let chosen = list(&[MUTE]);
        assert_eq!(
            decide(Some(&chosen), &all(), both, now),
            [MUTE, TIMER, MEDIA],
            "no widget: both show by themselves, as before"
        );
        let timer_widget = Activity {
            timer_in_panel: true,
            ..both
        };
        assert_eq!(
            decide(Some(&chosen), &all(), timer_widget, now),
            [MUTE, MEDIA]
        );
        let media_widget = Activity {
            media_in_panel: true,
            ..both
        };
        assert_eq!(
            decide(Some(&chosen), &all(), media_widget, now),
            [MUTE, TIMER]
        );
        let both_widgets = Activity {
            timer_in_panel: true,
            media_in_panel: true,
            ..both
        };
        assert_eq!(decide(Some(&chosen), &all(), both_widgets, now), [MUTE]);
        assert_eq!(
            decide(Some(&list(&[TIMER, MEDIA])), &all(), both_widgets, now),
            [TIMER, MEDIA],
            "chosen for the strip: the user's choice stays"
        );
        assert!(
            decide(Some(&[]), &all(), both_widgets, now).is_empty(),
            "nothing chosen, both in the panel: an empty strip"
        );
        let idle = Activity {
            timer_in_panel: true,
            media_in_panel: true,
            ..Activity::default()
        };
        assert!(
            decide(Some(&[]), &all(), idle, now).is_empty(),
            "a widget alone never adds an item"
        );
    }

    #[test]
    fn the_attention_indicator_goes_last_only_when_asked_for() {
        let now = Instant::now();
        const ATTENTION: &str = crate::attention::QUICK_ID;
        let attention = Activity {
            attention: true,
            ..Activity::default()
        };
        let mut expected = DEFAULT.to_vec();
        expected.push(ATTENTION);
        assert_eq!(decide(None, &all(), attention, now), expected);
        assert_eq!(
            decide(Some(&[]), &[], attention, now),
            [ATTENTION],
            "no feature runs: it still shows"
        );
        let everything = Activity {
            timers: true,
            audio: true,
            playing: true,
            attention: true,
            ..Activity::default()
        };
        assert_eq!(
            decide(Some(&list(&[MUTE])), &all(), everything, now),
            [MUTE, TIMER, MEDIA, ATTENTION]
        );
        assert!(!decide(None, &all(), Activity::default(), now).contains(&ATTENTION));
        assert!(
            !ITEMS.iter().any(|(id, _)| *id == ATTENTION),
            "never offered as a choice"
        );
        assert_eq!(shape(ATTENTION, false).kind, toolcrab_ui::QuickKind::Group);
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
    #[allow(clippy::single_range_in_vec_init)]
    fn shapes_match_the_built_items() {
        use toolcrab_timer::ui::logic::{quick_item_width, quick_width};
        use toolcrab_ui::{QuickKind, quick_layout, tokens};
        assert_eq!(
            shape(TIMER, false),
            QuickShape {
                kind: QuickKind::Toggle,
                width: quick_width()
            },
            "the single button"
        );
        assert_eq!(
            shape(TIMER, true),
            QuickShape {
                kind: QuickKind::Group,
                width: quick_item_width(1)
            },
            "the group"
        );
        assert_eq!(shape(MEDIA, false), crate::media::quick_shape());
        assert_eq!(shape(MEDIA, false).kind, QuickKind::Group);
        for id in [
            toolcrab_monitor::ui::GPU_QUICK_ID,
            toolcrab_monitor::ui::MEMORY_QUICK_ID,
        ] {
            assert_eq!(
                shape(id, false),
                toolcrab_monitor::ui::logic::indicator_shape()
            );
            assert_eq!(shape(id, false).kind, QuickKind::Indicator);
        }
        for id in [
            toolcrab_awake::ui::QUICK_ID,
            toolcrab_color::ui::QUICK_ID,
            toolcrab_audio::ui::OUTPUT_ID,
            PRIVACY,
        ] {
            assert_eq!(shape(id, true), QuickShape::TOGGLE, "{id}");
        }
        let strip = [shape(MUTE, true), shape(TIMER, true), shape(MEDIA, true)];
        let exact: f32 = strip.iter().map(|shape| shape.width).sum::<f32>()
            + 2.0 * tokens::QUICK_GAP
            + 6.0 * tokens::QUICK_GROUP_PADDING;
        assert_eq!(quick_layout(&strip, exact), [vec![0..1, 1..2, 2..3]]);
        assert_eq!(
            quick_layout(&strip, exact - 1.0),
            [vec![0..1, 1..2], vec![2..3]],
            "the media group wraps as one"
        );
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn every_item_at_once_takes_three_rows_in_the_popover() {
        use toolcrab_ui::quick_layout;
        let ids: Vec<&str> = all();
        let shapes: Vec<QuickShape> = ids.iter().map(|id| shape(id, true)).collect();
        let width = crate::popover::CONTENT_WIDTH;
        assert_eq!(
            quick_layout(&shapes, width),
            [vec![0..5], vec![5..7], vec![7..8, 8..9, 9..10]],
            "five toggles; the two indicators; the timer, media and the output toggle"
        );
        let defaults: Vec<QuickShape> = DEFAULT.iter().map(|id| shape(id, true)).collect();
        assert_eq!(
            quick_layout(&defaults, width),
            [vec![0..4]],
            "the default strip is one row"
        );
    }

    #[test]
    fn each_item_is_labelled_in_the_current_language() {
        let labels: Vec<String> = ITEMS
            .iter()
            .map(|(id, _)| item_label(id).unwrap())
            .collect();
        assert_eq!(
            labels,
            [
                "Mute all sound",
                "Mute the microphone",
                "Keep the Mac awake",
                "Privacy mode",
                "Pick a colour",
                "GPU load",
                "Memory use",
                "Timer",
                "Media controls",
                "Output device",
            ]
        );
        assert_eq!(item_label(""), None);
        assert_eq!(
            item_label(crate::attention::QUICK_ID),
            None,
            "the attention indicator is never chosen"
        );
        assert_eq!(item_label("audio"), None, "a feature id is no item");
    }
}
