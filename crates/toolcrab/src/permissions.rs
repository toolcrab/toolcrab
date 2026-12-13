//! The permissions Toolcrab asks the system for, in one list: whether a feature that is on
//! needs each, how it reads now and how it is asked for. The island's warnings
//! (`attention::permission_items`), the General page's Permissions group and `toolcrab doctor`
//! are built from it; the dictation's setup steps read the same platform reads.

use gpui::App;
use toolcrab_platform::Permission;
use toolcrab_ui::feature::UiRegistry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Pasting for the user (Accessibility on macOS, the Remote Desktop portal on Linux).
    Accessibility,
    Microphone,
    /// The login entry, while the system's own switch keeps it from running.
    LaunchAtLogin,
    /// System notifications ("Timer done" with the island off).
    Notifications,
}

impl Need {
    pub const ALL: [Need; 4] = [
        Need::Accessibility,
        Need::Microphone,
        Need::LaunchAtLogin,
        Need::Notifications,
    ];

    /// Its id in an attention item's target (`Target::RequestPermission`).
    pub fn id(self) -> &'static str {
        match self {
            Need::Accessibility => "accessibility",
            Need::Microphone => "microphone",
            Need::LaunchAtLogin => "launch_at_login",
            Need::Notifications => "notifications",
        }
    }

    /// Whether the system `os` (`std::env::consts::OS`) has it to ask for at all.
    pub fn asked_on(self, os: &str) -> bool {
        match self {
            Need::Accessibility => matches!(os, "macos" | "linux"),
            Need::Microphone => matches!(os, "macos" | "windows"),
            Need::LaunchAtLogin => matches!(os, "macos" | "windows" | "linux"),
            Need::Notifications => os == "macos",
        }
    }

    pub fn from_id(id: &str) -> Option<Need> {
        Need::ALL.into_iter().find(|need| need.id() == id)
    }

    /// How it reads now; cheap enough for each redraw.
    pub fn state(self) -> Permission {
        match self {
            Need::Accessibility => toolcrab_platform::accessibility(),
            Need::Microphone => {
                Need::Microphone.listed(std::env::consts::OS, toolcrab_platform::microphone())
            }
            Need::LaunchAtLogin => crate::login_item::permission(),
            Need::Notifications => toolcrab_platform::notifications(),
        }
    }

    /// The platform's read `read` as the list shows it on `os`: a microphone that nothing blocks
    /// on a system that has switches for it (Windows' privacy switches on) is allowed. The
    /// dictation keeps the platform's read, since there a switch only explains a failed stream.
    pub fn listed(self, os: &str, read: Permission) -> Permission {
        match (self, read) {
            (Need::Microphone, Permission::NotNeeded) if self.asked_on(os) => Permission::Granted,
            _ => read,
        }
    }

    /// Asks for it (the system's prompt, a rewrite of the entry, else its settings pane) and
    /// redraws until the answer shows (`toolcrab_ui::permission`).
    pub fn request(self, cx: &mut App) {
        use toolcrab_ui::permission::{self, Asked};
        match self {
            Need::Accessibility => permission::ask(Asked::Accessibility, cx),
            Need::Microphone => permission::ask(Asked::Microphone, cx),
            Need::LaunchAtLogin => {
                permission::request(crate::login_item::request, crate::login_item::recheck, cx)
            }
            Need::Notifications => permission::request(
                toolcrab_platform::request_notification_permission,
                toolcrab_platform::notifications,
                cx,
            ),
        }
    }
}

/// A permission of the list as it reads now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub need: Need,
    pub state: Permission,
    /// A feature that is on uses it, so the Permissions group lists it.
    pub used: bool,
    /// A feature that is on needs it (start at login: the setting is on), so a missing one warns.
    pub needed: bool,
}

impl Entry {
    /// Listed in the Permissions group: this OS asks for it and something that is on uses it.
    pub fn shown(self) -> bool {
        self.used && self.state != Permission::NotNeeded
    }

