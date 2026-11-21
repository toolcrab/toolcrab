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
    /// Reading and writing the clipboard and noticing its changes in the background
    /// (`system_pasteboard`).
    pub pasteboard_watch: Support,
    /// The app a copy came from (`PasteboardContent::source_app`), which the per-app clipboard
    /// rules need.
    pub source_app: Support,
    /// Keeping a window out of screenshots and screen sharing (`set_window_capture_hidden`).
    pub capture_hiding: Support,
    /// Pasting into the focused app with a synthetic key press (`paste_into_frontmost`).
    pub synthetic_paste: Support,
    /// System-wide hotkeys (`register_hotkeys`).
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
    /// The GPU's load in those samples (`SystemSample::gpu_percent`); offered only with
    /// `system_sample`.
    pub gpu_sample: Support,
    /// The user's processes and listening ports, and stopping one (`user_processes`).
    pub processes: Support,
    /// Windows placed at absolute screen positions above others that take the pointer only
    /// on part of themselves (`set_overlay_frame`, `set_input_zone`): the island.
    pub overlay_windows: Support,
    /// Pointer events for the whole screen and the modifier keys held system-wide
    /// (`watch_pointer`, `modifier_held`): closing on a click outside, the hover key.
    pub global_pointer: Support,
    /// Opening a terminal app (`open_terminal`).
    pub terminal: Support,
}

/// One field of `Capabilities` by name: what a feature, a settings page or a single option
/// needs, so it shows exactly where this session offers it (`Capabilities::offers`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    Tray,
    PasteboardWatch,
    SourceApp,
    CaptureHiding,
    SyntheticPaste,
    GlobalHotkeys,
    MediaKeys,
    PerAppVolume,
    ColorPick,
    KeepAwake,
    SystemSample,
    GpuSample,
    Processes,
    OverlayWindows,
    GlobalPointer,
    Terminal,
}

impl Capability {
    /// Every capability, in the order of the fields.
    pub const ALL: [Capability; 16] = [
        Capability::Tray,
        Capability::PasteboardWatch,
        Capability::SourceApp,
        Capability::CaptureHiding,
        Capability::SyntheticPaste,
        Capability::GlobalHotkeys,
        Capability::MediaKeys,
        Capability::PerAppVolume,
        Capability::ColorPick,
        Capability::KeepAwake,
        Capability::SystemSample,
        Capability::GpuSample,
        Capability::Processes,
        Capability::OverlayWindows,
        Capability::GlobalPointer,
        Capability::Terminal,
    ];

    /// The name of its field (`capture_hiding`).
    pub fn name(self) -> &'static str {
        match self {
            Capability::Tray => "tray",
            Capability::PasteboardWatch => "pasteboard_watch",
            Capability::SourceApp => "source_app",
            Capability::CaptureHiding => "capture_hiding",
            Capability::SyntheticPaste => "synthetic_paste",
            Capability::GlobalHotkeys => "global_hotkeys",
            Capability::MediaKeys => "media_keys",
            Capability::PerAppVolume => "per_app_volume",
            Capability::ColorPick => "color_pick",
            Capability::KeepAwake => "keep_awake",
            Capability::SystemSample => "system_sample",
            Capability::GpuSample => "gpu_sample",
            Capability::Processes => "processes",
            Capability::OverlayWindows => "overlay_windows",
            Capability::GlobalPointer => "global_pointer",
            Capability::Terminal => "terminal",
        }
    }

    /// The capability this one is part of, which must be offered too.
    pub fn requires(self) -> Option<Capability> {
        match self {
            Capability::GpuSample => Some(Capability::SystemSample),
            _ => None,
        }
    }
}

