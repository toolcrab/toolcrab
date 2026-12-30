//! The words for a clean-up and its result, in the user's language. They never offer a second try:
//! the watcher is gone afterwards, except after [`End::NotConfirmed`]. The quoted words of an agent's
//! own program are for the screen only, never for the log.

use std::path::{Path, PathBuf};

use toolcrab_core::fault;
use toolcrab_platform::KeptFor;
use toolcrab_platform::login_item::{ENTRY_ID, entry_file};
use toolcrab_ui::{i18n, key};

use super::clean_up::{Became, Kept, Line, What};
use crate::agents::config_file::FileError;
use crate::agents::connect::{Error, Problem, RunError};
use crate::settings_window::agent_rows::{
    WatcherWords, entry_left_in, file_reason_in_watcher, may_be_left_in, quote_in,
};
use crate::uninstall::{Cause, Note};

/// How a clean-up ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Nothing is left for the person to do. What belongs to somebody else may have stayed.
    Done,
    SomeLeft,
    NothingTried,
    /// There was no clean-up: after the answer Remove, Toolcrab was not seen as removed any more.
    /// The watcher stays. [`End::of`] never gives it.
    NotConfirmed,
}

impl End {
    /// The end of a clean-up that told `lines` and then failed or not, as
    /// [`clean_up`](super::clean_up::clean_up) does.
    pub fn of(lines: &[Line], failed: bool) -> Self {
        match (lines, failed) {
            ([], true) => End::NothingTried,
            (_, true) => End::SomeLeft,
            (lines, false) if lines.iter().any(is_left) => End::SomeLeft,
            (_, false) => End::Done,
        }
    }

    /// The sentences for the whole clean-up, in the language `locale`.
    pub fn text(self, locale: &str) -> String {
        match self {
            End::Done => i18n::text_in(locale, key!("removal_result.done"), &[]),
            End::SomeLeft => i18n::text_in(locale, key!("removal_result.some_left"), &[]),
            End::NothingTried => i18n::text_in(
                locale,
                key!("removal_result.nothing_tried"),
                &[("path", &login_file())],
            ),
            End::NotConfirmed => i18n::text_in(locale, key!("removal_question.not_confirmed"), &[]),
        }
    }
}

/// Whether the thing of `line` is for the person to remove or to look at.
pub fn is_left(line: &Line) -> bool {
    matches!(
        line.became,
        Became::Failed { .. } | Became::Kept(Kept::Login(KeptFor::NotUnderstood) | Kept::Link(_))
    )
}

/// The sentences while the clean-up runs, in the language `locale`.
pub fn in_progress(locale: &str) -> String {
    i18n::text_in(locale, key!("removal_result.in_progress"), &[])
}

/// The label of the button that closes the result, in the language `locale`.
pub fn close(locale: &str) -> String {
    i18n::text_in(locale, key!("removal_result.close"), &[])
}

/// What became of one thing, as sentences in the language `locale`. For a failure: what failed, why,
/// and what to delete by hand.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
pub fn line_text(locale: &str, line: &Line) -> String {
    let what = line.what;
    let sentences = match &line.became {
        Became::Removed(notes) => {
            let key = match what {
                What::Bridge(_) => key!("removal_result.bridge_removed"),
                What::Entry(_) => key!("removal_result.entry_removed"),
                What::StartAtLogin => key!("removal_result.login_removed"),
                What::Models | What::Downloads => key!("removal_result.models_removed"),
                What::Updates => key!("removal_result.updates_removed"),
            };
            let notes = notes.iter().flat_map(|note| note_text(locale, note));
            [about(locale, key, what)]
                .into_iter()
                .chain(notes)
                .collect()
        }
        Became::NothingThere => {
            let key = match what {
                What::Bridge(_) => key!("removal_result.bridge_nothing"),
                What::Entry(_) => key!("removal_result.entry_nothing"),
                What::StartAtLogin => key!("removal_result.login_nothing"),
                What::Models | What::Updates | What::Downloads => {
                    key!("removal_result.downloads_nothing")
                }
            };
            vec![about(locale, key, what)]
        }
        Became::Kept(why) => vec![kept_text(locale, what, why)],
        Became::Failed { cause, files } => failed_text(locale, what, cause, files),
    };
    sentences.join(" ")
}

