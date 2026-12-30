//! The in-app update in the app: the `[update]` settings, the [`toolcrab_update`] worker started at
//! the GUI start, its [`Status`] kept on the main thread (views observe the [`Update`] global), the
//! `update.*` commands, and the quit once a restart into the new version has begun. A development
//! or source build ([`Install::Unmanaged`]) gets a worker that makes no request.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Global};
use serde::Deserialize;
use serde_json::{Value, json};
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{
    Command, CommandError, CommandSpec, Effect, ErrorCode, LogArgs, validate_args,
};
use toolcrab_update::bundle::{self, RealTools};
use toolcrab_update::install::{
    self, Arch, BundleFacts, Install, MacApp, Os, PageReason, ProgramFacts,
};
use toolcrab_update::machine::State;
use toolcrab_update::service::{
    self, Config, Failure, OnChange, RealSystem, Request, Source, Status, Worker,
};
use toolcrab_update::version::Version;

use crate::settings;

pub mod view;

pub(crate) const SECTION: &str = "update";

pub const STATUS: &str = "update.status";
pub const CHECK: &str = "update.check";
pub const INSTALL: &str = "update.install";
pub const SKIP: &str = "update.skip";
pub const LATER: &str = "update.later";
pub const RESTART: &str = "update.restart";
pub const CANCEL: &str = "update.cancel";

/// The bounds of `[update] check_every_hours`: an hour to a week.
const MIN_HOURS: u32 = 1;
const MAX_HOURS: u32 = 168;

/// Built with the `update-test` feature: see [`facts`] and [`test_url`].
const TEST_BUILD: bool = cfg!(feature = "update-test");
/// The release server of an `update-test` build, as [`Source::api_base`].
const TEST_URL_VAR: &str = "TOOLCRAB_UPDATE_URL";

const OS: Os = if cfg!(target_os = "macos") {
    Os::MacOs
} else if cfg!(target_os = "windows") {
    Os::Windows
} else {
    Os::Linux
};

/// Installing an update closes every running Toolcrab and starts only the app again: the
/// Windows installer ends the agents' `toolcrab mcp` servers too (`CloseApplications=force`).
/// On macOS and Linux the files are swapped under the running servers, which keep going.
const ENDS_SERVERS: bool = matches!(OS, Os::Windows);

const ARCH: Arch = if cfg!(target_arch = "aarch64") {
    Arch::Arm64
} else {
    Arch::X64
};

/// The `[update]` section of the config.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// Timed checks for a new version run.
    pub check: bool,
    /// Hours between them; kept in [`MIN_HOURS`]..=[`MAX_HOURS`] when used.
    pub check_every_hours: u32,
    /// A new version is downloaded and prepared without asking; the restart is still asked.
    pub automatic: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            check: true,
            check_every_hours: 24,
            automatic: false,
        }
    }
}

impl UpdateSettings {
    /// What the worker is given; an hour count from a hand-edited file is brought into range.
    fn service(self) -> service::Settings {
        service::Settings {
            check: self.check,
            every_hours: self.check_every_hours.clamp(MIN_HOURS, MAX_HOURS),
            automatic: self.automatic,
        }
    }
}

/// The English name of the Settings page the `[update]` settings are on.
const ABOUT_PAGE: &str = "About";

/// The `[update]` settings for the registry. Only the user changes them.
pub fn settings() -> Vec<SettingSpec> {
    let defaults = UpdateSettings::default();
    vec![
        SettingSpec::new(
            SECTION,
            "check",
            "Check for updates",
            Kind::Bool,
            json!(defaults.check),
            "Look for a new version of Toolcrab from time to time. Only the list of releases is \
             read; nothing about you is sent.",
        )
        .user_only()
        .page(ABOUT_PAGE),
        SettingSpec::new(
            SECTION,
            "check_every_hours",
            "Check every",
            Kind::Integer {
                min: MIN_HOURS.into(),
                max: MAX_HOURS.into(),
            },
            json!(defaults.check_every_hours),
            "Hours between two checks for a new version (1 to 168).",
        )
        .user_only()
        .page(ABOUT_PAGE),
        SettingSpec::new(
            SECTION,
            "automatic",
            "Download updates automatically",
            Kind::Bool,
            json!(defaults.automatic),
            "Download and prepare a new version without asking; Toolcrab still asks before it \
             restarts.",
        )
        .user_only()
        .page(ABOUT_PAGE),
    ]
}

