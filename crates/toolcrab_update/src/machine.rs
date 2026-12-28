//! The update's state machine and the check timer. Pure: the caller feeds events and carries
//! out the effects (network, files, notices).

use crate::version::Version;

/// Where the update stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Nothing checked since the start, or the user skipped the offered version.
    Idle,
    /// `asked`: by the user, not by the timer.
    Checking {
        asked: bool,
    },
    UpToDate,
    Available {
        version: Version,
    },
    CheckFailed,
    /// `done` and `total` in bytes; `total` is 0 while unknown.
    Downloading {
        version: Version,
        done: u64,
        total: u64,
    },
    /// Downloaded and checked; waits for the user to restart.
    Ready {
        version: Version,
    },
    DownloadFailed {
        version: Version,
    },
    /// The new version or its installer has started; the program quits.
    Installing {
        version: Version,
    },
    /// At start: the last run installed `version`; waits for [`Event::Started`].
    Pending {
        version: Version,
    },
    /// The pending update to `version` is running.
    Updated {
        version: Version,
    },
    /// The update to `version` did not take.
    InstallFailed {
        version: Version,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The check timer says a check is due (see [`due`]).
    TimerDue,
    /// The user asked for a check.
    CheckAsked,
    /// The check answered: the release to offer (see [`crate::release::choose`]), if any.
    /// `automatic`: the `update.automatic` setting, which downloads an offer without asking.
    Checked {
        offer: Option<Version>,
        automatic: bool,
    },
    CheckFailed,
    /// The user asked to install the offered version.
    InstallAsked,
    /// Bytes of the download so far, of `total` (0 while unknown).
    Progress {
        done: u64,
        total: u64,
    },
    /// The download is complete and checked.
    Downloaded,
    DownloadFailed,
    /// The user stopped the download.
    Cancel,
    /// The user wants to be reminded later.
    Later,
    /// The user does not want this version.
    Skip,
    /// The user asked to restart into the downloaded version.
    RestartAsked,
    /// The plan started the new version or its installer.
    Launched,
    /// Running the plan failed before the program could quit.
    RunFailed,
    /// The program started at version `running` (sent once, in [`State::Pending`]).
    Started {
        running: Version,
    },
}

/// What the caller must do after a step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Ask for the release list.
    StartCheck,
    /// Download and check the release file for `version`.
    StartDownload {
        version: Version,
    },
    /// Stop the download and drop its partial file.
    Cancel,
    Persist(Record),
    /// Run the plan for `version` ([`crate::install::plan`]).
    RunPlan {
        version: Version,
    },
    Notify(Notice),
}

/// What to store in the update's state file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    /// A check ended, now.
    LastCheck,
    Skipped(Version),
    /// Do not remind of `version` for a while.
    Snoozed(Version),
    /// An update to `version` is being installed.
    Pending(Version),
    /// No update is pending any more.
    PendingCleared,
}

/// What to tell the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Available(Version),
    /// A check the user asked for failed (a timer check fails silently).
    CheckFailed,
    Ready(Version),
    DownloadFailed(Version),
    Updated(Version),
    InstallFailed(Version),
}

