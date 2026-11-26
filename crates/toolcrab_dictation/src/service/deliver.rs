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

/// What the system looks like when the dictation is done, read from the `Outlet`.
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
    let same_app = dictation.app.is_some() && dictation.app == now.frontmost;
    if auto_paste && now.can_paste && same_app && !now.toolcrab_active {
        Delivery::CopyAndPaste
    } else {
        Delivery::Copy
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::dictation::State;
    use crate::service::dictation::tests::in_state;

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
        // 2 × 3 × 2 × 2 × 2 × 2 × 3 × 3 rows; only "Hi." from a known app, still in front,
        // with every switch on and Toolcrab in the back pastes: 2 apps.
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
}