/// How this copy gets a new version, from the kind of install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// A development or source build: no update at all.
    Off,
    /// The update opens the download page (a package, a macOS app Toolcrab cannot replace).
    Page,
    /// Toolcrab downloads and installs the update itself.
    InPlace,
}

/// The reach of this copy; the same for the whole run.
pub fn reach() -> Reach {
    static REACH: std::sync::OnceLock<Reach> = std::sync::OnceLock::new();
    *REACH.get_or_init(|| match install::kind(&facts(TEST_BUILD)) {
        Install::Unmanaged => Reach::Off,
        Install::MacApp(MacApp { in_place: true, .. })
        | Install::WindowsInstaller
        | Install::AppImage(_) => Reach::InPlace,
        Install::Deb | Install::MacApp(_) => Reach::Page,
    })
}

/// The update on the main thread. Views observe this global; it changes with each change of
/// the worker's status.
pub struct Update {
    worker: Option<Worker>,
    /// The worker's status as of its last change; `None` when the worker did not start.
    status: Option<Status>,
    /// This copy is installed in a way Toolcrab updates or links to (not [`Install::Unmanaged`]).
    managed: bool,
    /// [`Request::Restart`] was sent: the app quits once the state is [`State::Installing`].
    restart_asked: bool,
    /// The number of the last notice the user saw on the About page or through its item.
    seen_notice: u64,
}

impl Global for Update {}

/// The worker's status as of its last change; `None` before the start or when it failed.
pub fn status(cx: &App) -> Option<&Status> {
    cx.try_global::<Update>()?.status.as_ref()
}

/// Whether this copy updates itself or links to the release page: false for a development or
/// source build, whose update UI stays hidden.
pub fn managed(cx: &App) -> bool {
    cx.try_global::<Update>()
        .is_some_and(|update| update.managed)
}

/// The update's attention items now ([`view::attention_items`]).
pub fn attention_items(cx: &App) -> Vec<toolcrab_ui::attention::Item> {
    let seen = cx
        .try_global::<Update>()
        .map_or(0, |update| update.seen_notice);
    view::attention_items(status(cx), managed(cx), seen, warns_agents(cx))
}

/// Whether the update now warns that connected agents lose Toolcrab's tools
/// ([`view::warns_agents`]); until the agents were checked it warns.
pub fn warns_agents(cx: &App) -> bool {
    status(cx).is_some_and(|status| {
        view::warns_agents(
            &status.state,
            ENDS_SERVERS,
            crate::agent_hub::agents_connected(cx),
        )
    })
}

/// Marks the latest notice as seen, so its attention item goes; true when that changed it.
pub fn see_notice(cx: &mut App) -> bool {
    let Some(number) = status(cx).and_then(|status| status.notice.as_ref().map(|(n, _)| *n)) else {
        return false;
    };
    let update = cx.global_mut::<Update>();
    let changed = update.seen_notice < number;
    update.seen_notice = update.seen_notice.max(number);
    changed
}

/// Hands `request` to the worker when it fits the status (the buttons and the commands alike); the
/// error says why it does not. After [`Request::Restart`] the app quits by itself once the new
/// version has been started.
pub fn request(request: Request, cx: &mut App) -> Result<(), CommandError> {
    asked(request, status(cx), managed(cx))?;
    let update = cx.global_mut::<Update>();
    if let Some(worker) = &update.worker {
        worker.request(request);
        update.restart_asked |= request == Request::Restart;
    }
    Ok(())
}

const NOT_STARTED: &str = "the update service is not running";

/// Whether `request` may go to the worker whose last status is `status` (`None`: no worker).
fn asked(request: Request, status: Option<&Status>, managed: bool) -> Result<(), CommandError> {
    let status = status.ok_or_else(|| CommandError::new(ErrorCode::Unavailable, NOT_STARTED))?;
    fits(request, status, managed).map_err(|message| CommandError::new(ErrorCode::Failed, message))
}

