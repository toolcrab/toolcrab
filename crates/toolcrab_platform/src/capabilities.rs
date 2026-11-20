//! What this OS backend can do (`capabilities`), the error a function gives where it cannot
//! (`Unsupported`), and the state of a permission the user grants (`Permission`). A feature or
//! a UI part asks the capabilities before it offers something, so a missing function is
//! hidden or said, never a silent no-op or an empty list that looks normal.

/// How far this session offers each function. A function whose capability is `Absent` returns
/// `Unsupported` (or, for a read without an error, its documented "unknown" value). On Linux the
/// same OS offers different functions per session (GNOME on Wayland has no layer shell and no
/// clipboard data control, KDE has both), so the backend probes them once at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// A tray (menu-bar) icon with a menu (`create_tray`).
    pub tray: Support,
    /// Reading the clipboard and noticing its changes in the background (`system_pasteboard`).
    pub pasteboard_watch: Support,
    /// The app a copy came from (`PasteboardContent::source_app`), which the per-app clipboard
    /// rules need.
    pub source_app: Support,
    /// Keeping a window out of screenshots and screen sharing (`set_window_capture_hidden`).
    pub capture_hiding: Support,
    /// Pasting into the focused app with a synthetic key press (`paste_into_frontmost`).
    pub synthetic_paste: Support,
    /// System-wide hotkeys (`register_hotkey`).
    pub global_hotkeys: Support,
    /// The system media keys (`send_media_key`).
    pub media_keys: Support,
    /// Per-app volume, level meters and output devices (`system_audio_source`).
    pub per_app_volume: Support,
    /// The screen colour picker (`pick_color`).
    pub color_pick: Support,
    /// Keeping the machine awake (`keep_awake`).
    pub keep_awake: Support,
    /// Machine load samples (`system_sample`).
    pub system_sample: Support,
    /// The user's processes and listening ports, and stopping one (`user_processes`).
    pub processes: Support,
    /// Windows placed at absolute screen positions above others, the pointer watched outside
    /// them (`set_overlay_frame`, `watch_pointer`): the island.
    pub overlay_windows: Support,
}

/// One capability in this session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    Available,
    /// Works with a limit the UI says; the key of the text that says it (`platform.limited.*`).
    Limited(&'static str),
    Absent,
}

impl Support {
    /// Whether the function can be used (fully or with its limit).
    pub fn usable(self) -> bool {
        !matches!(self, Support::Absent)
    }

    /// The key of the text that says the limit, while `Limited`.
    pub fn limit(self) -> Option<&'static str> {
        match self {
            Support::Limited(key) => Some(key),
            Support::Available | Support::Absent => None,
        }
    }
}

/// This session's capabilities, probed once at the first call (macOS: every function).
pub fn capabilities() -> Capabilities {
    static PROBED: std::sync::OnceLock<Capabilities> = std::sync::OnceLock::new();
    *PROBED.get_or_init(probe)
}

/// What the backend finds in this session.
fn probe() -> Capabilities {
    #[cfg(target_os = "macos")]
    return Capabilities::ALL;

    #[cfg(target_os = "linux")]
    return Capabilities {
        tray: crate::linux::tray::support(),
        ..Capabilities::NONE
    };

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Capabilities::NONE
}

impl Capabilities {
    /// A backend that offers every function.
    pub const ALL: Self = Self::every(Support::Available);
    /// A backend that offers none of them.
    pub const NONE: Self = Self::every(Support::Absent);

    const fn every(support: Support) -> Self {
        Self {
            tray: support,
            pasteboard_watch: support,
            source_app: support,
            capture_hiding: support,
            synthetic_paste: support,
            global_hotkeys: support,
            media_keys: support,
            per_app_volume: support,
            color_pick: support,
            keep_awake: support,
            system_sample: support,
            processes: support,
            overlay_windows: support,
        }
    }