/// The text of `key`, which may name the agent of `what` or the file of the start at login.
fn about(locale: &str, key: &str, what: What) -> String {
    match what {
        What::Bridge(id) | What::Entry(id) => {
            i18n::text_in(locale, key, &[("agent", &id.agent().name)])
        }
        What::StartAtLogin => i18n::text_in(locale, key, &[("path", &login_file())]),
        What::Models | What::Updates | What::Downloads => i18n::text_in(locale, key, &[]),
    }
}

/// The file of the start at login; without a home folder only the start of its name.
fn login_file() -> String {
    match entry_file() {
        Ok(Some(file)) => shown(&file),
        Ok(None) | Err(_) => ENTRY_ID.into(),
    }
}

fn kept_text(locale: &str, what: What, why: &Kept) -> String {
    let key = match why {
        Kept::OtherCopy if matches!(what, What::Bridge(_)) => key!("removal_result.bridge_kept"),
        Kept::OtherCopy => key!("removal_result.entry_kept"),
        Kept::Login(KeptFor::OtherProgram(program)) => {
            return with_path(locale, key!("removal_result.login_other_program"), program);
        }
        Kept::Login(KeptFor::NotUnderstood) => key!("removal_result.login_not_understood"),
        Kept::Link(folder) => {
            return with_path(locale, key!("removal_result.downloads_link"), folder);
        }
    };
    about(locale, key, what)
}

fn note_text(locale: &str, note: &Note) -> Vec<String> {
    let text = |key| i18n::text_in(locale, key, &[]);
    match note {
        Note::LineBack => vec![text(key!("removal_result.line_back"))],
        Note::LineLost {
            why,
            kept,
            settings,
        } => {
            let by_hand = i18n::text_in(
                locale,
                key!("removal_result.line_lost_by_hand"),
                &[
                    ("kept", &shown(kept)),
                    ("settings", &shown(Path::new(settings))),
                ],
            );
            let mut sentences = vec![text(key!("removal_result.line_lost"))];
            sentences.push(file_text(locale, why));
            sentences.push(by_hand);
            sentences
        }
        Note::OtherCopyStays => vec![text(key!("removal_result.other_copy_stays"))],
        Note::InTrash => Vec::new(),
    }
}

/// The item is in `files`, or in a file that is not known when there are none.
fn failed_text(locale: &str, what: What, cause: &Cause, files: &[PathBuf]) -> Vec<String> {
    let failed = match what {
        What::Bridge(_) => key!("removal_result.bridge_failed"),
        What::Entry(_) => key!("removal_result.entry_failed"),
        What::StartAtLogin => key!("removal_result.login_failed"),
        What::Models | What::Updates | What::Downloads => key!("removal_result.downloads_failed"),
    };
    let mut sentences = vec![about(locale, failed, what)];
    if let (What::Bridge(id) | What::Entry(id), Cause::Agent(error)) = (what, cause) {
        let name = id.agent().name;
        let left = match error {
            Error::EntryLeft(path) => Some(entry_left_in(locale, name, &shown(path))),
            Error::MayBeLeft(path) => Some(may_be_left_in(locale, name, &shown(path))),
            _ => None,
        };
        if let Some(left) = left {
            sentences.push(left);
            return sentences;
        }
    }
    match cause {
        Cause::Os(fault) => sentences.push(fault_text(locale, fault.cause)),
        Cause::Agent(Error::NotRemoved) => {
            sentences.push(about(locale, key!("removal_result.still_listed"), what));
        }
        Cause::Agent(Error::Run(error)) => sentences.extend(run_text(locale, what, error)),
        Cause::Agent(Error::File(error) | Error::Removal(error) | Error::Bridge(error)) => {
            sentences.push(file_text(locale, error));
        }
        Cause::Agent(
            Error::NotInstalled
            | Error::EntryLeft(_)
            | Error::MayBeLeft(_)
            | Error::CliUnknown
            | Error::Blocked(_)
            | Error::NotConfirmed { .. },
        ) => sentences.push(fault_text(locale, fault::Cause::Other)),
    }
    sentences.push(by_hand_text(locale, what, files));
    sentences
}