/// One capability in this session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    Available,
    /// Works with a limit the UI says; the key of the text that says it (`platform.limited.*`).
    Limited(&'static str),
    Absent,
    /// Absent because of something the user can fix, which only the settings and `doctor` say;
    /// the key of the text that says it (`platform.missing.*`).
    Missing(&'static str),
}

impl Support {
    /// Whether the function can be used (fully or with its limit).
    pub fn usable(self) -> bool {
        !matches!(self, Support::Absent | Support::Missing(_))
    }

    /// The key of the text that says the limit, while `Limited`.
    pub fn limit(self) -> Option<&'static str> {
        match self {
            Support::Limited(key) => Some(key),
            Support::Available | Support::Absent | Support::Missing(_) => None,
        }
    }

    /// The key of the text that says why it is absent and how to fix it, while `Missing`.
    pub fn reason(self) -> Option<&'static str> {
        match self {
            Support::Missing(key) => Some(key),
            Support::Available | Support::Limited(_) | Support::Absent => None,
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
    return {
        let bus = crate::linux::bus_support();
        let pasteboard = crate::linux::pasteboard_support();
        Capabilities {
            tray: bus.tray,
            global_hotkeys: bus.hotkeys,
            synthetic_paste: bus.paste,
            media_keys: bus.media,
            keep_awake: bus.awake,
            color_pick: bus.color,
            pasteboard_watch: pasteboard,
            source_app: crate::linux::source_app_support(pasteboard),
            overlay_windows: crate::linux::overlay_support(),
            system_sample: crate::linux::monitor::support(),
            gpu_sample: crate::linux::gpu::support(),
            processes: crate::linux::processes::support(),
            terminal: crate::linux::programs::terminal_support(),
            per_app_volume: crate::linux::audio::system::support(),
            ..Capabilities::NONE
        }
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
            gpu_sample: support,
            processes: support,
            overlay_windows: support,
            global_pointer: support,
            terminal: support,
        }
    }

    /// The support of `capability`.
    pub fn get(&self, capability: Capability) -> Support {
        match capability {
            Capability::Tray => self.tray,
            Capability::PasteboardWatch => self.pasteboard_watch,
            Capability::SourceApp => self.source_app,
            Capability::CaptureHiding => self.capture_hiding,
            Capability::SyntheticPaste => self.synthetic_paste,
            Capability::GlobalHotkeys => self.global_hotkeys,
            Capability::MediaKeys => self.media_keys,
            Capability::PerAppVolume => self.per_app_volume,
            Capability::ColorPick => self.color_pick,
            Capability::KeepAwake => self.keep_awake,
            Capability::SystemSample => self.system_sample,
            Capability::GpuSample => self.gpu_sample,
            Capability::Processes => self.processes,
            Capability::OverlayWindows => self.overlay_windows,
            Capability::GlobalPointer => self.global_pointer,
            Capability::Terminal => self.terminal,
        }
    }

    /// Whether something that `needs` a capability (`None`: none) is offered: shown and
    /// usable, though perhaps with its limit, and so is what it `requires`. What it is not
    /// offered is not shown at all.
    pub fn offers(&self, needs: Option<Capability>) -> bool {
        needs.is_none_or(|capability| {
            self.get(capability).usable() && self.offers(capability.requires())
        })
    }

    /// Why something that `needs` a capability is not offered, where the user can fix it: the
    /// key of the first `Missing` reason of it or of what it `requires`.
    pub fn missing_reason(&self, needs: Option<Capability>) -> Option<&'static str> {
        let capability = needs?;
        self.get(capability)
            .reason()
            .or_else(|| self.missing_reason(capability.requires()))
    }

    /// `self` with `capability` set to `support`.
    pub fn with(mut self, capability: Capability, support: Support) -> Self {
        let field = match capability {
            Capability::Tray => &mut self.tray,
            Capability::PasteboardWatch => &mut self.pasteboard_watch,
            Capability::SourceApp => &mut self.source_app,
            Capability::CaptureHiding => &mut self.capture_hiding,
            Capability::SyntheticPaste => &mut self.synthetic_paste,
            Capability::GlobalHotkeys => &mut self.global_hotkeys,
            Capability::MediaKeys => &mut self.media_keys,
            Capability::PerAppVolume => &mut self.per_app_volume,
            Capability::ColorPick => &mut self.color_pick,
            Capability::KeepAwake => &mut self.keep_awake,
            Capability::SystemSample => &mut self.system_sample,
            Capability::GpuSample => &mut self.gpu_sample,
            Capability::Processes => &mut self.processes,
            Capability::OverlayWindows => &mut self.overlay_windows,
            Capability::GlobalPointer => &mut self.global_pointer,
            Capability::Terminal => &mut self.terminal,
        };
        *field = support;
        self
    }

    /// Every capability with its field name, in declaration order.
    pub fn entries(&self) -> [(&'static str, Support); 16] {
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
            gpu_sample,
            processes,
            overlay_windows,
            global_pointer,
            terminal,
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
            ("gpu_sample", gpu_sample),
            ("processes", processes),
            ("overlay_windows", overlay_windows),
            ("global_pointer", global_pointer),
            ("terminal", terminal),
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
        assert_eq!(Support::Absent.reason(), None);
        assert_eq!(limited.reason(), None);
    }

    #[test]
    fn a_missing_function_is_absent_and_only_says_why() {
        let missing = Support::Missing("platform.missing.x");
        assert!(!missing.usable(), "hidden like an absent one");
        assert_eq!(missing.limit(), None, "no limit text on a shown row");
        assert_eq!(missing.reason(), Some("platform.missing.x"));
        assert_eq!(Support::Available.reason(), None);
        let capabilities = Capabilities::ALL.with(Capability::PerAppVolume, missing);
        assert!(!capabilities.offers(Some(Capability::PerAppVolume)));
        assert_eq!(
            capabilities.missing_reason(Some(Capability::PerAppVolume)),
            Some("platform.missing.x")
        );
        assert_eq!(capabilities.missing_reason(None), None);
        assert_eq!(capabilities.missing_reason(Some(Capability::Tray)), None);
        let no_samples = Capabilities::ALL.with(Capability::SystemSample, missing);
        assert_eq!(
            no_samples.missing_reason(Some(Capability::GpuSample)),
            Some("platform.missing.x"),
            "the reason of what it requires"
        );
        let both = no_samples.with(
            Capability::GpuSample,
            Support::Missing("platform.missing.y"),
        );
        assert_eq!(
            both.missing_reason(Some(Capability::GpuSample)),
            Some("platform.missing.y"),
            "its own reason first"
        );
        assert_eq!(
            Capabilities::ALL
                .with(Capability::PerAppVolume, Support::Absent)
                .missing_reason(Some(Capability::PerAppVolume)),
            None,
            "a plain absence has nothing to say"
        );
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
            entries[12],
            ("processes", Support::Limited("platform.limited.x"))
        );
    }

    #[test]
    fn each_capability_names_its_own_field_and_reads_and_sets_only_it() {
        let names: Vec<&str> = Capability::ALL.iter().map(|c| c.name()).collect();
        let fields: Vec<&str> = Capabilities::NONE.entries().map(|(name, _)| name).to_vec();
        assert_eq!(names, fields, "one variant per field, in field order");
        for capability in Capability::ALL {
            let alone = Capabilities::NONE.with(capability, Support::Available);
            for (name, support) in alone.entries() {
                let expected = if name == capability.name() {
                    Support::Available
                } else {
                    Support::Absent
                };
                assert_eq!(support, expected, "{name} with {capability:?} set");
            }
            assert_eq!(alone.get(capability), Support::Available);
            let without = Capabilities::ALL.with(capability, Support::Absent);
            assert_eq!(without.get(capability), Support::Absent);
            assert!(!without.offers(Some(capability)));
            assert_eq!(
                alone.offers(Some(capability)),
                capability.requires().is_none(),
                "{capability:?} alone"
            );
        }
    }

    #[test]
    fn a_capability_is_offered_only_with_the_one_it_requires() {
        let gpu = Some(Capability::GpuSample);
        assert!(Capabilities::ALL.offers(gpu));
        let samples = Capabilities::NONE.with(Capability::SystemSample, Support::Available);
        assert!(
            !samples.offers(gpu),
            "a Linux session without a GPU source: samples without the GPU"
        );
        assert!(samples.offers(Some(Capability::SystemSample)));
        let no_samples = Capabilities::ALL.with(Capability::SystemSample, Support::Absent);
        assert!(!no_samples.offers(gpu), "no GPU load without samples");
        let limited = samples.with(Capability::GpuSample, Support::Limited("platform.x"));
        assert!(limited.offers(gpu));
        for capability in Capability::ALL {
            assert_ne!(capability.requires(), Some(capability));
        }
    }

    #[test]
    fn needing_nothing_is_offered_everywhere_and_a_limit_still_offers() {
        assert!(Capabilities::NONE.offers(None));
        assert!(Capabilities::ALL.offers(None));
        let limited = Capabilities::NONE.with(Capability::Tray, Support::Limited("platform.x"));
        assert!(
            limited.offers(Some(Capability::Tray)),
            "shown with its limit"
        );
        assert!(!limited.offers(Some(Capability::Processes)));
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
            // The tray, the hotkeys, pasting, the media keys, keep awake and the colour picker
            // depend on the session bus, the clipboard and the overlay windows on an X server,
            // the samples and the processes on procfs, the GPU load on sysfs (`nvidia-smi`
            // outside tests), the terminal and the audio programs on `PATH`; the sound server is never asked here.
            let rest = Capabilities {
                terminal: Support::Absent,
                system_sample: Support::Absent,
                gpu_sample: Support::Absent,
                processes: Support::Absent,
                per_app_volume: Support::Absent,
                tray: Support::Absent,
                global_hotkeys: Support::Absent,
                synthetic_paste: Support::Absent,
                media_keys: Support::Absent,
                keep_awake: Support::Absent,
                color_pick: Support::Absent,
                pasteboard_watch: Support::Absent,
                overlay_windows: Support::Absent,
                ..capabilities()
            };
            assert_eq!(rest, Capabilities::NONE, "no other function yet");
            assert!(
                !capabilities().per_app_volume.usable(),
                "a test starts no `pactl`, so the server never answers"
            );
        }
    }
}
