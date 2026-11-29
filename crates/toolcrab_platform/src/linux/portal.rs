//! xdg-desktop-portal backend for the hotkeys (GlobalShortcuts), the probes of the portal's
//! interfaces (pasting, keep awake, the colour picker), and the app id other portal calls use.
//!
//! The hotkeys use one connection on the thread `toolcrab-portal`, registered under the app id
//! first (an unsandboxed app has no id otherwise, and the portal refuses a session without one),
//! and one session for the whole app that binds every hotkey in one request; a connection that
//! failed is made anew when the app asks again. The portal's signals are read on
//! `toolcrab-portal-signals`.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::time::Duration;

use ashpd::desktop::global_shortcuts::{
    Activated, BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut,
    ShortcutsChanged,
};
use ashpd::desktop::{CreateSessionOptions, Session};

use super::shortcuts::{self, Failure, HotkeySetup, PortalSeen};
use crate::{HotkeyEvent, HotkeyRequest, Hotkeys, HotkeysState, HotkeysStatus, Support};

pub(super) const DESKTOP: &str = "org.freedesktop.portal.Desktop";
pub(super) const DESKTOP_PATH: &str = "/org/freedesktop/portal/desktop";
const SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
const REMOTE_DESKTOP: &str = "org.freedesktop.portal.RemoteDesktop";
pub(super) const INHIBIT: &str = "org.freedesktop.portal.Inhibit";
pub(super) const SCREENSHOT: &str = "org.freedesktop.portal.Screenshot";
/// The session's screensaver, which KDE and XFCE serve; also its interface.
pub(super) const SCREENSAVER: &str = "org.freedesktop.ScreenSaver";

/// The app id for the portal calls made without one (`register_app`), set once at start.
static APP_ID: OnceLock<String> = OnceLock::new();

pub(crate) fn remember_app_id(app_id: &str) {
    let _ = APP_ID.set(app_id.to_string());
}

/// The app's name for a service that wants one: its id, else "Toolcrab".
pub(super) fn app_name() -> &'static str {
    APP_ID.get().map_or("Toolcrab", String::as_str)
}

/// Registers `connection` under the remembered app id, so the desktop names the app; a portal
/// without the registry still serves it unnamed. Must be the connection's first portal call.
pub(super) async fn register_app(connection: &zbus::Connection) {
    let Some(app_id) = APP_ID
        .get()
        .and_then(|id| ashpd::AppID::try_from(id.as_str()).ok())
    else {
        return;
    };
    let _ = ashpd::register_host_app_with_connection(connection.clone(), app_id).await;
}

/// What the bus says of the portal's `interface`; a portal that is not running is not started
/// to ask.
pub(super) fn interface_on(
    connection: &zbus::blocking::Connection,
    interface: &'static str,
) -> super::awake::InterfaceSeen {
    use super::awake::InterfaceSeen as Seen;
    match portal_seen(connection) {
        Ok(PortalSeen::Running { .. }) => {
            Seen::Running(property(connection, interface, "version").ok())
        }
        Ok(PortalSeen::Startable) => Seen::Startable,
        Ok(PortalSeen::Missing) | Err(_) => Seen::Missing,
    }
}

/// Whether `name` has an owner on the bus now.
pub(super) fn has_owner(connection: &zbus::blocking::Connection, name: &'static str) -> bool {
    let owned = || -> zbus::Result<bool> {
        let bus = zbus::blocking::fdo::DBusProxy::new(connection)?;
        Ok(bus.name_has_owner(zbus::names::BusName::from_static_str(name)?)?)
    };
    owned().unwrap_or(false)
}

/// The pause before the one retry of a failed connection (`shortcuts::retries`).
const RETRY_AFTER: Duration = Duration::from_secs(3);

