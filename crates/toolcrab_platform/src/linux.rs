//! Linux backend. Session detection, the os-release reader, the X11 screen arithmetic, the
//! startup-notification message, the portal's shortcut and paste rules and the clipboard's
//! selection rules are plain Rust, so they build and are tested on every OS. The tray is a
//! StatusNotifierItem; X11 gives the displays, the popover's panel window, the clipboard, the
//! selection for copy on select, the focused window and the keyboard layout; the portal gives
//! the hotkeys, the paste keys, keep awake (else the ScreenSaver service) and the colour picker;
//! MPRIS gives the media keys;
//! procfs gives the machine load, sysfs or `nvidia-smi` the GPU's;
//! `xdg-open` and the file manager open and show files; file previews come from the shared
//! thumbnail cache; processes come from procfs (its reader is plain Rust too); apps come from
//! the desktop entries (`gio launch` starts them) and their icons from the icon theme; the Wayland
//! module is an empty placeholder for a native Wayland backend not written yet.
//! The portal's Settings give reduce motion; the password database the user's names; sysfs and
//! procfs the machine facts; programs on `PATH` the terminal and the system sounds. Audio
//! (devices, mutes, balance, per-app volume and level meters) goes over the PulseAudio
//! native protocol (`pulse-native`); everything above the socket is plain Rust.

use crate::PanelWindow;
use session::Protocol;

pub mod app_list;
#[cfg(target_os = "linux")]
pub(crate) mod app_system;
pub mod apps;
#[cfg(any(test, target_os = "linux"))]
pub mod audio;
pub mod awake;
#[cfg(target_os = "linux")]
mod clipboard;
pub mod color;
pub mod desktop_entry;
pub mod files;
pub mod gpu;
pub mod icon_theme;
pub mod login_item;
pub mod machine;
pub mod media;
pub mod monitor;
pub mod motion;
pub mod os_release;
#[cfg(target_os = "linux")]
pub(crate) mod paste;
#[cfg(target_os = "linux")]
pub(crate) mod portal;
#[cfg(target_os = "linux")]
pub(crate) mod primary;
#[cfg(target_os = "linux")]
pub(crate) mod processes;
pub mod procfs;
pub mod programs;
pub mod remote_desktop;
pub mod restart;
pub mod screens;
pub mod selection;
pub mod session;
pub mod shortcuts;
pub mod sound;
pub mod source;
pub mod startup;
pub mod thumbnail_cache;
#[cfg(target_os = "linux")]
pub(crate) mod tray;
pub mod user;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "linux")]
mod x11;

/// Whether the probes may start a program (`nvidia-smi`) or connect to the sound server;
/// never in a test build (this crate's tests or feature `test-support`).
#[cfg(target_os = "linux")]
pub(crate) const PROBES_TOUCH_SYSTEM: bool = !cfg!(any(test, feature = "test-support"));

/// The `WAYLAND_DISPLAY` that [`choose_display_backend`] hid from GPUI.
#[cfg(target_os = "linux")]
static HIDDEN_WAYLAND_DISPLAY: std::sync::OnceLock<std::ffi::OsString> = std::sync::OnceLock::new();

/// Steers GPUI to [`session::backend`]: on GNOME it hides `WAYLAND_DISPLAY` so GPUI connects to
/// XWayland; programs started through [`launch`] get it back. Runs while the process has a
/// single thread.
#[cfg(target_os = "linux")]
pub(crate) fn choose_display_backend() {
    let Some(session) = session::current() else {
        return;
    };
    if session.protocol == session::Protocol::Wayland
        && session::backend(&session) == session::Protocol::X11
    {
        if let Some(display) = std::env::var_os("WAYLAND_DISPLAY") {
            let _ = HIDDEN_WAYLAND_DISPLAY.set(display);
        }
        // SAFETY: `main` calls this before GPUI or any other thread starts.
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
    }
}

