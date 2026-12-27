//! What this OS backend can do (`capabilities`), the error a function gives where it cannot
//! (`Unsupported`), and the state of a permission the user grants (`Permission`). A feature or
//! a UI part asks the capabilities before it offers something, so a missing function is
//! hidden or said, never a silent no-op or an empty list that looks normal.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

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
    /// Play / pause of one app's own player (`media_players`, `command_player`).
    pub per_app_playback: Support,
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
    /// The level of the default output (`AudioSource::start_level`); offered only with
    /// `per_app_volume`.
    pub output_level: Support,
    /// The level of the default input, the microphone (`AudioSource::start_level`); offered
    /// only with `per_app_volume`.
    pub input_level: Support,
    /// The list of input devices and choosing the default one (`AudioSnapshot::inputs`,
    /// `AudioSource::set_default_input`); offered only with `per_app_volume`.
    pub input_choice: Support,
    /// The Homebrew package manager can be installed on this OS: a fact of the OS, never probed
    /// (whether it is installed is the Homebrew feature's own state).
    pub homebrew: Support,
    /// Starting the app at login (`launch_at_login`, `set_launch_at_login`); never in a test build.
    pub launch_at_login: Support,
    /// Per-app volume above 100 % (the mixer goes up to 200 %); offered only with
    /// `per_app_volume`.
    pub app_boost: Support,
    /// The boost above 100 % delays the app's sound, so it stays off until the user turns it
    /// on (`audio.boost_above_100`); offered only with `app_boost`.
    pub delayed_boost: Support,
    /// Playing one app on another output device than the default (`AudioSource::start_tap`'s
    /// `output`); offered only with `per_app_volume`.
    pub app_output: Support,
    /// Choosing the default output device (`AudioSource::set_default_output`); offered only
    /// with `per_app_volume`.
    pub output_choice: Support,
    /// An equalizer on one app's sound, played by its volume tap (`TapMeter::set_equalizer`);
    /// offered only with `per_app_volume` (on Windows from build 20348, as `app_boost`).
    pub app_equalizer: Support,
    /// Where the text caret of the focused app is (`caret`), for placing a window by it.
    pub caret_position: Support,
    /// Bringing another app to the front (`activate_app`).
    pub app_activation: Support,
    /// Listing the installed apps (`installed_apps`) and starting one (`launch_app`).
    pub app_list: Support,
    /// Playing a named system sound (`play_system_sound`).
    pub system_sound: Support,
    /// Noticing a finished text selection in another app and reading its text
    /// (`system_selection`): copy on select and the buttons at a selection. Offered on macOS and
    /// on Windows where UI Automation starts.
    pub selection_copy: Support,
    /// Dragging a file out of one of the app's windows into another app: gpui hands the drag to
    /// the system.
    pub drag_out: Support,
    /// A GPU the app's local models run on (Metal on Apple silicon): a fact of the build, never
    /// probed.
    pub model_gpu: Support,
    /// Windows that show what is behind them, with a blur or without (`display_needs`,
    /// `set_blur_mask`, `set_glass`).
    pub translucency: Support,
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
    PerAppPlayback,
    ColorPick,
    KeepAwake,
    SystemSample,
    GpuSample,
    Processes,
    OverlayWindows,
    GlobalPointer,
    Terminal,
    OutputLevel,
    InputLevel,
    InputChoice,
    Homebrew,
    LaunchAtLogin,
    AppBoost,
    DelayedBoost,
    AppOutput,
    OutputChoice,
    AppEqualizer,
    CaretPosition,
    AppActivation,
    AppList,
    SystemSound,
    SelectionCopy,
    DragOut,
    ModelGpu,
    Translucency,
}