/// Whether the portal offers GlobalShortcuts, asked so that a portal not running yet is not
/// started (every CLI run asks).
pub(super) fn support_on(connection: &zbus::blocking::Connection) -> Support {
    shortcuts::hotkeys_support(portal_seen(connection).unwrap_or(PortalSeen::Missing))
}

/// What the bus says of the portal's RemoteDesktop; a portal that is not running is not started
/// to ask.
pub(super) fn remote_desktop_on(
    connection: &zbus::blocking::Connection,
) -> super::remote_desktop::PortalSeen {
    use super::remote_desktop::PortalSeen as Seen;
    match portal_seen(connection) {
        Ok(PortalSeen::Running { .. }) => Seen::Running {
            version: property(connection, REMOTE_DESKTOP, "version").ok(),
            device_types: property(connection, REMOTE_DESKTOP, "AvailableDeviceTypes").ok(),
        },
        Ok(PortalSeen::Startable) => Seen::Startable,
        Ok(PortalSeen::Missing) | Err(_) => Seen::Missing,
    }
}

fn portal_seen(connection: &zbus::blocking::Connection) -> zbus::Result<PortalSeen> {
    let bus = zbus::blocking::fdo::DBusProxy::new(connection)?;
    let name = zbus::names::BusName::from_static_str(DESKTOP)?;
    if bus.name_has_owner(name)? {
        return Ok(PortalSeen::Running {
            shortcuts_version: property(connection, SHORTCUTS, "version").ok(),
        });
    }
    let startable = bus
        .list_activatable_names()?
        .iter()
        .any(|known| known.as_str() == DESKTOP);
    Ok(if startable {
        PortalSeen::Startable
    } else {
        PortalSeen::Missing
    })
}

/// The `u32` property `name` of the portal's `interface`.
pub(super) fn property(
    connection: &zbus::blocking::Connection,
    interface: &'static str,
    name: &str,
) -> zbus::Result<u32> {
    let properties = zbus::blocking::fdo::PropertiesProxy::builder(connection)
        .destination(DESKTOP)?
        .path(DESKTOP_PATH)?
        .build()?;
    let interface = zbus::names::InterfaceName::from_static_str(interface)?;
    Ok(u32::try_from(properties.get(interface, name)?)?)
}

/// The status and the app's callback, shared by the handle and the portal threads.
struct Shared {
    status: Mutex<HotkeysStatus>,
    on_event: Mutex<Box<dyn Fn(HotkeyEvent) + Send>>,
    /// Where the keys are changed; known once the portal is connected.
    setup: Mutex<Option<HotkeySetup>>,
}

impl Shared {
    fn setup(&self) -> Option<HotkeySetup> {
        self.setup
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn status(&self) -> MutexGuard<'_, HotkeysStatus> {
        self.status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn change(&self, change: impl FnOnce(&mut HotkeysStatus)) {
        let status = {
            let mut status = self.status();
            change(&mut status);
            status.clone()
        };
        if let Ok(on_event) = self.on_event.lock() {
            on_event(HotkeyEvent::Changed(status));
        }
    }

    fn pressed(&self, id: &'static str) {
        if let Ok(on_event) = self.on_event.lock() {
            on_event(HotkeyEvent::Pressed(id));
        }
    }
}

/// A request to the portal thread.
enum Ask {
    /// A new session that binds every hotkey again.
    Bind,
    /// The portal's dialog for the session's keys.
    Configure,
}

struct PortalHotkeys {
    shared: Arc<Shared>,
    /// The id the desktop knows the app by, and its entry's name (`desktop_entry::install`).
    app_id: String,
    /// Dropping it ends the portal thread.
    ask: mpsc::Sender<Ask>,
}

impl Hotkeys for PortalHotkeys {
    fn status(&self) -> HotkeysStatus {
        self.shared.status().clone()
    }

    fn ask_again(&self) {
        let _ = self.ask.send(Ask::Bind);
    }

    fn can_configure(&self) -> bool {
        self.shared.setup().is_some()
    }

