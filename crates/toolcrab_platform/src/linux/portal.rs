//! xdg-desktop-portal backend for the hotkeys (GlobalShortcuts), the probes of the portal's
//! interfaces (pasting, keep awake, the colour picker), and the app id other portal calls use.
//!
//! The hotkeys use one connection on the thread `toolcrab-portal`, registered under the app id
//! first (an unsandboxed app has no id otherwise, and the portal refuses a session without one),
//! and one session for the whole app that binds every hotkey in one request; a connection that
//! failed is made anew when the app asks again. The portal's signals are read on
//! `toolcrab-portal-signals`, its bus name's owner on `toolcrab-portal-owner`: when the portal
//! restarts, closes the session or the connection breaks, a new connection binds the keys again
//! if they were bound; a bind the user dismissed waits for the user to ask again.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::time::{Duration, Instant};

use ashpd::desktop::global_shortcuts::{
    Activated, BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut,
    ShortcutsChanged,
};
use ashpd::desktop::{CreateSessionOptions, Session};

use super::awake::VersionUnread;
use super::restart::Backoff;
use super::shortcuts::{self, AfterSign, Failure, HotkeySetup, PortalSign};
use crate::{
    HotkeyEvent, HotkeyRequest, Hotkeys, HotkeysState, HotkeysStatus, Support, panic_text,
};

pub(super) const DESKTOP: &str = "org.freedesktop.portal.Desktop";
pub(super) const DESKTOP_PATH: &str = "/org/freedesktop/portal/desktop";
const SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
const REMOTE_DESKTOP: &str = "org.freedesktop.portal.RemoteDesktop";
pub(super) const INHIBIT: &str = "org.freedesktop.portal.Inhibit";
pub(super) const SCREENSHOT: &str = "org.freedesktop.portal.Screenshot";
/// The session's screensaver, which KDE and XFCE serve; also its interface.
pub(super) const SCREENSAVER: &str = "org.freedesktop.ScreenSaver";

/// The app id for the portal calls made without one ([`register_app`]), set once at start.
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
        Ok(PortalSeen::Running) => {
            Seen::Running(zbus::block_on(version_of(connection.inner(), interface)))
        }
        Ok(PortalSeen::Startable) => Seen::Startable,
        Ok(PortalSeen::Missing) => Seen::Missing,
        Err(_) => Seen::Unknown,
    }
}

/// The version of the portal's `interface`; a portal that is not running is started to ask.
/// `ashpd` reports 1 for one it could not read.
pub(super) async fn version_of(
    connection: &zbus::Connection,
    interface: &'static str,
) -> Result<u32, VersionUnread> {
    use zbus::DBusError;

    let read = async || -> zbus::fdo::Result<zbus::zvariant::OwnedValue> {
        let properties = zbus::fdo::PropertiesProxy::builder(connection)
            .destination(DESKTOP)?
            .path(DESKTOP_PATH)?
            .build()
            .await?;
        let interface =
            zbus::names::InterfaceName::from_static_str(interface).map_err(zbus::Error::from)?;
        properties.get(interface, "version").await
    };
    let value = read().await.map_err(|error| {
        VersionUnread::told(interface, Some(error.name().as_str()), error.to_string())
    })?;
    u32::try_from(value).map_err(|error| VersionUnread::told(interface, None, error.to_string()))
}

pub(super) fn has_owner(connection: &zbus::blocking::Connection, name: &'static str) -> bool {
    let owned = || -> zbus::Result<bool> {
        let bus = zbus::blocking::fdo::DBusProxy::new(connection)?;
        Ok(bus.name_has_owner(zbus::names::BusName::from_static_str(name)?)?)
    };
    owned().unwrap_or(false)
}

/// The pause before the one retry of a failed connection ([`shortcuts::retries`]).
const RETRY_AFTER: Duration = Duration::from_secs(3);

/// Whether the portal offers GlobalShortcuts, asked so that a portal not running yet is not
/// started.
pub(super) fn support_on(connection: &zbus::blocking::Connection) -> Support {
    shortcuts::hotkeys_support(interface_on(connection, SHORTCUTS))
}

