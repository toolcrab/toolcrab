//! Pasting through the RemoteDesktop portal (rules in [`super::remote_desktop`]). Jobs run one at
//! a time on the thread `toolcrab-paste`, on its own connection registered under the app id: a
//! grant (the portal's dialog, once) and pastes (a session restored with the stored token, Ctrl+V,
//! the session closed). Sessions stay short, since GNOME shows a sharing indicator while one is
//! open.
//! `TOOLCRAB_DEBUG_PASTE=1` logs each job's steps and the focus checks, never the token.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

use ashpd::desktop::remote_desktop::{DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions};
use ashpd::desktop::{PersistMode, Session};
use ashpd::enumflags2::BitFlags;

use super::remote_desktop::{self as rules, JobQueue, Outcome, PasteKeys, TokenStore, Unqueued};
use crate::{Capability, KeysDone, Permission, Unsupported};

/// The pause between two key events, as a hand would leave.
const KEY_GAP: Duration = Duration::from_millis(10);

enum Job {
    /// Shows the portal's dialog and stores the token it gives.
    Grant,
    /// Ctrl+V, or Enter when `enter`, into the focused app, asked at `asked`; `done`, when
    /// given, is told whether the keys went out.
    Keys {
        asked: Instant,
        enter: bool,
        done: Option<KeysDone>,
    },
}

/// What the paste thread starts with.
struct Prepared {
    app_id: String,
    on_change: Box<dyn Fn() + Send>,
}

/// The queue of the paste thread.
static JOBS: JobQueue<Prepared, Job> = JobQueue::new();
/// Whether a token is stored.
static GRANTED: OnceLock<AtomicBool> = OnceLock::new();
/// Whether a grant is queued or running, so a second click shows no second dialog.
static GRANTING: AtomicBool = AtomicBool::new(false);

fn debug() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("TOOLCRAB_DEBUG_PASTE").is_some_and(|value| value == "1"))
}

fn offered() -> bool {
    crate::capabilities()
        .get(Capability::SyntheticPaste)
        .usable()
}

fn token_path() -> Option<std::path::PathBuf> {
    crate::app_dirs()
        .ok()
        .map(|dirs| rules::token_path(&dirs.state))
}

fn granted() -> &'static AtomicBool {
    GRANTED.get_or_init(|| {
        AtomicBool::new(token_path().is_some_and(|path| rules::read_token(&path).is_some()))
    })
}

pub(crate) fn permission() -> Permission {
    rules::permission(offered(), granted().load(Ordering::Relaxed))
}

/// Keeps what the paste thread needs; the first job sent while pasting is offered starts it.
/// `on_change` runs (on that thread) after the permission changed. Later calls do nothing.
pub(crate) fn prepare(app_id: &str, on_change: Box<dyn Fn() + Send>) {
    JOBS.prepare(Prepared {
        app_id: app_id.to_string(),
        on_change,
    });
}

fn start(with: Prepared, queued: mpsc::Receiver<Job>) {
    let Prepared { app_id, on_change } = with;
    let spawned = std::thread::Builder::new()
        .name("toolcrab-paste".into())
        .spawn(move || {
            let served = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                serve(&app_id, &queued, on_change.as_ref())
            }));
            if let Err(panic) = served {
                log::error!(
                    "the paste thread stopped: {}",
                    crate::panic_text(panic.as_ref())
                );
            }
        });
    if let Err(error) = spawned {
        log::error!("cannot start the paste thread: {error}");
    }
}

/// Queues the grant (the portal's dialog) unless one is queued already. Whether a token is
/// stored now.
pub(crate) fn request() -> bool {
    if granted().load(Ordering::Relaxed) {
        return true;
    }
    if !GRANTING.swap(true, Ordering::Relaxed) && !send(Job::Grant) {
        GRANTING.store(false, Ordering::Relaxed);
    }
    false
}

/// Queues a paste; returns at once.
pub(crate) fn paste() -> anyhow::Result<()> {
    keys(false, None)
}

/// Queues an Enter, in a session of its own like a paste; returns at once.
pub(crate) fn enter() -> anyhow::Result<()> {
    keys(true, None)
}

/// [`paste()`], with `done` told whether the keys went out: by the paste thread, or at once by
/// this one when the job cannot be queued.
pub(crate) fn paste_then(done: KeysDone) {
    let _ = keys(false, Some(done));
}

/// [`enter()`], with `done` told as [`paste_then`] tells it.
pub(crate) fn enter_then(done: KeysDone) {
    let _ = keys(true, Some(done));
}

/// Queues the keys; a job not queued tells its `done` at once.
fn keys(enter: bool, done: Option<KeysDone>) -> anyhow::Result<()> {
    let job = Job::Keys {
        asked: Instant::now(),
        enter,
        done,
    };
    let Err((job, why)) = queue(job) else {
        return Ok(());
    };
    let error = || match why {
        Unqueued::Absent => Unsupported("pasting").into(),
        Unqueued::Stopped => anyhow::anyhow!("the paste thread is not running"),
    };
    if let Job::Keys {
        done: Some(done), ..
    } = job
    {
        done(Err(error()));
    }
    Err(error())
}