    fn configure(&self) {
        match self.shared.setup() {
            Some(HotkeySetup::Portal) => {
                let _ = self.ask.send(Ask::Configure);
            }
            Some(HotkeySetup::Program { program, args }) => {
                let mut command = std::process::Command::new(program);
                command
                    .args(args)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                if let Err(error) = super::launch(command) {
                    eprintln!("toolcrab: cannot open the desktop's shortcut settings: {error:#}");
                }
            }
            None => {}
        }
    }

    fn can_install(&self) -> bool {
        matches!(self.shared.status().state, HotkeysState::DesktopFileMissing)
    }

    fn install(&self) {
        match super::desktop_entry::install(&self.app_id) {
            Ok(()) => self.ask_again(),
            Err(error) => {
                eprintln!("toolcrab: cannot add Toolcrab to the desktop's apps menu: {error:#}");
            }
        }
    }
}

pub(crate) fn register_hotkeys(
    app_id: &str,
    requests: Vec<HotkeyRequest>,
    on_event: Box<dyn Fn(HotkeyEvent) + Send>,
) -> Box<dyn Hotkeys> {
    let ids: Vec<&'static str> = requests.iter().map(|request| request.id).collect();
    // Binding no ids would wipe the keys the desktop keeps for this app.
    let state = if ids.is_empty() {
        HotkeysState::Ready
    } else {
        HotkeysState::Pending
    };
    let shared = Arc::new(Shared {
        status: Mutex::new(HotkeysStatus {
            state,
            bindings: shortcuts::bindings(&ids, &[]),
        }),
        on_event: Mutex::new(on_event),
        setup: Mutex::new(None),
    });
    let (ask, asked) = mpsc::channel();
    if !ids.is_empty() {
        let thread_shared = shared.clone();
        let app_id = app_id.to_string();
        let spawned = std::thread::Builder::new()
            .name("toolcrab-portal".into())
            .spawn(move || {
                let served = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    serve(&app_id, &requests, &thread_shared, &asked)
                }));
                if let Err(panic) = served {
                    let state = HotkeysState::Failed(format!(
                        "the portal thread stopped: {}",
                        panic_text(panic.as_ref())
                    ));
                    thread_shared.change(|status| status.state = state);
                }
            });
        if let Err(error) = spawned {
            let state = HotkeysState::Failed(format!("cannot start the portal thread: {error}"));
            shared.change(|status| status.state = state);
        }
    }
    Box::new(PortalHotkeys {
        shared,
        app_id: app_id.to_string(),
        ask,
    })
}

/// The portal thread: connects, binds, binds again on each `asked`, and closes the session and
/// the connection once the handle is gone.
fn serve(
    app_id: &str,
    requests: &[HotkeyRequest],
    shared: &Arc<Shared>,
    asked: &mpsc::Receiver<Ask>,
) {
    let ids: Vec<&'static str> = requests.iter().map(|request| request.id).collect();
    let (connection, portal) = loop {
        let Some((connection, portal)) = connected(app_id, shared, asked) else {
            return;
        };
        let Err(error) = listen(&connection, ids.clone(), shared.clone()) else {
            break (connection, portal);
        };
        let state = HotkeysState::Failed(format!("cannot read the portal's signals: {error}"));
        shared.change(|status| status.state = state);
        let _ = zbus::block_on(connection.close());
        if !asked_to_bind(asked) {
            return;
        }
        shared.change(|status| status.state = HotkeysState::Pending);
    };
    *shared
        .setup
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = setup_for(portal.version(), app_id);
    let mut session = zbus::block_on(bind(&portal, requests, shared));
    while let Ok(ask) = asked.recv() {
        if let Ask::Configure = ask {
            let shown = match &session {
                Some(session) => zbus::block_on(portal.configure_shortcuts(
                    session,
                    None,
                    ConfigureShortcutsOptions::default(),
                ))
                .map_err(|error| error.to_string()),
                None => Err("no portal session".into()),
            };
            if let Err(error) = shown {
                eprintln!("toolcrab: cannot open the desktop's shortcut dialog: {error}");
            }
            continue;
        }
        if let Some(old) = session.take() {
            let _ = zbus::block_on(old.close());
        }
        shared.change(|status| status.state = HotkeysState::Pending);
        session = zbus::block_on(bind(&portal, requests, shared));
    }
    if let Some(session) = session {
        let _ = zbus::block_on(session.close());
    }
    let _ = zbus::block_on(connection.close());
}