/// The next state and the effects of `event` in `state`. An event that does not fit the state
/// changes nothing and has no effects.
///
/// Decision record: `docs/adr/0104-update-install-steps.md`.
pub fn step(state: State, event: Event) -> (State, Vec<Effect>) {
    use Effect::{Notify, Persist};
    match (state, event) {
        (
            State::Idle
            | State::UpToDate
            | State::CheckFailed
            | State::Available { .. }
            | State::DownloadFailed { .. }
            | State::Updated { .. }
            | State::InstallFailed { .. },
            event @ (Event::TimerDue | Event::CheckAsked),
        ) => (
            State::Checking {
                asked: event == Event::CheckAsked,
            },
            vec![Effect::StartCheck],
        ),
        (State::Checking { .. }, Event::Checked { offer: None, .. }) => {
            (State::UpToDate, vec![Persist(Record::LastCheck)])
        }
        (
            State::Checking { .. },
            Event::Checked {
                offer: Some(version),
                automatic: true,
            },
        ) => (
            State::Downloading {
                version: version.clone(),
                done: 0,
                total: 0,
            },
            vec![
                Persist(Record::LastCheck),
                Effect::StartDownload { version },
            ],
        ),
        (
            State::Checking { .. },
            Event::Checked {
                offer: Some(version),
                automatic: false,
            },
        ) => (
            State::Available {
                version: version.clone(),
            },
            vec![
                Persist(Record::LastCheck),
                Notify(Notice::Available(version)),
            ],
        ),
        (State::Checking { asked }, Event::CheckFailed) => {
            let mut effects = vec![Persist(Record::LastCheck)];
            if asked {
                effects.push(Notify(Notice::CheckFailed));
            }
            (State::CheckFailed, effects)
        }
        (State::Available { version } | State::DownloadFailed { version }, Event::InstallAsked) => {
            (
                State::Downloading {
                    version: version.clone(),
                    done: 0,
                    total: 0,
                },
                vec![Effect::StartDownload { version }],
            )
        }
        (State::Downloading { version, .. }, Event::Progress { done, total }) => (
            State::Downloading {
                version,
                done,
                total,
            },
            vec![],
        ),
        (State::Downloading { version, .. }, Event::Downloaded) => (
            State::Ready {
                version: version.clone(),
            },
            vec![Notify(Notice::Ready(version))],
        ),
        (State::Downloading { version, .. }, Event::DownloadFailed) => (
            State::DownloadFailed {
                version: version.clone(),
            },
            vec![Notify(Notice::DownloadFailed(version))],
        ),
        (State::Downloading { version, .. }, Event::Cancel) => {
            (State::Available { version }, vec![Effect::Cancel])
        }
        (state, Event::Later) => match remindable(&state).cloned() {
            Some(version) => (state, vec![Persist(Record::Snoozed(version))]),
            None => (state, vec![]),
        },
        (State::Available { version } | State::DownloadFailed { version }, Event::Skip) => {
            (State::Idle, vec![Persist(Record::Skipped(version))])
        }
        (State::Ready { version }, Event::RestartAsked) => (
            State::Ready {
                version: version.clone(),
            },
            vec![
                Persist(Record::Pending(version.clone())),
                Effect::RunPlan { version },
            ],
        ),
        (State::Ready { version }, Event::Launched) => (State::Installing { version }, vec![]),
        (State::Ready { version }, Event::RunFailed) => (
            State::InstallFailed {
                version: version.clone(),
            },
            vec![
                Persist(Record::PendingCleared),
                Notify(Notice::InstallFailed(version)),
            ],
        ),
        (State::Pending { version }, Event::Started { running }) if running >= version => (
            State::Updated {
                version: version.clone(),
            },
            vec![
                Persist(Record::PendingCleared),
                Notify(Notice::Updated(version)),
            ],
        ),
        (State::Pending { version }, Event::Started { .. }) => (
            State::InstallFailed {
                version: version.clone(),
            },
            vec![
                Persist(Record::PendingCleared),
                Notify(Notice::InstallFailed(version)),
            ],
        ),
        (state, _) => (state, vec![]),
    }
}

/// The version a state can remind of later.
fn remindable(state: &State) -> Option<&Version> {
    match state {
        State::Available { version }
        | State::DownloadFailed { version }
        | State::Ready { version } => Some(version),
        _ => None,
    }
}

/// A check is due: checks are on and `every_hours` (kept in 1..=168) have passed since
/// `last_check`, or there was none, or the clock went back before it. Times in Unix seconds.
pub fn due(last_check: Option<u64>, now: u64, check: bool, every_hours: u32) -> bool {
    if !check {
        return false;
    }
    let Some(last) = last_check else {
        return true;
    };
    let every = u64::from(every_hours.clamp(1, 168)) * 3600;
    now < last || now - last >= every
}

#[cfg(test)]
mod tests;
