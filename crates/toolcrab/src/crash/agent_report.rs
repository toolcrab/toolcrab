//! `report.open`: an agent that hit what looks like a Toolcrab bug opens the same prefilled
//! GitHub bug page as About → Report a problem (`bug_url_with`), with its own title and text
//! under "Reported through an AI agent (<name>)". Nothing is sent: the user reads the page in
//! the browser and submits it. The agent's text loses the home folder and the user's names, as
//! the log does; one page per agent a minute (`Opened`).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{App, BorrowAppContext, Global};
use serde_json::{Value, json};
use toolcrab_core::{
    Command, CommandError, CommandSpec, Effect, ErrorCode, LogArgs, validate_args,
};

use super::{BUG_WHAT, URL_MAX, encode, scrub_paths};
use crate::agents::AgentId;
use crate::{app_log, doctor};

pub const OPEN: &str = "report.open";
/// The most bytes the title takes in the link, encoded (about 80 plain characters).
pub const TITLE_MAX: usize = 240;
/// The most bytes the details take in the link, encoded (about 600 to 900 plain characters),
/// so the system's details and some log lines still fit in `URL_MAX`.
pub const DETAILS_MAX: usize = 1000;
/// The most characters of the `command` argument.
pub const COMMAND_MAX: usize = 64;
/// How long after a page an agent's next call opens none.
pub const WINDOW: Duration = Duration::from_secs(60);
/// The title of a page whose agent gave none.
pub const FALLBACK_TITLE: &str = "Problem reported through an AI agent";
/// Ends details cut to fit.
pub const CUT: &str = "…\n(cut: the agent's text was longer)";
/// What the agent tells the user once the page is open.
pub const TELL_USER: &str =
    "The issue page is open in your browser; check the text and press Submit new issue.";
const ALREADY_OPEN: &str = "The issue page is already open in your browser (one page a minute); \
                            check the text and press Submit new issue.";

/// The pages opened lately, by agent key: when and which link.
#[derive(Default)]
pub struct Opened(HashMap<String, (Instant, String)>);

impl Global for Opened {}

impl Opened {
    /// The link opened for `key` less than `WINDOW` before `now`.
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
    /// The agent with record key `key` (`permission::key`); `None`: the CLI.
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
        description: "Open a prefilled Toolcrab bug report in the browser, only if the user said \
                      yes. Give a short title, \
                      and in details what you did, what you expected and the exact error text \
                      you got, as plain text (about 600 characters are kept; longer text is cut). \
                      Never include clipboard content, dictated text, file contents, passwords \
                      or other secrets. The page also gets this system's details and the last log \
                      lines; the home folder and the user's names are hidden. Nothing is sent: \
                      the user checks the GitHub page and submits it. One page per agent a minute: a \
                      repeat call returns the same link and opens no tab."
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
    cx.update_default_global::<Opened, _>(|opened, _| {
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
            toolcrab_platform::open_url,
        )
    })
}

/// Checks `args`, then opens the page `page` builds with `open_url`, unless one was opened for
/// `reporter` within `WINDOW` before `now`: that link comes back and nothing opens.
pub fn open(
    args: &Value,
    reporter: &Reporter,
    opened: &mut Opened,
    now: Instant,
    page: impl FnOnce(&Text) -> String,
    open_url: impl FnOnce(&str) -> anyhow::Result<()>,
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
    let url = page(&text);
    open_url(&url).map_err(|error| {
        CommandError::new(
            ErrorCode::Failed,
            format!("cannot open the browser ({error:#}); give the user this link to open: {url}"),
        )
    })?;
    opened.0.insert(reporter.key.clone(), (now, url.clone()));
    Ok(json!({ "url": url, "opened": true, "tell_user": TELL_USER }))
}

/// The bug page for `text` by `reporter`: the title, the agent's section in "What happened?"
/// and `environment` with the newest lines of `log`, the agent's words without `home` and the
/// `identity` words, each cut to its cap; the whole link at most `URL_MAX` bytes.
pub fn page(
    reporter: &Reporter,
    text: &Text,
    environment: &str,
    log: &str,
    home: &str,
    identity: &[String],
) -> String {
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
    let mut what = format!("### {}\n\n", reporter.section);
    if let Some(command) = text.command.map(clean).filter(|c| !c.is_empty()) {
        what += &format!(
            "Command: {}\n\n",
            super::cap(&command.replace('\n', " "), COMMAND_MAX)
        );
    }
    what += &cut(&clean(text.details), DETAILS_MAX, CUT);
    super::bug_url_with(
        &[("title", &title), (BUG_WHAT, &what)],
        environment,
        log,
        URL_MAX,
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
