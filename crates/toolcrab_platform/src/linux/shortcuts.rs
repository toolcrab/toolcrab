//! The text and state rules of the portal's GlobalShortcuts
//! (<https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.GlobalShortcuts.html>),
//! as plain Rust so they are tested on every OS.

use super::awake::InterfaceSeen;
use crate::{Hotkey, HotkeyBinding, HotkeyRequest, HotkeysState, Key, Support};

/// Why a double-tap hotkey ([`Key::Twice`]) has no key here.
pub const NO_DOUBLE_TAP: &str = "the desktop has no double-tap hotkeys";

/// `hotkey` as a `preferred_trigger`: upper-case modifiers, then an xkb keysym name, joined by
/// `+` (`CTRL+ALT+v`). The GNOME portal turns any other spelling into "disabled". `None` for a
/// double tap, which the portal cannot express.
pub fn preferred_trigger(hotkey: &Hotkey) -> Option<String> {
    let modifiers = hotkey.modifiers;
    let mut parts: Vec<String> = [
        (modifiers.control, "CTRL"),
        (modifiers.option, "ALT"),
        (modifiers.shift, "SHIFT"),
        (modifiers.command, "LOGO"),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .map(|(_, name)| name.to_string())
    .collect();
    parts.push(match hotkey.key {
        Key::Letter(letter) => letter.to_string(),
        Key::Digit(digit) => digit.to_string(),
        Key::Function(number) => format!("F{number}"),
        Key::Space => "space".into(),
        Key::Escape => "Escape".into(),
        Key::Twice(..) => return None,
    });
    Some(parts.join("+"))
}

/// `bindings` with each request that asks for a double tap and got no key from the desktop
/// failed with [`NO_DOUBLE_TAP`]; a key the user picked in the desktop's dialog stays.
pub fn refuse_double_taps(
    requests: &[HotkeyRequest],
    bindings: Vec<(&'static str, HotkeyBinding)>,
) -> Vec<(&'static str, HotkeyBinding)> {
    bindings
        .into_iter()
        .map(|(id, binding)| {
            let twice = requests.iter().any(|request| {
                request.id == id
                    && request
                        .preferred
                        .is_some_and(|hotkey| matches!(hotkey.key, Key::Twice(..)))
            });
            if twice && binding == HotkeyBinding::Unassigned {
                let message = NO_DOUBLE_TAP.to_string();
                (
                    id,
                    HotkeyBinding::Failed {
                        message,
                        taken: false,
                    },
                )
            } else {
                (id, binding)
            }
        })
        .collect()
}

/// The key a `trigger_description` names, for showing: `Press <Control><Alt>v` gives
/// `Ctrl+Alt+V`. Text that holds no accelerator is shown as the desktop wrote it; a blank one
/// is no key (`None`).
pub fn shown_key(trigger_description: &str) -> Option<String> {
    let text = trigger_description.trim();
    let mut words = text.split_whitespace();
    let last = words.next_back()?;
    let has_prefix = words.next().is_some();
    match accelerator(last) {
        Some((modifiers, key)) if has_prefix || !modifiers.is_empty() => Some(
            modifiers
                .into_iter()
                .chain([key])
                .collect::<Vec<_>>()
                .join("+"),
        ),
        _ => Some(text.to_string()),
    }
}

/// A GTK accelerator (`<Control><Alt>v`) as display names of its modifiers and its key.
fn accelerator(text: &str) -> Option<(Vec<String>, String)> {
    let mut rest = text;
    let mut modifiers = Vec::new();
    while let Some(after) = rest.strip_prefix('<') {
        let (name, tail) = after.split_once('>')?;
        modifiers.push(modifier_name(name));
        rest = tail;
    }
    if rest.is_empty() || rest.contains(['<', '>']) {
        return None;
    }
    let mut chars = rest.chars();
    let first = chars.next()?;
    let key = first.to_uppercase().chain(chars).collect();
    Some((modifiers, key))
}

fn modifier_name(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "control" | "ctrl" | "primary" => "Ctrl".into(),
        "alt" | "mod1" => "Alt".into(),
        "shift" => "Shift".into(),
        "super" | "mod4" | "logo" => "Super".into(),
        _ => name.into(),
    }
}

/// Per id of `ids`, its binding from what the desktop assigned (`(id, trigger_description)`):
/// an id the desktop left out, or with a blank description, has no key. Ids the app did not
/// ask for are ignored.
pub fn bindings(
    ids: &[&'static str],
    assigned: &[(&str, &str)],
) -> Vec<(&'static str, HotkeyBinding)> {
    ids.iter()
        .map(|id| {
            let found = assigned.iter().find(|(known, _)| known == id);
            (*id, binding(found.map(|(_, description)| *description)))
        })
        .collect()
}

/// `current` with the ids a `ShortcutsChanged` names (`(id, trigger_description)`) replaced;
/// the signal may name only the changed ones, so the others stay.
pub fn merged(
    current: &[(&'static str, HotkeyBinding)],
    changed: &[(&str, &str)],
) -> Vec<(&'static str, HotkeyBinding)> {
    current
        .iter()
        .map(
            |(id, now)| match changed.iter().find(|(known, _)| known == id) {
                Some((_, description)) => (*id, binding(Some(description))),
                None => (*id, now.clone()),
            },
        )
        .collect()
}

fn binding(trigger_description: Option<&str>) -> HotkeyBinding {
    match trigger_description.and_then(shown_key) {
        Some(shown) => HotkeyBinding::Active { shown: Some(shown) },
        None => HotkeyBinding::Unassigned,
    }
}

/// The D-Bus error name of a request the user cancelled, sent by some portals in place of a
/// response.
const PORTAL_CANCELLED: &str = "org.freedesktop.portal.Error.Cancelled";

/// Why setting up the shortcuts stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure<'a> {
    /// The portal has no GlobalShortcuts interface.
    NoInterface,
    /// A request ended without success: the user cancelled the dialog (the GNOME portal
    /// answers 2, "other", for that).
    Dismissed,
    /// Any other error, by its text.
    Error(&'a str),
}

pub fn state_after(failure: Failure) -> HotkeysState {
    match failure {
        Failure::NoInterface => HotkeysState::Unsupported,
        Failure::Dismissed => HotkeysState::Cancelled,
        Failure::Error(text) if text.contains(PORTAL_CANCELLED) => HotkeysState::Cancelled,
        // The host registry's answer for an app id without an installed `.desktop` file.
        Failure::Error(text) if text.contains("App info not found") => {
            HotkeysState::DesktopFileMissing
        }
        Failure::Error(text) => HotkeysState::Failed(text.to_string()),
    }
}

/// Whether hotkeys are offered, told from what the bus says of the portal's GlobalShortcuts: the
/// rule of [`super::awake::support`] with nothing to fall back to. A portal not running yet, or
/// one of which nothing certain is known, counts: the registration then says why it fails
/// ([`HotkeysState::Unsupported`], [`HotkeysState::Failed`]).
pub fn hotkeys_support(seen: InterfaceSeen) -> Support {
    super::awake::support(seen, false)
}

/// Whether a connection that ended in `state` is tried once more after a pause: a portal that
/// is still starting fails or lacks the interface for a moment; a missing `.desktop` file stays.
pub fn retries(state: &HotkeysState) -> bool {
    matches!(state, HotkeysState::Failed(_) | HotkeysState::Unsupported)
}

/// A sign from the session bus that the portal's hotkeys may have stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortalSign {
    /// The portal's bus name has a new owner, empty when the portal is gone.
    OwnerChanged { new_owner: String },
    /// The portal closed a session of the hotkeys' connection.
    SessionClosed,
    /// The connection's signals ended: it broke.
    SignalsEnded,
}

/// What a sign from the session bus does to the hotkeys of the current connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterSign {
    Keep,
    /// The hotkeys stopped or never bound for a passing reason: a new connection binds them
    /// again now.
    Lost,
    /// The connection broke or its portal is gone after the user's refusal or a lasting failure:
    /// the state stays, and the next bind the user asks for connects anew.
    Stale,
}

/// What `sign` does to the hotkeys of the current connection. `current`: the sign came from
/// the current connection, not one already replaced; `owner`: the portal that connection talks
/// to; `last_bind`: the state its last bind ended in. A restarted portal forgets every session,
/// so any other owner counts. A new connection binds by itself after bound hotkeys
/// ([`HotkeysState::Ready`]) stopped, and after a [`HotkeysState::Failed`] bind once the portal
/// restarted or the connection broke (a portal still starting at login fails a bind). A user's
/// Cancel never binds again by itself, nor does a session closed after a failed bind: either
/// would reopen the dialog without end.
pub fn after_sign(
    sign: &PortalSign,
    current: bool,
    owner: Option<&str>,
    last_bind: &HotkeysState,
) -> AfterSign {
    if !current {
        return AfterSign::Keep;
    }
    let bound = matches!(last_bind, HotkeysState::Ready);
    let connection_gone = match sign {
        PortalSign::OwnerChanged { new_owner } => owner != Some(new_owner.as_str()),
        PortalSign::SessionClosed if bound => return AfterSign::Lost,
        PortalSign::SessionClosed => return AfterSign::Keep,
        PortalSign::SignalsEnded => true,
    };
    let rebinds = bound || matches!(last_bind, HotkeysState::Failed(_));
    match (connection_gone, rebinds) {
        (false, _) => AfterSign::Keep,
        (true, true) => AfterSign::Lost,
        (true, false) => AfterSign::Stale,
    }
}

/// Where the user changes the keys the desktop assigned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeySetup {
    /// The portal's own dialog: `ConfigureShortcuts`, since version 2 of the interface.
    Portal,
    /// The desktop's settings page, opened by `program` with `args`.
    Program {
        program: &'static str,
        args: Vec<String>,
    },
}

/// GNOME's Settings on the app's page under Apps (its "Global Shortcuts" row is there).
const GNOME_SETTINGS: &str = "gnome-control-center";
/// KDE's System Settings; its Shortcuts page lists the portal's keys per app.
const KDE_SETTINGS: &str = "systemsettings";

/// Where `desktop`'s portal with GlobalShortcuts `version` lets the app `app_id` change its
/// keys; `installed` says whether a program is on `PATH`. `None`: nowhere the app can open.
pub fn hotkey_setup(
    version: u32,
    desktop: &super::session::Desktop,
    app_id: &str,
    installed: impl Fn(&str) -> bool,
) -> Option<HotkeySetup> {
    use super::session::Desktop;
    if version >= 2 {
        return Some(HotkeySetup::Portal);
    }
    let (program, args) = match desktop {
        Desktop::Gnome => (GNOME_SETTINGS, vec!["applications".into(), app_id.into()]),
        Desktop::Kde => (KDE_SETTINGS, vec!["kcm_keys".into()]),
        Desktop::Wlroots | Desktop::Other(_) | Desktop::Unknown => return None,
    };
    installed(program).then_some(HotkeySetup::Program { program, args })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(new_owner: &str) -> PortalSign {
        PortalSign::OwnerChanged {
            new_owner: new_owner.to_owned(),
        }
    }

    /// The states a bind ends in other than `Ready`.
    fn not_bound() -> [HotkeysState; 4] {
        [
            HotkeysState::Cancelled,
            HotkeysState::Failed("Session closed".into()),
            HotkeysState::Unsupported,
            HotkeysState::DesktopFileMissing,
        ]
    }

    #[test]
    fn a_restarted_or_vanished_portal_loses_bound_hotkeys() {
        let owner = Some(":1.40");
        let ready = &HotkeysState::Ready;
        assert_eq!(after_sign(&to(""), true, owner, ready), AfterSign::Lost);
        assert_eq!(
            after_sign(&to(":1.77"), true, owner, ready),
            AfterSign::Lost
        );
        assert_eq!(
            after_sign(&to(":1.77"), true, None, ready),
            AfterSign::Lost,
            "owner unknown"
        );
        assert_eq!(
            after_sign(&to(":1.40"), true, owner, ready),
            AfterSign::Keep,
            "the same portal keeps its sessions"
        );
    }

    #[test]
    fn a_closed_session_loses_the_hotkeys_only_after_a_bind_that_worked() {
        let closed = &PortalSign::SessionClosed;
        assert_eq!(
            after_sign(closed, true, Some(":1.4"), &HotkeysState::Ready),
            AfterSign::Lost
        );
        for state in not_bound() {
            assert_eq!(
                after_sign(closed, true, Some(":1.4"), &state),
                AfterSign::Keep,
                "the portal closes the session of a {state:?} bind; no new dialog"
            );
        }
    }

    /// The states a bind ends in that only the user's next bind changes.
    fn refused() -> [HotkeysState; 3] {
        [
            HotkeysState::Cancelled,
            HotkeysState::Unsupported,
            HotkeysState::DesktopFileMissing,
        ]
    }

    #[test]
    fn a_portal_restart_after_a_denial_waits_for_the_user() {
        for state in refused() {
            assert_eq!(
                after_sign(&to(":1.77"), true, Some(":1.40"), &state),
                AfterSign::Stale,
                "{state:?}"
            );
            assert_eq!(
                after_sign(&to(""), true, Some(":1.40"), &state),
                AfterSign::Stale
            );
        }
        for state in not_bound() {
            assert_eq!(
                after_sign(&to(":1.40"), true, Some(":1.40"), &state),
                AfterSign::Keep,
                "{state:?}: the same portal"
            );
        }
    }

    #[test]
    fn a_failed_bind_binds_again_once_the_portal_restarted_or_the_connection_broke() {
        let failed = &HotkeysState::Failed("Portal request failed: no session".into());
        for sign in [to(":1.77"), to(""), PortalSign::SignalsEnded] {
            assert_eq!(
                after_sign(&sign, true, Some(":1.40"), failed),
                AfterSign::Lost,
                "{sign:?}"
            );
        }
        assert_eq!(
            after_sign(&to(":1.77"), true, None, failed),
            AfterSign::Lost,
            "owner unknown"
        );
        assert_eq!(
            after_sign(&PortalSign::SessionClosed, true, Some(":1.40"), failed),
            AfterSign::Keep,
            "its own closed session alone: no new dialog"
        );
        assert_eq!(
            after_sign(&to(":1.77"), false, Some(":1.40"), failed),
            AfterSign::Keep,
            "a replaced connection"
        );
    }

    #[test]
    fn a_cancel_the_portal_sends_as_an_error_is_a_cancel() {
        let cancelled = "Portal request failed: org.freedesktop.portal.Error.Cancelled: closed";
        let state = state_after(Failure::Error(cancelled));
        assert_eq!(state, HotkeysState::Cancelled);
        assert_eq!(
            after_sign(&to(":1.77"), true, Some(":1.40"), &state),
            AfterSign::Stale,
            "never binds by itself"
        );
        assert!(matches!(
            state_after(Failure::Error(
                "Portal request failed: org.freedesktop.portal.Error.Failed: x"
            )),
            HotkeysState::Failed(_)
        ));
    }

    #[test]
    fn a_broken_connection_loses_bound_hotkeys_and_drops_a_refused_one() {
        let ended = &PortalSign::SignalsEnded;
        assert_eq!(
            after_sign(ended, true, Some(":1.4"), &HotkeysState::Ready),
            AfterSign::Lost
        );
        for state in refused() {
            assert_eq!(
                after_sign(ended, true, Some(":1.4"), &state),
                AfterSign::Stale,
                "{state:?}"
            );
        }
    }

    #[test]
    fn signs_of_a_replaced_connection_change_nothing() {
        for sign in [to(""), PortalSign::SessionClosed, PortalSign::SignalsEnded] {
            for state in [HotkeysState::Ready, HotkeysState::Cancelled] {
                assert_eq!(
                    after_sign(&sign, false, Some(":1.4"), &state),
                    AfterSign::Keep,
                    "{sign:?} {state:?}"
                );
            }
        }
    }

    fn trigger(text: &str) -> String {
        preferred_trigger(&Hotkey::parse(text).unwrap().unwrap()).unwrap()
    }

    #[test]
    fn a_double_tap_is_never_sent_and_fails_unless_the_desktop_gave_a_key() {
        for text in ["opt+opt", "ctrl+ctrl", "shift+shift", "super+super"] {
            let hotkey = Hotkey::parse(text).unwrap().unwrap();
            assert_eq!(preferred_trigger(&hotkey), None, "{text}");
        }
        let request = |id, text: &str| HotkeyRequest {
            id,
            description: String::new(),
            preferred: Hotkey::parse(text).unwrap(),
        };
        let requests = [
            request("dictation", "ctrl+ctrl"),
            request("island", "opt+opt"),
            request("clipboard", "ctrl+alt+v"),
            request("open", ""),
        ];
        let picked = HotkeyBinding::Active {
            shown: Some("Ctrl+D".into()),
        };
        let bindings = vec![
            ("dictation", HotkeyBinding::Unassigned),
            ("island", picked.clone()),
            ("clipboard", HotkeyBinding::Unassigned),
            ("open", HotkeyBinding::Unassigned),
        ];
        assert_eq!(
            refuse_double_taps(&requests, bindings),
            [
                (
                    "dictation",
                    HotkeyBinding::Failed {
                        message: NO_DOUBLE_TAP.into(),
                        taken: false
                    }
                ),
                ("island", picked),
                ("clipboard", HotkeyBinding::Unassigned),
                ("open", HotkeyBinding::Unassigned),
            ]
        );
        assert!(refuse_double_taps(&[], Vec::new()).is_empty());
    }

    #[test]
    fn every_modifier_is_upper_case_in_a_fixed_order() {
        assert_eq!(trigger("ctrl+v"), "CTRL+v");
        assert_eq!(trigger("alt+v"), "ALT+v");
        assert_eq!(trigger("super+v"), "LOGO+v");
        assert_eq!(trigger("shift+f5"), "SHIFT+F5");
        assert_eq!(trigger("cmd+shift+opt+ctrl+v"), "CTRL+ALT+SHIFT+LOGO+v");
        assert_eq!(trigger("shift+alt+ctrl+v"), trigger("ctrl+alt+shift+v"));
        assert_eq!(trigger("ctrl+opt+cmd+i"), "CTRL+ALT+LOGO+i");
    }

    #[test]
    fn keys_use_xkb_keysym_names() {
        assert_eq!(trigger("ctrl+a"), "CTRL+a");
        assert_eq!(trigger("ctrl+z"), "CTRL+z");
        assert_eq!(
            trigger("ctrl+V"),
            "CTRL+v",
            "a letter is its lower-case keysym"
        );
        assert_eq!(trigger("ctrl+0"), "CTRL+0");
        assert_eq!(trigger("ctrl+9"), "CTRL+9");
        assert_eq!(trigger("f1"), "F1", "a function key may stand alone");
        assert_eq!(trigger("f12"), "F12");
        assert_eq!(trigger("f20"), "F20");
        assert_eq!(trigger("ctrl+space"), "CTRL+space");
    }

    #[test]
    fn the_gnome_description_is_shown_as_a_key() {
        assert_eq!(
            shown_key("Press <Control><Alt>v").as_deref(),
            Some("Ctrl+Alt+V")
        );
        assert_eq!(
            shown_key("Press <Shift><Super>F5").as_deref(),
            Some("Shift+Super+F5")
        );
        assert_eq!(
            shown_key("Press <Primary>space").as_deref(),
            Some("Ctrl+Space")
        );
        assert_eq!(shown_key("Press F5").as_deref(), Some("F5"));
        assert_eq!(
            shown_key("Drücken Sie <Control>1").as_deref(),
            Some("Ctrl+1"),
            "a translated prefix"
        );
        assert_eq!(
            shown_key("<Hyper>comma").as_deref(),
            Some("Hyper+Comma"),
            "an unknown modifier keeps its name"
        );
    }

    #[test]
    fn a_description_without_an_accelerator_is_shown_as_written() {
        assert_eq!(shown_key("Disabled").as_deref(), Some("Disabled"));
        assert_eq!(shown_key("  Ctrl+Alt+V ").as_deref(), Some("Ctrl+Alt+V"));
        assert_eq!(
            shown_key("Press <Control>").as_deref(),
            Some("Press <Control>"),
            "modifiers without a key"
        );
        assert_eq!(
            shown_key("Press <Controlv").as_deref(),
            Some("Press <Controlv"),
            "an unclosed modifier"
        );
        assert_eq!(shown_key(""), None);
        assert_eq!(shown_key("   "), None);
    }

    #[test]
    fn an_id_the_desktop_left_out_has_no_key() {
        let ids = ["island", "clipboard", "audio"];
        let result = bindings(
            &ids,
            &[
                ("clipboard", "Press <Control><Alt>v"),
                ("audio", " "),
                ("stranger", "Press <Control>x"),
            ],
        );
        assert_eq!(
            result,
            [
                ("island", HotkeyBinding::Unassigned),
                (
                    "clipboard",
                    HotkeyBinding::Active {
                        shown: Some("Ctrl+Alt+V".into())
                    }
                ),
                ("audio", HotkeyBinding::Unassigned),
            ]
        );
        assert!(bindings(&[], &[("clipboard", "Press <Control>v")]).is_empty());
        assert_eq!(
            bindings(&["island"], &[]),
            [("island", HotkeyBinding::Unassigned)]
        );
    }

    #[test]
    fn a_change_replaces_only_the_ids_it_names() {
        let active = |key: &str| HotkeyBinding::Active {
            shown: Some(key.into()),
        };
        let now = vec![
            ("island", active("Ctrl+I")),
            ("clipboard", active("Ctrl+V")),
            ("audio", HotkeyBinding::Unassigned),
        ];
        let after = merged(
            &now,
            &[
                ("clipboard", ""),
                ("audio", "Press <Super>a"),
                ("stranger", "Press <Control>x"),
            ],
        );
        assert_eq!(
            after,
            [
                ("island", active("Ctrl+I")),
                ("clipboard", HotkeyBinding::Unassigned),
                ("audio", active("Super+A")),
            ]
        );
        assert_eq!(merged(&now, &[]), now, "an empty change keeps everything");
    }

    #[test]
    fn failures_map_to_states() {
        assert_eq!(state_after(Failure::NoInterface), HotkeysState::Unsupported);
        assert_eq!(state_after(Failure::Dismissed), HotkeysState::Cancelled);
        assert_eq!(
            state_after(Failure::Error(
                "Portal request failed: App info not found for 'org.toolcrab.Toolcrab.dev'"
            )),
            HotkeysState::DesktopFileMissing
        );
        assert_eq!(
            state_after(Failure::Error("NotAllowed: An app id is required")),
            HotkeysState::Failed("NotAllowed: An app id is required".into())
        );
        assert_eq!(
            state_after(Failure::Error("")),
            HotkeysState::Failed(String::new())
        );
    }

    #[test]
    fn hotkeys_are_absent_only_when_an_answer_says_so() {
        use crate::linux::awake::VersionUnread;
        use InterfaceSeen::*;

        const SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
        let unread = |name: Option<&str>, detail: &str| {
            let name = name.map(|name| format!("org.freedesktop.DBus.Error.{name}"));
            Running(Err(VersionUnread::told(
                SHORTCUTS,
                name.as_deref(),
                detail.into(),
            )))
        };
        let gone = "No such interface “org.freedesktop.portal.GlobalShortcuts”";
        for (seen, expected) in [
            (Missing, Support::Absent),
            (Startable, Support::Available),
            (Unknown, Support::Available),
            (Running(Ok(0)), Support::Absent),
            (Running(Ok(1)), Support::Available),
            (Running(Ok(2)), Support::Available),
            (unread(Some("ServiceUnknown"), "no name"), Support::Absent),
            (unread(Some("UnknownInterface"), "none"), Support::Absent),
            (unread(Some("InvalidArgs"), gone), Support::Absent),
            (
                unread(Some("InvalidArgs"), "a bad call"),
                Support::Available,
            ),
            (unread(Some("NoReply"), "it took long"), Support::Available),
            (unread(Some("AccessDenied"), gone), Support::Available),
            (unread(None, "not a number"), Support::Available),
        ] {
            assert_eq!(hotkeys_support(seen.clone()), expected, "{seen:?}");
        }
    }

    #[test]
    fn only_a_passing_failure_is_tried_again() {
        assert!(retries(&HotkeysState::Failed("ServiceUnknown".into())));
        assert!(
            retries(&HotkeysState::Unsupported),
            "a backend still loading"
        );
        assert!(!retries(&HotkeysState::DesktopFileMissing));
        assert!(!retries(&HotkeysState::Cancelled));
        assert!(!retries(&HotkeysState::Ready));
        assert!(!retries(&HotkeysState::Pending));
    }

    #[test]
    fn a_version_2_portal_opens_its_own_dialog_on_any_desktop() {
        use crate::linux::session::Desktop;
        let nothing = |_: &str| false;
        for desktop in [
            Desktop::Gnome,
            Desktop::Kde,
            Desktop::Wlroots,
            Desktop::Other("COSMIC".into()),
            Desktop::Unknown,
        ] {
            assert_eq!(
                hotkey_setup(2, &desktop, "org.toolcrab.Toolcrab", nothing),
                Some(HotkeySetup::Portal),
                "{desktop:?}"
            );
            assert_eq!(
                hotkey_setup(3, &desktop, "org.toolcrab.Toolcrab", nothing),
                Some(HotkeySetup::Portal),
                "a later version keeps the method"
            );
        }
    }

    #[test]
    fn a_version_1_portal_opens_the_desktops_page_when_its_program_is_installed() {
        use crate::linux::session::Desktop;
        let everything = |_: &str| true;
        assert_eq!(
            hotkey_setup(1, &Desktop::Gnome, "org.toolcrab.Toolcrab.dev", everything),
            Some(HotkeySetup::Program {
                program: "gnome-control-center",
                args: vec!["applications".into(), "org.toolcrab.Toolcrab.dev".into()],
            }),
            "the app's own page, by its id"
        );
        assert_eq!(
            hotkey_setup(1, &Desktop::Kde, "org.toolcrab.Toolcrab", everything),
            Some(HotkeySetup::Program {
                program: "systemsettings",
                args: vec!["kcm_keys".into()],
            })
        );
        let only_kde = |program: &str| program == "systemsettings";
        assert_eq!(
            hotkey_setup(1, &Desktop::Gnome, "org.toolcrab.Toolcrab", only_kde),
            None,
            "GNOME without its Settings: hidden"
        );
        assert_eq!(
            hotkey_setup(0, &Desktop::Kde, "org.toolcrab.Toolcrab", only_kde),
            Some(HotkeySetup::Program {
                program: "systemsettings",
                args: vec!["kcm_keys".into()],
            }),
            "a version the portal did not report is no version 2"
        );
    }

    #[test]
    fn a_version_1_portal_elsewhere_has_no_page_to_open() {
        use crate::linux::session::Desktop;
        let everything = |_: &str| true;
        for desktop in [
            Desktop::Wlroots,
            Desktop::Other("XFCE".into()),
            Desktop::Unknown,
        ] {
            assert_eq!(
                hotkey_setup(1, &desktop, "org.toolcrab.Toolcrab", everything),
                None,
                "{desktop:?}"
            );
        }
    }
}