impl Capability {
    /// Every capability, in the order of the fields.
    pub const ALL: [Capability; 35] = [
        Capability::Tray,
        Capability::PasteboardWatch,
        Capability::SourceApp,
        Capability::CaptureHiding,
        Capability::SyntheticPaste,
        Capability::GlobalHotkeys,
        Capability::MediaKeys,
        Capability::PerAppVolume,
        Capability::PerAppPlayback,
        Capability::ColorPick,
        Capability::KeepAwake,
        Capability::SystemSample,
        Capability::GpuSample,
        Capability::Processes,
        Capability::OverlayWindows,
        Capability::GlobalPointer,
        Capability::Terminal,
        Capability::OutputLevel,
        Capability::InputLevel,
        Capability::InputChoice,
        Capability::Homebrew,
        Capability::LaunchAtLogin,
        Capability::AppBoost,
        Capability::DelayedBoost,
        Capability::AppOutput,
        Capability::OutputChoice,
        Capability::AppEqualizer,
        Capability::CaretPosition,
        Capability::AppActivation,
        Capability::AppList,
        Capability::SystemSound,
        Capability::SelectionCopy,
        Capability::DragOut,
        Capability::ModelGpu,
        Capability::Translucency,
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
            Capability::PerAppPlayback => "per_app_playback",
            Capability::ColorPick => "color_pick",
            Capability::KeepAwake => "keep_awake",
            Capability::SystemSample => "system_sample",
            Capability::GpuSample => "gpu_sample",
            Capability::Processes => "processes",
            Capability::OverlayWindows => "overlay_windows",
            Capability::GlobalPointer => "global_pointer",
            Capability::Terminal => "terminal",
            Capability::OutputLevel => "output_level",
            Capability::InputLevel => "input_level",
            Capability::InputChoice => "input_choice",
            Capability::Homebrew => "homebrew",
            Capability::LaunchAtLogin => "launch_at_login",
            Capability::AppBoost => "app_boost",
            Capability::DelayedBoost => "delayed_boost",
            Capability::AppOutput => "app_output",
            Capability::OutputChoice => "output_choice",
            Capability::AppEqualizer => "app_equalizer",
            Capability::CaretPosition => "caret_position",
            Capability::AppActivation => "app_activation",
            Capability::AppList => "app_list",
            Capability::SystemSound => "system_sound",
            Capability::SelectionCopy => "selection_copy",
            Capability::DragOut => "drag_out",
            Capability::ModelGpu => "model_gpu",
            Capability::Translucency => "translucency",
        }
    }

    /// The capability this one is part of, which must be offered too.
    pub fn requires(self) -> Option<Capability> {
        match self {
            Capability::GpuSample => Some(Capability::SystemSample),
            Capability::OutputLevel
            | Capability::InputLevel
            | Capability::InputChoice
            | Capability::AppBoost
            | Capability::AppOutput
            | Capability::OutputChoice
            | Capability::AppEqualizer => Some(Capability::PerAppVolume),
            Capability::DelayedBoost => Some(Capability::AppBoost),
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

/// This session's capabilities, probed at the first call (macOS: every function) and updated
/// when a service that did not answer then does (`on_capabilities_changed`), without the ones
/// withdrawn since (`withdraw`).
pub fn capabilities() -> Capabilities {
    let probed = *PROBED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(probe);
    without(probed, WITHDRAWN.load(Ordering::SeqCst))
}

static PROBED: Mutex<Option<Capabilities>> = Mutex::new(None);

type OnChange = Box<dyn Fn() + Send>;
/// Locked across each update and its calls, so a watcher registers either before an update
/// (and is called) or after it (and compares).
static ON_CHANGE: Mutex<Vec<OnChange>> = Mutex::new(Vec::new());

/// Calls `on_change` after each later update of the probed capabilities (on Linux, a session
/// bus that answers after a slow start), on the thread that found it. `seen`: the capabilities
/// the caller started with; when they differ already, `on_change` runs at once, so an update
/// between that read and this call is not missed.
pub fn on_capabilities_changed(seen: Capabilities, on_change: OnChange) {
    let mut watchers = ON_CHANGE.lock().unwrap_or_else(PoisonError::into_inner);
    if capabilities() != seen {
        on_change();
    }
    watchers.push(on_change);
}

/// Replaces the probed capabilities with `change` of them, and tells the watchers when that
/// changed anything.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn update_capabilities(change: impl FnOnce(Capabilities) -> Capabilities) {
    let watchers = ON_CHANGE.lock().unwrap_or_else(PoisonError::into_inner);
    let before = capabilities();
    {
        let mut probed = PROBED.lock().unwrap_or_else(PoisonError::into_inner);
        let current = probed.get_or_insert_with(probe);
        *current = change(*current);
    }
    if capabilities() != before {
        for on_change in watchers.iter() {
            on_change();
        }
    }
}

/// The capabilities withdrawn while running, one bit per position in `Capability::ALL`.
static WITHDRAWN: AtomicU64 = AtomicU64::new(0);
const _: () = assert!(Capability::ALL.len() <= u64::BITS as usize);

/// Takes `capability` away for the rest of this run: a function that turned out not to work
/// here (an undocumented system interface that changed) is hidden from then on, like one the
/// probe did not find. The UI reads `capabilities()` when it draws, so it goes at the next draw.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn withdraw(capability: Capability) {
    WITHDRAWN.fetch_or(bit(capability), Ordering::SeqCst);
}

