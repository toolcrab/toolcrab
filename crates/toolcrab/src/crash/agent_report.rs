//! `report.open`: an agent that hit what looks like a Toolcrab bug files the same report as
//! About → Report a problem ([`super::bug_filing`]), with its own title and text under "Reported
//! through an AI agent (`<name>`)": the blank GitHub bug form opens and the details go to the
//! clipboard.
//! Nothing is sent: the user pastes the details, reads them and submits. The agent's text loses
//! the home folder and the user's names, as the log does; one form per agent a minute
//! ([`Opened`]).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{App, BorrowAppContext, Global};
use serde_json::{Value, json};
use toolcrab_core::{
    Command, CommandError, CommandSpec, Effect, ErrorCode, LogArgs, validate_args,
};

use super::{Filing, encode, scrub_paths};
use crate::agents::AgentId;
use crate::{app_log, doctor};

pub const OPEN: &str = "report.open";
/// The most bytes the title takes, percent-encoded (about 180 plain characters).
pub const TITLE_MAX: usize = 240;
/// The most bytes the details take, percent-encoded (about 600 to 900 plain characters).
pub const DETAILS_MAX: usize = 1000;
/// The most characters of the `command` argument.
pub const COMMAND_MAX: usize = 64;
/// How long after a page an agent's next call opens none.
pub const WINDOW: Duration = Duration::from_secs(60);
/// The title of a page whose agent gave none.
pub const FALLBACK_TITLE: &str = "Problem reported through an AI agent";
/// Ends details cut to fit.
pub const CUT: &str = "…\n(cut: the agent's text was longer)";
/// What the agent tells the user once the form is open.
pub const TELL_USER: &str = "An empty issue form is open in your browser and the report's details \
                             are on your clipboard: paste them into the form, read them and \
                             remove anything private, then press Submit new issue. Nothing was \
                             sent.";
const ALREADY_OPEN: &str = "The issue form is already open in your browser (one a minute) and \
                            the details are on your clipboard: paste them, read them, then press \
                            Submit new issue.";

/// The pages opened lately, by agent key: when and which link.
#[derive(Default)]
pub struct Opened(HashMap<String, (Instant, String)>);

impl Global for Opened {}

impl Opened {
    /// The link opened for `key` less than [`WINDOW`] before `now`.
    fn recent(&self, key: &str, now: Instant) -> Option<&str> {
        self.0
            .get(key)
            .filter(|(at, _)| now.saturating_duration_since(*at) < WINDOW)
            .map(|(_, url)| url.as_str())
    }
}

/// Who reports: the rate limit's key and the name the page's section shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reporter {
    pub key: String,
    pub section: String,
}

impl Reporter {
    /// The agent with record key `key` ([`crate::agents::permission::key`]); `None`: the CLI.
    pub fn of(key: Option<&str>) -> Self {
        match key {
            Some(key) => {
                let name = AgentId::from_label(key).map_or("unnamed", |id| id.agent().name);
                Self {
                    key: key.to_string(),
                    section: format!("Reported through an AI agent ({name})"),
                }
            }
            None => Self {
                key: String::new(),
                section: "Reported with the toolcrab command line".to_string(),
            },
        }
    }
}

/// The agent's words, as given.
#[derive(Debug, Clone, Copy, Default)]
pub struct Text<'a> {
    pub title: &'a str,
    pub details: &'a str,
    pub command: Option<&'a str>,
}

pub fn spec() -> CommandSpec {
    CommandSpec {
        name: OPEN.into(),
        description: "Open a Toolcrab bug report form, only if the user said yes. It opens an \
                      empty form in the browser and copies the report to the clipboard. Give a \
                      short title, \
                      and in details what you did, what you expected and the exact error text \
                      you got, as plain text (about 600 characters are kept; longer text is cut). \
                      Never include clipboard content, dictated text, file contents, passwords \
                      or other secrets. The copied report also gets this system's details and the \
                      last log lines; the home folder and the user's names are hidden. Nothing is \
                      sent: the user pastes it into the GitHub form, reads it and submits it. One \
                      form per agent a minute: a repeat call returns the same link and opens no tab."
            .into(),
        params: json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "description": "A short title, such as: clipboard.list fails with an IO error.",
                },
                "details": {
                    "type": "string",
                    "description": "What you did, what you expected and the error text you got.",
                },
                "command": {
                    "type": "string",
                    "description": "The Toolcrab command that failed, such as clipboard.list.",
                },
            },
            "required": ["title", "details"],
            "x-positional": ["title", "details"],
        }),
        effect: Effect::Changes,
        rules: Default::default(),
    }
    .reaching_out()
    .logs(LogArgs::Safe)
}

