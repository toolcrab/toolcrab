//! What the update shows to people: the About page's update panel and the attention items, as pure
//! functions of the worker's [`Status`], so every state is testable without a window.

use std::path::Path;
use std::sync::Arc;

use toolcrab_ui::attention::{self, Item, Target, Tone};
use toolcrab_ui::{i18n, key, t};
use toolcrab_update::install::PageReason;
use toolcrab_update::machine::{Notice, State};
use toolcrab_update::service::{Failure, Offer, Request, Status};
use toolcrab_update::version::Version;

use super::{Stranded, current_error, fits};

/// The attention source of the update.
pub const SOURCE: &str = "update";
/// The Settings page the update lives on.
pub const PAGE: &str = "about";
/// The sentence that warns that installing the update ends the agents' Toolcrab servers.
pub const AGENTS_WARNING: &str = key!("settings.about.agents_warning");

/// A button of the update panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Update,
    /// Opens the offer's page, for an update Toolcrab cannot install itself.
    OpenPage,
    Later,
    Skip,
    Cancel,
    Restart,
    /// Downloads the offered version again after a failed download.
    TryAgain,
}

impl Action {
    /// What the button asks of the worker; `None`: it opens the download page.
    pub fn request(self) -> Option<Request> {
        Some(match self {
            Action::Update | Action::TryAgain => Request::Install,
            Action::OpenPage => return None,
            Action::Later => Request::Later,
            Action::Skip => Request::Skip,
            Action::Cancel => Request::Cancel,
            Action::Restart => Request::Restart,
        })
    }

    pub fn label(self) -> String {
        t!(self.label_key())
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Action::Update => key!("settings.about.update"),
            Action::OpenPage => key!("settings.about.open_page"),
            Action::Later => key!("settings.about.later"),
            Action::Skip => key!("settings.about.skip"),
            Action::Cancel => key!("settings.about.cancel"),
            Action::Restart => key!("settings.about.restart"),
            Action::TryAgain => key!("settings.about.try_again"),
        }
    }
}

/// The sentence under the state line: what went wrong, or why the update only opens the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    Failure(Failure),
    Page(PageReason),
}

/// A download's progress. `done` never exceeds a known `total`; `fraction` is `None` while
/// the total is unknown (0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub fraction: Option<f32>,
}

/// The update panel of the About page.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub state: State,
    /// Timed checks are on (the idle line says when the next look happens).
    pub checks: bool,
    pub detail: Option<Detail>,
    /// The installed app that is out of its place now.
    pub stranded: Option<Stranded>,
    /// "Check now" can be pressed.
    pub check_now: bool,
    /// Seconds since the last check; `None` before the first.
    pub checked_ago: Option<u64>,
    pub progress: Option<Progress>,
    /// The offered version with its notes.
    pub offer: Option<Arc<Offer>>,
    /// In the order shown; each one fits the status.
    pub actions: Vec<Action>,
}

/// The panel for `status`; `checks`: the `[update] check` setting; `now` in Unix seconds;
/// `stranded`: [`Panel::stranded`].
pub fn panel(status: &Status, checks: bool, now: u64, stranded: Option<Stranded>) -> Panel {
    let offered = status.offer.is_some();
    let later = !status.snoozed;
    let candidates: Vec<Action> = match &status.state {
        State::Available { .. } if offered => {
            let first = if status.page_only.is_some() {
                Action::OpenPage
            } else {
                Action::Update
            };
            vec![first, Action::Later, Action::Skip]
        }
        State::DownloadFailed { .. } if offered => {
            vec![Action::TryAgain, Action::Later, Action::Skip]
        }
        State::Downloading { .. } => vec![Action::Cancel],
        State::Ready { .. } => vec![Action::Restart, Action::Later],
        _ => Vec::new(),
    };
    let actions = candidates
        .into_iter()
        .filter(|action| later || *action != Action::Later)
        .filter(|action| {
            action
                .request()
                .is_none_or(|request| fits(request, status, true).is_ok())
        })
        .collect();
    let detail = match &status.state {
        State::CheckFailed | State::DownloadFailed { .. } | State::InstallFailed { .. } => {
            current_error(status, stranded.as_ref()).map(Detail::Failure)
        }
        State::Available { .. } => status.page_only.map(Detail::Page),
        _ => None,
    };
    let progress = match status.state {
        State::Downloading { done, total, .. } => Some(progress(done, total)),
        _ => None,
    };
    Panel {
        state: status.state.clone(),
        checks,
        detail,
        stranded,
        check_now: fits(Request::CheckNow, status, true).is_ok(),
        checked_ago: status.last_check.map(|then| now.saturating_sub(then)),
        progress,
        offer: status.offer.clone(),
        actions,
    }
}