    /// Warned about in the island: needed and not given. Notifications only once denied: the
    /// timer asks for them itself at its first "Timer done".
    pub fn warns(self) -> bool {
        match self.need {
            Need::Notifications => {
                self.needed && self.state == Permission::Missing { can_request: false }
            }
            _ => self.needed && self.state.is_missing(),
        }
    }
}

/// Every permission of the list now, in `Need::ALL` order.
pub fn entries(cx: &App) -> Vec<Entry> {
    let uis = cx.global::<UiRegistry>();
    Need::ALL
        .into_iter()
        .map(|need| {
            let (used, needed) = match need {
                Need::Accessibility => used_and_needed(needs_accessibility(cx)),
                Need::Microphone => used_and_needed(uis.iter().any(|ui| ui.needs_microphone(cx))),
                Need::LaunchAtLogin => used_and_needed(crate::login_item::shown(cx)),
                Need::Notifications => {
                    let posts: Vec<bool> = uis
                        .iter()
                        .filter_map(|ui| ui.posts_notifications(cx))
                        .collect();
                    (!posts.is_empty(), posts.contains(&true))
                }
            };
            Entry {
                need,
                state: state_for(need, used, Need::state),
                used,
                needed,
            }
        })
        .collect()
}

/// Whether something that is on needs the Accessibility permission now: a feature
/// (`FeatureUi::needs_accessibility`) or the pill (`pill::needs_accessibility`).
pub fn needs_accessibility(cx: &App) -> bool {
    cx.global::<UiRegistry>()
        .iter()
        .any(|ui| ui.needs_accessibility(cx))
        || crate::pill::needs_accessibility(cx)
}

/// `need` as `read` gives it, except notifications that nothing on posts: `NotNeeded`, unread,
/// so the system's notification center is not touched for them.
fn state_for(need: Need, used: bool, read: impl FnOnce(Need) -> Permission) -> Permission {
    if need == Need::Notifications && !used {
        Permission::NotNeeded
    } else {
        read(need)
    }
}