fn queue(job: Job) -> Result<(), (Job, Unqueued)> {
    JOBS.send(job, offered(), start)
}

fn send(job: Job) -> bool {
    queue(job).is_ok()
}

/// The process's own windows hold the focus: `_NET_ACTIVE_WINDOW` is a window of this pid; on
/// native Wayland, where no other client's window can be asked about, one of its windows says
/// it has the keyboard ([`crate::note_window_focus`]).
pub(crate) fn this_app_is_active() -> bool {
    if super::window_protocol() != super::session::Protocol::X11 {
        let ours = crate::own_windows::any_focused();
        if debug() {
            log::info!("paste focus: a window of ours has the keyboard: {ours}");
        }
        return ours;
    }
    let active = super::x11::active_window_pid();
    let ours = matches!(active, Ok(Some(pid)) if pid == std::process::id());
    if debug() {
        let seen = match &active {
            Ok(Some(_)) => "an X11 window",
            Ok(None) => "no X11 window",
            Err(_) => "no answer",
        };
        log::info!("paste focus: {seen} active, ours: {ours}");
    }
    ours
}

/// The paste thread: runs each job, tells its `done` whether the keys went out and tells
/// `on_change` when the token came or went.
fn serve(app_id: &str, queued: &mpsc::Receiver<Job>, on_change: &dyn Fn()) {
    let mut portal = None;
    let mut store = token_path().map(TokenStore::new);
    while let Ok(mut job) = queued.recv() {
        let grant = matches!(job, Job::Grant);
        let before = granted().load(Ordering::Relaxed);
        let done = match &mut job {
            Job::Keys { done, .. } => done.take(),
            Job::Grant => None,
        };
        let after = zbus::block_on(run(app_id, &mut portal, store.as_mut(), &job, done));
        granted().store(after, Ordering::Relaxed);
        if grant {
            GRANTING.store(false, Ordering::Relaxed);
        }
        if after != before {
            on_change();
        }
    }
}

/// Runs `job` on `portal` (connected first when `None`, dropped after a failure so the next job
/// connects again), telling `done` whether the keys of a `Keys` job went out. Whether a token is
/// held afterwards.
///
/// Decision record: `docs/adr/0010-linux-dbus-and-portals.md`.
async fn run(
    app_id: &str,
    portal: &mut Option<RemoteDesktop>,
    store: Option<&mut TokenStore>,
    job: &Job,
    done: Option<KeysDone>,
) -> bool {
    let Some(store) = store else {
        log::error!("cannot paste: no folder for the app's state");
        tell(done, Err(anyhow::anyhow!("no folder for the app's state")));
        return false;
    };
    let token = match job {
        Job::Grant => None,
        Job::Keys { .. } => match store.token() {
            Some(token) => Some(token),
            None => {
                let why = "sending keys is not allowed at the portal yet";
                tell(done, Err(anyhow::anyhow!(why)));
                return false;
            }
        },
    };
    if portal.is_none() {
        match connect(app_id).await {
            Ok(connected) => *portal = Some(connected),
            Err(error) => log::error!("cannot reach the RemoteDesktop portal: {error:#}"),
        }
    }
    let outcome = match portal.as_ref() {
        Some(proxy) => session(proxy, token.as_deref(), job, done).await,
        None => {
            tell(done, unsent(&Outcome::Unreached));
            Outcome::Unreached
        }
    };
    if outcome == Outcome::Unreached {
        *portal = None;
    }
    store.apply(rules::token_change(outcome))
}

fn tell(done: Option<KeysDone>, keys: anyhow::Result<()>) {
    if let Some(done) = done {
        done(keys);
    }
}

/// The keys of a session that ended as `outcome` did not go out: why.
fn unsent(outcome: &Outcome) -> anyhow::Result<()> {
    rules::keys_due(outcome, Duration::ZERO, Duration::ZERO).map_err(anyhow::Error::msg)
}

/// A new connection registered under `app_id` with the RemoteDesktop portal on it, checked to
/// restore keyboard sessions (a portal the bus started for it was not checked before).
///
/// Decision record: `docs/adr/0010-linux-dbus-and-portals.md`.
async fn connect(app_id: &str) -> anyhow::Result<RemoteDesktop> {
    let connection = zbus::Connection::session().await?;
    let app_id = ashpd::AppID::try_from(app_id)
        .map_err(|error| anyhow::anyhow!("bad app id {app_id}: {error}"))?;
    ashpd::register_host_app_with_connection(connection.clone(), app_id).await?;
    let proxy = RemoteDesktop::with_connection(connection).await?;
    let device_types = proxy
        .available_device_types()
        .await
        .ok()
        .map(|types| types.bits());
    if !rules::serves_paste(Some(proxy.version()), device_types) {
        anyhow::bail!(
            "version {} with devices {device_types:?} cannot restore a keyboard session",
            proxy.version()
        );
    }
    Ok(proxy)
}