/// `report.open` for the agent with record key `agent` (`None`: the CLI).
pub fn run(command: &Command, agent: Option<&str>, cx: &mut App) -> Result<Value, CommandError> {
    let reporter = Reporter::of(agent);
    cx.update_default_global::<Opened, _>(|opened, cx| {
        open(
            &command.args,
            &reporter,
            opened,
            Instant::now(),
            |text| {
                let (home, identity) = app_log::user_identity();
                let environment = doctor::summary(&doctor::facts(doctor::AppState::Running));
                page(
                    &reporter,
                    text,
                    &environment,
                    &app_log::tail(),
                    &home,
                    &identity,
                )
            },
            |filing| filing.file(cx),
        )
    })
}

/// Checks `args`, then files the report `page` builds with `file` (copy, open), unless one was
/// filed for `reporter` within [`WINDOW`] before `now`: that link comes back and nothing opens.
pub fn open(
    args: &Value,
    reporter: &Reporter,
    opened: &mut Opened,
    now: Instant,
    page: impl FnOnce(&Text) -> Filing,
    file: impl FnOnce(&Filing) -> anyhow::Result<()>,
) -> Result<Value, CommandError> {
    validate_args(&spec(), args)
        .map_err(|message| CommandError::new(ErrorCode::InvalidArgs, message))?;
    if let Some(url) = opened.recent(&reporter.key, now) {
        return Ok(json!({ "url": url, "opened": false, "tell_user": ALREADY_OPEN }));
    }
    let text = Text {
        title: args["title"].as_str().unwrap_or_default(),
        details: args["details"].as_str().unwrap_or_default(),
        command: args["command"].as_str(),
    };
    let filing = page(&text);
    let url = filing.url.clone();
    file(&filing).map_err(|error| {
        CommandError::new(
            ErrorCode::Failed,
            format!(
                "cannot open the browser ({error:#}); the details are on the clipboard: give \
                 the user this form to open and paste them into: {url}"
            ),
        )
    })?;
    opened.0.insert(reporter.key.clone(), (now, url.clone()));
    Ok(json!({ "url": url, "opened": true, "tell_user": TELL_USER }))
}

/// The bug filing for `text` by `reporter`: the title, the agent's section under "What
/// happened?", then `environment` and the lines of `log`; the agent's words without `home` and
/// the `identity` words, each cut to its cap.
pub fn page(
    reporter: &Reporter,
    text: &Text,
    environment: &str,
    log: &str,
    home: &str,
    identity: &[String],
) -> Filing {
    let clean = |text: &str| {
        text.trim()
            .lines()
            .map(|line| app_log::scrub_identity(&scrub_paths(line, home), identity))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let title = match clean(text.title) {
        title if title.is_empty() => FALLBACK_TITLE.to_string(),
        title => cut(&title.replace('\n', " "), TITLE_MAX, "…"),
    };
    let mut what = format!("{}\n\n", reporter.section);
    if let Some(command) = text.command.map(clean).filter(|c| !c.is_empty()) {
        what += &format!(
            "Command: {}\n\n",
            super::cap(&command.replace('\n', " "), COMMAND_MAX)
        );
    }
    what += &cut(&clean(text.details), DETAILS_MAX, CUT);
    super::bug_filing(
        &[("Title", &title), ("What happened?", &what)],
        environment,
        log,
    )
}

/// `text` when its encoded form takes at most `max` bytes, else its longest start that does
/// with `marker` after it, cut between characters.
fn cut(text: &str, max: usize, marker: &str) -> String {
    if encode(text).len() <= max {
        return text.to_string();
    }
    let room = max.saturating_sub(encode(marker).len());
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let width = encode(c.encode_utf8(&mut [0; 4])).len();
        if used + width > room {
            break;
        }
        used += width;
        out.push(c);
    }
    out + marker
}

#[cfg(test)]
mod tests;