/// `command` with the session's `WAYLAND_DISPLAY` set again when `hidden` holds it, so a
/// program this app starts (a browser, a terminal) joins the desktop's Wayland session rather
/// than XWayland; the rest of the environment is inherited unchanged.
pub fn with_session_display(
    mut command: std::process::Command,
    hidden: Option<&std::ffi::OsStr>,
) -> std::process::Command {
    if let Some(display) = hidden {
        command.env("WAYLAND_DISPLAY", display);
    }
    command
}

/// The `WAYLAND_DISPLAY` hidden from GPUI; `None` where the app's windows use the session's own
/// protocol.
#[cfg(target_os = "linux")]
fn hidden_wayland_display() -> Option<&'static std::ffi::OsStr> {
    HIDDEN_WAYLAND_DISPLAY
        .get()
        .map(std::ffi::OsString::as_os_str)
}

/// `command` for the desktop's session (see [`with_session_display`]).
#[cfg(target_os = "linux")]
fn in_session(command: std::process::Command) -> std::process::Command {
    with_session_display(command, hidden_wayland_display())
}

/// Starts `command` in the desktop's session without waiting.
#[cfg(target_os = "linux")]
pub(crate) fn launch(command: std::process::Command) -> anyhow::Result<()> {
    crate::spawn_and_reap(in_session(command))
}

/// How the popover's window is made where the app's windows use `backend`: X11 window managers
/// give an override-redirect pop-up no keyboard focus, so there it is a managed window that
/// `finish_panel` makes a panel.
pub fn panel_window_for(backend: Protocol) -> PanelWindow {
    match backend {
        Protocol::X11 => PanelWindow::Managed,
        Protocol::Wayland | Protocol::Unknown => PanelWindow::PopUp,
    }
}

/// How long a `panel` window may be without keyboard focus before it counts as lost: a managed
/// X11 window gets a focus-out for a passing grab of the window manager, which GPUI does not
/// tell from a real one.
pub fn focus_loss_grace_for(panel: PanelWindow) -> std::time::Duration {
    match panel {
        PanelWindow::Managed => std::time::Duration::from_millis(150),
        PanelWindow::PopUp => std::time::Duration::ZERO,
    }
}