fn progress(done: u64, total: u64) -> Progress {
    if total == 0 {
        return Progress {
            done,
            total,
            fraction: None,
        };
    }
    let done = done.min(total);
    Progress {
        done,
        total,
        fraction: Some((done as f64 / total as f64) as f32),
    }
}

/// The key of the state line, and the version it names.
pub fn line_key(state: &State, checks: bool) -> (&'static str, Option<&Version>) {
    match state {
        State::Idle if checks => (key!("settings.about.state.idle"), None),
        State::Idle => (key!("settings.about.state.idle_off"), None),
        State::Checking { .. } => (key!("settings.about.state.checking"), None),
        State::UpToDate => (key!("settings.about.state.up_to_date"), None),
        State::CheckFailed => (key!("settings.about.state.check_failed"), None),
        State::Available { version } => (key!("settings.about.state.available"), Some(version)),
        State::Downloading { version, .. } => {
            (key!("settings.about.state.downloading"), Some(version))
        }
        State::Ready { version } => (key!("settings.about.state.ready"), Some(version)),
        State::DownloadFailed { version } => {
            (key!("settings.about.state.download_failed"), Some(version))
        }
        State::Installing { version } => (key!("settings.about.state.installing"), Some(version)),
        State::Pending { version } => (key!("settings.about.state.pending"), Some(version)),
        State::Updated { version } => (key!("settings.about.state.updated"), Some(version)),
        State::InstallFailed { version } => {
            (key!("settings.about.state.install_failed"), Some(version))
        }
    }
}

impl Panel {
    /// The state as one sentence in the user's language.
    pub fn line(&self) -> String {
        let (key, version) = line_key(&self.state, self.checks);
        match version {
            Some(version) => t!(key, version = version),
            None => t!(key),
        }
    }

    pub fn detail_text(&self) -> Option<String> {
        Some(match self.detail? {
            Detail::Failure(Failure::Server(status)) => {
                t!(key!("settings.about.failure.server"), status = status)
            }
            Detail::Failure(Failure::Stranded) => stranded_text(self.stranded.as_ref()?),
            Detail::Failure(failure) => t!(failure_key(failure)),
            Detail::Page(reason) => t!(page_key(reason)),
        })
    }

    /// Where the stranded app is and how to repair it, in every state; `None` when no app is
    /// stranded or [`Panel::detail_text`] says it already.
    pub fn stranded_text(&self) -> Option<String> {
        let told = self.detail == Some(Detail::Failure(Failure::Stranded));
        self.stranded.as_ref().filter(|_| !told).map(stranded_text)
    }

    /// The Applications folder of the stranded app, when it is not the app this copy runs from: a
    /// move there repairs it ([`crate::move_app::repairs`]).
    pub fn move_folder(&self) -> Option<&Path> {
        let app = self.stranded.as_ref().filter(|app| !app.own)?;
        app.hidden.parent()
    }

    /// "Last checked 5 min ago"; `None` before the first check.
    pub fn checked_text(&self) -> Option<String> {
        self.checked_ago
            .map(|seconds| t!("settings.about.checked", ago = i18n::ago(seconds)))
    }
}

impl Progress {
    /// "40 % · 12 MB of 30 MB", or "12 MB downloaded" while the total is unknown.
    pub fn text(&self) -> String {
        match self.fraction {
            Some(fraction) => format!(
                "{} · {}",
                i18n::percent((f64::from(fraction) * 100.0).floor()),
                t!(
                    "settings.about.progress",
                    done = i18n::bytes(self.done),
                    total = i18n::bytes(self.total)
                )
            ),
            None => t!(
                "settings.about.progress_unknown",
                done = i18n::bytes(self.done)
            ),
        }
    }
}

fn stranded_text(app: &Stranded) -> String {
    let name = app.hidden.file_name().unwrap_or_default();
    let name = name.to_string_lossy();
    if app.own {
        return t!(failure_key(Failure::Stranded), name = name);
    }
    let folder = app.hidden.parent().unwrap_or(Path::new(""));
    t!(
        "settings.about.stranded_elsewhere",
        folder = folder.display(),
        name = name
    )
}

/// The key of the sentence for `failure` ([`Failure::Server`] takes `%{status}`,
/// [`Failure::Stranded`] takes `%{name}`).
pub fn failure_key(failure: Failure) -> &'static str {
    match failure {
        Failure::Offline => key!("settings.about.failure.offline"),
        Failure::RateLimited { .. } => key!("settings.about.failure.rate_limited"),
        Failure::Server(_) => key!("settings.about.failure.server"),
        Failure::BadList => key!("settings.about.failure.bad_list"),
        Failure::BadSums => key!("settings.about.failure.bad_sums"),
        Failure::NotInSums => key!("settings.about.failure.not_in_sums"),
        Failure::Damaged => key!("settings.about.failure.damaged"),
        Failure::Disk => key!("settings.about.failure.disk"),
        Failure::FileChanged => key!("settings.about.failure.file_changed"),
        Failure::StartFailed => key!("settings.about.failure.start_failed"),
        Failure::Unverified => key!("settings.about.failure.unverified"),
        Failure::NotReplaced => key!("settings.about.failure.not_replaced"),
        Failure::Stranded => key!("settings.about.failure.stranded"),
    }
}