/// Starts the worker with the `[update]` settings and follows its changes on the main thread.
pub fn start(cx: &mut App) {
    let wanted = settings::section::<UpdateSettings>(cx, SECTION);
    let managed = reach() != Reach::Off;
    let (sender, mut changes) = mpsc::unbounded::<()>();
    let on_change: OnChange = Arc::new(move || {
        let _ = sender.unbounded_send(());
    });
    let test_url = test_url(|name| std::env::var(name).ok());
    let http = match test_url {
        Some(_) => toolcrab_fetch::UreqHttp::allowing_http(),
        None => toolcrab_fetch::UreqHttp::new(),
    };
    let config = Config {
        facts: facts(TEST_BUILD),
        running: running(),
        arch: ARCH,
        source: source(test_url),
        settings: wanted.service(),
        after_update: std::env::args_os().any(|arg| arg == service::AFTER_UPDATE_ARG),
    };
    let worker = toolcrab_platform::app_dirs()
        .and_then(|dirs| {
            Ok(Worker::start(
                config,
                Box::new(http),
                Box::new(RealSystem::new(&dirs)),
                on_change,
            )?)
        })
        .inspect_err(|error| log::error!("update: not started: {error:#}"))
        .ok();
    cx.set_global(Update {
        status: worker.as_ref().map(Worker::status),
        worker,
        managed,
        restart_asked: false,
        seen_notice: 0,
    });
    cx.spawn(async move |cx| {
        while changes.next().await.is_some() {
            while changes.try_recv().is_ok() {}
            cx.update(changed);
        }
    })
    .detach();
}

/// Takes the worker's new status; records a new state as an event; quits once a restart into
/// the new version has begun, as the tray's Quit does.
fn changed(cx: &mut App) {
    let Some(update) = cx.try_global::<Update>() else {
        return;
    };
    let Some(status) = update.worker.as_ref().map(Worker::status) else {
        return;
    };
    let before = update
        .status
        .as_ref()
        .map(|status| state_name(&status.state));
    let now = state_name(&status.state);
    let quit = quits(update.restart_asked, &status.state);
    let warns_unknown = view::warns_agents(&status.state, ENDS_SERVERS, None);
    cx.global_mut::<Update>().status = Some(status);
    if before != Some(now) {
        crate::events::update_changed(now, cx);
    }
    if warns_unknown {
        crate::agent_hub::learn_agents(cx);
    }
    cx.refresh_windows();
    if quit {
        cx.quit();
    }
}

/// The app quits when the state is [`State::Installing`] after the user asked to restart: the new
/// version or its installer is already running and waits for this one to go.
fn quits(restart_asked: bool, state: &State) -> bool {
    restart_asked && matches!(state, State::Installing { .. })
}

/// Applies a stored change of an `[update]` setting.
pub fn apply(cx: &mut App) {
    let wanted = settings::section::<UpdateSettings>(cx, SECTION);
    if let Some(worker) = cx.try_global::<Update>().and_then(|u| u.worker.as_ref()) {
        worker.set_settings(wanted.service());
    }
}

/// The version this program is.
fn running() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the package version is a version")
}

/// How this copy was installed, as the update service sees it.
pub(crate) fn this_install() -> Install {
    install::kind(&facts(TEST_BUILD))
}

/// Whether this copy may have a removal watcher ([`watched`]). Blocking: the first call of a run may
/// start `codesign`.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn may_be_watched() -> bool {
    watched(&facts(TEST_BUILD), TEST_BUILD)
}

/// Whether the copy with these `facts` may have a removal watcher: an installed one, on macOS only
/// with our signature, also where the user cannot write. `test_build`: it has the `update-test`
/// feature, and gets none.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn watched(facts: &ProgramFacts, test_build: bool) -> bool {
    !test_build
        && match install::kind(facts) {
            Install::MacApp(_) => facts.bundle.is_some_and(|bundle| bundle.signed_by_us),
            Install::AppImage(_) | Install::Deb => true,
            Install::WindowsInstaller | Install::Unmanaged => false,
        }
}

/// An installed macOS app that is not at its place but beside it, hidden, because a replacement
/// failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stranded {
    /// The hidden app.
    pub hidden: PathBuf,
    /// It is the app this process was started from, so an update repairs it; otherwise it is in an
    /// Applications folder, and the move there repairs it ([`crate::move_app`]).
    pub own: bool,
}

/// The stranded app of this computer, if any: the app this process was started from, else
/// `Toolcrab.app` of an Applications folder. Always `None` for a development or source build.
/// Reads the disk at each call.
///
/// Decision record: `docs/adr/0119-stranded-app-never-deleted.md`.
pub fn stranded() -> Option<Stranded> {
    static INSTALL: std::sync::OnceLock<Install> = std::sync::OnceLock::new();
    stranded_of(
        INSTALL.get_or_init(this_install),
        &crate::move_app::applications_folders(),
    )
}

