//! The quick strip above the tabs, in the popover and the island: the items the user chose
//! (`[popover] quick`, `[island] quick`) among the features' quick items
//! ([`toolcrab_ui::feature::FeatureUi::quick_items`]), built from the running features, plus those
//! that show by themselves ([`toolcrab_ui::feature::FeatureUi::automatic_quick`]; in the island,
//! not while its widget panel shows them), and in the island the attention indicator while
//! something needs attention (the popover has its own row).

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{App, Subscription};
use serde_json::json;
use toolcrab_core::Settings;
use toolcrab_core::choice::{chosen, toggled};
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_ui::feature::{Automatic, QuickSpec, UiRegistry};
use toolcrab_ui::{QuickItem, QuickShape, ShowSection};

use crate::{Features, settings};

/// Every quick item one can choose, in the order Settings lists them (the features' ranks);
/// the automatic-only ones are left out.
pub fn items() -> Vec<QuickSpec> {
    let mut items = crate::features::uis().quick_items();
    items.retain(|item| !item.automatic_only);
    items
}

/// Shown when the config does not say, in this order. A saved list gets an item made a default
/// later once, at load ([`crate::settings_commands::offer_new_defaults`]).
pub fn defaults() -> Vec<&'static str> {
    items()
        .into_iter()
        .filter(|item| item.default)
        .map(|item| item.id)
        .collect()
}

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

/// The key of the chosen items in the section of a [`Place`].
pub(crate) const KEY: &str = "quick";

/// `[<place>] quick` for the settings registry.
pub fn setting(place: Place) -> SettingSpec {
    let (label, page) = match place {
        Place::Popover => (
            toolcrab_ui::i18n::english(
                "Quick strip in the menu-bar panel",
                "Quick strip in the %{tray} panel",
            ),
            "General",
        ),
        Place::Island => ("Quick strip in the island", "Island"),
    };
    SettingSpec::new(
        place.section(),
        KEY,
        label,
        Kind::List {
            members: Some(items().into_iter().map(|item| item.id).collect()),
        },
        json!(defaults()),
        "The quick-strip buttons, in order (the timer and the media controls also show by \
         themselves; Pause and Stop reading show only by themselves while a reading runs).",
    )
    .page(page)
}

/// The ids whose feature runs now, in rank order.
fn available(cx: &App) -> Vec<&'static str> {
    let features = &cx.global::<Features>().0;
    available_in(
        cx.global::<UiRegistry>(),
        |id| features.is_running(id),
        &toolcrab_platform::capabilities(),
    )
}

/// The quick items of `uis` whose feature `is_running` and whose own need `capabilities`
/// offers.
pub(crate) fn available_in(
    uis: &UiRegistry,
    is_running: impl Fn(&str) -> bool,
    capabilities: &toolcrab_platform::Capabilities,
) -> Vec<&'static str> {
    uis.quick_items()
        .into_iter()
        .filter(|item| {
            capabilities.offers(item.needs)
                && uis
                    .owner_of_quick(item.id)
                    .is_some_and(|ui| is_running(ui.id()))
        })
        .map(|item| item.id)
        .collect()
}

/// `[<place>] quick`, `None` when absent (a list that is not a list counts as absent).
fn configured(place: Place, settings: &Settings) -> Option<Vec<String>> {
    let section = settings.other.get(place.section())?;
    let list = section.get(KEY)?.as_array()?;
    Some(
        list.iter()
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect(),
    )
}