fn bit(capability: Capability) -> u64 {
    let position = Capability::ALL
        .iter()
        .position(|listed| *listed == capability)
        .unwrap_or_default();
    1 << position
}

/// `capabilities` with every capability in the `withdrawn` bits absent.
fn without(capabilities: Capabilities, withdrawn: u64) -> Capabilities {
    Capability::ALL
        .into_iter()
        .filter(|capability| withdrawn & bit(*capability) != 0)
        .fold(capabilities, |capabilities, capability| {
            capabilities.with(capability, Support::Absent)
        })
}

/// What the backend finds in this session.
fn probe() -> Capabilities {
    // macOS has no public way to command one app's player. Its output level would need a
    // process tap on everything playing; the microphone level asks for the microphone only.
    #[cfg(target_os = "macos")]
    return Capabilities::ALL
        .with(Capability::PerAppPlayback, Support::Absent)
        .with(Capability::OutputLevel, Support::Absent)
        .with(Capability::DelayedBoost, Support::Absent)
        .with(Capability::LaunchAtLogin, crate::login_item::support())
        .with(
            Capability::ModelGpu,
            if cfg!(target_arch = "aarch64") {
                Support::Available
            } else {
                Support::Absent
            },
        );

    #[cfg(target_os = "linux")]
    return {
        let bus = crate::linux::bus_support().unwrap_or_else(|| {
            crate::linux::probe_bus_later();
            crate::linux::BusSupport::NONE
        });
        let pasteboard = crate::linux::pasteboard_support();
        let audio = crate::linux::audio::system::support();
        let found = Capabilities {
            pasteboard_watch: pasteboard,
            source_app: crate::linux::source_app_support(pasteboard),
            // Held to macOS and Windows until the selection features work well on Linux.
            selection_copy: Support::Absent,
            // gpui drags out on native Wayland too, but that is untried; on X11 it cannot.
            drag_out: Support::Absent,
            overlay_windows: crate::linux::overlay_support(),
            system_sample: crate::linux::monitor::support(),
            gpu_sample: crate::linux::gpu::support(),
            processes: crate::linux::processes::support(),
            terminal: crate::linux::programs::terminal_support(),
            per_app_volume: audio,
            output_level: audio,
            input_level: audio,
            input_choice: audio,
            app_boost: audio,
            app_output: audio,
            output_choice: audio,
            homebrew: Support::Available,
            launch_at_login: crate::login_item::support(),
            app_activation: crate::linux::activation_support(),
            app_list: Support::Available,
            system_sound: crate::linux::sound::system_sound_support(),
            ..Capabilities::NONE
        };
        bus.apply(found)
    };

    #[cfg(target_os = "windows")]
    return Capabilities {
        per_app_volume: crate::windows::audio::support(),
        input_choice: crate::windows::audio::choice_support(),
        output_choice: crate::windows::audio::choice_support(),
        app_output: crate::windows::audio::app_output_support(),
        output_level: crate::windows::audio::support(),
        input_level: crate::windows::audio::support(),
        tray: Support::Available,
        global_hotkeys: Support::Available,
        synthetic_paste: Support::Available,
        media_keys: crate::windows::media::support(),
        per_app_playback: crate::windows::media::support(),
        pasteboard_watch: crate::windows::clipboard_support(),
        source_app: crate::windows::clipboard_support(),
        keep_awake: crate::windows::awake::support(),
        color_pick: crate::windows::color::support(),
        system_sample: Support::Available,
        gpu_sample: crate::windows::sampler::gpu_support(),
        processes: Support::Available,
        launch_at_login: crate::login_item::support(),
        overlay_windows: Support::Available,
        global_pointer: Support::Available,
        capture_hiding: crate::windows::overlay::capture_support(),
        caret_position: Support::Available,
        app_activation: crate::windows::clipboard_support(),
        app_list: Support::Available,
        system_sound: crate::windows::sound_support(),
        selection_copy: crate::windows::selection::support(),
        drag_out: Support::Absent,
        ..windows_boost(crate::windows::audio::boost_support())
    };

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    Capabilities::NONE
}

