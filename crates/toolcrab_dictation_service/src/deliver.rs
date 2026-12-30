//! What a finished dictation does with its text: nothing, copy, or copy and paste.

use toolcrab_platform::AppId;

use super::dictation::Dictation;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Only a notice.
    Nothing,
    Copy,
    /// Copy, then send the paste keys.
    CopyAndPaste,
}

/// What the system looks like when the dictation is done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moment {
    /// The app in front now; `None` when unknown.
    pub frontmost: Option<AppId>,
    /// Toolcrab itself is the active app.
    pub toolcrab_active: bool,
    /// Pasting is offered here and allowed.
    pub can_paste: bool,
}

/// A recovered or empty dictation, or `copy` off: nothing. Else copy, and also paste when
/// `auto_paste` is on, pasting is possible, the app in front at the start is known and is
/// still in front, and Toolcrab is not the active app.
pub fn decide(dictation: &Dictation, copy: bool, auto_paste: bool, now: &Moment) -> Delivery {
    if dictation.recovered || dictation.text.trim().is_empty() || !copy {
        return Delivery::Nothing;
    }
    let front = now.frontmost.as_ref();
    let takes = |app| takes_keys(app, front, now.toolcrab_active);
    if auto_paste && now.can_paste && dictation.app.as_ref().is_some_and(takes) {
        Delivery::CopyAndPaste
    } else {
        Delivery::Copy
    }
}

/// `app` gets the keys sent now: it is in front, `front`, and Toolcrab is not active.
pub fn takes_keys(app: &AppId, front: Option<&AppId>, toolcrab_active: bool) -> bool {
    front == Some(app) && !toolcrab_active
}

/// The keys of a paste for `target` must not go out now ([`takes_keys`] says no). Never for no
/// `target` (a paste into whatever is in front) nor for an unknown `front`, which some Wayland
/// sessions never tell.
pub fn turned_away(target: Option<&AppId>, front: Option<&AppId>, toolcrab_active: bool) -> bool {
    target.is_some_and(|app| front.is_some() && !takes_keys(app, front, toolcrab_active))
}

/// A paste on its way, and the Enter of a paste-and-send after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    /// When `phase` is due.
    pub at: u64,
    pub phase: Phase,
    /// The app the keys are for ([`turned_away`]); `None`: whatever app is in front.
    pub target: Option<AppId>,
    /// The dictation whose paste is stamped once delivered ([`Dictation::pasted_at`]); `None`:
    /// none.
    pub dictation: Option<String>,
    /// `dictation` gets [`crate::tags::PROMPT`] too; else it is stamped only when it has the tag
    /// already.
    pub tag: bool,
    /// An Enter follows the paste.
    pub send: bool,
    /// From review: how it ends shows there.
    pub review: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The target was asked at `since` to come to the front; looked at every
    /// [`crate::PASTE_DELAY_MS`].
    Activating {
        since: u64,
    },
    Paste,
    Enter,
    /// The keys of the paste, or its Enter when `enter`, were asked for and their answer is
    /// awaited ([`crate::Outlet::paste`]); [`Pending::at`] is when it counts as no.
    Answer {
        enter: bool,
    },
}

/// Why a dictation was only copied although it was to be pasted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotPasted {
    /// The system does not let Toolcrab send the paste keys (Accessibility on macOS).
    NoAccess,
    /// The app the dictation started in is not in front any more, or it is unknown.
    AppChanged,
}

