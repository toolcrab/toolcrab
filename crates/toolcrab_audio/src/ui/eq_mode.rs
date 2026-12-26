//! The switch `Sliders | Points` of an equalizer row: which of the two a row shows, what a press
//! of the switch or of a chip changes, and what the graph shows. Pure logic.

use std::time::Duration;

use toolcrab_platform::equalizer::EqGains;
use toolcrab_ui::t;

use super::graph::{self, GRAPH_BODY_HEIGHT};
use super::logic::{EQ_SLIDERS_HEIGHT, EqChip, EqShown};
use crate::service::{EqChoice, EqPoints, SavedCurve, SavedEq};

/// How an equalizer row shows its curve and lets the user change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EqMode {
    /// Ten vertical sliders.
    #[default]
    Sliders,
    /// The graph (`GraphView`).
    Points,
}

impl EqMode {
    /// Both, in the order of the switch.
    pub const ALL: [Self; 2] = [Self::Sliders, Self::Points];

    /// A short id for element ids.
    pub fn id(self) -> &'static str {
        match self {
            Self::Sliders => "sliders",
            Self::Points => "points",
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Sliders => t!("audio.equalizer.sliders"),
            Self::Points => t!("audio.equalizer.points"),
        }
    }

    /// The choice that plays the user's own curve of this mode: what the chip "Custom" stands for.
    pub fn own_choice(self) -> EqChoice {
        match self {
            Self::Sliders => EqChoice::Custom,
            Self::Points => EqChoice::Points,
        }
    }

    /// Height of the sliders or the graph with its controls, without the switch and the chips.
    pub fn body_height(self) -> f32 {
        match self {
            Self::Sliders => EQ_SLIDERS_HEIGHT,
            Self::Points => GRAPH_BODY_HEIGHT,
        }
    }
}

/// What the mixer remembers of one target's switch until Toolcrab quits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EqView {
    /// The mode last used; it decides only where `mode_shown` leaves it open.
    pub asked: EqMode,
    /// The chip selected when the row last went from the sliders to the points.
    pub sliders: Option<EqChip>,
    /// The user's preset (its id) that the last edit of the own curve started from.
    pub origin: Option<u32>,
}

/// `choice` plays points, its own or those of a user's preset, so only the graph can show it.
fn needs_graph(choice: EqChoice) -> bool {
    matches!(
        choice,
        EqChoice::Points
            | EqChoice::Saved(SavedEq {
                curve: SavedCurve::Points(_),
                ..
            })
    )
}

/// The mode a row shows: points that play need the graph and an own custom curve the sliders;
/// any other preset, or a master's curve of sliders that an app follows, shows in either, as
/// `asked`.
pub fn mode_shown(shown: &EqShown, asked: EqMode) -> EqMode {
    if needs_graph(shown.playing) {
        EqMode::Points
    } else if shown.own == Some(EqChoice::Custom) {
        EqMode::Sliders
    } else {
        asked
    }
}

/// The mode whose own curve "Custom" plays: the one the row shows, but under a user's preset the
/// `asked` one, so a preset of points does not hide the sliders of a user who works with them.
fn own_mode(shown: &EqShown, asked: EqMode) -> EqMode {
    if matches!(shown.playing, EqChoice::Saved(_)) {
        asked
    } else {
        mode_shown(shown, asked)
    }
}

/// What the row remembers when `chip` is pressed: it keeps its mode where both can show the
/// chip, and the way back to the sliders where the chip needs the graph.
pub fn view_after_pick(chip: EqChip, shown: &EqShown, view: EqView) -> EqView {
    let leaves_sliders = mode_shown(shown, view.asked) == EqMode::Sliders
        && matches!(chip, EqChip::Choice(choice) if needs_graph(choice));
    EqView {
        asked: own_mode(shown, view.asked),
        sliders: if leaves_sliders {
            Some(shown.picked())
        } else {
            view.sliders
        },
        origin: view.origin,
    }
}

/// What a press of the switch or of a chip does to the equalizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqStep {
    /// Nothing: at most the row looks different.
    Stay,
    /// Play this chip's equalizer.
    Pick(EqChip),
    /// Set these points as the target's own and play them.
    SetPoints(EqPoints),
}