/// The ids shown: the chosen ones that are `available` and choosable ([`items`]), in their order
/// (`defaults` when none are saved), then the `automatic` ones (in order) that are available and
/// not chosen, and last the attention indicator when `attention`, which belongs to no feature.
pub fn decide(
    configured: Option<&[String]>,
    defaults: &[&'static str],
    available: &[&'static str],
    automatic: &[&'static str],
    attention: bool,
) -> Vec<&'static str> {
    let choosable: Vec<&'static str> = items().into_iter().map(|item| item.id).collect();
    let offered: Vec<&'static str> = available
        .iter()
        .copied()
        .filter(|id| choosable.contains(id))
        .collect();
    let mut ids = chosen(configured, defaults, &offered);
    for id in automatic {
        if available.contains(id) && !ids.contains(id) {
            ids.push(id);
        }
    }
    if attention {
        ids.push(crate::attention::QUICK_ID);
    }
    ids
}

/// The ids of `automatic` whose widget is not among `panel`, in the rank order of `items`.
fn outside_panel(
    automatic: Vec<Automatic>,
    panel: &[&str],
    items: &[QuickSpec],
) -> Vec<&'static str> {
    let rank = |id: &str| {
        items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.rank)
    };
    let mut ids: Vec<&'static str> = automatic
        .into_iter()
        .filter(|item| item.widget.is_none_or(|widget| !panel.contains(&widget)))
        .map(|item| item.id)
        .collect();
    ids.sort_by_key(|id| rank(id));
    ids
}

/// The ids shown at `place`, in order.
pub fn shown(place: Place, cx: &App) -> Vec<&'static str> {
    let uis = cx.global::<UiRegistry>();
    let attention = place == Place::Island && crate::attention::told(cx).count() > 0;
    let panel: Vec<crate::widgets::Widget> = match place {
        Place::Island => crate::widgets::shown_now(crate::widgets::Place::Island, cx)
            .into_iter()
            .map(|(widget, _)| widget)
            .collect(),
        Place::Popover => Vec::new(),
    };
    let automatic: Vec<Automatic> = uis.iter().flat_map(|ui| ui.automatic_quick(cx)).collect();
    shown_in(
        place,
        settings::get(cx),
        uis,
        &available(cx),
        automatic,
        &panel,
        attention,
    )
}

/// The ids shown at `place` with `settings`: the `available` items chosen there, then those of
/// `automatic` (the items that show by themselves now) whose widget is not on `panel` (the
/// island's shown widgets), in rank order, then the attention indicator when `attention`.
pub(crate) fn shown_in(
    place: Place,
    settings: &Settings,
    uis: &UiRegistry,
    available: &[&'static str],
    automatic: Vec<Automatic>,
    panel: &[crate::widgets::Widget],
    attention: bool,
) -> Vec<&'static str> {
    let panel: Vec<&'static str> = panel.iter().map(|widget| widget.name()).collect();
    decide(
        configured(place, settings).as_deref(),
        &defaults(),
        available,
        &outside_panel(automatic, &panel, &uis.quick_items()),
        attention,
    )
}

/// Whether `id` is chosen for `place` (its feature may be off).
pub fn is_chosen(place: Place, id: &str, cx: &App) -> bool {
    chosen(
        configured(place, settings::get(cx)).as_deref(),
        &defaults(),
        &[id],
    )
    .contains(&id)
}

/// `[<place>] quick` with `id` shown (`on`) or hidden.
pub fn chosen_after(place: Place, id: &str, on: bool, cx: &App) -> Vec<String> {
    toggled(
        configured(place, settings::get(cx)).as_deref(),
        &defaults(),
        id,
        on,
    )
}