/// Why [`decide`] copies without pasting while a paste is wanted (`auto_paste` on where the
/// session offers it). `None` when it pastes, when no paste is wanted, and for a dictation without
/// an app ([`Dictation::app`]) while Toolcrab is in front: there is nothing to paste into. Without
/// an app it is never [`NotPasted::NoAccess`]: the access would not make it paste.
///
/// Decision record: `docs/adr/0076-dictation-delivery.md`.
pub fn not_pasted(dictation: &Dictation, auto_paste: bool, now: &Moment) -> Option<NotPasted> {
    if !auto_paste {
        return None;
    }
    let Some(app) = &dictation.app else {
        return (!now.toolcrab_active).then_some(NotPasted::AppChanged);
    };
    if !now.can_paste {
        Some(NotPasted::NoAccess)
    } else if takes_keys(app, now.frontmost.as_ref(), now.toolcrab_active) {
        None
    } else {
        Some(NotPasted::AppChanged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::State;
    use crate::testing::in_state;

    fn app(name: &str) -> Option<AppId> {
        Some(AppId::bundle(name))
    }

    #[test]
    fn the_full_truth_table() {
        let apps = [None, app("a"), app("b")];
        let mut counts = [0usize; 3];
        for recovered in [false, true] {
            for text in ["", "  ", "Hi."] {
                for copy in [false, true] {
                    for auto_paste in [false, true] {
                        for can_paste in [false, true] {
                            for toolcrab_active in [false, true] {
                                for start in &apps {
                                    for front in &apps {
                                        let mut d = in_state(State::Done);
                                        d.recovered = recovered;
                                        d.text = text.into();
                                        d.app = start.clone();
                                        let moment = Moment {
                                            frontmost: front.clone(),
                                            toolcrab_active,
                                            can_paste,
                                        };
                                        let got = decide(&d, copy, auto_paste, &moment);
                                        let nothing = recovered || text.trim().is_empty() || !copy;
                                        let paste = auto_paste
                                            && can_paste
                                            && start.is_some()
                                            && start == front
                                            && !toolcrab_active;
                                        let want = match (nothing, paste) {
                                            (true, _) => Delivery::Nothing,
                                            (false, false) => Delivery::Copy,
                                            (false, true) => Delivery::CopyAndPaste,
                                        };
                                        assert_eq!(
                                            got, want,
                                            "{recovered} {text:?} {copy} {auto_paste} {can_paste} {toolcrab_active} {start:?} {front:?}"
                                        );
                                        counts[want as usize] += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(counts.iter().sum::<usize>(), 864);
        assert_eq!(counts[Delivery::CopyAndPaste as usize], 2);
        assert_eq!(counts[Delivery::Copy as usize], 2 * 2 * 2 * 9 - 2);
    }

    #[test]
    fn one_switch_at_a_time_turns_a_paste_into_a_copy_or_nothing() {
        let mut d = in_state(State::Done);
        d.text = "Hi.".into();
        let moment = Moment {
            frontmost: d.app.clone(),
            toolcrab_active: false,
            can_paste: true,
        };
        assert_eq!(decide(&d, true, true, &moment), Delivery::CopyAndPaste);
        assert_eq!(decide(&d, true, false, &moment), Delivery::Copy);
        assert_eq!(decide(&d, false, true, &moment), Delivery::Nothing);
        let other = |change: fn(&mut Moment)| {
            let mut moment = moment.clone();
            change(&mut moment);
            decide(&d, true, true, &moment)
        };
        assert_eq!(other(|m| m.can_paste = false), Delivery::Copy);
        assert_eq!(other(|m| m.toolcrab_active = true), Delivery::Copy);
        assert_eq!(other(|m| m.frontmost = None), Delivery::Copy);
        assert_eq!(other(|m| m.frontmost = app("other")), Delivery::Copy);
        let mut unknown = d.clone();
        unknown.app = None;
        let none_front = Moment {
            frontmost: None,
            ..moment.clone()
        };
        assert_eq!(
            decide(&unknown, true, true, &none_front),
            Delivery::Copy,
            "two unknown apps are not the same app"
        );
        let mut recovered = d.clone();
        recovered.recovered = true;
        assert_eq!(decide(&recovered, true, true, &moment), Delivery::Nothing);
    }
    #[test]
    fn keys_for_an_app_are_turned_away_only_when_another_known_app_or_toolcrab_is_in_front() {
        let (a, b) = (app("a"), app("b"));
        for target in [None, a.as_ref()] {
            for front in [None, a.as_ref(), b.as_ref()] {
                for toolcrab_active in [false, true] {
                    let away = turned_away(target, front, toolcrab_active);
                    let want =
                        target.is_some() && front.is_some() && (front != target || toolcrab_active);
                    assert_eq!(away, want, "{target:?} {front:?} {toolcrab_active}");
                }
            }
        }
        assert!(
            !turned_away(a.as_ref(), a.as_ref(), false),
            "still in front"
        );
        assert!(turned_away(a.as_ref(), b.as_ref(), false), "another app");
        assert!(
            turned_away(a.as_ref(), a.as_ref(), true),
            "Toolcrab came to the front"
        );
        assert!(
            !turned_away(a.as_ref(), None, true),
            "front unknown: as before"
        );
        assert!(
            !turned_away(None, b.as_ref(), false),
            "a paste into whatever is in front"
        );
    }

    #[test]
    fn a_wanted_paste_that_does_not_happen_has_a_reason() {
        let mut d = in_state(State::Done);
        d.text = "Hi.".into();
        d.app = app("a");
        let at = |front: Option<AppId>, toolcrab_active: bool, can_paste: bool| Moment {
            frontmost: front,
            toolcrab_active,
            can_paste,
        };
        let why = |auto_paste, moment: Moment| not_pasted(&d, auto_paste, &moment);
        assert_eq!(why(true, at(app("a"), false, true)), None, "it pastes");
        assert_eq!(
            why(false, at(app("b"), false, false)),
            None,
            "no paste wanted: nothing to explain"
        );
        assert_eq!(
            why(true, at(app("a"), false, false)),
            Some(NotPasted::NoAccess)
        );
        assert_eq!(
            why(true, at(app("b"), false, false)),
            Some(NotPasted::NoAccess),
            "the missing access is the reason to fix first"
        );
        assert_eq!(
            why(true, at(app("b"), false, true)),
            Some(NotPasted::AppChanged)
        );
        assert_eq!(
            why(true, at(app("b"), true, true)),
            Some(NotPasted::AppChanged),
            "the user went to Toolcrab"
        );
        assert_eq!(
            why(true, at(None, false, true)),
            Some(NotPasted::AppChanged)
        );
        assert_eq!(
            why(true, at(app("a"), true, true)),
            Some(NotPasted::AppChanged),
            "Toolcrab came to the front while the app was read"
        );
        assert_eq!(
            why(true, at(app("a"), true, false)),
            Some(NotPasted::NoAccess)
        );
    }

    #[test]
    fn without_a_start_app_the_reason_is_never_the_access_and_none_with_toolcrab_in_front() {
        let mut d = in_state(State::Done);
        (d.text, d.app) = ("Hi.".into(), None);
        for frontmost in [None, app("a"), app("dev.toolcrab")] {
            for toolcrab_active in [false, true] {
                for can_paste in [false, true] {
                    let moment = Moment {
                        frontmost: frontmost.clone(),
                        toolcrab_active,
                        can_paste,
                    };
                    let want = (!toolcrab_active).then_some(NotPasted::AppChanged);
                    assert_eq!(not_pasted(&d, true, &moment), want, "{moment:?}");
                    assert_eq!(not_pasted(&d, false, &moment), None, "{moment:?}");
                }
            }
        }
    }

    #[test]
    fn every_copy_instead_of_a_wanted_paste_has_a_reason_unless_there_is_nothing_to_paste_into() {
        for start in [None, app("a"), app("b")] {
            for front in [None, app("a"), app("b")] {
                for toolcrab_active in [false, true] {
                    for can_paste in [false, true] {
                        let mut d = in_state(State::Done);
                        (d.text, d.app) = ("Hi.".into(), start.clone());
                        let moment = Moment {
                            frontmost: front.clone(),
                            toolcrab_active,
                            can_paste,
                        };
                        let pasted = decide(&d, true, true, &moment) == Delivery::CopyAndPaste;
                        let nowhere = start.is_none() && toolcrab_active;
                        assert_eq!(
                            not_pasted(&d, true, &moment).is_none(),
                            pasted || nowhere,
                            "{start:?} {front:?} {toolcrab_active} {can_paste}"
                        );
                    }
                }
            }
        }
    }
}