/// What the bus says of the portal's RemoteDesktop; a portal that is not running is not started
/// to ask.
pub(super) fn remote_desktop_on(
    connection: &zbus::blocking::Connection,
) -> super::remote_desktop::PortalSeen {
    use super::remote_desktop::PortalSeen as Seen;
    match portal_seen(connection) {
        Ok(PortalSeen::Running) => Seen::Running {
            version: property(connection, REMOTE_DESKTOP, "version").ok(),
            device_types: property(connection, REMOTE_DESKTOP, "AvailableDeviceTypes").ok(),
        },
        Ok(PortalSeen::Startable) => Seen::Startable,
        Ok(PortalSeen::Missing) | Err(_) => Seen::Missing,
    }
}

enum PortalSeen {
    Running,
    /// Not running, but the bus starts it on the first call.
    Startable,
    Missing,
}

/// What the bus says of the portal, asked without starting it.
fn portal_seen(connection: &zbus::blocking::Connection) -> zbus::Result<PortalSeen> {
    let bus = zbus::blocking::fdo::DBusProxy::new(connection)?;
    let name = zbus::names::BusName::from_static_str(DESKTOP)?;
    if bus.name_has_owner(name)? {
        return Ok(PortalSeen::Running);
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
    /// What the bus said, from the signal threads of connection number `.0`.
    Sign(u64, PortalSign),
    /// The handle is gone.
    Stop,
}

struct PortalHotkeys {
    shared: Arc<Shared>,
    /// The id the desktop knows the app by, and its entry's name
    /// ([`super::desktop_entry::install`]).
    app_id: String,
    /// Dropping the handle ends the portal thread.
    ask: mpsc::Sender<Ask>,
}

impl Drop for PortalHotkeys {
    fn drop(&mut self) {
        let _ = self.ask.send(Ask::Stop);
    }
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
                    log::error!("cannot open the desktop's shortcut settings: {error:#}");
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
                log::error!("cannot add Toolcrab to the desktop's apps menu: {error:#}");
            }
        }
    }
}