/// Saves the order after a drag of the shown items `shown` at `place` (nothing is written
/// when nothing changed). Chosen but hidden ids (their feature is off) keep their places.
pub fn set_order(place: Place, shown: &[gpui::SharedString], cx: &mut App) {
    let current: Vec<String> = configured(place, settings::get(cx))
        .unwrap_or_else(|| defaults().iter().map(|id| id.to_string()).collect());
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

/// The shapes [`build`] gives the items `ids` now, for the height functions.
pub fn shapes(ids: &[&str], cx: &App) -> Vec<QuickShape> {
    let uis = cx.global::<UiRegistry>();
    ids.iter()
        .map(|id| match *id {
            crate::attention::QUICK_ID => crate::attention::quick_shape(),
            id => uis
                .owner_of_quick(id)
                .map_or(QuickShape::TOGGLE, |ui| ui.quick_shape_now(id, cx)),
        })
        .collect()
}

/// The views of `ids`, in that order. `show_section` opens a tab of the panel they sit in.
pub fn build(ids: &[&str], show_section: ShowSection, cx: &mut App) -> Vec<QuickItem> {
    let uis = cx.global::<UiRegistry>().clone();
    let mut items: Vec<QuickItem> = Vec::new();
    for ui in uis.iter() {
        if ui.quick_items().iter().any(|item| ids.contains(&item.id)) {
            items.extend(ui.build_quick(ids, &show_section, cx));
        }
    }
    if ids.contains(&crate::attention::QUICK_ID) {
        items.push(crate::attention::quick_item(cx));
    }
    let mut ordered = Vec::new();
    for id in ids {
        if let Some(index) = items.iter().position(|item| item.id == *id) {
            ordered.push(items.swap_remove(index));
        }
    }
    ordered
}

/// What a quick strip was last built from: its ids and their shapes.
pub type Built = Rc<RefCell<(Vec<&'static str>, Vec<QuickShape>)>>;

/// Notes in `built` that a strip is built from `ids` now.
pub fn record(built: &Built, ids: &[&'static str], cx: &App) {
    *built.borrow_mut() = (ids.to_vec(), shapes(ids, cx));
}

/// Calls `stale` when a feature's change may alter a strip's items (its automatic items or
/// their shapes, its attention items) and the strip's ids `now` or their shapes differ from
/// what it was `built` from; other changes cost a comparison.
pub fn follow(
    now: fn(&App) -> Vec<&'static str>,
    built: Built,
    stale: Rc<dyn Fn(&mut App)>,
    cx: &mut App,
) -> Vec<Subscription> {
    let check = Rc::new(move |cx: &mut App| {
        let ids = now(cx);
        let shapes = shapes(&ids, cx);
        if *built.borrow() != (ids, shapes) {
            stale(cx);
        }
    });
    let uis = cx.global::<UiRegistry>().clone();
    let mut follow = Vec::new();
    for ui in uis.iter() {
        let (on_quick, on_attention) = (check.clone(), check.clone());
        follow.extend(ui.observe_quick(Rc::new(move |cx| on_quick(cx)), cx));
        follow.extend(ui.observe_attention(Rc::new(move |cx| on_attention(cx)), cx));
    }
    follow
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMER: &str = "timer";
    const MEDIA: &str = "media";
    const MUTE: &str = "audio.output_mute";
    const PRIVACY: &str = "clipboard.privacy";
    const ATTENTION: &str = crate::attention::QUICK_ID;

    fn all() -> Vec<&'static str> {
        items().into_iter().map(|item| item.id).collect()
    }

    fn list(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn decided(
        configured: Option<&[String]>,
        available: &[&'static str],
        automatic: &[&'static str],
    ) -> Vec<&'static str> {
        decide(configured, &defaults(), available, automatic, false)
    }

    /// The feature that owns quick item `id`.
    fn owner(id: &str) -> &'static str {
        crate::features::uis().owner_of_quick(id).unwrap().id()
    }

    fn shape(id: &str) -> QuickShape {
        crate::features::uis()
            .owner_of_quick(id)
            .map_or(QuickShape::TOGGLE, |ui| ui.quick_shape(id))
    }

    #[test]
    fn every_item_belongs_to_a_feature_and_the_default_is_all_in_order() {
        assert_eq!(owner("audio.output_mute"), "audio");
        assert_eq!(owner("awake.keep"), "awake");
        assert_eq!(owner("launcher.window"), "launcher");
        assert_eq!(
            defaults(),
            [
                "launcher.window",
                "audio.output_mute",
                "audio.mic_mute",
                "awake.keep",
                "clipboard.privacy",
                "dictation.dictate",
                "read_aloud.read_selection",
                "read_aloud.read_clipboard"
            ]
        );
        for id in defaults() {
            assert_eq!(shape(id), QuickShape::TOGGLE, "{id}");
        }
        assert_eq!(owner("color.pick"), "color");
        assert!(
            !defaults().contains(&"color.pick"),
            "chosen by the user only"
        );
        for id in ["monitor.gpu", "monitor.memory"] {
            assert!(!defaults().contains(&id) && all().contains(&id), "{id}");
            assert_eq!(owner(id), "monitor");
        }
        assert_eq!(owner(MEDIA), "media");
        assert_eq!(owner(TIMER), "timer");
        let ids = all();
        for (index, id) in ids.iter().enumerate() {
            assert!(!ids[..index].contains(id), "{id} twice");
        }
    }

    #[test]
    fn privacy_mode_is_a_default_next_to_keep_awake_and_needs_the_clipboard() {
        let defaults = defaults();
        assert_eq!(owner(PRIVACY), "clipboard");
        assert_eq!(
            defaults[3..5],
            ["awake.keep", PRIVACY],
            "next to keep awake"
        );
        assert_eq!(decided(None, &all(), &[]), defaults, "no saved list");
        assert_eq!(
            decided(Some(&list(&[MUTE, "awake.keep"])), &all(), &[]),
            [MUTE, "awake.keep"],
            "a saved list stays as saved when shown"
        );
        assert_eq!(
            decided(Some(&list(&[PRIVACY, MUTE])), &all(), &[]),
            [PRIVACY, MUTE],
            "chosen: shown at its saved place"
        );
        let without_clipboard: Vec<&str> = all()
            .into_iter()
            .filter(|id| owner(id) != "clipboard")
            .collect();
        assert_eq!(
            decided(None, &without_clipboard, &[]),
            [&defaults[..4], &defaults[5..]].concat(),
            "the clipboard feature is off: the default lacks it"
        );
        assert_eq!(
            decided(Some(&list(&[PRIVACY, MUTE])), &without_clipboard, &[]),
            [MUTE],
            "the clipboard feature is off: a chosen one is hidden"
        );
        assert_eq!(
            toggled(None, &defaults, PRIVACY, false),
            list(&[&defaults[..4], &defaults[5..]].concat()),
            "unticking it from the defaults writes the rest"
        );
        assert_eq!(
            toggled(Some(&list(&[MUTE])), &defaults, PRIVACY, true),
            list(&[MUTE, PRIVACY]),
            "ticking it in a saved list adds it last"
        );
    }

    #[test]
    fn the_voice_defaults_come_last_and_a_saved_list_does_not_gain_them() {
        const DICTATE: &str = "dictation.dictate";
        const VOICE: [&str; 3] = [
            DICTATE,
            "read_aloud.read_selection",
            "read_aloud.read_clipboard",
        ];
        assert_eq!(owner(DICTATE), "dictation");
        assert_eq!(owner(VOICE[1]), "read_aloud");
        assert_eq!(owner(VOICE[2]), "read_aloud");
        assert_eq!(defaults()[5..], VOICE);
        let saved = list(&defaults()[..5]);
        assert_eq!(decided(Some(&saved), &all(), &[]), defaults()[..5]);
        let without_voice: Vec<&str> = all().into_iter().filter(|id| !VOICE.contains(id)).collect();
        assert_eq!(
            decided(None, &without_voice, &[]),
            defaults()[..5],
            "dictation and read aloud are off: the default lacks them"
        );
    }

    #[test]
    fn without_automatic_items_only_the_chosen_ones_show() {
        assert_eq!(decided(None, &all(), &[]), defaults());
        assert_eq!(
            decided(Some(&[]), &all(), &[]),
            Vec::<&str>::new(),
            "an empty list means none"
        );
        assert_eq!(
            decided(Some(&list(&[TIMER])), &all(), &[]),
            [TIMER],
            "ticked and no timer: shown as today"
        );
    }

    #[test]
    fn an_automatic_item_goes_at_the_end_once_and_only_while_its_feature_runs() {
        let mut expected = defaults();
        expected.push(TIMER);
        assert_eq!(decided(None, &all(), &[TIMER]), expected);
        assert_eq!(
            decided(Some(&list(&[TIMER, MUTE])), &all(), &[TIMER]),
            [TIMER, MUTE],
            "ticked and automatic: once, at its saved place"
        );
        let without_timer: Vec<&str> = all().into_iter().filter(|id| *id != TIMER).collect();
        assert_eq!(
            decided(Some(&list(&[MUTE])), &without_timer, &[TIMER]),
            [MUTE],
            "the timer feature is off"
        );
        let without_media: Vec<&str> = all().into_iter().filter(|id| *id != MEDIA).collect();
        assert!(decided(Some(&[]), &without_media, &[MEDIA]).is_empty());
        assert_eq!(
            decided(Some(&list(&[MEDIA])), &all(), &[]),
            [MEDIA],
            "chosen media stays without anything playing"
        );
    }

    #[test]
    fn both_automatic_items_come_after_the_chosen_ones_in_their_order() {
        assert_eq!(
            decided(Some(&list(&[MUTE])), &all(), &[TIMER, MEDIA]),
            [MUTE, TIMER, MEDIA]
        );
        assert_eq!(
            decided(Some(&list(&[MEDIA, MUTE])), &all(), &[TIMER, MEDIA]),
            [MEDIA, MUTE, TIMER],
            "a chosen one keeps its place, the other goes last"
        );
        let rank = |id: &str| items().into_iter().find(|item| item.id == id).unwrap().rank;
        assert!(rank(TIMER) < rank(MEDIA), "the timer first");
    }

    #[test]
    fn pause_and_stop_reading_show_only_by_themselves_side_by_side_whatever_was_saved() {
        const PAUSE: &str = "read_aloud.pause";
        const STOP: &str = "read_aloud.stop";
        let every: Vec<&str> = crate::features::uis()
            .quick_items()
            .into_iter()
            .map(|item| item.id)
            .collect();
        assert!(every.contains(&PAUSE) && every.contains(&STOP));
        assert!(
            !all().contains(&PAUSE) && !all().contains(&STOP),
            "never offered for choosing"
        );
        let reading = || {
            [STOP, PAUSE]
                .map(|id| Automatic { id, widget: None })
                .to_vec()
        };
        let automatic = outside_panel(reading(), &[], &crate::features::uis().quick_items());
        assert_eq!(automatic, [PAUSE, STOP], "by rank: Stop last");
        let saved = list(&[STOP, MUTE]);
        assert_eq!(
            decided(Some(&saved), &every, &automatic),
            [MUTE, PAUSE, STOP],
            "a Stop ticked before is ignored: Pause and Stop stay together at the end"
        );
        assert_eq!(
            decided(Some(&saved), &every, &[]),
            [MUTE],
            "no reading: neither shows"
        );
        assert_eq!(
            decided(Some(&list(&[PAUSE])), &every, &[]),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn an_automatic_item_the_widget_panel_shows_stays_out_of_the_strip() {
        let both = || {
            vec![
                Automatic {
                    id: MEDIA,
                    widget: Some("media"),
                },
                Automatic {
                    id: TIMER,
                    widget: Some("timer"),
                },
            ]
        };
        let items = items();
        assert_eq!(
            outside_panel(both(), &[], &items),
            [TIMER, MEDIA],
            "no widget: both, the timer first whatever order they came in"
        );
        assert_eq!(outside_panel(both(), &["timer"], &items), [MEDIA]);
        assert_eq!(outside_panel(both(), &["media", "cpu"], &items), [TIMER]);
        assert!(outside_panel(both(), &["timer", "media"], &items).is_empty());
        assert!(
            outside_panel(Vec::new(), &["timer"], &items).is_empty(),
            "a widget alone adds none"
        );
        let chosen = list(&[TIMER, MEDIA]);
        assert_eq!(
            decided(
                Some(&chosen),
                &all(),
                &outside_panel(both(), &["timer", "media"], &items)
            ),
            [TIMER, MEDIA],
            "chosen for the strip: the user's choice stays"
        );
        let unpanelled = vec![Automatic {
            id: TIMER,
            widget: None,
        }];
        assert_eq!(outside_panel(unpanelled, &["timer"], &items), [TIMER]);
    }

    #[test]
    fn the_attention_indicator_goes_last_only_when_asked_for() {
        let mut expected = defaults();
        expected.push(ATTENTION);
        assert_eq!(decide(None, &defaults(), &all(), &[], true), expected);
        assert_eq!(
            decide(Some(&[]), &defaults(), &[], &[], true),
            [ATTENTION],
            "no feature runs: it still shows"
        );
        assert_eq!(
            decide(
                Some(&list(&[MUTE])),
                &defaults(),
                &all(),
                &[TIMER, MEDIA],
                true
            ),
            [MUTE, TIMER, MEDIA, ATTENTION]
        );
        assert!(!decided(None, &all(), &[]).contains(&ATTENTION));
        assert!(!all().contains(&ATTENTION), "never offered as a choice");
        assert_eq!(
            crate::attention::quick_shape().kind,
            toolcrab_ui::QuickKind::Group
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
    #[expect(
        clippy::single_range_in_vec_init,
        reason = "a row with one container is a list of one range, not of its indices"
    )]
    fn shapes_match_the_built_items() {
        use toolcrab_timer::ui::logic::{quick_item_width, quick_width};
        use toolcrab_ui::{QuickKind, quick_layout, tokens};
        assert_eq!(
            shape(TIMER),
            QuickShape {
                kind: QuickKind::Toggle,
                width: quick_width()
            },
            "the single button"
        );
        let timers = toolcrab_timer::ui::logic::quick_item_shape(1);
        assert_eq!(
            timers,
            QuickShape {
                kind: QuickKind::Group,
                width: quick_item_width(1)
            },
            "the group"
        );
        assert_eq!(shape(MEDIA), toolcrab_media::ui::quick_shape());
        assert_eq!(shape(MEDIA).kind, QuickKind::Group);
        for id in ["monitor.gpu", "monitor.memory"] {
            assert_eq!(shape(id), toolcrab_monitor::ui::logic::indicator_shape());
            assert_eq!(shape(id).kind, QuickKind::Indicator);
        }
        for id in [
            "awake.keep",
            "color.pick",
            "audio.output",
            PRIVACY,
            "dictation.dictate",
        ] {
            assert_eq!(shape(id), QuickShape::TOGGLE, "{id}");
        }
        let strip = [shape(MUTE), timers, shape(MEDIA)];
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
    #[expect(
        clippy::single_range_in_vec_init,
        reason = "a row with one container is a list of one range, not of its indices"
    )]
    fn every_item_at_once_takes_three_rows_in_either_popover() {
        use toolcrab_ui::quick_layout;
        let shapes: Vec<QuickShape> = crate::features::uis()
            .quick_items()
            .iter()
            .map(|item| match item.id {
                TIMER => toolcrab_timer::ui::logic::quick_item_shape(1),
                id => shape(id),
            })
            .collect();
        let width = crate::popover::CONTENT_WIDTH;
        let at = |panel| quick_layout(&shapes, crate::popover::content_width(panel));
        assert_eq!(
            at(toolcrab_platform::sizes::MACOS_PANEL_WIDTH),
            [
                vec![0..10],
                vec![10..11, 11..13],
                vec![13..14, 14..15, 15..16]
            ],
            "ten toggles; one more and the two indicators; the timer, media and the output toggle"
        );
        assert_eq!(
            at(toolcrab_platform::sizes::LINUX_PANEL_WIDTH),
            [vec![0..11], vec![11..13, 13..14], vec![14..15, 15..16]],
            "Linux's wider popover puts the timer beside the indicators"
        );
        let defaults: Vec<QuickShape> = defaults().iter().map(|id| shape(id)).collect();
        assert_eq!(
            quick_layout(&defaults, width),
            [vec![0..8]],
            "the default strip is one row"
        );
    }

    fn item_label(id: &str) -> Option<String> {
        crate::features::uis()
            .quick_items()
            .into_iter()
            .find(|item| item.id == id)
            .map(|item| toolcrab_ui::t!(item.title_key))
    }

    #[test]
    fn each_item_is_labelled_in_the_current_language() {
        let labels: Vec<String> = crate::features::uis()
            .quick_items()
            .iter()
            .map(|item| item_label(item.id).unwrap())
            .collect();
        assert_eq!(
            labels,
            [
                "Open the launcher",
                "Mute all sound",
                "Mute the microphone",
                "Keep the Mac awake",
                "Privacy mode",
                "Dictation",
                "Read selection",
                "Read clipboard",
                "Pause reading",
                "Stop reading",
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
            item_label(ATTENTION),
            None,
            "the attention indicator is never chosen"
        );
        assert_eq!(item_label("audio"), None, "a feature id is no item");
    }

    mod following {
        use std::cell::Cell;

        use gpui::{AppContext as _, Entity, Global, TestAppContext};
        use toolcrab_ui::feature::{FeatureUi, OnChange};

        use super::*;

        const SELECTION: &str = "read_aloud.read_selection";
        const STOP: &str = "read_aloud.stop";

        /// Whether a reading runs.
        struct Reading(bool);

        struct Model(Entity<Reading>);

        impl Global for Model {}

        /// A feature that says its quick and attention items may have changed on every
        /// notification of its model, as Read aloud does on each status.
        struct Reader(Entity<Reading>);

        impl FeatureUi for Reader {
            fn id(&self) -> &'static str {
                "read_aloud"
            }

            fn observe_quick(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
                Some(cx.observe(&self.0, move |_, cx| on_change(cx)))
            }

            fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
                Some(cx.observe(&self.0, move |_, cx| on_change(cx)))
            }
        }

        /// The strip now: Stop reading shows by itself while a reading runs.
        fn now(cx: &App) -> Vec<&'static str> {
            if cx.global::<Model>().0.read(cx).0 {
                vec![SELECTION, STOP]
            } else {
                vec![SELECTION]
            }
        }

        /// A strip built from `now` that rebuilds as `follow` says; the count of rebuilds.
        fn open(cx: &mut TestAppContext) -> (Built, Rc<Cell<u32>>, Vec<Subscription>) {
            let built: Built = Rc::default();
            let rebuilds = Rc::new(Cell::new(0));
            let follow = cx.update(|cx| {
                let model = cx.new(|_| Reading(false));
                cx.set_global(Model(model.clone()));
                cx.set_global(UiRegistry(vec![Rc::new(Reader(model))]));
                record(&built, &now(cx), cx);
                let (again, count) = (built.clone(), rebuilds.clone());
                let rebuild = Rc::new(move |cx: &mut App| {
                    count.set(count.get() + 1);
                    record(&again, &now(cx), cx);
                });
                follow(now, built.clone(), rebuild, cx)
            });
            (built, rebuilds, follow)
        }

        fn set_reading(reading: bool, cx: &mut TestAppContext) {
            cx.update(|cx| {
                let model = cx.global::<Model>().0.clone();
                model.update(cx, |model, cx| {
                    model.0 = reading;
                    cx.notify();
                });
            });
            cx.run_until_parked();
        }

        #[gpui::test]
        fn stop_reading_comes_and_goes_with_a_reading_in_an_open_strip(cx: &mut TestAppContext) {
            let (built, rebuilds, _follow) = open(cx);
            set_reading(false, cx);
            assert_eq!(rebuilds.get(), 0, "nothing changed: no rebuild");
            set_reading(true, cx);
            assert_eq!(rebuilds.get(), 1, "once, though both signals fired");
            assert_eq!(built.borrow().0, [SELECTION, STOP]);
            set_reading(true, cx);
            assert_eq!(rebuilds.get(), 1, "a status while it reads changes nothing");
            set_reading(false, cx);
            assert_eq!(rebuilds.get(), 2);
            assert_eq!(built.borrow().0, [SELECTION]);
        }

        #[gpui::test]
        fn a_closed_strip_follows_nothing(cx: &mut TestAppContext) {
            let (_, rebuilds, follow) = open(cx);
            assert_eq!(follow.len(), 2, "its quick and its attention items");
            drop(follow);
            set_reading(true, cx);
            assert_eq!(rebuilds.get(), 0);
        }
    }
}