/// A connection to the portal, the status saying each failure. After one, the next
/// `Ask::Bind` connects anew: the registration under `app_id` is a new connection's first call,
/// so only a new one repeats it (after `desktop_entry::install`, with one more try a moment
/// later while the desktop notices the new entry). `None` once the handle is gone.
fn connected(
    app_id: &str,
    shared: &Shared,
    asked: &mpsc::Receiver<Ask>,
) -> Option<(zbus::Connection, GlobalShortcuts)> {
    let mut asked_again = false;
    loop {
        let retries = |state: &HotkeysState| {
            shortcuts::retries(state)
                || (asked_again && matches!(state, HotkeysState::DesktopFileMissing))
        };
        let attempt = match zbus::block_on(connect(app_id)) {
            Err(state) if retries(&state) => {
                std::thread::sleep(RETRY_AFTER);
                zbus::block_on(connect(app_id))
            }
            attempt => attempt,
        };
        match attempt {
            Ok(connected) => return Some(connected),
            Err(state) => shared.change(|status| status.state = state),
        }
        if !asked_to_bind(asked) {
            return None;
        }
        asked_again = true;
        shared.change(|status| status.state = HotkeysState::Pending);
    }
}

/// Waits for the next `Ask::Bind`, skipping the rest; `false` once the handle is gone.
fn asked_to_bind(asked: &mpsc::Receiver<Ask>) -> bool {
    loop {
        match asked.recv() {
            Ok(Ask::Bind) => return true,
            Ok(Ask::Configure) => {}
            Err(_) => return false,
        }
    }
}

/// `shortcuts::hotkey_setup` in this session, for a portal of GlobalShortcuts `version`.
fn setup_for(version: u32, app_id: &str) -> Option<HotkeySetup> {
    let session = super::session::current()?;
    shortcuts::hotkey_setup(version, &session.desktop, app_id, |program| {
        super::programs::find(&[program]).is_some()
    })
}

/// What a panic said, for the log.
pub(super) fn panic_text(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|text| (*text).to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic".into())
}

/// A new connection registered under `app_id` with the GlobalShortcuts portal on it.
async fn connect(app_id: &str) -> Result<(zbus::Connection, GlobalShortcuts), HotkeysState> {
    let failed =
        |error: &dyn std::fmt::Display| shortcuts::state_after(Failure::Error(&error.to_string()));
    let connection = zbus::Connection::session()
        .await
        .map_err(|error| failed(&error))?;
    let app_id = ashpd::AppID::try_from(app_id).map_err(|error| failed(&error))?;
    // Must be the connection's first portal call: the registry refuses a connection that the
    // portal already knows.
    ashpd::register_host_app_with_connection(connection.clone(), app_id)
        .await
        .map_err(|error| failed(&error))?;
    let portal = GlobalShortcuts::with_connection(connection.clone())
        .await
        .map_err(|error| match error {
            ashpd::Error::PortalNotFound(_) => shortcuts::state_after(Failure::NoInterface),
            error => failed(&error),
        })?;
    Ok((connection, portal))
}