fn stranded_of(install: &Install, applications: &[PathBuf]) -> Option<Stranded> {
    let Install::MacApp(app) = install else {
        return None;
    };
    let own = app.in_place.then(|| (app.bundle.clone(), true));
    let installed = applications
        .iter()
        .map(|folder| (folder.join(bundle::APP_NAME), false));
    own.into_iter().chain(installed).find_map(|(place, own)| {
        let hidden = bundle::stranded_at(&place)?;
        Some(Stranded { hidden, own })
    })
}

/// What this program knows about itself, for [`install::kind`]. `test_build` (the `update-test`
/// feature) does not count a debug or `cargo run` build as a development copy, so a test AppImage
/// or installer build updates for the kind of install it is.
fn facts(test_build: bool) -> ProgramFacts {
    static PROBE: std::sync::OnceLock<Option<BundleFacts>> = std::sync::OnceLock::new();
    let started = std::env::current_exe().unwrap_or_default();
    facts_of(started, test_build, |exe| {
        *PROBE.get_or_init(|| bundle_facts(exe))
    })
}

/// [`facts`] for the program that was `started` by this path. On macOS its links are followed, so a
/// link into an app bundle counts as that bundle; a path that cannot be followed stays as it is.
/// `probe` gets the path of the program inside the bundle.
///
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
fn facts_of(
    started: PathBuf,
    test_build: bool,
    probe: impl FnOnce(&Path) -> Option<BundleFacts>,
) -> ProgramFacts {
    let exe = match OS {
        Os::MacOs => std::fs::canonicalize(&started).unwrap_or(started),
        Os::Windows | Os::Linux => started,
    };
    let uninstaller_beside_exe = exe
        .parent()
        .is_some_and(|folder| folder.join("unins000.exe").is_file());
    let debug_build = cfg!(debug_assertions) && !test_build;
    let cargo_run = std::env::var_os("CARGO").is_some() && !test_build;
    ProgramFacts {
        os: OS,
        debug_build,
        cargo_run,
        bundle: (!debug_build && !cargo_run).then(|| probe(&exe)).flatten(),
        exe,
        appimage: toolcrab_platform::own_appimage(),
        uninstaller_beside_exe,
    }
}

/// What the macOS app bundle of the running program `exe`, a path without links, allows; `None`
/// outside an app bundle and on other systems. Runs `codesign`.
fn bundle_facts(exe: &Path) -> Option<BundleFacts> {
    if OS != Os::MacOs {
        return None;
    }
    let app = toolcrab_platform::bundle_of(exe)?;
    let facts = BundleFacts {
        translocated: toolcrab_platform::running_bundle()
            .is_some_and(|running| running.translocated),
        read_only_volume: toolcrab_platform::read_only_volume(&app),
        folder_writable: app.parent().is_some_and(service::writable),
        signed_by_us: bundle::signed_by_us(&RealTools, &app),
    };
    log::info!("update: app bundle {facts:?}");
    Some(facts)
}

/// The release server an `update-test` build was pointed at with `TOOLCRAB_UPDATE_URL`, read
/// with `var`; any other build ignores the variable.
fn test_url(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    if !TEST_BUILD {
        return None;
    }
    var(TEST_URL_VAR).filter(|url| !url.trim().is_empty())
}

fn source(test_url: Option<String>) -> Source {
    match test_url {
        Some(api_base) => Source {
            api_base: api_base.trim().to_string(),
            ..Source::default()
        },
        None => Source::default(),
    }
}