/// What to delete by hand, and in which of `files`.
fn by_hand_text(locale: &str, what: What, files: &[PathBuf]) -> String {
    let (known, unknown) = match what {
        What::Bridge(_) => (
            key!("removal_result.bridge_by_hand_in"),
            key!("removal_result.bridge_by_hand"),
        ),
        What::Entry(_) => (
            key!("removal_result.entry_by_hand_in"),
            key!("removal_result.entry_by_hand"),
        ),
        What::StartAtLogin => return about(locale, key!("removal_result.login_by_hand"), what),
        What::Models | What::Updates | What::Downloads => (
            key!("removal_result.downloads_by_hand_in"),
            key!("removal_result.downloads_by_hand"),
        ),
    };
    if files.is_empty() {
        return about(locale, unknown, what);
    }
    let files: Vec<String> = files.iter().map(|file| shown(file)).collect();
    i18n::text_in(locale, known, &[("path", &files.join(", "))])
}

/// Why something failed, as a sentence of its own. An unexpected cause is named only in the log, to
/// which [`clean_up`](super::clean_up::clean_up) writes each one.
fn fault_text(locale: &str, cause: fault::Cause) -> String {
    if cause == fault::Cause::Other
        && let Some(log) = crate::app_log::path()
    {
        return with_path(locale, key!("removal_result.unexpected_in_log"), &log);
    }
    let key = match cause {
        fault::Cause::NoPermission => key!("removal_result.no_permission"),
        fault::Cause::DiskFull => key!("removal_result.disk_full"),
        fault::Cause::FileGone => key!("removal_result.file_gone"),
        fault::Cause::Busy => key!("removal_result.busy"),
        fault::Cause::TimedOut => key!("removal_result.timed_out"),
        fault::Cause::Other => key!("removal_result.unexpected"),
    };
    i18n::text_in(locale, key, &[])
}

/// Why the agent's own program did not remove `what`, with its own words as a quote of the agent.
fn run_text(locale: &str, what: What, error: &RunError) -> Vec<String> {
    let program = error
        .program
        .file_name()
        .unwrap_or(error.program.as_os_str())
        .to_string_lossy();
    let text = |key| i18n::text_in(locale, key, &[("program", &program)]);
    match &error.problem {
        Problem::NoHome => vec![file_text(locale, &FileError::NoPath)],
        Problem::NotRun(fault) if fault.cause == fault::Cause::TimedOut => {
            vec![text(key!("removal_result.too_slow"))]
        }
        Problem::NotRun(fault) => vec![
            text(key!("removal_result.not_run")),
            fault_text(locale, fault.cause),
        ],
        Problem::NotUnderstood => {
            vec![text(key!("settings.agents.connect.error.not_understood"))]
        }
        Problem::TooOld { .. } => vec![text(key!("removal_result.too_old"))],
        Problem::Failed { code, stderr } => {
            let failed = match code {
                Some(code) => i18n::text_in(
                    locale,
                    key!("settings.agents.connect.error.failed"),
                    &[("program", &program), ("code", code)],
                ),
                None => text(key!("settings.agents.connect.error.signal")),
            };
            let said = stderr.split_whitespace().collect::<Vec<_>>().join(" ");
            let speaker = match what {
                What::Bridge(id) | What::Entry(id) => id.agent().name,
                What::StartAtLogin | What::Models | What::Updates | What::Downloads => &program,
            };
            let quote = (!said.is_empty()).then(|| quote_in(locale, speaker, &said));
            [failed].into_iter().chain(quote).collect()
        }
    }
}

/// Why a config file was not read or changed; names the file, never its content.
fn file_text(locale: &str, error: &FileError) -> String {
    let words = WatcherWords {
        locale,
        shown,
        cause: fault_text,
    };
    file_reason_in_watcher(error, words)
}

fn with_path(locale: &str, key: &str, path: &Path) -> String {
    i18n::text_in(locale, key, &[("path", &shown(path))])
}

/// `path` for the screen, with this user's home folder as `~`.
fn shown(path: &Path) -> String {
    under_home(path, std::env::home_dir().as_deref())
}

fn under_home(path: &Path, home: Option<&Path>) -> String {
    let rest = home
        .filter(|home| home.parent().is_some())
        .and_then(|home| path.strip_prefix(home).ok())
        .filter(|rest| !rest.as_os_str().is_empty());
    match rest {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests;