/// Opens a session and binds every hotkey in one request (the portal keeps only the ids of the
/// last bind); the status gets the outcome. The session, unless it could not be opened.
async fn bind(
    portal: &GlobalShortcuts,
    requests: &[HotkeyRequest],
    shared: &Shared,
) -> Option<Session<GlobalShortcuts>> {
    let session = match portal.create_session(CreateSessionOptions::default()).await {
        Ok(session) => session,
        Err(error) => {
            shared.change(|status| status.state = failure_state(&error));
            return None;
        }
    };
    let wanted: Vec<NewShortcut> = requests
        .iter()
        .map(|request| {
            let trigger = request
                .preferred
                .as_ref()
                .and_then(shortcuts::preferred_trigger);
            NewShortcut::new(request.id, request.description.as_str())
                .preferred_trigger(trigger.as_deref())
        })
        .collect();
    let answer = portal
        .bind_shortcuts(&session, &wanted, None, BindShortcutsOptions::default())
        .await
        .and_then(|request| request.response());
    match answer {
        Ok(bound) => {
            let assigned: Vec<(&str, &str)> = bound
                .shortcuts()
                .iter()
                .map(|shortcut| (shortcut.id(), shortcut.trigger_description()))
                .collect();
            let ids: Vec<&'static str> = requests.iter().map(|request| request.id).collect();
            let bindings =
                shortcuts::refuse_double_taps(requests, shortcuts::bindings(&ids, &assigned));
            shared.change(|status| {
                status.state = HotkeysState::Ready;
                status.bindings = bindings;
            });
        }
        Err(error) => shared.change(|status| status.state = failure_state(&error)),
    }
    Some(session)
}

fn failure_state(error: &ashpd::Error) -> HotkeysState {
    match error {
        ashpd::Error::Response(_) => shortcuts::state_after(Failure::Dismissed),
        error => shortcuts::state_after(Failure::Error(&error.to_string())),
    }
}

/// Reads the portal's GlobalShortcuts signals on their own thread, which ends with the
/// connection. Subscribed before the first bind, so no early signal is missed.
fn listen(
    connection: &zbus::Connection,
    ids: Vec<&'static str>,
    shared: Arc<Shared>,
) -> zbus::Result<()> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .path(DESKTOP_PATH)?
        .interface(SHORTCUTS)?
        .build();
    let blocking = zbus::blocking::Connection::from(connection.clone());
    let signals = zbus::blocking::MessageIterator::for_match_rule(rule, &blocking, None)?;
    std::thread::Builder::new()
        .name("toolcrab-portal-signals".into())
        .spawn(move || {
            for message in signals.flatten() {
                on_signal(&message, &ids, &shared);
            }
        })?;
    Ok(())
}

fn on_signal(message: &zbus::Message, ids: &[&'static str], shared: &Shared) {
    let header = message.header();
    let Some(member) = header.member() else {
        return;
    };
    match member.as_str() {
        "Activated" => {
            let Ok(activated) = message.body().deserialize::<Activated>() else {
                return;
            };
            let id = ids
                .iter()
                .copied()
                .find(|id| *id == activated.shortcut_id());
            if let Some(id) = id {
                shared.pressed(id);
            }
        }
        "ShortcutsChanged" => {
            let Ok(changed) = message.body().deserialize::<ShortcutsChanged>() else {
                return;
            };
            let named: Vec<(&str, &str)> = changed
                .shortcuts()
                .iter()
                .map(|shortcut| (shortcut.id(), shortcut.trigger_description()))
                .collect();
            shared.change(|status| status.bindings = shortcuts::merged(&status.bindings, &named));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_is_logged_with_its_message() {
        let caught = |run: fn()| std::panic::catch_unwind(run).unwrap_err();
        assert_eq!(
            panic_text(caught(|| panic!("left != right")).as_ref()),
            "left != right"
        );
        assert_eq!(
            panic_text(caught(|| panic!("{} != {}", 1, 2)).as_ref()),
            "1 != 2",
            "a formatted message"
        );
        assert_eq!(
            panic_text(caught(|| std::panic::panic_any(7_u8)).as_ref()),
            "a panic"
        );
    }
}