/// A press of the switch to `to` in a row that shows the other mode.
///
/// To the points: the `kept` ones play, or without any the sliders' curve becomes points. An app
/// that follows the master and has none goes on following until a point is changed.
/// Back to the sliders: from points, own or a preset's, to what the sliders showed before (`EqView::sliders`),
/// or the own custom curve where that is not known, is deleted or would be points again (`master`
/// is the choice "Default" plays now). Nothing is converted.
pub fn switch_step(
    to: EqMode,
    shown: &EqShown,
    kept: EqPoints,
    sliders: Option<EqChip>,
    master: EqChoice,
) -> EqStep {
    match to {
        EqMode::Points if shown.own.is_none() && kept.is_empty() => EqStep::Stay,
        EqMode::Points => own_points(shown, kept),
        EqMode::Sliders if !needs_graph(shown.playing) => EqStep::Stay,
        EqMode::Sliders => {
            let before = sliders.filter(|&chip| match chip {
                EqChip::Default => shown.own.is_some() && !needs_graph(master),
                EqChip::Choice(choice) => !needs_graph(choice),
            });
            EqStep::Pick(before.unwrap_or(EqChip::Choice(EqChoice::Custom)))
        }
    }
}

/// A press of `chip` in a row whose user `asked` for that mode: "Custom" is the own points or the
/// own sliders (`own_mode`).
pub fn chip_step(chip: EqChip, asked: EqMode, shown: &EqShown, kept: EqPoints) -> EqStep {
    match (chip, own_mode(shown, asked)) {
        (EqChip::Choice(EqChoice::Custom), EqMode::Points)
            if shown.own == Some(EqChoice::Points) =>
        {
            EqStep::Stay
        }
        (EqChip::Choice(EqChoice::Custom), EqMode::Points) => own_points(shown, kept),
        _ => EqStep::Pick(chip),
    }
}

/// Plays the `kept` points, or without any those that sound like what plays now.
fn own_points(shown: &EqShown, kept: EqPoints) -> EqStep {
    if kept.is_empty() {
        EqStep::SetPoints(graph_points(shown))
    } else {
        EqStep::Pick(EqChip::Choice(EqChoice::Points))
    }
}

/// What the graph shows: the points that play, or a preset's or the sliders' curve as points.
pub fn graph_points(shown: &EqShown) -> EqPoints {
    if needs_graph(shown.playing) {
        shown.points
    } else {
        let gains = EqGains(shown.bands.map(f32::from));
        EqPoints::from_curve(&graph::points_of_sliders(gains))
    }
}

/// How long after a change in the graph an equalizer that differs from it counts as an old one.
pub const ECHO_HOLD: Duration = Duration::from_millis(500);

