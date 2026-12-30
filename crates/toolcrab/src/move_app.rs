//! "Move Toolcrab to Applications?": at the start, a release copy of the macOS app that runs
//! outside `/Applications` and `~/Applications` (Downloads, a disk image, a translocated copy)
//! offers once to move itself there. "Not now" is kept in `[update] move_declined` for that
//! copy. While an app is stranded in an Applications folder ([`bundle::stranded_at`]), the About page
//! offers the same move, whatever the answer was ([`repair`]). What to do is decided by pure
//! functions over probed facts ([`offers`], [`plan`], [`repairs`]).

use std::path::{Path, PathBuf};

use gpui::{App, Global, PromptLevel, Task};
use serde::Deserialize;
use serde_json::json;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_ui::t;
use toolcrab_update::bundle::{self, APP_NAME, BUNDLE_ID, RealTools, SwapError, Tools};
use toolcrab_update::version::Version;

use crate::settings;
use crate::update::{Reach, SECTION};

/// `[update] move_declined`: the place of the copy whose offer was answered "Not now".
const DECLINED: &str = "move_declined";
/// Where the system's and the user's apps are.
const SYSTEM_APPLICATIONS: &str = "/Applications";
/// A copy waits under this name in the target folder until it is checked.
const COPY_NAME: &str = ".toolcrab-update-move";

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct MoveSettings {
    move_declined: String,
}

/// The `[update] move_declined` setting. Only the user's answer changes it.
pub fn setting() -> SettingSpec {
    SettingSpec::new(
        SECTION,
        DECLINED,
        "Not moved to Applications",
        Kind::Text { check: None },
        json!(""),
        "macOS: the copy of Toolcrab (its path) whose offer to move to Applications was \
         answered Not now; that copy does not ask again. Empty: none.",
    )
    .user_only()
    .elsewhere("the question at the start")
}

/// What a folder Toolcrab could move to holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtTarget {
    /// No `Toolcrab.app`.
    Absent,
    /// No `Toolcrab.app`, but the installed one is beside its place ([`bundle::stranded_at`]).
    Stranded,
    /// A Toolcrab (our bundle id), whatever its signature; `running`: a process runs it.
    Ours { running: bool },
    /// Another app named `Toolcrab.app`, or a bundle whose `Info.plist` cannot be read.
    Foreign,
}

/// A folder Toolcrab could move to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Folder {
    /// The user can create the app in it (or create the folder) without an administrator.
    pub writable: bool,
    pub app: AtTarget,
}

/// What the start knows about this copy and the Applications folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// Where the user sees this copy; `None` when macOS hides it and does not tell.
    pub place: Option<PathBuf>,
    /// The bundle this process runs from (a hidden copy when translocated).
    pub running: PathBuf,
    pub home: PathBuf,
    /// The volume of `place` is read-only (a disk image).
    pub read_only: bool,
    /// `/Applications`.
    pub system: Folder,
    /// `~/Applications`.
    pub user: Folder,
}

/// What a click on "Move to Applications" does, or the instruction shown instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Copy the app into `folder` (replacing our app there), start the copy, quit; then put
    /// the original in the Trash when `trash`.
    Move {
        folder: PathBuf,
        replace: bool,
        trash: bool,
    },
    /// Our app in `folder` is running: the user quits it first.
    Running { folder: PathBuf },
    /// `folder` has another `Toolcrab.app`: never overwritten.
    Foreign { folder: PathBuf },
    /// Neither Applications folder can be written.
    NoFolder,
    /// macOS runs a hidden copy and does not say where the original is.
    Hidden,
}

/// `/Applications` and, when the home folder is known, `~/Applications`.
pub fn applications_folders() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let user = home.map(|home| user_applications(&home));
    std::iter::once(SYSTEM_APPLICATIONS.into())
        .chain(user)
        .collect()
}

fn user_applications(home: &Path) -> PathBuf {
    home.join("Applications")
}

/// The place is in `/Applications` or `~/Applications` (or a folder inside them).
pub fn in_applications(place: &Path, home: &Path) -> bool {
    place.starts_with(SYSTEM_APPLICATIONS) || place.starts_with(user_applications(home))
}

/// Whether the start asks: a release copy (`reach` not [`Reach::Off`]) outside Applications whose
/// key ([`declined_key`]) was not answered "Not now".
pub fn offers(reach: Reach, facts: &Facts, declined: &str) -> bool {
    let outside = facts
        .place
        .as_deref()
        .is_none_or(|place| !in_applications(place, &facts.home));
    reach != Reach::Off && outside && declined_key(facts) != declined
}