/// One session: created, its keyboard selected (restored with `token`), started; for a paste
/// that started quickly the keys are sent; then closed, on every path. `done` is told whether
/// the keys went out before the close, which may take long. Its outcome.
async fn session(
    proxy: &RemoteDesktop,
    token: Option<&str>,
    job: &Job,
    done: Option<KeysDone>,
) -> Outcome {
    let started = Instant::now();
    let session = match proxy.create_session(Default::default()).await {
        Ok(session) => session,
        Err(error) => {
            log::error!("cannot open a RemoteDesktop session: {error}");
            tell(done, unsent(&Outcome::Unreached));
            return Outcome::Unreached;
        }
    };
    let (outcome, keys) = in_session(proxy, &session, token, job, started).await;
    tell(done, keys);
    if let Err(error) = session.close().await {
        log::warn!("cannot close the RemoteDesktop session: {error}");
    }
    if debug() {
        let kind = match job {
            Job::Grant => "grant",
            Job::Keys { enter: false, .. } => "paste",
            Job::Keys { enter: true, .. } => "enter",
        };
        let ended = match &outcome {
            Outcome::Started {
                keyboard: false, ..
            } => "started without the keyboard",
            Outcome::Started { token: Some(_), .. } => "started, new token",
            Outcome::Started { token: None, .. } => "started, no token",
            Outcome::Refused => "refused",
            Outcome::Unreached => "not started",
        };
        log::info!(
            "paste {kind}: {ended} in {} ms",
            started.elapsed().as_millis()
        );
    }
    outcome
}

async fn in_session(
    proxy: &RemoteDesktop,
    session: &Session<RemoteDesktop>,
    token: Option<&str>,
    job: &Job,
    created: Instant,
) -> (Outcome, anyhow::Result<()>) {
    let options = SelectDevicesOptions::default()
        .set_devices(BitFlags::from(DeviceType::Keyboard))
        .set_persist_mode(PersistMode::ExplicitlyRevoked)
        .set_restore_token(token);
    let selected = proxy
        .select_devices(session, options)
        .await
        .and_then(|request| request.response());
    if let Err(error) = selected {
        log::error!("the RemoteDesktop portal refused the keyboard: {error}");
        return (Outcome::Unreached, unsent(&Outcome::Unreached));
    }
    let answer = proxy
        .start(session, None, Default::default())
        .await
        .and_then(|request| request.response());
    let devices = match answer {
        Ok(devices) => devices,
        Err(ashpd::Error::Response(_)) => return (Outcome::Refused, unsent(&Outcome::Refused)),
        Err(error) => {
            log::error!("the RemoteDesktop session did not start: {error}");
            return (Outcome::Refused, unsent(&Outcome::Refused));
        }
    };
    let keyboard = devices.devices().contains(DeviceType::Keyboard);
    let outcome = Outcome::Started {
        token: devices.restore_token().map(str::to_string),
        keyboard,
    };
    if !keyboard {
        log::warn!("cannot paste: the user did not allow the keyboard");
    }
    let keys = match job {
        Job::Grant => Ok(()),
        Job::Keys { asked, enter, .. } => {
            let since_created = created.elapsed();
            let since_asked = asked.elapsed();
            match rules::keys_due(&outcome, since_asked, since_created) {
                Ok(()) => send_keys(proxy, session, *enter).await,
                Err(why) => {
                    if keyboard && debug() {
                        log::info!(
                            "paste skipped: the session started {} ms after its creation, {} ms after the ask",
                            since_created.as_millis(),
                            since_asked.as_millis()
                        );
                    }
                    Err(anyhow::Error::msg(why))
                }
            }
        }
    };
    (outcome, keys)
}

/// Ctrl+V in the mode the current keyboard mapping allows ([`rules::paste_keys_for`]), or Enter
/// by its code. Every key is sent even after a failure, so no key stays held; the first failure
/// is returned.
async fn send_keys(
    proxy: &RemoteDesktop,
    session: &Session<RemoteDesktop>,
    enter: bool,
) -> anyhow::Result<()> {
    let (keys, strokes) = if enter {
        (
            PasteKeys::Keycode(rules::ENTER),
            rules::enter_keys().to_vec(),
        )
    } else {
        let keys = super::x11::keyboard_mapping().map_or(
            PasteKeys::Keycode(rules::V_FALLBACK),
            |(min, per, keysyms)| rules::paste_keys_for(min, per, &keysyms),
        );
        (keys, rules::paste_keys(keys).to_vec())
    };
    let mut failed = None;
    for (index, (key, pressed)) in strokes.into_iter().enumerate() {
        if index > 0 {
            std::thread::sleep(KEY_GAP);
        }
        let state = if pressed {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        let key = i32::try_from(key).unwrap_or_default();
        let sent = match keys {
            PasteKeys::Keysym => {
                proxy
                    .notify_keyboard_keysym(session, key, state, Default::default())
                    .await
            }
            PasteKeys::Keycode(_) => {
                proxy
                    .notify_keyboard_keycode(session, key, state, Default::default())
                    .await
            }
        };
        if let Err(error) = sent {
            log::error!("cannot send a paste key: {error}");
            failed.get_or_insert(error);
        }
    }
    match failed {
        Some(error) => Err(anyhow::anyhow!("cannot send a key: {error}")),
        None => Ok(()),
    }
}