pub fn page_key(reason: PageReason) -> &'static str {
    match reason {
        PageReason::Manual => key!("settings.about.page.manual"),
        PageReason::NoAsset => key!("settings.about.page.no_asset"),
        PageReason::NoSums => key!("settings.about.page.no_sums"),
        PageReason::NotWritable => key!("settings.about.page.not_writable"),
        PageReason::AppLocation => key!("settings.about.page.app_location"),
    }
}

/// Whether the update in `state` shows [`AGENTS_WARNING`]: a version is offered, downloading or
/// downloaded, `ends_servers` (installing it closes every running Toolcrab, the agents' `toolcrab
/// mcp` servers too, and starts only the app again) and `agents_connected`, which is `None` while
/// not known: then it warns.
pub fn warns_agents(state: &State, ends_servers: bool, agents_connected: Option<bool>) -> bool {
    ends_servers
        && agents_connected != Some(false)
        && matches!(
            state,
            State::Available { .. }
                | State::Downloading { .. }
                | State::Ready { .. }
                | State::DownloadFailed { .. }
        )
}

/// The update's attention items for `status` on a `managed` copy: a new version (not put off), a
/// downloaded one waiting for the restart (not put off), and a failure whose notice is newer than
/// `seen`, the last notice the user saw. A failed timed check gives no notice, so no item. With
/// `warns_agents` (the update shows [`AGENTS_WARNING`]), the ready update's item opens the About
/// page, which shows the warning, instead of restarting at once.
pub fn attention_items(
    status: Option<&Status>,
    managed: bool,
    seen: u64,
    warns_agents: bool,
) -> Vec<Item> {
    let (Some((text, id, tone)), Some(status)) = (wanted(status, managed, seen), status) else {
        return Vec::new();
    };
    let failed = tone == Tone::Error;
    vec![Item {
        source: SOURCE,
        id,
        count: None,
        file: None,
        agent: None,
        tone,
        text: t!(text),
        target: Target::SettingsPage(PAGE),
        activity: None,
        action: item_action(status, failed, warns_agents),
        dismissible: !failed,
        version: (!failed).then(|| state_version(&status.state)).flatten(),
    }]
}

/// The button of the update's item in `status`: the panel's own first action (Update, Restart, Try
/// again: a failed check or install checks again); none where the panel only opens the page or
/// where a restart must first show [`AGENTS_WARNING`] there.
fn item_action(status: &Status, failed: bool, warns_agents: bool) -> Option<attention::Action> {
    let (action, command) = match &status.state {
        State::DownloadFailed { .. } if failed && status.offer.is_some() => {
            (Action::TryAgain, super::INSTALL)
        }
        _ if failed => (Action::TryAgain, super::CHECK),
        State::Available { .. } if status.page_only.is_none() => (Action::Update, super::INSTALL),
        State::Ready { .. } if !warns_agents => (Action::Restart, super::RESTART),
        _ => return None,
    };
    Some(attention::Action {
        label: action.label_key(),
        command: Some(command),
    })
}

/// The version `state` is about, if any.
fn state_version(state: &State) -> Option<String> {
    match state {
        State::Available { version }
        | State::Downloading { version, .. }
        | State::Ready { version }
        | State::DownloadFailed { version }
        | State::Installing { version }
        | State::Pending { version }
        | State::Updated { version }
        | State::InstallFailed { version } => Some(version.to_string()),
        State::Idle | State::Checking { .. } | State::UpToDate | State::CheckFailed => None,
    }
}

/// The text key, the id and the tone of the update's attention item now, if any.
fn wanted(
    status: Option<&Status>,
    managed: bool,
    seen: u64,
) -> Option<(&'static str, &'static str, Tone)> {
    let status = status.filter(|_| managed)?;
    let unseen_failure = status.notice.as_ref().is_some_and(|(number, notice)| {
        *number > seen
            && matches!(
                (&status.state, notice),
                (State::CheckFailed, Notice::CheckFailed)
                    | (State::DownloadFailed { .. }, Notice::DownloadFailed(_))
                    | (State::InstallFailed { .. }, Notice::InstallFailed(_))
            )
    });
    match &status.state {
        State::Available { .. } if status.offer.is_some() && !status.snoozed => Some((
            key!("attention.update.available"),
            "update.available",
            Tone::Info,
        )),
        State::Ready { .. } if !status.snoozed => {
            Some((key!("attention.update.ready"), "update.ready", Tone::Info))
        }
        _ if unseen_failure => Some((
            key!("attention.update.failed"),
            "update.failed",
            Tone::Error,
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