/// Decision record: `docs/adr/0010-linux-dbus-and-portals.md`.
pub(crate) fn register_hotkeys(
    app_id: &str,
    requests: Vec<HotkeyRequest>,
    on_event: Box<dyn Fn(HotkeyEvent) + Send>,
) -> Box<dyn Hotkeys> {
    let ids: Vec<&'static str> = requests.iter().map(|request| request.id).collect();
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
        let signs = ask.clone();
        let spawned = std::thread::Builder::new()
            .name("toolcrab-portal".into())
            .spawn(move || {
                let served = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    serve(&app_id, &requests, &thread_shared, &asked, &signs)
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

/// The portal thread: connects, binds, binds again on each `asked`, connects and binds anew
/// after the hotkeys were lost (`signs` carries the bus's word of that), and closes the session
/// and the connection once the handle is gone.
fn serve(
    app_id: &str,
    requests: &[HotkeyRequest],
    shared: &Arc<Shared>,
    asked: &mpsc::Receiver<Ask>,
    signs: &mpsc::Sender<Ask>,
) {
    let ids: Vec<&'static str> = requests.iter().map(|request| request.id).collect();
    let mut generation = 0;
    let mut after_loss = false;
    let mut pause = None;
    loop {
        generation += 1;
        let Some((connection, portal)) = connected(app_id, shared, asked, after_loss) else {
            return;
        };
        if let Err(error) = listen(&connection, &ids, shared, signs, generation) {
            let state = HotkeysState::Failed(format!("cannot read the portal's signals: {error}"));
            shared.change(|status| status.state = state);
            let _ = zbus::block_on(connection.close());
            if !asked_to_bind(asked) {
                return;
            }
            shared.change(|status| status.state = HotkeysState::Pending);
            after_loss = false;
            continue;
        }
        let owner = zbus::block_on(portal_owner(&connection));
        *shared
            .setup
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = setup_for(portal.version(), app_id);
        let current = (generation, owner.as_deref());
        let ended = serve_session(&portal, requests, shared, asked, current);
        let _ = zbus::block_on(connection.close());
        match ended {
            Ended::Stopped => return,
            Ended::Lost { worked } => {
                shared.change(|status| status.state = HotkeysState::Pending);
                let wait = Backoff::SERVER.next(pause, worked);
                pause = Some(wait);
                if !rest(asked, wait) {
                    return;
                }
                after_loss = true;
            }
            Ended::Stale => {
                if !asked_to_bind(asked) {
                    return;
                }
                shared.change(|status| status.state = HotkeysState::Pending);
                pause = None;
                after_loss = false;
            }
        }
    }
}

/// How the session on one connection ended.
enum Ended {
    /// The handle is gone; the session was closed.
    Stopped,
    /// The bound hotkeys stopped after working for `worked`.
    Lost { worked: Duration },
    /// The connection is of no use any more, nothing bound on it ([`AfterSign::Stale`]).
    Stale,
}

/// Binds on the `current` connection (its number and the portal it talks to) and answers the
/// asks for that session until a sign or the handle's end stops it.
///
/// Decision record: `docs/adr/0010-linux-dbus-and-portals.md`.
fn serve_session(
    portal: &GlobalShortcuts,
    requests: &[HotkeyRequest],
    shared: &Shared,
    asked: &mpsc::Receiver<Ask>,
    (generation, owner): (u64, Option<&str>),
) -> Ended {
    let ready_since = || matches!(shared.status().state, HotkeysState::Ready).then(Instant::now);
    let mut session = zbus::block_on(bind(portal, requests, shared));
    let mut bound_at = ready_since();
    let ended = loop {
        match asked.recv() {
            Ok(Ask::Configure) => {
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
                    log::error!("cannot open the desktop's shortcut dialog: {error}");
                }
            }
            Ok(Ask::Bind) => {
                if let Some(old) = session.take() {
                    let _ = zbus::block_on(old.close());
                }
                shared.change(|status| status.state = HotkeysState::Pending);
                session = zbus::block_on(bind(portal, requests, shared));
                bound_at = ready_since();
            }
            Ok(Ask::Sign(from, sign)) => {
                let last_bind = shared.status().state.clone();
                match shortcuts::after_sign(&sign, from == generation, owner, &last_bind) {
                    AfterSign::Keep => {}
                    AfterSign::Lost => {
                        log::warn!("the portal's hotkeys stopped ({sign:?}); binding them again");
                        let worked = bound_at.map_or(Duration::ZERO, |at| at.elapsed());
                        break Ended::Lost { worked };
                    }
                    AfterSign::Stale => {
                        log::info!("the portal connection ended ({sign:?}); nothing was bound");
                        break Ended::Stale;
                    }
                }
            }
            Ok(Ask::Stop) | Err(_) => break Ended::Stopped,
        }
    };
    if let (Ended::Stopped, Some(session)) = (&ended, session) {
        let _ = zbus::block_on(session.close());
    }
    ended
}

/// A connection to the portal, the status saying each failure. After one, the next
/// [`Ask::Bind`] connects anew: the registration under `app_id` is a new connection's first call,
/// so only a new one repeats it (after [`super::desktop_entry::install`], with one more try a
/// moment later while the desktop notices the new entry). `after_loss`: the hotkeys worked until
/// the portal went away, so a failure that [`shortcuts::retries`] is tried again by itself, the
/// pause growing. `None` once the handle is gone.
fn connected(
    app_id: &str,
    shared: &Shared,
    asked: &mpsc::Receiver<Ask>,
    after_loss: bool,
) -> Option<(zbus::Connection, GlobalShortcuts)> {
    let mut asked_again = false;
    let mut pause = None;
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
        let state = match attempt {
            Ok(connected) => return Some(connected),
            Err(state) => state,
        };
        let again = after_loss && shortcuts::retries(&state);
        shared.change(|status| status.state = state);
        if again {
            let wait = Backoff::SERVER.next(pause, Duration::ZERO);
            pause = Some(wait);
            if !rest(asked, wait) {
                return None;
            }
        } else if asked_to_bind(asked) {
            asked_again = true;
        } else {
            return None;
        }
        shared.change(|status| status.state = HotkeysState::Pending);
    }
}

/// Waits for the next [`Ask::Bind`], skipping the rest; `false` once the handle is gone.
fn asked_to_bind(asked: &mpsc::Receiver<Ask>) -> bool {
    loop {
        match asked.recv() {
            Ok(Ask::Bind) => return true,
            Ok(Ask::Configure | Ask::Sign(..)) => {}
            Ok(Ask::Stop) | Err(_) => return false,
        }
    }
}

/// Waits `pause`, cut short by an [`Ask::Bind`]; `false` once the handle is gone.
fn rest(asked: &mpsc::Receiver<Ask>, pause: Duration) -> bool {
    let until = Instant::now() + pause;
    loop {
        match asked.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Ask::Bind) | Err(mpsc::RecvTimeoutError::Timeout) => return true,
            Ok(Ask::Configure | Ask::Sign(..)) => {}
            Ok(Ask::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return false,
        }
    }
}