/// Whether the island's overlay window works where the app's windows use `backend`: an X11
/// override-redirect window is placed where asked and its input shaped (XFIXES); Wayland lets
/// a client do neither without the layer shell.
pub fn overlay_windows_for(backend: Protocol) -> crate::Support {
    match backend {
        Protocol::X11 => crate::Support::Available,
        Protocol::Wayland | Protocol::Unknown => crate::Support::Absent,
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn overlay_support() -> crate::Support {
    overlay_windows_for(window_protocol())
}

/// The protocol GPUI's windows use in this process.
#[cfg(target_os = "linux")]
pub(crate) fn window_protocol() -> Protocol {
    session::current().map_or(Protocol::Unknown, |session| session::backend(&session))
}

#[cfg(target_os = "linux")]
pub(crate) fn panel_window() -> PanelWindow {
    panel_window_for(window_protocol())
}

#[cfg(target_os = "linux")]
pub(crate) fn finish_panel(
    window: &dyn raw_window_handle::HasWindowHandle,
    frame: crate::ScreenRect,
) -> anyhow::Result<()> {
    match panel_window() {
        PanelWindow::Managed => x11::finish_panel(window, frame),
        PanelWindow::PopUp => Ok(()),
    }
}

/// Ends the launch sequence `id` that the desktop started for a tray click (its busy cursor
/// runs until the sequence ends). Only X11 windows end one this way; a Wayland window would
/// have to be activated with it.
#[cfg(target_os = "linux")]
pub(crate) fn end_startup(id: &str) -> anyhow::Result<()> {
    match window_protocol() {
        Protocol::X11 => x11::end_startup(id),
        Protocol::Wayland | Protocol::Unknown => Ok(()),
    }
}

#[cfg(target_os = "linux")]
pub(crate) use portal::register_hotkeys;

/// What the session bus offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusSupport {
    pub tray: crate::Support,
    pub hotkeys: crate::Support,
    pub paste: crate::Support,
    pub media: crate::Support,
    pub awake: crate::Support,
    pub color: crate::Support,
}

impl BusSupport {
    /// What a bus that does not answer offers.
    pub const NONE: Self = Self {
        tray: crate::Support::Absent,
        hotkeys: crate::Support::Absent,
        paste: crate::Support::Absent,
        media: crate::Support::Absent,
        awake: crate::Support::Absent,
        color: crate::Support::Absent,
    };

    /// `capabilities` with every capability the session bus decides raised to this, never
    /// lowered: a sample can be older than what another thread saw since (the tray watcher
    /// offering the tray), so whichever of the two lands last, the better one stays.
    pub fn apply(self, capabilities: crate::Capabilities) -> crate::Capabilities {
        crate::Capabilities {
            tray: raised(capabilities.tray, self.tray),
            global_hotkeys: raised(capabilities.global_hotkeys, self.hotkeys),
            synthetic_paste: raised(capabilities.synthetic_paste, self.paste),
            media_keys: raised(capabilities.media_keys, self.media),
            per_app_playback: raised(capabilities.per_app_playback, self.media),
            keep_awake: raised(capabilities.keep_awake, self.awake),
            color_pick: raised(capabilities.color_pick, self.color),
            ..capabilities
        }
    }
}

/// The more usable of `known` and `seen`: Available over Limited over Absent; `known` on a tie.
fn raised(known: crate::Support, seen: crate::Support) -> crate::Support {
    let rank = |support: crate::Support| match support {
        crate::Support::Absent => 0,
        crate::Support::Limited(_) => 1,
        crate::Support::Available => 2,
    };
    if rank(seen) > rank(known) {
        seen
    } else {
        known
    }
}

/// How many more times a session bus that did not answer at the first probe is asked.
pub const BUS_PROBES_LATER: usize = 8;

/// The tray's, the hotkeys', the paste keys', the media keys', keep awake's and the colour
/// picker's support, asked on one session bus connection that must answer within
/// `tray::PROBE_TIMEOUT` in all; `None` when it does not.
#[cfg(target_os = "linux")]
pub(crate) fn bus_support() -> Option<BusSupport> {
    let x11 = session::current().is_some_and(|session| x11_reachable(&session));
    let probe = move || -> zbus::Result<_> {
        let connection = zbus::blocking::Connection::session()?;
        Ok(BusSupport {
            tray: tray::support_on(&connection),
            hotkeys: portal::support_on(&connection),
            paste: remote_desktop::paste_support(portal::remote_desktop_on(&connection), x11),
            media: crate::Support::Available,
            awake: awake::support(
                portal::interface_on(&connection, portal::INHIBIT),
                portal::has_owner(&connection, portal::SCREENSAVER),
            ),
            color: color::support(portal::interface_on(&connection, portal::SCREENSHOT)),
        })
    };
    match tray::within(tray::PROBE_TIMEOUT, probe) {
        Some(Ok(found)) => Some(found),
        failed => {
            let why = match failed {
                Some(Err(error)) => error.to_string(),
                _ => "it did not answer in time".into(),
            };
            log::error!("no tray icon, hotkeys or other bus services for now: session bus: {why}");
            None
        }
    }
}

/// Asks the session bus again in the background, the pause growing, until it answers (the
/// capabilities then take what it offers) or `BUS_PROBES_LATER` asks failed.
#[cfg(target_os = "linux")]
pub(crate) fn probe_bus_later() {
    let spawned = std::thread::Builder::new()
        .name("toolcrab-bus-probe".into())
        .spawn(|| {
            for pause in restart::pauses(restart::Backoff::SERVER).take(BUS_PROBES_LATER) {
                std::thread::sleep(pause);
                if let Some(bus) = bus_support() {
                    log::info!("the session bus answered: {bus:?}");
                    crate::capabilities::update_capabilities(|found| bus.apply(found));
                    return;
                }
            }
        });
    if let Err(error) = spawned {
        log::error!("cannot ask the session bus again: {error}");
    }
}

#[cfg(target_os = "linux")]
pub(crate) use awake::keep_awake;
#[cfg(target_os = "linux")]
pub(crate) use color::pick_color;

/// Whether `session` has an X server to watch the clipboard on: an X11 session, or XWayland.
pub fn x11_reachable(session: &session::Session) -> bool {
    session.protocol == Protocol::X11 || session.xwayland
}

/// The clipboard watch: an X server with XFIXES that answers within `clipboard::PROBE_TIMEOUT`.
#[cfg(target_os = "linux")]
pub(crate) fn pasteboard_support() -> crate::Support {
    if !session::current().is_some_and(|session| x11_reachable(&session)) {
        return crate::Support::Absent;
    }
    match tray::within(clipboard::PROBE_TIMEOUT, clipboard::has_xfixes) {
        Some(true) => crate::Support::Available,
        Some(false) | None => crate::Support::Absent,
    }
}

/// Copy on select where the clipboard watch has `pasteboard`: only in an X11 session, where
/// every app's selection is the PRIMARY; XWayland sees only X11 apps' selections. Not used by
/// `capabilities` for now, which holds copy on select to macOS.
pub fn selection_copy_for(
    session: &session::Session,
    pasteboard: crate::Support,
) -> crate::Support {
    if session.protocol == Protocol::X11 && pasteboard.usable() {
        crate::Support::Available
    } else {
        crate::Support::Absent
    }
}

/// How far this session tells a copy's app, where the clipboard watch has `pasteboard`.
#[cfg(target_os = "linux")]
pub(crate) fn source_app_support(pasteboard: crate::Support) -> crate::Support {
    session::current().map_or(crate::Support::Absent, |session| {
        source::support(&session, pasteboard)
    })
}

/// The app of X11's active window in an X11 session; `None` on Wayland (also under XWayland,
/// where a Wayland app in front names no X window).
#[cfg(target_os = "linux")]
pub(crate) fn frontmost_app() -> Option<crate::AppId> {
    if session::current().is_none_or(|session| session.protocol != Protocol::X11) {
        return None;
    }
    let pid = x11::active_window_pid().ok()??;
    app_system::owning_app(crate::Pid(pid))?.app_id
}

/// Activates the topmost window of `app` in an X11 session; Wayland lets no client do that.
#[cfg(target_os = "linux")]
pub(crate) fn activate_app(app: &crate::AppId) -> anyhow::Result<()> {
    if session::current().is_none_or(|session| session.protocol != Protocol::X11) {
        return Err(crate::Unsupported("bringing another app to the front on Wayland").into());
    }
    let window = x11::client_windows()?
        .into_iter()
        .find(|(_, pid)| {
            pid.and_then(|pid| app_system::owning_app(crate::Pid(pid))?.app_id)
                .as_ref()
                == Some(app)
        })
        .ok_or_else(|| anyhow::anyhow!("{app} has no open window"))?;
    x11::activate_window(window.0)
}

/// Whether this session can bring another app to the front: an X11 session.
#[cfg(target_os = "linux")]
pub(crate) fn activation_support() -> crate::Support {
    if session::current().is_some_and(|session| session.protocol == Protocol::X11) {
        crate::Support::Available
    } else {
        crate::Support::Absent
    }
}

#[cfg(target_os = "linux")]
pub(crate) use clipboard::system_pasteboard;
#[cfg(target_os = "linux")]
pub(crate) use files::{
    open_file, open_url, reveal_files, reveal_in_file_manager, reveal_in_file_manager_answered,
    start_open,
};
#[cfg(target_os = "linux")]
pub(crate) use x11::{overlay_debug, set_input_zone, set_overlay_frame, watch_screens};

/// A cached thumbnail only: no thumbnailer is run, and there is no file type icon.
#[cfg(target_os = "linux")]
pub(crate) fn file_thumbnail(
    path: &std::path::Path,
    width: f64,
    height: f64,
    scale: f64,
) -> anyhow::Result<Vec<u8>> {
    crate::thumbnail_with(
        path,
        width,
        height,
        scale,
        std::path::Path::exists,
        |pixels| thumbnail_cache::lookup(path, pixels, |name| std::env::var(name).ok()),
        |_| Err(crate::Unsupported("file type icons").into()),
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn displays() -> Vec<crate::Display> {
    match window_protocol() {
        Protocol::X11 => x11::displays(),
        Protocol::Wayland | Protocol::Unknown => Vec::new(),
    }
}

/// Whether the X server knows where the pointer is, where the app's windows use `backend` and
/// `hidden` is the `WAYLAND_DISPLAY` hidden from GPUI: only in an X11 session, not under XWayland.
pub fn x11_knows_pointer(backend: Protocol, hidden: Option<&std::ffi::OsStr>) -> bool {
    backend == Protocol::X11 && hidden.is_none()
}

#[cfg(target_os = "linux")]
pub(crate) fn pointer_position() -> Option<(f64, f64)> {
    x11_knows_pointer(window_protocol(), hidden_wayland_display())
        .then(x11::pointer_position)
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capabilities, Capability, Support};

    const BUS: [Capability; 7] = [
        Capability::Tray,
        Capability::GlobalHotkeys,
        Capability::SyntheticPaste,
        Capability::MediaKeys,
        Capability::PerAppPlayback,
        Capability::KeepAwake,
        Capability::ColorPick,
    ];

    /// What the first probe finds when the bus does not answer: every other function.
    fn unanswered() -> Capabilities {
        BUS.into_iter()
            .fold(Capabilities::ALL, |found, capability| {
                found.with(capability, Support::Absent)
            })
    }

    #[test]
    fn a_bus_that_answers_late_sets_every_bus_capability_and_nothing_else() {
        let unanswered = unanswered();
        assert_eq!(BusSupport::NONE.apply(unanswered), unanswered);
        let answered = BusSupport {
            tray: Support::Available,
            hotkeys: Support::Available,
            paste: Support::Limited("platform.limited.paste"),
            media: Support::Available,
            awake: Support::Available,
            color: Support::Absent,
        }
        .apply(unanswered);
        assert!(answered.tray.usable() && answered.global_hotkeys.usable());
        assert_eq!(
            answered.synthetic_paste,
            Support::Limited("platform.limited.paste")
        );
        assert!(answered.media_keys.usable() && answered.per_app_playback.usable());
        assert!(answered.keep_awake.usable());
        assert!(!answered.color_pick.usable());
        assert_eq!(
            answered.pasteboard_watch,
            Capabilities::ALL.pasteboard_watch
        );
    }

    #[test]
    fn an_older_bus_sample_never_takes_back_the_tray_the_watcher_offered_in_either_order() {
        let watcher = BusSupport {
            tray: Support::Available,
            ..BusSupport::NONE
        };
        let late_sample = BusSupport {
            hotkeys: Support::Available,
            media: Support::Available,
            ..BusSupport::NONE
        };
        let watcher_first = late_sample.apply(watcher.apply(unanswered()));
        let sample_first = watcher.apply(late_sample.apply(unanswered()));
        assert_eq!(watcher_first, sample_first);
        assert_eq!(watcher_first.tray, Support::Available);
        assert_eq!(watcher_first.global_hotkeys, Support::Available);
        assert_eq!(watcher_first.media_keys, Support::Available);
        assert_eq!(watcher_first.keep_awake, Support::Absent);
    }

    #[test]
    fn a_bus_answer_raises_a_capability_and_never_lowers_it() {
        let limited = Support::Limited("platform.limited.paste");
        let ranks = [Support::Absent, limited, Support::Available];
        for (k, known) in ranks.into_iter().enumerate() {
            for (s, seen) in ranks.into_iter().enumerate() {
                let found = unanswered().with(Capability::SyntheticPaste, known);
                let merged = BusSupport {
                    paste: seen,
                    ..BusSupport::NONE
                }
                .apply(found);
                let expected = if s > k { seen } else { known };
                assert_eq!(merged.synthetic_paste, expected, "{known:?} then {seen:?}");
            }
        }
    }

    #[test]
    fn only_x11_windows_are_made_panels_after_creation() {
        assert_eq!(panel_window_for(Protocol::X11), PanelWindow::Managed);
        assert_eq!(panel_window_for(Protocol::Wayland), PanelWindow::PopUp);
        assert_eq!(panel_window_for(Protocol::Unknown), PanelWindow::PopUp);
    }

    #[test]
    fn only_a_managed_panel_waits_before_focus_counts_as_lost() {
        let managed = focus_loss_grace_for(PanelWindow::Managed);
        assert!(managed > std::time::Duration::ZERO);
        assert!(
            managed < std::time::Duration::from_millis(300),
            "short enough to feel immediate: {managed:?}"
        );
        assert_eq!(
            focus_loss_grace_for(PanelWindow::PopUp),
            std::time::Duration::ZERO
        );
    }

    #[test]
    fn the_clipboard_is_watched_where_an_x_server_runs() {
        let session = |vars: &[(&str, &str)]| {
            session::detect(|name| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            })
        };
        assert!(x11_reachable(&session(&[("DISPLAY", ":0")])));
        assert!(
            x11_reachable(&session(&[
                ("WAYLAND_DISPLAY", "wayland-0"),
                ("DISPLAY", ":0")
            ])),
            "XWayland"
        );
        assert!(
            !x11_reachable(&session(&[("WAYLAND_DISPLAY", "wayland-0")])),
            "Wayland only"
        );
        assert!(!x11_reachable(&session(&[("XDG_SESSION_TYPE", "wayland")])));
        assert!(
            x11_reachable(&session(&[("XDG_SESSION_TYPE", "x11")])),
            "said to be X11; the probe still has to reach the server"
        );
        assert!(!x11_reachable(&session(&[])));
    }

    #[test]
    fn copy_on_select_is_offered_only_in_an_x11_session_with_the_clipboard_watch() {
        use crate::Support::{Absent, Available};
        let session = |vars: &[(&str, &str)]| {
            session::detect(|name| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            })
        };
        let x11 = session(&[("DISPLAY", ":0")]);
        assert_eq!(selection_copy_for(&x11, Available), Available);
        assert_eq!(
            selection_copy_for(&x11, Absent),
            Absent,
            "no XFIXES or no server"
        );
        for other in [
            session(&[("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")]),
            session(&[("WAYLAND_DISPLAY", "wayland-0")]),
            session(&[]),
        ] {
            assert_eq!(selection_copy_for(&other, Available), Absent, "{other:?}");
        }
    }

    #[test]
    fn only_x11_windows_make_the_island() {
        assert_eq!(
            overlay_windows_for(Protocol::X11),
            crate::Support::Available
        );
        assert_eq!(
            overlay_windows_for(Protocol::Wayland),
            crate::Support::Absent
        );
        assert_eq!(
            overlay_windows_for(Protocol::Unknown),
            crate::Support::Absent
        );
        let gnome = session::detect(|name| match name {
            "WAYLAND_DISPLAY" => Some("wayland-0".into()),
            "DISPLAY" => Some(":0".into()),
            "XDG_CURRENT_DESKTOP" => Some("GNOME".into()),
            _ => None,
        });
        assert_eq!(
            overlay_windows_for(session::backend(&gnome)),
            crate::Support::Available,
            "GPUI runs on XWayland there"
        );
    }

    #[test]
    fn the_pointer_is_known_only_in_an_x11_session() {
        let hidden = Some(std::ffi::OsStr::new("wayland-0"));
        assert!(x11_knows_pointer(Protocol::X11, None));
        assert!(
            !x11_knows_pointer(Protocol::X11, hidden),
            "XWayland in a Wayland session"
        );
        for backend in [Protocol::Wayland, Protocol::Unknown] {
            assert!(!x11_knows_pointer(backend, None), "{backend:?}");
            assert!(!x11_knows_pointer(backend, hidden), "{backend:?}");
        }
    }

    #[test]
    fn gnome_on_wayland_gets_the_x11_panel() {
        let gnome = session::detect(|name| match name {
            "WAYLAND_DISPLAY" => Some("wayland-0".into()),
            "DISPLAY" => Some(":0".into()),
            "XDG_CURRENT_DESKTOP" => Some("ubuntu:GNOME".into()),
            _ => None,
        });
        assert_eq!(
            panel_window_for(session::backend(&gnome)),
            PanelWindow::Managed
        );
    }
}
