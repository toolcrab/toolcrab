//! What this OS backend can do (`capabilities`), the error a function gives where it cannot
//! (`Unsupported`), and the state of a permission the user grants (`Permission`). A feature or
//! a UI part asks the capabilities before it offers something, so a missing function is
//! hidden or said, never a silent no-op or an empty list that looks normal.

/// The functions this OS backend implements. A function whose capability is false returns
/// `Unsupported` (or, for a read without an error, its documented "unknown" value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// A tray (menu-bar) icon with a menu (`create_tray`).
    pub tray: bool,
    /// Reading the clipboard and noticing its changes in the background (`system_pasteboard`).
    pub pasteboard_watch: bool,
    /// The app a copy came from (`PasteboardContent::source_app`), which the per-app clipboard
    /// rules need.
    pub source_app: bool,
    /// Keeping a window out of screenshots and screen sharing (`set_window_capture_hidden`).
    pub capture_hiding: bool,
    /// Pasting into the focused app with a synthetic key press (`paste_into_frontmost`).
    pub synthetic_paste: bool,
    /// System-wide hotkeys (`register_hotkey`).
    pub global_hotkeys: bool,
    /// The system media keys (`send_media_key`).
    pub media_keys: bool,
    /// Per-app volume, level meters and output devices (`system_audio_source`).
    pub per_app_volume: bool,
    /// The screen colour picker (`pick_color`).
    pub color_pick: bool,
    /// Keeping the machine awake (`keep_awake`).
    pub keep_awake: bool,
    /// Machine load samples (`system_sample`).
    pub system_sample: bool,
    /// The user's processes and listening ports, and stopping one (`user_processes`).
    pub processes: bool,
    /// Windows placed at absolute screen positions above others, the pointer watched outside
    /// them (`set_overlay_frame`, `watch_pointer`): the island.
    pub overlay_windows: bool,
}

/// This OS backend's capabilities.
pub fn capabilities() -> Capabilities {
    #[cfg(target_os = "macos")]
    return Capabilities {
        tray: true,
        pasteboard_watch: true,
        source_app: true,
        capture_hiding: true,
        synthetic_paste: true,
        global_hotkeys: true,
        media_keys: true,
        per_app_volume: true,
        color_pick: true,
        keep_awake: true,
        system_sample: true,
        processes: true,
        overlay_windows: true,
    };

    #[cfg(not(target_os = "macos"))]
    Capabilities::NONE
}

impl Capabilities {
    /// A backend that implements none of them.
    pub const NONE: Self = Self {
        tray: false,
        pasteboard_watch: false,
        source_app: false,
        capture_hiding: false,
        synthetic_paste: false,
        global_hotkeys: false,
        media_keys: false,
        per_app_volume: false,
        color_pick: false,
        keep_awake: false,
        system_sample: false,
        processes: false,
        overlay_windows: false,
    };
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

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_implements_every_function() {
        let all = capabilities();
        assert_ne!(all, Capabilities::NONE);
        let Capabilities {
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
        } = all;
        assert!(
            [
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
            ]
            .into_iter()
            .all(|on| on)
        );
    }
}