/// The value "Not now" stores for this copy: its place, or the running path when hidden.
pub fn declined_key(facts: &Facts) -> String {
    let path = facts.place.as_deref().unwrap_or(&facts.running);
    path.display().to_string()
}

/// What moving the copy described by `facts` does. It goes to the first folder the user can write,
/// but before that to one whose app is stranded, which repairs it.
///
/// Decision record: `docs/adr/0119-stranded-app-never-deleted.md`.
pub fn plan(facts: &Facts) -> Plan {
    let Some(place) = &facts.place else {
        return Plan::Hidden;
    };
    let writable = [
        (PathBuf::from(SYSTEM_APPLICATIONS), facts.system),
        (user_applications(&facts.home), facts.user),
    ]
    .into_iter()
    .filter(|(_, at)| at.writable);
    let Some((folder, at)) = writable.min_by_key(|(_, at)| at.app != AtTarget::Stranded) else {
        return Plan::NoFolder;
    };
    let trash = !facts.read_only && place.starts_with(&facts.home);
    match at.app {
        AtTarget::Foreign => Plan::Foreign { folder },
        AtTarget::Ours { running: true } => Plan::Running { folder },
        AtTarget::Ours { running: false } => Plan::Move {
            folder,
            replace: true,
            trash,
        },
        AtTarget::Absent | AtTarget::Stranded => Plan::Move {
            folder,
            replace: false,
            trash,
        },
    }
}

/// Whether [`plan`] puts this copy at the empty place of the app stranded in `folder`. The answer
/// "Not now" does not count.
///
/// Decision record: `docs/adr/0119-stranded-app-never-deleted.md`.
pub fn repairs(facts: &Facts, folder: &Path) -> bool {
    let at = if folder == Path::new(SYSTEM_APPLICATIONS) {
        facts.system
    } else {
        facts.user
    };
    at.app == AtTarget::Stranded
        && matches!(plan(facts), Plan::Move { folder: to, .. } if to == folder)
}

/// Why a move stopped; this copy keeps running and nothing it had is lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveError {
    /// The copy could not be made.
    Copy,
    /// The copy is not our signed app; it was removed.
    Unverified,
    /// Our app in the folder started running meanwhile.
    Running,
    /// The copy could not be put in place; an app that was in the folder is as it was.
    Replace,
    /// The copy could not be put in place, and the app that was in the folder is still not at its
    /// place: it is in the same folder under a hidden name ([`bundle::stranded_at`]).
    Stranded,
    /// The copy is in place but could not be started.
    Start,
}

/// What the move needs of the world, so it runs on a temp folder in tests.
pub struct World<'a> {
    pub tools: &'a dyn Tools,
    /// Our app runs from this bundle.
    pub running_at: &'a dyn Fn(&Path) -> bool,
    /// Starts the bundle as an app.
    pub start: &'a dyn Fn(&Path) -> Result<(), String>,
    pub trash: &'a dyn Fn(&Path) -> Result<(), String>,
    /// Renames the first path to the second, on the same volume.
    pub rename: &'a dyn Fn(&Path, &Path) -> std::io::Result<()>,
}

/// Copies the running bundle `from` into `folder`, checks the copy (bundle id, `version`, our
/// signature, Gatekeeper), puts it in place (replacing our app there when `replace`), starts
/// it, then trashes `place` when `trash`. The installed app path on success. A stranded
/// app ([`bundle::stranded_at`]) is never removed here.
///
/// Decision record: `docs/adr/0119-stranded-app-never-deleted.md`.
pub fn carry_out(
    world: &World,
    from: &Path,
    place: &Path,
    version: &Version,
    (folder, replace, trash): (&Path, bool, bool),
) -> Result<PathBuf, MoveError> {
    std::fs::create_dir_all(folder).map_err(|_| MoveError::Copy)?;
    let copy = folder.join(COPY_NAME);
    let _ = std::fs::remove_dir_all(&copy);
    if !bundle::copy(world.tools, from, &copy) {
        let _ = std::fs::remove_dir_all(&copy);
        return Err(MoveError::Copy);
    }
    if let Err(refusal) = bundle::check(world.tools, &copy, version) {
        log::warn!("move: the copy is refused: {refusal:?}");
        let _ = std::fs::remove_dir_all(&copy);
        return Err(MoveError::Unverified);
    }
    let target = folder.join(APP_NAME);
    let at_place = std::fs::symlink_metadata(&target).is_ok();
    if replace && at_place && (world.running_at)(&target) {
        let _ = std::fs::remove_dir_all(&copy);
        return Err(MoveError::Running);
    }
    let placed = if (replace && at_place) || bundle::stranded_at(&target).is_some() {
        bundle::put_in_place(&copy, &target, &mut |a, b| (world.rename)(a, b))
    } else {
        (world.rename)(&copy, &target).map_err(|error| {
            log::warn!("move: cannot move the copy in: {error}");
            SwapError::Aside
        })
    };
    if placed.is_ok() && at_place {
        bundle::clear_leftover(&target);
    }
    if let Err(error) = placed {
        log::warn!("move: cannot put the copy in place: {error:?}");
        if error == SwapError::Stranded {
            return Err(MoveError::Stranded);
        }
        let _ = std::fs::remove_dir_all(&copy);
        return Err(MoveError::Replace);
    }
    if let Err(error) = (world.start)(&target) {
        log::warn!("move: cannot start the copy: {error}");
        return Err(MoveError::Start);
    }
    if trash && let Err(error) = (world.trash)(place) {
        log::warn!("move: cannot put the original in the Trash: {error}");
    }
    Ok(target)
}