/// The `update.*` commands, for the command list and the MCP tools. Agents may read the status
/// and ask for a check; what changes the installed program is the user's only.
pub fn specs() -> Vec<CommandSpec> {
    let user = |name: &str, description: &str, effect: Effect| {
        CommandSpec::without_params(name, description, effect)
            .logs(LogArgs::All)
            .user_only()
    };
    vec![
        CommandSpec::without_params(
            STATUS,
            "Show the state of Toolcrab's own update. It has the state, the running and \
             offered versions, whether the update only opens the release page and why, whether \
             the user put it off, the last check (Unix seconds), the last error's code, whether \
             the installed app is out of its place after a failed replacement (stranded) and \
             the download's progress in bytes.",
            Effect::ReadOnly,
        ),
        CommandSpec::without_params(
            CHECK,
            "Look for a new version of Toolcrab now, on GitHub's release list. The answer comes \
             later: read update.status or wait for an update.changed event.",
            Effect::ReadOnly,
        )
        .reaching_out(),
        user(
            INSTALL,
            "Download and prepare the offered version. Only the user may run it, never an agent.",
            Effect::Changes,
        )
        .reaching_out(),
        user(
            SKIP,
            "Never offer the offered version again. Only the user may run it, never an agent.",
            Effect::Idempotent,
        ),
        user(
            LATER,
            "Hide the offer for a day. Only the user may run it, never an agent.",
            Effect::Idempotent,
        ),
        user(
            RESTART,
            "Quit and start the downloaded version. Only the user may run it, never an agent.",
            Effect::Destructive,
        ),
        user(
            CANCEL,
            "Stop the download and drop what was downloaded. Only the user may run it, never an \
             agent.",
            Effect::Destructive,
        ),
    ]
}

pub fn handles(name: &str) -> bool {
    [STATUS, CHECK, INSTALL, SKIP, LATER, RESTART, CANCEL].contains(&name)
}

/// Runs an `update.*` command; the caller already refused an agent a [`CommandSpec::user_only`]
/// one.
pub fn run(command: &Command, cx: &mut App) -> Result<Value, CommandError> {
    run_with(command, stranded, cx)
}

/// [`run`], where the parameter `stranded` finds the stranded app.
fn run_with(
    command: &Command,
    stranded: impl FnOnce() -> Option<Stranded>,
    cx: &mut App,
) -> Result<Value, CommandError> {
    let spec = specs().into_iter().find(|spec| spec.name == command.name);
    let spec = spec.ok_or_else(|| {
        CommandError::new(
            ErrorCode::UnknownCommand,
            format!("unknown command `{}`", command.name),
        )
    })?;
    validate_args(&spec, &command.args)
        .map_err(|message| CommandError::new(ErrorCode::InvalidArgs, message))?;
    let Some(request) = request_of(&command.name) else {
        let status =
            status(cx).ok_or_else(|| CommandError::new(ErrorCode::Unavailable, NOT_STARTED))?;
        return Ok(status_json(status, managed(cx), stranded().as_ref()));
    };
    self::request(request, cx)?;
    Ok(requested(&command.name))
}

/// The request of command `name`; `None` for `update.status` (and a name not of this module).
fn request_of(name: &str) -> Option<Request> {
    Some(match name {
        CHECK => Request::CheckNow,
        INSTALL => Request::Install,
        SKIP => Request::Skip,
        LATER => Request::Later,
        RESTART => Request::Restart,
        CANCEL => Request::Cancel,
        _ => return None,
    })
}

/// The answer of a command whose request went to the worker; what it does shows later.
fn requested(name: &str) -> Value {
    json!({
        "requested": name,
        "note": "Asked. update.status shows how it goes.",
    })
}

/// Whether `request` makes sense in `status`, as the state machine takes it; the error says
/// why not and what to do instead.
fn fits(request: Request, status: &Status, managed: bool) -> Result<(), String> {
    if !managed {
        return Err(
            "this copy of Toolcrab is a development or source build, so it does not \
                    update itself"
                .into(),
        );
    }
    let offered = matches!(
        status.state,
        State::Available { .. } | State::DownloadFailed { .. }
    );
    let fit = match request {
        Request::CheckNow => !matches!(
            status.state,
            State::Downloading { .. }
                | State::Ready { .. }
                | State::Installing { .. }
                | State::Pending { .. }
        ),
        Request::Install if offered => {
            if let Some(reason) = status.page_only {
                let page = status
                    .offer
                    .as_ref()
                    .map_or(String::new(), |offer| format!(": {}", offer.page_url));
                return Err(format!(
                    "this update cannot be installed from Toolcrab ({}); open the release \
                     page{page}",
                    page_reason(reason).replace('_', " ")
                ));
            }
            true
        }
        Request::Skip => offered,
        Request::Later => offered || matches!(status.state, State::Ready { .. }),
        Request::Cancel => matches!(status.state, State::Downloading { .. }),
        Request::Restart => matches!(status.state, State::Ready { .. }),
        Request::Install => false,
    };
    if fit {
        return Ok(());
    }
    let state = state_name(&status.state);
    Err(match (request, &status.state) {
        (Request::CheckNow, _) => {
            format!(
                "cannot check now: the update is {}",
                state.replace('_', " ")
            )
        }
        (Request::Install, State::Downloading { .. }) => "the update is downloading".into(),
        (Request::Install | Request::Skip, State::Ready { .. }) => {
            "the update is downloaded; restart to install it (update.restart)".into()
        }
        (Request::Cancel, _) => "no download is running".into(),
        (Request::Restart, _) => "no update is downloaded and ready".into(),
        _ => "no update is offered; check first (update.check)".into(),
    })
}