/// The unique name of the portal `connection` talks to, `None` when the bus does not say.
async fn portal_owner(connection: &zbus::Connection) -> Option<String> {
    let bus = zbus::fdo::DBusProxy::new(connection).await.ok()?;
    let name = zbus::names::BusName::from_static_str(DESKTOP).ok()?;
    let owner = bus.get_name_owner(name).await.ok()?;
    Some(owner.to_string())
}

/// [`shortcuts::hotkey_setup`] in this session, for a portal of GlobalShortcuts `version`.
fn setup_for(version: u32, app_id: &str) -> Option<HotkeySetup> {
    let session = super::session::current()?;
    shortcuts::hotkey_setup(version, &session.desktop, app_id, |program| {
        super::programs::find(&[program]).is_some()
    })
}

/// A new connection registered under `app_id` with the GlobalShortcuts portal on it.
///
/// Decision record: `docs/adr/0010-linux-dbus-and-portals.md`.
async fn connect(app_id: &str) -> Result<(zbus::Connection, GlobalShortcuts), HotkeysState> {
    let failed =
        |error: &dyn std::fmt::Display| shortcuts::state_after(Failure::Error(&error.to_string()));
    let connection = zbus::Connection::session()
        .await
        .map_err(|error| failed(&error))?;
    let app_id = ashpd::AppID::try_from(app_id).map_err(|error| failed(&error))?;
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

/// Reads the portal's signals and its bus name's owner changes on their own threads, which end
/// with the connection and tell `signs` of everything that can stop the hotkeys, as signs of
/// connection `generation`. Subscribed before the first bind, so no early signal is missed.
///
/// Decision record: `docs/adr/0010-linux-dbus-and-portals.md`.
fn listen(
    connection: &zbus::Connection,
    ids: &[&'static str],
    shared: &Arc<Shared>,
    signs: &mpsc::Sender<Ask>,
    generation: u64,
) -> zbus::Result<()> {
    let portal = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(DESKTOP)?
        .path_namespace(DESKTOP_PATH)?
        .build();
    let owner = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .arg(0, DESKTOP)?
        .build();
    let blocking = zbus::blocking::Connection::from(connection.clone());
    let signals = zbus::blocking::MessageIterator::for_match_rule(portal, &blocking, None)?;
    let owners = zbus::blocking::MessageIterator::for_match_rule(owner, &blocking, None)?;
    let (ids, shared, sign) = (ids.to_vec(), shared.clone(), signs.clone());
    std::thread::Builder::new()
        .name("toolcrab-portal-signals".into())
        .spawn(move || {
            for message in signals.flatten() {
                if let Some(found) = on_signal(&message, &ids, &shared) {
                    let _ = sign.send(Ask::Sign(generation, found));
                }
            }
            let _ = sign.send(Ask::Sign(generation, PortalSign::SignalsEnded));
        })?;
    let sign = signs.clone();
    std::thread::Builder::new()
        .name("toolcrab-portal-owner".into())
        .spawn(move || {
            for message in owners.flatten() {
                if let Ok((_, _, new_owner)) =
                    message.body().deserialize::<(String, String, String)>()
                {
                    let _ = sign.send(Ask::Sign(
                        generation,
                        PortalSign::OwnerChanged { new_owner },
                    ));
                }
            }
        })?;
    Ok(())
}

/// Handles one of the portal's signals; the sign of a session it closed.
fn on_signal(message: &zbus::Message, ids: &[&'static str], shared: &Shared) -> Option<PortalSign> {
    let header = message.header();
    let interface = header.interface()?.as_str();
    let member = header.member()?.as_str();
    match (interface, member) {
        ("org.freedesktop.portal.Session", "Closed") => return Some(PortalSign::SessionClosed),
        (SHORTCUTS, "Activated") => {
            let Ok(activated) = message.body().deserialize::<Activated>() else {
                return None;
            };
            let id = ids
                .iter()
                .copied()
                .find(|id| *id == activated.shortcut_id());
            if let Some(id) = id {
                shared.pressed(id);
            }
        }
        (SHORTCUTS, "ShortcutsChanged") => {
            let Ok(changed) = message.body().deserialize::<ShortcutsChanged>() else {
                return None;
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
    None
}