/// At the start: asks once when this copy runs outside Applications. The facts are probed off
/// the main thread.
pub fn offer_at_start(cx: &mut App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let reach = crate::update::reach();
    let declined = settings::section::<MoveSettings>(cx, SECTION).move_declined;
    let probe = cx.background_executor().spawn(async move { probe() });
    cx.spawn(async move |cx| {
        let Some(facts) = probe.await else {
            return;
        };
        if !offers(reach, &facts, &declined) {
            return;
        }
        cx.update(|cx| ask(facts, cx));
    })
    .detach();
}

/// [`repairs`] for `folder` as the disk is now, probed off the main thread.
pub fn can_repair(folder: PathBuf, cx: &App) -> Task<bool> {
    cx.background_executor()
        .spawn(async move { probe().is_some_and(|facts| repairs(&facts, &folder)) })
}

/// Moves this copy to the empty place of the app stranded in `folder`, as "Move to Applications"
/// at the start does. The facts are probed again; when the move no longer fits them, nothing is
/// moved.
pub fn repair(folder: PathBuf, cx: &mut App) {
    let probe = cx.background_executor().spawn(async move { probe() });
    cx.spawn(async move |cx| {
        let facts = probe.await;
        cx.update(|cx| match facts {
            Some(facts) if repairs(&facts, &folder) => start_move(facts, cx),
            _ if bundle::stranded_at(&folder.join(APP_NAME)).is_some() => {
                failed(MoveError::Copy, &folder, cx);
            }
            _ => cx.refresh_windows(),
        });
    })
    .detach();
}

/// A move is running.
struct Moving;

impl Global for Moving {}

/// Whether a move is running; another one does not start meanwhile.
pub fn moving(cx: &App) -> bool {
    cx.has_global::<Moving>()
}

#[cfg(test)]
pub fn set_moving_for_test(cx: &mut App) {
    cx.set_global(Moving);
}

fn probe() -> Option<Facts> {
    let running = toolcrab_platform::running_bundle()?;
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let place = running.place().map(Path::to_path_buf);
    let read_only = place
        .as_deref()
        .is_some_and(toolcrab_platform::read_only_volume);
    let system = folder(Path::new(SYSTEM_APPLICATIONS));
    let user = folder(&user_applications(&home));
    Some(Facts {
        place,
        running: running.path,
        home,
        read_only,
        system,
        user,
    })
}

/// What `dir` holds and whether the user can write it (or create it, for `~/Applications`).
fn folder(dir: &Path) -> Folder {
    let writable = if dir.is_dir() {
        toolcrab_update::service::writable(dir)
    } else {
        dir.parent()
            .is_some_and(|parent| parent.is_dir() && toolcrab_update::service::writable(parent))
    };
    let app = dir.join(APP_NAME);
    let exists = std::fs::symlink_metadata(&app).is_ok();
    let id = exists
        .then(|| bundle::bundle_id(&RealTools, &app))
        .flatten();
    let running = || toolcrab_platform::bundle_running_at(BUNDLE_ID, &app);
    let at = if bundle::stranded_at(&app).is_some() {
        AtTarget::Stranded
    } else {
        at_target(exists, id.as_deref(), running)
    };
    Folder { writable, app: at }
}

/// What a `Toolcrab.app` at the target is: ours by its bundle id alone, so an older ad-hoc
/// signed Toolcrab is replaced by the checked copy too; else foreign. `running` is asked only
/// for ours.
pub fn at_target(
    exists: bool,
    bundle_id: Option<&str>,
    running: impl FnOnce() -> bool,
) -> AtTarget {
    match (exists, bundle_id) {
        (false, _) => AtTarget::Absent,
        (true, Some(BUNDLE_ID)) => AtTarget::Ours { running: running() },
        (true, _) => AtTarget::Foreign,
    }
}