    /// Every capability with its field name, in declaration order.
    pub fn entries(&self) -> [(&'static str, Support); 13] {
        // No `..`: a new field does not compile until it is listed here.
        let Self {
            tray,
            pasteboard_watch,
            source_app,
            capture_hiding,
            synthetic_paste,
            global_hotkeys,
            media_keys,
            per_app_volume,
            color_pick,
            keep_awake,
            system_sample,
            processes,
            overlay_windows,
        } = *self;
        [
            ("tray", tray),
            ("pasteboard_watch", pasteboard_watch),
            ("source_app", source_app),
            ("capture_hiding", capture_hiding),
            ("synthetic_paste", synthetic_paste),
            ("global_hotkeys", global_hotkeys),
            ("media_keys", media_keys),
            ("per_app_volume", per_app_volume),
            ("color_pick", color_pick),
            ("keep_awake", keep_awake),
            ("system_sample", system_sample),
            ("processes", processes),
            ("overlay_windows", overlay_windows),
        ]
    }
}

/// A function this OS backend does not implement; `what` names it ("hiding windows from
/// screen capture"), read as "not available on this system: <what>". Carried inside `anyhow::Error`, so callers can `downcast_ref` it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported(pub &'static str);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not available on this system: {}", self.0)
    }
}

impl std::error::Error for Unsupported {}

/// Whether `error` says the function is missing on this OS (not a failure of a call).
pub fn is_unsupported(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Unsupported>().is_some()
}

/// A permission the user grants in the system's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    /// This OS asks for none: nothing to show.
    NotNeeded,
    Granted,
    /// Not granted; `can_request` when the system can show its prompt (`request_accessibility`).
    Missing {
        can_request: bool,
    },
}

impl Permission {
    /// Whether the user has something to grant.
    pub fn is_missing(self) -> bool {
        matches!(self, Permission::Missing { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unsupported_error_names_the_function_and_is_told_apart_from_a_failure() {
        let error = anyhow::Error::new(Unsupported("hiding windows from screen capture"));
        assert!(is_unsupported(&error));
        assert_eq!(
            error.to_string(),
            "not available on this system: hiding windows from screen capture"
        );
        assert!(!is_unsupported(&anyhow::anyhow!("it failed")));
        assert!(
            is_unsupported(&error.context("the popover")),
            "kept under context"
        );
    }

    #[test]
    fn only_a_missing_permission_asks_the_user_for_something() {
        assert!(Permission::Missing { can_request: true }.is_missing());
        assert!(Permission::Missing { can_request: false }.is_missing());
        assert!(!Permission::Granted.is_missing());
        assert!(!Permission::NotNeeded.is_missing(), "nothing to grant here");
    }

    #[test]
    fn a_limited_function_is_usable_and_says_its_limit_an_absent_one_is_not() {
        assert!(Support::Available.usable());
        assert_eq!(Support::Available.limit(), None);
        let limited = Support::Limited("platform.limited.xwayland");
        assert!(limited.usable(), "a limit keeps the feature on");
        assert_eq!(limited.limit(), Some("platform.limited.xwayland"));
        assert!(!Support::Absent.usable());
        assert_eq!(Support::Absent.limit(), None);
    }

    #[test]
    fn the_entries_name_every_field_with_its_own_value() {
        let mut capabilities = Capabilities::NONE;
        capabilities.tray = Support::Available;
        capabilities.processes = Support::Limited("platform.limited.x");
        let entries = capabilities.entries();
        // Debug prints every field by its name, so a wrong name, order or value differs.
        let listed: Vec<String> = entries
            .iter()
            .map(|(name, support)| format!("{name}: {support:?}"))
            .collect();
        assert_eq!(
            format!("{capabilities:?}"),
            format!("Capabilities {{ {} }}", listed.join(", "))
        );
        assert_eq!(entries[0], ("tray", Support::Available));
        assert_eq!(
            entries[11],
            ("processes", Support::Limited("platform.limited.x"))
        );
    }

    #[test]
    fn the_capabilities_are_probed_once_and_stay() {
        assert_eq!(capabilities(), capabilities());
        if cfg!(target_os = "macos") {
            assert_eq!(
                capabilities(),
                Capabilities::ALL,
                "macOS offers every function"
            );
        } else {
            // The tray depends on the session (a watcher on the bus); nothing else exists yet.
            let rest = Capabilities {
                tray: Support::Absent,
                ..capabilities()
            };
            assert_eq!(rest, Capabilities::NONE, "no other function yet");
        }
    }
}