/// Whether the graph takes over `state`, just read from the service. `sent` is what the graph
/// itself set last and how long ago: until `ECHO_HOLD` is over, anything else is a state from
/// before it, which would move a point back under the hand. A tap that `failed` put the earlier
/// equalizer back, so that one shows at once.
pub fn takes_over(state: EqPoints, sent: Option<(EqPoints, Duration)>, failed: bool) -> bool {
    match sent {
        Some((sent, ago)) => failed || state == sent || ago >= ECHO_HOLD,
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use toolcrab_platform::equalizer::{BANDS, EqPreset};

    use super::*;
    use crate::service::EqSetting;
    use crate::service::points::tests::points;

    const ROCK: EqChoice = EqChoice::Preset(EqPreset::Rock);
    const FLAT: EqChoice = EqChoice::Preset(EqPreset::Flat);

    /// An app with `eq` as its own equalizer.
    fn own(eq: EqSetting) -> EqShown {
        EqShown {
            follow_offered: true,
            ..EqShown::of_master(eq)
        }
    }

    /// An app that follows `master`.
    fn follows(master: EqSetting) -> EqShown {
        EqShown {
            own: None,
            ..own(master)
        }
    }

    fn plays(choice: EqChoice) -> EqSetting {
        EqSetting::default().with_choice(choice)
    }

    /// The user's preset 3 with ten sliders.
    fn night() -> EqChoice {
        let curve = SavedCurve::Bands([-3, 4, 0, 0, 0, 12, -12, 0, 1, 2]);
        EqChoice::Saved(SavedEq { id: 3, curve })
    }

    /// The user's preset 4 with points.
    fn desk() -> EqChoice {
        let curve = SavedCurve::Points(points(&[(100.0, 3.0), (2500.0, -4.5)]));
        EqChoice::Saved(SavedEq { id: 4, curve })
    }

    fn two_points() -> EqPoints {
        points(&[(4000.0, -6.0), (200.0, 3.0)])
    }

    #[test]
    fn the_switch_names_its_two_sides_in_order() {
        assert_eq!(EqMode::ALL.map(EqMode::label), ["Sliders", "Points"]);
    }

    #[test]
    fn playing_points_need_the_graph_an_own_custom_curve_the_sliders_and_the_rest_is_free() {
        use EqMode::{Points, Sliders};
        for asked in EqMode::ALL {
            for (shown, wanted) in [
                (own(plays(EqChoice::Points)), Points),
                (follows(plays(EqChoice::Points)), Points),
                (own(plays(EqChoice::Custom)), Sliders),
                (follows(plays(EqChoice::Custom)), asked),
                (own(plays(ROCK)), asked),
                (follows(plays(ROCK)), asked),
            ] {
                assert_eq!(mode_shown(&shown, asked), wanted, "{shown:?} {asked:?}");
            }
        }
        assert_eq!(EqMode::default(), Sliders);
    }

    #[test]
    fn the_first_switch_turns_the_curve_into_points_and_a_later_one_plays_the_kept_ones() {
        let to_points = |shown, kept| switch_step(EqMode::Points, &shown, kept, None, FLAT);
        let none = EqPoints::default();
        let curve = [5, 0, 0, 0, -12, 0, 0, 0, 12, 1];
        let custom = EqSetting::default().with_curve(curve);
        let EqStep::SetPoints(set) = to_points(own(custom), none) else {
            panic!("the points are set");
        };
        for (slot, db) in curve.into_iter().enumerate() {
            let band = set.curve().bands[slot];
            assert_eq!(
                band.map(|band| band.db),
                (db != 0).then_some(db as f32),
                "{slot}"
            );
        }
        let all_ten = to_points(own(plays(ROCK)), none);
        let EqStep::SetPoints(rock) = all_ten else {
            panic!("the points are set");
        };
        assert_eq!(rock.0.iter().flatten().count(), BANDS);
        assert_eq!(to_points(own(plays(FLAT)), none), EqStep::SetPoints(none));

        let kept = EqStep::Pick(EqChip::Choice(EqChoice::Points));
        for choice in [ROCK, FLAT, EqChoice::Custom] {
            assert_eq!(to_points(own(plays(choice)), two_points()), kept);
        }
    }

    #[test]
    fn a_follower_without_kept_points_goes_on_following_in_the_graph() {
        for master in [FLAT, ROCK, EqChoice::Custom] {
            let shown = follows(plays(master));
            let step = switch_step(EqMode::Points, &shown, EqPoints::default(), None, master);
            assert_eq!(step, EqStep::Stay, "{master:?}");
        }
        let shown = follows(plays(ROCK));
        assert_eq!(graph_points(&shown), graph_points(&own(plays(ROCK))));
        assert!(!graph_points(&shown).is_empty());
    }

    #[test]
    fn a_follower_with_kept_points_gets_them_back_in_the_graph() {
        let mut last_slot = EqPoints::default();
        last_slot.0[BANDS - 1] = two_points().0[0];
        for master in [FLAT, ROCK, EqChoice::Custom] {
            for kept in [two_points(), last_slot] {
                let step = switch_step(EqMode::Points, &follows(plays(master)), kept, None, master);
                let wanted = EqStep::Pick(EqChip::Choice(EqChoice::Points));
                assert_eq!(step, wanted, "{master:?} {kept:?}");
            }
        }
    }

    #[test]
    fn back_to_the_sliders_plays_what_they_showed_before() {
        use EqChip::{Choice, Default as Follow};
        let back = |shown: &EqShown, sliders, master| {
            switch_step(EqMode::Sliders, shown, two_points(), sliders, master)
        };
        let custom = Choice(EqChoice::Custom);
        let with_points = own(EqSetting::default().with_points(two_points()));
        for (sliders, master, wanted) in [
            (None, FLAT, custom),
            (Some(custom), FLAT, custom),
            (Some(Choice(ROCK)), FLAT, Choice(ROCK)),
            (Some(Choice(EqChoice::Points)), FLAT, custom),
            (Some(Follow), ROCK, Follow),
            (Some(Follow), EqChoice::Custom, Follow),
            (Some(Follow), EqChoice::Points, custom),
        ] {
            assert_eq!(
                back(&with_points, sliders, master),
                EqStep::Pick(wanted),
                "{sliders:?} {master:?}"
            );
        }
        let follower = follows(EqSetting::default().with_points(two_points()));
        assert_eq!(
            back(&follower, Some(Follow), EqChoice::Points),
            EqStep::Pick(custom),
            "following would show the graph again"
        );
        for shown in [own(plays(ROCK)), follows(plays(ROCK))] {
            assert_eq!(back(&shown, None, ROCK), EqStep::Stay, "sliders show it");
        }
    }

    #[test]
    fn custom_is_the_own_points_in_the_graph_and_the_own_curve_with_the_sliders() {
        let custom = EqChip::Choice(EqChoice::Custom);
        let none = EqPoints::default();
        let rock = own(plays(ROCK));
        let step = |mode, shown: &EqShown, kept| chip_step(custom, mode, shown, kept);
        assert_eq!(
            step(EqMode::Points, &rock, two_points()),
            EqStep::Pick(EqChip::Choice(EqChoice::Points))
        );
        assert_eq!(
            step(EqMode::Points, &rock, none),
            EqStep::SetPoints(graph_points(&rock))
        );
        let playing = own(EqSetting::default().with_points(none));
        assert_eq!(step(EqMode::Points, &playing, none), EqStep::Stay);
        for kept in [none, two_points()] {
            assert_eq!(step(EqMode::Sliders, &rock, kept), EqStep::Pick(custom));
        }
        for mode in EqMode::ALL {
            for chip in [EqChip::Default, EqChip::Choice(ROCK)] {
                assert_eq!(chip_step(chip, mode, &rock, none), EqStep::Pick(chip));
            }
        }
    }

    #[test]
    fn the_graph_shows_the_points_that_play_with_their_slots() {
        let mut gap = two_points();
        gap.0[7] = gap.0[0].take();
        for shown in [own, follows] {
            assert_eq!(
                graph_points(&shown(EqSetting::default().with_points(gap))),
                gap
            );
        }
        let none = EqShown {
            bands: [3; BANDS],
            ..own(EqSetting::default().with_points(EqPoints::default()))
        };
        assert!(graph_points(&none).is_empty(), "not the sliders' curve");
    }

    #[test]
    fn a_state_from_before_the_last_change_waits_until_it_is_no_echo() {
        let states: Vec<EqPoints> = (0..4).map(|db| points(&[(200.0, db as f32)])).collect();
        let (before, last) = (states[0], states[3]);
        let ms = Duration::from_millis;
        assert!(takes_over(before, None, false), "nothing was set here");
        // The service's states in any order, also the newest first.
        for order in [[0, 1, 2, 3], [3, 0, 2, 1], [2, 3, 1, 0]] {
            for (step, index) in order.into_iter().enumerate() {
                let ago = ms(step as u64 * 100);
                let shows = takes_over(states[index], Some((last, ago)), false);
                assert_eq!(shows, index == 3, "{order:?} {index}");
            }
        }
        for (ago, shows) in [
            (ECHO_HOLD - ms(1), false),
            (ECHO_HOLD, true),
            (ECHO_HOLD + ms(1), true),
        ] {
            assert_eq!(takes_over(before, Some((last, ago)), false), shows);
            assert!(takes_over(last, Some((last, ago)), false));
        }
        assert!(
            takes_over(before, Some((last, Duration::ZERO)), true),
            "a failed tap put it back"
        );
    }

    #[test]
    fn a_preset_of_points_needs_the_graph_and_one_of_sliders_shows_in_either() {
        for asked in EqMode::ALL {
            for shown in [own, follows] {
                assert_eq!(mode_shown(&shown(plays(desk())), asked), EqMode::Points);
                assert_eq!(mode_shown(&shown(plays(night())), asked), asked);
            }
        }
        let EqChoice::Saved(saved) = desk() else {
            panic!("a preset");
        };
        assert_eq!(graph_points(&own(plays(desk()))), saved.curve.points());
        let gains = graph_points(&own(plays(night()))).curve();
        assert_eq!(gains.bands[1].map(|band| band.db), Some(4.0));
    }

    #[test]
    fn custom_under_a_users_preset_is_the_own_curve_of_the_mode_asked_for() {
        let custom = EqChip::Choice(EqChoice::Custom);
        let own_points = EqStep::Pick(EqChip::Choice(EqChoice::Points));
        for shown in [own, follows] {
            for preset in [night(), desk()] {
                let shown = shown(plays(preset));
                let step = |asked, kept| chip_step(custom, asked, &shown, kept);
                for kept in [EqPoints::default(), two_points()] {
                    assert_eq!(step(EqMode::Sliders, kept), EqStep::Pick(custom));
                }
                assert_eq!(step(EqMode::Points, two_points()), own_points);
                assert_eq!(
                    step(EqMode::Points, EqPoints::default()),
                    EqStep::SetPoints(graph_points(&shown)),
                    "none kept: what plays"
                );
            }
        }
        // Own points that play are the graph's, whatever was asked for.
        let playing = own(EqSetting::default().with_points(two_points()));
        let step = chip_step(custom, EqMode::Sliders, &playing, two_points());
        assert_eq!(step, EqStep::Stay);
    }

    #[test]
    fn a_pick_keeps_the_mode_asked_for_and_the_way_back_to_the_sliders() {
        use EqMode::{Points, Sliders};
        let (rock, vocal) = (EqChip::Choice(ROCK), EqPreset::Vocal);
        let (night, desk) = (night(), desk());
        let view = |asked, sliders| EqView {
            asked,
            sliders,
            origin: Some(7),
        };
        let with_points = own(EqSetting::default().with_points(two_points()));
        for (chip, shown, before, wanted) in [
            // From the sliders to a preset of points, and on to another chip.
            (
                desk,
                own(plays(ROCK)),
                view(Sliders, None),
                view(Sliders, Some(rock)),
            ),
            (
                desk,
                follows(plays(FLAT)),
                view(Sliders, Some(rock)),
                view(Sliders, Some(EqChip::Default)),
            ),
            (
                night,
                own(plays(desk)),
                view(Sliders, Some(rock)),
                view(Sliders, Some(rock)),
            ),
            (
                desk,
                own(plays(desk)),
                view(Sliders, Some(rock)),
                view(Sliders, Some(rock)),
            ),
            // No graph is needed: nothing to come back from.
            (
                night,
                own(plays(ROCK)),
                view(Sliders, None),
                view(Sliders, None),
            ),
            (
                vocal.into(),
                own(plays(ROCK)),
                view(Sliders, None),
                view(Sliders, None),
            ),
            // From the graph, own points asked for it.
            (night, with_points, view(Sliders, None), view(Points, None)),
            (
                desk,
                own(plays(ROCK)),
                view(Points, None),
                view(Points, None),
            ),
        ] {
            let now = view_after_pick(EqChip::Choice(chip), &shown, before);
            assert_eq!(now, wanted, "{chip:?} from {shown:?}");
        }
        let follow = view_after_pick(EqChip::Default, &own(plays(ROCK)), view(Sliders, None));
        assert_eq!(follow, view(Sliders, None));
    }

    #[test]
    fn the_switch_leaves_a_preset_of_points_for_what_the_sliders_showed() {
        use EqChip::{Choice, Default as Follow};
        let back = |shown: EqShown, sliders, master| {
            switch_step(EqMode::Sliders, &shown, two_points(), sliders, master)
        };
        let custom = Choice(EqChoice::Custom);
        for (sliders, master, wanted) in [
            (None, FLAT, custom),
            (Some(Choice(ROCK)), FLAT, Choice(ROCK)),
            (Some(Choice(night())), FLAT, Choice(night())),
            (Some(Choice(desk())), FLAT, custom),
            (Some(Follow), night(), Follow),
            (Some(Follow), desk(), custom),
        ] {
            let step = back(own(plays(desk())), sliders, master);
            assert_eq!(step, EqStep::Pick(wanted), "{sliders:?} {master:?}");
        }
        assert_eq!(back(own(plays(night())), None, FLAT), EqStep::Stay);
    }
}