/// Shows the question; "Move" carries out [`plan`], "Not now" is remembered.
fn ask(facts: Facts, cx: &mut App) {
    let title = t!("move_app.title");
    let (move_label, not_now) = (t!("move_app.move"), t!("move_app.not_now"));
    let answers = [move_label.as_str(), not_now.as_str()];
    let shown = crate::main_window::ask(
        PromptLevel::Info,
        &title,
        &t!("move_app.body"),
        &answers,
        cx,
        move |answer, cx| match answer {
            0 => start_move(facts, cx),
            _ => remember_declined(&facts, cx),
        },
    );
    if !shown {
        log::info!("move: no window to ask in");
    }
}

fn remember_declined(facts: &Facts, cx: &mut App) {
    let key = declined_key(facts);
    settings::update(cx, |settings| settings.set_key(SECTION, DECLINED, key));
}

fn start_move(facts: Facts, cx: &mut App) {
    if moving(cx) {
        return;
    }
    let (folder, replace, trash) = match plan(&facts) {
        Plan::Move {
            folder,
            replace,
            trash,
        } => (folder, replace, trash),
        other => return explain(&other, cx),
    };
    let Some(place) = facts.place.clone() else {
        return explain(&Plan::Hidden, cx);
    };
    let version = Version::parse(env!("CARGO_PKG_VERSION")).expect("the package version");
    let from = facts.running.clone();
    cx.set_global(Moving);
    cx.refresh_windows();
    let work = cx.background_executor().spawn(async move {
        let world = World {
            tools: &RealTools,
            running_at: &|app| toolcrab_platform::bundle_running_at(BUNDLE_ID, app),
            start: &start_app,
            trash: &|path| toolcrab_platform::move_to_trash(path).map_err(|e| format!("{e:#}")),
            rename: &|from, to| std::fs::rename(from, to),
        };
        let result = carry_out(&world, &from, &place, &version, (&folder, replace, trash));
        (result, folder)
    });
    cx.spawn(async move |cx| {
        let (result, folder) = work.await;
        cx.update(|cx| match result {
            Ok(target) => {
                log::info!("move: moved to {}", target.display());
                cx.quit();
            }
            Err(error) => {
                cx.remove_global::<Moving>();
                cx.refresh_windows();
                failed(error, &folder, cx);
            }
        });
    })
    .detach();
}

/// Starts the app bundle `app` through Launch Services; it waits for this copy to quit.
fn start_app(app: &Path) -> Result<(), String> {
    let mut command = std::process::Command::new(bundle::OPEN);
    command
        .arg("-n")
        .arg(app)
        .arg("--args")
        .arg(toolcrab_update::service::AFTER_UPDATE_ARG);
    toolcrab_platform::spawn_detached(command).map_err(|error| format!("{error:#}"))
}

/// The sentence for a plan that is not a move.
pub fn instruction(plan: &Plan) -> Option<String> {
    let folder = |folder: &Path| folder.display().to_string();
    Some(match plan {
        Plan::Move { .. } => return None,
        Plan::Running { folder: f } => t!("move_app.running", folder = folder(f)),
        Plan::Foreign { folder: f } => t!("move_app.foreign", folder = folder(f)),
        Plan::NoFolder => t!("move_app.no_folder"),
        Plan::Hidden => t!("move_app.hidden"),
    })
}

fn explain(plan: &Plan, cx: &mut App) {
    if let Some(text) = instruction(plan) {
        crate::main_window::show_error(&t!("move_app.not_moved"), &text, cx);
    }
}

/// The sentence for a move into `folder` that stopped with `error`.
pub fn error_text(error: MoveError, folder: &Path) -> String {
    let target = folder.join(APP_NAME);
    let folder = folder.display().to_string();
    match error {
        MoveError::Copy | MoveError::Replace => t!("move_app.copy_failed", folder = folder),
        MoveError::Stranded => {
            let hidden = bundle::stranded_at(&target).unwrap_or_else(|| bundle::hidden(&target));
            let name = hidden.file_name().unwrap_or_default().to_string_lossy();
            t!("move_app.stranded", folder = folder, name = name)
        }
        MoveError::Unverified => t!("move_app.unverified"),
        MoveError::Running => t!("move_app.running", folder = folder),
        MoveError::Start => t!("move_app.start_failed", folder = folder),
    }
}

fn failed(error: MoveError, folder: &Path, cx: &mut App) {
    let text = error_text(error, folder);
    crate::main_window::show_error(&t!("move_app.not_moved"), &text, cx);
}

#[cfg(test)]
mod tests;