/// The last error of `status`, but for a [`Failure::Stranded`] that is over: `stranded` is the app
/// that is stranded now.
///
/// Decision record: `docs/adr/0119-stranded-app-never-deleted.md`.
fn current_error(status: &Status, stranded: Option<&Stranded>) -> Option<Failure> {
    let own = stranded.is_some_and(|app| app.own);
    status
        .error
        .filter(|failure| own || *failure != Failure::Stranded)
}

/// The answer of `update.status`: stable words and numbers, no text for people. `stranded` is
/// the app that is stranded now.
fn status_json(status: &Status, managed: bool, stranded: Option<&Stranded>) -> Value {
    let progress = match &status.state {
        State::Downloading { done, total, .. } => json!({ "done": done, "total": total }),
        _ => Value::Null,
    };
    json!({
        "running": env!("CARGO_PKG_VERSION"),
        "managed": managed,
        "state": state_name(&status.state),
        "version": state_version(&status.state).map(Version::to_string),
        "offered": status.offer.as_ref().map(|offer| offer.version.to_string()),
        "page_url": status.offer.as_ref().map(|offer| offer.page_url.clone()),
        "page_only": status.page_only.map(page_reason),
        "snoozed": status.snoozed,
        "last_check": status.last_check,
        "error": current_error(status, stranded).map(failure_json),
        "stranded": stranded.is_some(),
        "progress": progress,
    })
}

/// The state as `update.status` and the `update.changed` event name it.
pub fn state_name(state: &State) -> &'static str {
    match state {
        State::Idle => "idle",
        State::Checking { .. } => "checking",
        State::UpToDate => "up_to_date",
        State::Available { .. } => "available",
        State::CheckFailed => "check_failed",
        State::Downloading { .. } => "downloading",
        State::Ready { .. } => "ready",
        State::DownloadFailed { .. } => "download_failed",
        State::Installing { .. } => "installing",
        State::Pending { .. } => "pending",
        State::Updated { .. } => "updated",
        State::InstallFailed { .. } => "install_failed",
    }
}

fn state_version(state: &State) -> Option<&Version> {
    match state {
        State::Available { version }
        | State::Downloading { version, .. }
        | State::Ready { version }
        | State::DownloadFailed { version }
        | State::Installing { version }
        | State::Pending { version }
        | State::Updated { version }
        | State::InstallFailed { version } => Some(version),
        State::Idle | State::Checking { .. } | State::UpToDate | State::CheckFailed => None,
    }
}

fn page_reason(reason: PageReason) -> &'static str {
    match reason {
        PageReason::Manual => "manual",
        PageReason::NoAsset => "no_asset",
        PageReason::NoSums => "no_sums",
        PageReason::NotWritable => "not_writable",
        PageReason::AppLocation => "app_location",
    }
}

fn failure_json(failure: Failure) -> Value {
    let code = |code: &str| json!({ "code": code });
    match failure {
        Failure::Offline => code("offline"),
        Failure::RateLimited { until } => json!({ "code": "rate_limited", "until": until }),
        Failure::Server(status) => json!({ "code": "server", "status": status }),
        Failure::BadList => code("bad_list"),
        Failure::BadSums => code("bad_sums"),
        Failure::NotInSums => code("not_in_sums"),
        Failure::Damaged => code("damaged"),
        Failure::Disk => code("disk"),
        Failure::FileChanged => code("file_changed"),
        Failure::StartFailed => code("start_failed"),
        Failure::Unverified => code("unverified"),
        Failure::NotReplaced => code("not_replaced"),
        Failure::Stranded => code("stranded"),
    }
}

#[cfg(test)]
mod tests;