/// The functions a Windows app gets only through its boost, each offered as far as `boost`
/// itself, and nothing else.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn windows_boost(boost: Support) -> Capabilities {
    Capabilities {
        app_boost: boost,
        delayed_boost: boost,
        app_equalizer: boost,
        ..Capabilities::NONE
    }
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
            per_app_playback: support,
            color_pick: support,
            keep_awake: support,
            system_sample: support,
            gpu_sample: support,
            processes: support,
            overlay_windows: support,
            global_pointer: support,
            terminal: support,
            output_level: support,
            input_level: support,
            input_choice: support,
            homebrew: support,
            launch_at_login: support,
            app_boost: support,
            delayed_boost: support,
            app_output: support,
            output_choice: support,
            app_equalizer: support,
            caret_position: support,
            app_activation: support,
            app_list: support,
            system_sound: support,
            selection_copy: support,
            drag_out: support,
            model_gpu: support,
            translucency: support,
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
            Capability::PerAppPlayback => self.per_app_playback,
            Capability::ColorPick => self.color_pick,
            Capability::KeepAwake => self.keep_awake,
            Capability::SystemSample => self.system_sample,
            Capability::GpuSample => self.gpu_sample,
            Capability::Processes => self.processes,
            Capability::OverlayWindows => self.overlay_windows,
            Capability::GlobalPointer => self.global_pointer,
            Capability::Terminal => self.terminal,
            Capability::OutputLevel => self.output_level,
            Capability::InputLevel => self.input_level,
            Capability::InputChoice => self.input_choice,
            Capability::Homebrew => self.homebrew,
            Capability::LaunchAtLogin => self.launch_at_login,
            Capability::AppBoost => self.app_boost,
            Capability::DelayedBoost => self.delayed_boost,
            Capability::AppOutput => self.app_output,
            Capability::OutputChoice => self.output_choice,
            Capability::AppEqualizer => self.app_equalizer,
            Capability::CaretPosition => self.caret_position,
            Capability::AppActivation => self.app_activation,
            Capability::AppList => self.app_list,
            Capability::SystemSound => self.system_sound,
            Capability::SelectionCopy => self.selection_copy,
            Capability::DragOut => self.drag_out,
            Capability::ModelGpu => self.model_gpu,
            Capability::Translucency => self.translucency,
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
            Capability::PerAppPlayback => &mut self.per_app_playback,
            Capability::ColorPick => &mut self.color_pick,
            Capability::KeepAwake => &mut self.keep_awake,
            Capability::SystemSample => &mut self.system_sample,
            Capability::GpuSample => &mut self.gpu_sample,
            Capability::Processes => &mut self.processes,
            Capability::OverlayWindows => &mut self.overlay_windows,
            Capability::GlobalPointer => &mut self.global_pointer,
            Capability::Terminal => &mut self.terminal,
            Capability::OutputLevel => &mut self.output_level,
            Capability::InputLevel => &mut self.input_level,
            Capability::InputChoice => &mut self.input_choice,
            Capability::Homebrew => &mut self.homebrew,
            Capability::LaunchAtLogin => &mut self.launch_at_login,
            Capability::AppBoost => &mut self.app_boost,
            Capability::DelayedBoost => &mut self.delayed_boost,
            Capability::AppOutput => &mut self.app_output,
            Capability::OutputChoice => &mut self.output_choice,
            Capability::AppEqualizer => &mut self.app_equalizer,
            Capability::CaretPosition => &mut self.caret_position,
            Capability::AppActivation => &mut self.app_activation,
            Capability::AppList => &mut self.app_list,
            Capability::SystemSound => &mut self.system_sound,
            Capability::SelectionCopy => &mut self.selection_copy,
            Capability::DragOut => &mut self.drag_out,
            Capability::ModelGpu => &mut self.model_gpu,
            Capability::Translucency => &mut self.translucency,
        };
        *field = support;
        self
    }

    /// Every capability with its field name, in declaration order.
    pub fn entries(&self) -> [(&'static str, Support); 35] {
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
            per_app_playback,
            color_pick,
            keep_awake,
            system_sample,
            gpu_sample,
            processes,
            overlay_windows,
            global_pointer,
            terminal,
            output_level,
            input_level,
            input_choice,
            homebrew,
            launch_at_login,
            app_boost,
            delayed_boost,
            app_output,
            output_choice,
            app_equalizer,
            caret_position,
            app_activation,
            app_list,
            system_sound,
            selection_copy,
            drag_out,
            model_gpu,
            translucency,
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
            ("per_app_playback", per_app_playback),
            ("color_pick", color_pick),
            ("keep_awake", keep_awake),
            ("system_sample", system_sample),
            ("gpu_sample", gpu_sample),
            ("processes", processes),
            ("overlay_windows", overlay_windows),
            ("global_pointer", global_pointer),
            ("terminal", terminal),
            ("output_level", output_level),
            ("input_level", input_level),
            ("input_choice", input_choice),
            ("homebrew", homebrew),
            ("launch_at_login", launch_at_login),
            ("app_boost", app_boost),
            ("delayed_boost", delayed_boost),
            ("app_output", app_output),
            ("output_choice", output_choice),
            ("app_equalizer", app_equalizer),
            ("caret_position", caret_position),
            ("app_activation", app_activation),
            ("app_list", app_list),
            ("system_sound", system_sound),
            ("selection_copy", selection_copy),
            ("drag_out", drag_out),
            ("model_gpu", model_gpu),
            ("translucency", translucency),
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
            entries[13],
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
        let no_mixer = Capabilities::ALL.with(Capability::PerAppVolume, Support::Absent);
        for level in [
            Capability::OutputLevel,
            Capability::InputLevel,
            Capability::InputChoice,
            Capability::AppBoost,
            Capability::DelayedBoost,
            Capability::AppOutput,
            Capability::OutputChoice,
            Capability::AppEqualizer,
        ] {
            assert!(Capabilities::ALL.offers(Some(level)));
            assert!(!no_mixer.offers(Some(level)), "{level:?} without the mixer");
        }
        let no_boost = Capabilities::ALL.with(Capability::AppBoost, Support::Absent);
        assert!(
            !no_boost.offers(Some(Capability::DelayedBoost)),
            "no boost switch without a boost"
        );
        let no_samples = Capabilities::ALL.with(Capability::SystemSample, Support::Absent);
        assert!(!no_samples.offers(gpu), "no GPU load without samples");
        let limited = samples.with(Capability::GpuSample, Support::Limited("platform.x"));
        assert!(limited.offers(gpu));
        for capability in Capability::ALL {
            assert_ne!(capability.requires(), Some(capability));
        }
    }

    #[test]
    fn a_withdrawn_capability_is_absent_and_the_others_stay() {
        let withdrawn = bit(Capability::OutputChoice) | bit(Capability::InputChoice);
        let left = without(Capabilities::ALL, withdrawn);
        assert_eq!(
            left,
            Capabilities::ALL
                .with(Capability::OutputChoice, Support::Absent)
                .with(Capability::InputChoice, Support::Absent)
        );
        assert!(!left.offers(Some(Capability::OutputChoice)));
        assert!(left.offers(Some(Capability::PerAppVolume)));
        assert_eq!(without(Capabilities::ALL, 0), Capabilities::ALL);
        let bits: Vec<u64> = Capability::ALL.into_iter().map(bit).collect();
        assert!(
            bits.iter()
                .enumerate()
                .all(|(index, bit)| *bit == 1 << index),
            "one bit each"
        );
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
    fn homebrew_can_exist_on_macos_and_linux_and_not_on_windows() {
        let expected = if cfg!(any(target_os = "macos", target_os = "linux")) {
            Support::Available
        } else {
            Support::Absent
        };
        assert_eq!(capabilities().homebrew, expected);
        assert_eq!(Capability::Homebrew.requires(), None);
    }

    #[test]
    fn a_system_sound_plays_on_macos_on_linux_with_a_player_and_not_in_a_windows_test_build() {
        #[cfg(target_os = "linux")]
        let expected = crate::linux::sound::system_sound_support();
        #[cfg(not(target_os = "linux"))]
        let expected = if cfg!(target_os = "macos") {
            Support::Available
        } else {
            Support::Absent
        };
        assert_eq!(capabilities().system_sound, expected);
        assert_eq!(Capability::SystemSound.requires(), None);
    }

    #[test]
    fn on_windows_the_app_equalizer_comes_with_the_boost_and_nothing_else_does() {
        for boost in [Support::Available, Support::Absent] {
            let found = windows_boost(boost);
            assert_eq!(found.app_equalizer, boost);
            assert_eq!(found.app_boost, boost);
            assert_eq!(found.delayed_boost, boost);
            let rest = found
                .with(Capability::AppEqualizer, Support::Absent)
                .with(Capability::AppBoost, Support::Absent)
                .with(Capability::DelayedBoost, Support::Absent);
            assert_eq!(rest, Capabilities::NONE);
        }
    }

    #[test]
    fn an_app_equalizer_needs_per_app_volume_and_is_absent_in_a_windows_test_build() {
        assert_eq!(
            capabilities().offers(Some(Capability::AppEqualizer)),
            cfg!(target_os = "macos")
        );
        assert_eq!(
            Capability::AppEqualizer.requires(),
            Some(Capability::PerAppVolume)
        );
        let no_mixer = capabilities().with(Capability::PerAppVolume, Support::Absent);
        assert!(!no_mixer.offers(Some(Capability::AppEqualizer)));
    }

    #[test]
    fn the_app_list_is_offered_on_macos_linux_and_windows_and_refused_as_unsupported_elsewhere() {
        let offered = capabilities().offers(Some(Capability::AppList));
        assert_eq!(
            offered,
            cfg!(any(
                target_os = "macos",
                target_os = "linux",
                target_os = "windows"
            ))
        );
        assert_eq!(Capability::AppList.requires(), None);
        if !offered {
            let app = crate::AppId::new(crate::AppIdKind::Desktop, "org.mozilla.firefox");
            assert!(is_unsupported(&crate::installed_apps().unwrap_err()));
            assert!(is_unsupported(&crate::launch_app(&app).unwrap_err()));
        }
    }

    #[test]
    fn the_models_have_a_gpu_only_on_apple_silicon() {
        let apple_silicon = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        assert_eq!(
            capabilities().offers(Some(Capability::ModelGpu)),
            apple_silicon
        );
        assert_eq!(Capability::ModelGpu.requires(), None);
    }

    #[test]
    fn windows_can_be_translucent_only_on_macos() {
        assert_eq!(
            capabilities().offers(Some(Capability::Translucency)),
            cfg!(target_os = "macos")
        );
        if !cfg!(target_os = "macos") {
            assert!(!crate::glass_available());
            assert_eq!(crate::display_needs(), crate::DisplayNeeds::default());
        }
    }

    #[test]
    fn windows_test_build_offers_its_functions_but_no_watch_awake_gpu_login_or_media() {
        if !cfg!(target_os = "windows") {
            return;
        }
        // A test build never watches the clipboard, names its app, keeps the computer awake,
        // hooks the input for a colour pick, opens the GPU's PDH query, writes the login items,
        // talks to the media sessions, presses a media key, reads other apps' selections nor
        // reaches the sound system, so `PasteboardWatch`, `SourceApp`, `KeepAwake`, `ColorPick`,
        // `GpuSample`, `LaunchAtLogin`, `MediaKeys`, `PerAppPlayback`, `PerAppVolume`,
        // `SelectionCopy` and both device choices stay absent here; the processes are only read,
        // and the only test that stops one stops a child it started.
        // `CaptureHiding` follows the Windows build (checked below).
        let offered = [
            Capability::Tray,
            Capability::GlobalHotkeys,
            Capability::SyntheticPaste,
            Capability::SystemSample,
            Capability::Processes,
            Capability::OverlayWindows,
            Capability::GlobalPointer,
            Capability::CaretPosition,
            Capability::AppList,
        ];
        #[cfg(target_os = "windows")]
        assert_eq!(
            capabilities().get(Capability::CaptureHiding),
            crate::windows::overlay::capture_support()
        );
        for capability in Capability::ALL {
            if capability == Capability::CaptureHiding {
                continue;
            }
            let want = if offered.contains(&capability) {
                Support::Available
            } else {
                Support::Absent
            };
            assert_eq!(
                capabilities().get(capability),
                want,
                "{}",
                capability.name()
            );
        }
    }

    #[test]
    fn a_test_build_never_reaches_the_windows_clipboard() {
        if cfg!(target_os = "windows") {
            assert_eq!(capabilities().pasteboard_watch, Support::Absent);
            assert!(crate::system_pasteboard().is_err());
        }
    }

    #[test]
    fn a_test_build_never_reaches_the_windows_media_sessions() {
        // Elsewhere the same calls would press a real media key.
        if !cfg!(target_os = "windows") {
            return;
        }
        assert_eq!(capabilities().media_keys, Support::Absent);
        assert_eq!(capabilities().per_app_playback, Support::Absent);
        let refused = |result: Result<(), crate::MediaKeyError>| {
            matches!(result, Err(crate::MediaKeyError::Failed(reason))
                if reason.contains("not available"))
        };
        for key in [
            crate::MediaKey::PlayPause,
            crate::MediaKey::Next,
            crate::MediaKey::Previous,
        ] {
            assert!(refused(crate::send_media_key(key)), "{key:?}");
        }
        assert!(refused(crate::media_players().map(drop)));
        assert!(refused(crate::command_player(
            "Spotify.exe",
            crate::PlayerCommand::Play
        )));
    }

    #[test]
    fn a_test_build_reads_the_windows_load_without_a_pdh_query() {
        if !cfg!(target_os = "windows") {
            return;
        }
        assert_eq!(capabilities().gpu_sample, Support::Absent);
        let sample = crate::system_sample().unwrap();
        assert_eq!(sample.gpu_percent, None);
        assert!(sample.cpu.busy <= sample.cpu.total && sample.cpu.total > 0);
        assert!(sample.memory_used <= sample.memory_total && sample.memory_total > 0);
    }

    #[test]
    fn a_test_build_never_asks_windows_about_its_windows_and_processes() {
        if !cfg!(target_os = "windows") {
            return;
        }
        assert_eq!(capabilities().source_app, Support::Absent);
        assert!(crate::running_apps().is_empty());
        let app = crate::AppId::new(crate::AppIdKind::Exe, r"c:\windows\explorer.exe");
        assert_eq!(crate::installed_app(&app, 32), None);
    }

    #[test]
    fn a_test_build_never_hooks_the_windows_input_for_a_colour_pick() {
        if cfg!(target_os = "windows") {
            assert_eq!(capabilities().color_pick, Support::Absent);
            let error = crate::pick_color(Box::new(|_| panic!("no pick runs"))).unwrap_err();
            assert!(is_unsupported(&error));
        }
    }

    #[test]
    fn a_test_build_never_reaches_the_windows_sound_system() {
        if !cfg!(target_os = "windows") {
            return;
        }
        assert_eq!(capabilities().per_app_volume, Support::Absent);
        assert_eq!(capabilities().input_choice, Support::Absent);
        let error = crate::system_audio_source().err().unwrap();
        assert!(is_unsupported(&error), "{error:#}");
        assert_eq!(crate::output_mute(), None);
        assert_eq!(crate::input_mute(), None);
        assert_eq!(crate::owning_app(crate::Pid(std::process::id())), None);
    }

    #[test]
    fn a_test_build_never_keeps_windows_awake() {
        if cfg!(target_os = "windows") {
            assert_eq!(capabilities().keep_awake, Support::Absent);
            assert!(crate::keep_awake().is_err());
        }
    }

    #[test]
    fn a_test_build_never_reads_or_writes_the_login_items() {
        assert_eq!(capabilities().launch_at_login, Support::Absent);
        let command = crate::LoginCommand {
            program: "/usr/bin/toolcrab".into(),
            args: vec!["--background".into()],
        };
        assert!(is_unsupported(
            &crate::launch_at_login(&command).unwrap_err()
        ));
        for enabled in [true, false] {
            let error = crate::set_launch_at_login(enabled, &command).unwrap_err();
            assert!(is_unsupported(&error), "{error:#}");
        }
    }

    #[test]
    fn a_watcher_that_started_with_older_capabilities_is_told_at_once() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicUsize;
        let register = |seen: Capabilities| {
            let calls = Arc::new(AtomicUsize::new(0));
            let counted = calls.clone();
            on_capabilities_changed(
                seen,
                Box::new(move || {
                    counted.fetch_add(1, Ordering::SeqCst);
                }),
            );
            calls.load(Ordering::SeqCst)
        };
        let now = capabilities();
        assert_eq!(register(now), 0, "nothing changed since");
        let older = now.with(Capability::Tray, Support::Absent);
        let older = if older == now {
            now.with(Capability::Tray, Support::Available)
        } else {
            older
        };
        assert_eq!(register(older), 1, "a change it did not see");
    }

    #[test]
    fn the_capabilities_are_probed_once_and_stay() {
        assert_eq!(capabilities(), capabilities());
        if cfg!(target_os = "macos") {
            assert_eq!(
                capabilities(),
                Capabilities::ALL
                    .with(Capability::PerAppPlayback, Support::Absent)
                    .with(Capability::OutputLevel, Support::Absent)
                    .with(Capability::DelayedBoost, Support::Absent)
                    .with(Capability::LaunchAtLogin, Support::Absent),
                "macOS offers every function but commanding one app's player, the output level, \
                 a boost behind a switch and, in a test build, launch at login"
            );
        } else {
            // The tray, the hotkeys, pasting, the media keys, per-app playback, keep awake and the colour picker
            // depend on the session bus, the clipboard and the overlay windows on an X server,
            // the samples and the processes on procfs, the GPU load on sysfs (`nvidia-smi`
            // outside tests), the terminal on `PATH`; the sound server is never connected to here.
            // Windows also has the pointer watch, the caret and, by its build, capture hiding.
            let rest = Capabilities {
                terminal: Support::Absent,
                system_sample: Support::Absent,
                gpu_sample: Support::Absent,
                processes: Support::Absent,
                per_app_volume: Support::Absent,
                output_level: Support::Absent,
                input_level: Support::Absent,
                input_choice: Support::Absent,
                app_boost: Support::Absent,
                app_output: Support::Absent,
                output_choice: Support::Absent,
                tray: Support::Absent,
                global_hotkeys: Support::Absent,
                synthetic_paste: Support::Absent,
                media_keys: Support::Absent,
                per_app_playback: Support::Absent,
                keep_awake: Support::Absent,
                color_pick: Support::Absent,
                pasteboard_watch: Support::Absent,
                overlay_windows: Support::Absent,
                global_pointer: Support::Absent,
                capture_hiding: Support::Absent,
                homebrew: Support::Absent,
                caret_position: Support::Absent,
                app_activation: Support::Absent,
                app_list: Support::Absent,
                system_sound: Support::Absent,
                ..capabilities()
            };
            assert_eq!(rest, Capabilities::NONE, "no other function yet");
            assert_eq!(
                capabilities().per_app_volume,
                Support::Absent,
                "a test never connects to the sound server"
            );
        }
    }
}
