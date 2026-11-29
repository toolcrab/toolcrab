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
}

impl Need {
    pub const ALL: [Need; 3] = [Need::Accessibility, Need::Microphone, Need::LaunchAtLogin];

    /// Its id in an attention item's target (`Target::RequestPermission`).
    pub fn id(self) -> &'static str {
        match self {
            Need::Accessibility => "accessibility",
            Need::Microphone => "microphone",
            Need::LaunchAtLogin => "launch_at_login",
        }
    }

    /// Whether the system `os` (`std::env::consts::OS`) has it to ask for at all.
    pub fn asked_on(self, os: &str) -> bool {
        match self {
            Need::Accessibility => matches!(os, "macos" | "linux"),
            Need::Microphone => matches!(os, "macos" | "windows"),
            Need::LaunchAtLogin => matches!(os, "macos" | "windows" | "linux"),
        }
    }

    pub fn from_id(id: &str) -> Option<Need> {
        Need::ALL.into_iter().find(|need| need.id() == id)
    }

    /// How it reads now; cheap enough for each redraw.
    pub fn state(self) -> Permission {
        match self {
            Need::Accessibility => toolcrab_platform::accessibility(),
            Need::Microphone => toolcrab_platform::microphone(),
            Need::LaunchAtLogin => crate::login_item::permission(),
        }
    }

    /// Asks for it (the system's prompt, a rewrite of the entry, else its settings pane) and
    /// redraws until the answer shows (`toolcrab_ui::permission`).
    pub fn request(self, cx: &mut App) {
        let ask = match self {
            Need::Accessibility => toolcrab_platform::request_accessibility,
            Need::Microphone => toolcrab_platform::request_microphone,
            Need::LaunchAtLogin => crate::login_item::request,
        };
        let read = match self {
            Need::Accessibility => toolcrab_platform::accessibility,
            Need::Microphone => toolcrab_platform::microphone,
            Need::LaunchAtLogin => crate::login_item::recheck,
        };
        toolcrab_ui::permission::request(ask, read, cx);
    }
}

/// A permission of the list as it reads now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub need: Need,
    pub state: Permission,
    /// A feature that is on needs it (start at login: the setting is on).
    pub needed: bool,
}

impl Entry {
    /// Listed in the Permissions group: this OS asks for it and something that is on needs it.
    pub fn shown(self) -> bool {
        self.needed && self.state != Permission::NotNeeded
    }

    /// Warned about in the island: needed and not given.
    pub fn warns(self) -> bool {
        self.needed && self.state.is_missing()
    }
}

/// Every permission of the list now, in `Need::ALL` order.
pub fn entries(cx: &App) -> Vec<Entry> {
    let uis = cx.global::<UiRegistry>();
    Need::ALL
        .into_iter()
        .map(|need| Entry {
            need,
            state: need.state(),
            needed: match need {
                Need::Accessibility => uis.iter().any(|ui| ui.needs_accessibility(cx)),
                Need::Microphone => uis.iter().any(|ui| ui.needs_microphone(cx)),
                Need::LaunchAtLogin => crate::login_item::wanted(crate::settings::get(cx)),
            },
        })
        .collect()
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
    fn each_permission_is_found_by_its_id() {
        for need in Need::ALL {
            assert_eq!(Need::from_id(need.id()), Some(need));
        }
        assert_eq!(Need::from_id("camera"), None);
    }
}