fn used_and_needed(needed: bool) -> (bool, bool) {
    (needed, needed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASKABLE: Permission = Permission::Missing { can_request: true };
    const BLOCKED: Permission = Permission::Missing { can_request: false };

    fn entry(state: Permission, needed: bool) -> Entry {
        Entry {
            need: Need::Microphone,
            state,
            used: needed,
            needed,
        }
    }

    #[test]
    fn a_permission_warns_only_when_missing_and_needed() {
        for missing in [ASKABLE, BLOCKED] {
            assert!(entry(missing, true).warns(), "{missing:?}");
            assert!(!entry(missing, false).warns(), "nothing needs it");
        }
        assert!(!entry(Permission::Granted, true).warns());
        assert!(!entry(Permission::NotNeeded, true).warns());
    }

    #[test]
    fn the_group_lists_what_is_needed_and_asked_for_on_this_os() {
        for state in [ASKABLE, BLOCKED, Permission::Granted] {
            assert!(entry(state, true).shown(), "{state:?}");
            assert!(!entry(state, false).shown(), "not needed: hidden");
        }
        assert!(
            !entry(Permission::NotNeeded, true).shown(),
            "this OS asks for none: hidden"
        );
    }

    #[test]
    fn a_permission_used_but_not_needed_is_listed_without_a_warning() {
        let entry = |state, used, needed| Entry {
            need: Need::Notifications,
            state,
            used,
            needed,
        };
        for state in [ASKABLE, BLOCKED, Permission::Granted] {
            assert!(entry(state, true, false).shown(), "{state:?}");
            assert!(!entry(state, true, false).warns(), "{state:?}");
            assert!(!entry(state, false, false).shown(), "unused: hidden");
        }
        assert!(entry(BLOCKED, true, true).warns());
        assert!(
            !entry(Permission::NotNeeded, true, true).shown(),
            "unknown or outside an app bundle: hidden"
        );
    }

    #[test]
    fn notifications_warn_only_when_denied_and_timer_done_has_no_island() {
        // (timer on, island connected) → (used, needed), as `entries` takes them from the timer.
        let timer = [
            ((false, false), (false, false)),
            ((false, true), (false, false)),
            ((true, true), (true, false)),
            ((true, false), (true, true)),
        ];
        for ((on, island), (used, needed)) in timer {
            for (state, listed, warns) in [
                (Permission::NotNeeded, false, false),
                (ASKABLE, used, false),
                (BLOCKED, used, needed),
                (Permission::Granted, used, false),
            ] {
                let entry = Entry {
                    need: Need::Notifications,
                    state,
                    used,
                    needed,
                };
                let case = format!("{state:?} timer on {on} island {island}");
                assert_eq!(entry.shown(), listed, "{case}");
                assert_eq!(entry.warns(), warns, "{case}");
            }
        }
    }

    #[test]
    fn notifications_are_read_only_while_something_on_posts_them() {
        let reads = std::cell::Cell::new(0);
        let read = |_| {
            reads.set(reads.get() + 1);
            BLOCKED
        };
        assert_eq!(
            state_for(Need::Notifications, false, read),
            Permission::NotNeeded
        );
        assert_eq!(reads.get(), 0, "timer off: not read");
        assert_eq!(state_for(Need::Notifications, true, read), BLOCKED);
        assert_eq!(reads.get(), 1);
        for need in [Need::Accessibility, Need::Microphone, Need::LaunchAtLogin] {
            for used in [false, true] {
                assert_eq!(state_for(need, used, read), BLOCKED, "{need:?} {used}");
            }
        }
        assert_eq!(reads.get(), 7, "the others are read whether used or not");
    }

    #[test]
    fn notifications_are_asked_for_on_macos_only() {
        assert!(Need::Notifications.asked_on("macos"));
        for os in ["linux", "windows", "freebsd"] {
            assert!(!Need::Notifications.asked_on(os), "{os}");
        }
        if std::env::consts::OS != "macos" {
            assert_eq!(Need::Notifications.state(), Permission::NotNeeded);
        }
    }

    #[test]
    fn on_windows_a_microphone_the_switches_allow_is_listed_as_allowed() {
        use toolcrab_platform::windows::settings::microphone;
        let allow = || Some("Allow".to_string());
        let deny = || Some("Deny".to_string());
        let allowed = microphone(&[allow(), allow(), allow()]);
        let denied = microphone(&[allow(), deny(), allow()]);
        assert_eq!(allowed, Permission::NotNeeded, "the platform's read stays");
        let mic = Need::Microphone;
        assert_eq!(mic.listed("windows", allowed), Permission::Granted);
        assert_eq!(mic.listed("windows", denied), BLOCKED, "{denied:?}");
        assert!(
            !Entry {
                need: mic,
                state: mic.listed("windows", allowed),
                used: true,
                needed: true,
            }
            .warns(),
            "allowed: no warning"
        );
        assert!(
            Entry {
                need: mic,
                state: mic.listed("windows", allowed),
                used: true,
                needed: true,
            }
            .shown(),
            "the group lists it as allowed"
        );
    }

    #[test]
    fn only_a_microphone_that_the_os_has_switches_for_reads_as_allowed() {
        for state in [ASKABLE, BLOCKED, Permission::Granted] {
            assert_eq!(Need::Microphone.listed("macos", state), state);
        }
        assert_eq!(
            Need::Microphone.listed("linux", Permission::NotNeeded),
            Permission::NotNeeded,
            "Linux asks for nothing"
        );
        for need in [
            Need::Accessibility,
            Need::LaunchAtLogin,
            Need::Notifications,
        ] {
            for os in ["macos", "windows", "linux"] {
                assert_eq!(
                    need.listed(os, Permission::NotNeeded),
                    Permission::NotNeeded,
                    "{need:?} {os}"
                );
            }
        }
    }

    #[test]
    fn each_permission_is_found_by_its_id() {
        for need in Need::ALL {
            assert_eq!(Need::from_id(need.id()), Some(need));
        }
        assert_eq!(Need::from_id("camera"), None);
    }
}
