//! Claude Code's live status as the bridge reports it: what `toolcrab claude-status-line` and
//! `toolcrab claude-hook` read from Claude Code's JSON on stdin (`from_status_line`,
//! `from_hook`), the compact status line they print, and what the app keeps of it in memory
//! (`Live`). Only a project folder's name leaves the bridge, never a path, a prompt or a
//! transcript. Pure: no GPUI, no IO, the time is passed in.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The IPC command the bridge sends; the app takes it from the CLI only and lists it nowhere.
pub const REPORT: &str = "agent_hub.claude_report";

/// A session not heard of for this long is gone. The status line runs on every reply and the
/// hooks on every subagent, so 30 minutes of silence is an idle or closed session whose
/// SessionEnd never came (a killed terminal).
pub const IDLE_SECS: u64 = 30 * 60;
/// The same while subagents run: a long subagent leaves the main session quiet.
pub const IDLE_WITH_SUBAGENTS_SECS: u64 = 3 * 60 * 60;

const MAX_SESSIONS: usize = 16;
const MAX_SUBAGENTS: usize = 64;
const MAX_TEXT: usize = 80;

/// One usage window: the percent used (0–100) and when it resets (Unix seconds).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub used: f64,
    #[serde(default)]
    pub resets_at: Option<u64>,
}

/// What the bridge sends the app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Status {
        session: String,
        #[serde(default)]
        project: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        context: Option<f64>,
        #[serde(default)]
        five_hour: Option<Limit>,
        #[serde(default)]
        seven_day: Option<Limit>,
    },
    SessionStart {
        session: String,
        #[serde(default)]
        project: Option<String>,
    },
    SessionEnd {
        session: String,
    },
    SubagentStart {
        session: String,
        agent: String,
        kind: String,
    },
    SubagentStop {
        session: String,
        agent: String,
    },
}

/// The last part of a folder path, `/` or `\` separated; `None` for a root or empty path.
pub fn folder_name(path: &str) -> Option<String> {
    let name = path
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()?;
    (!name.is_empty() && !name.ends_with(':')).then(|| cut(name))
}

fn cut(text: &str) -> String {
    text.chars().take(MAX_TEXT).collect()
}

fn text_at(value: &Value, pointer: &str) -> Option<String> {
    value
        .pointer(pointer)?
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .map(cut)
}

/// A finite number as a percent, clamped to 0–100.
pub fn percent(value: f64) -> Option<f64> {
    value.is_finite().then(|| value.clamp(0.0, 100.0))
}

fn limit(value: Option<&Value>) -> Option<Limit> {
    let value = value?;
    let used = percent(value.get("used_percentage")?.as_f64()?)?;
    let resets_at = value.get("resets_at").and_then(|at| {
        at.as_u64().or_else(|| {
            at.as_f64()
                .filter(|at| at.is_finite() && *at >= 0.0)
                .map(|at| at as u64)
        })
    });
    Some(Limit { used, resets_at })
}

/// The status line's JSON (`session_id`, `model`, `context_window`, `workspace`,
/// `rate_limits`) as the report for the app; `None` without a session id or for garbage.
pub fn from_status_line(input: &[u8]) -> Option<Event> {
    let value: Value = serde_json::from_slice(input).ok()?;
    let project = ["/workspace/project_dir", "/workspace/current_dir", "/cwd"]
        .iter()
        .find_map(|pointer| text_at(&value, pointer))
        .and_then(|path| folder_name(&path));
    Some(Event::Status {
        session: text_at(&value, "/session_id")?,
        project,
        model: text_at(&value, "/model/display_name").or_else(|| text_at(&value, "/model/id")),
        context: value
            .pointer("/context_window/used_percentage")
            .and_then(Value::as_f64)
            .and_then(percent),
        five_hour: limit(value.pointer("/rate_limits/five_hour")),
        seven_day: limit(value.pointer("/rate_limits/seven_day")),
    })
}

/// A hook's JSON (`hook_event_name`, `session_id`, `cwd`, `agent_id`, `agent_type`) as the
/// report for the app; `None` for another event, a missing field or garbage.
pub fn from_hook(input: &[u8]) -> Option<Event> {
    let value: Value = serde_json::from_slice(input).ok()?;
    let session = text_at(&value, "/session_id")?;
    let agent = || text_at(&value, "/agent_id");
    Some(match value.get("hook_event_name")?.as_str()? {
        "SessionStart" => Event::SessionStart {
            session,
            project: text_at(&value, "/cwd").and_then(|path| folder_name(&path)),
        },
        "SessionEnd" => Event::SessionEnd { session },
        "SubagentStart" => Event::SubagentStart {
            session,
            agent: agent()?,
            kind: text_at(&value, "/agent_type").unwrap_or_default(),
        },
        "SubagentStop" => Event::SubagentStop {
            session,
            agent: agent()?,
        },
        _ => return None,
    })
}

/// The status line the bridge prints when the user had none: the model, then each window as
/// `5h 23%` / `week 41%`, the parts that are there joined by ` · `.
pub fn status_line(event: &Event) -> String {
    let Event::Status {
        model,
        five_hour,
        seven_day,
        ..
    } = event
    else {
        return String::new();
    };
    let window = |name: &str, limit: &Option<Limit>| {
        limit.map(|limit| format!("{name} {}%", limit.used.round() as u8))
    };
    [
        model.clone(),
        window("5h", five_hour),
        window("week", seven_day),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

/// A running session as the app keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub id: String,
    /// Its project folder's name.
    pub project: Option<String>,
    pub model: Option<String>,
    /// Percent of the context window used, 0–100.
    pub context: Option<u8>,
    /// When it was last heard of, Unix seconds.
    pub seen: u64,
    /// Running subagents: id and type.
    pub subagents: Vec<(String, String)>,
}

/// What the app knows of Claude Code now, in memory only.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Live {
    sessions: Vec<Session>,
    pub five_hour: Option<Limit>,
    pub seven_day: Option<Limit>,
}

impl Live {
    /// The running sessions, the newest heard of first.
    pub fn sessions(&self) -> Vec<&Session> {
        let mut sessions: Vec<&Session> = self.sessions.iter().collect();
        sessions.sort_by_key(|session| std::cmp::Reverse(session.seen));
        sessions
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.five_hour.is_none() && self.seven_day.is_none()
    }

    /// The session `id`, made when new; the one heard of longest ago gives way at
    /// `MAX_SESSIONS`.
    fn session(&mut self, id: &str, now: u64) -> &mut Session {
        let id = cut(id);
        let index = match self.sessions.iter().position(|session| session.id == id) {
            Some(index) => index,
            None => {
                if self.sessions.len() >= MAX_SESSIONS
                    && let Some(oldest) =
                        (0..self.sessions.len()).min_by_key(|&index| self.sessions[index].seen)
                {
                    self.sessions.remove(oldest);
                }
                self.sessions.push(Session {
                    id,
                    project: None,
                    model: None,
                    context: None,
                    seen: now,
                    subagents: Vec::new(),
                });
                self.sessions.len() - 1
            }
        };
        let session = &mut self.sessions[index];
        session.seen = now;
        session
    }

    /// Takes in one report at `now` (Unix seconds); limits that come win over older ones.
    pub fn apply(&mut self, event: Event, now: u64) {
        match event {
            Event::Status {
                session,
                project,
                model,
                context,
                five_hour,
                seven_day,
            } => {
                let session = self.session(&session, now);
                if let Some(project) = project {
                    session.project = Some(cut(&project));
                }
                if let Some(model) = model {
                    session.model = Some(cut(&model));
                }
                if let Some(context) = context.and_then(percent) {
                    session.context = Some(context.round() as u8);
                }
                let fresh = |limit: Limit| {
                    Some(Limit {
                        used: percent(limit.used)?,
                        resets_at: limit.resets_at,
                    })
                };
                if let Some(limit) = five_hour {
                    self.five_hour = fresh(limit);
                }
                if let Some(limit) = seven_day {
                    self.seven_day = fresh(limit);
                }
            }
            Event::SessionStart { session, project } => {
                let session = self.session(&session, now);
                if let Some(project) = project {
                    session.project = Some(cut(&project));
                }
            }
            Event::SessionEnd { session } => {
                let id = cut(&session);
                self.sessions.retain(|session| session.id != id);
            }
            Event::SubagentStart {
                session,
                agent,
                kind,
            } => {
                let session = self.session(&session, now);
                let agent = cut(&agent);
                if session.subagents.len() < MAX_SUBAGENTS
                    && !session.subagents.iter().any(|(id, _)| *id == agent)
                {
                    session.subagents.push((agent, cut(&kind)));
                }
            }
            Event::SubagentStop { session, agent } => {
                let (id, agent) = (cut(&session), cut(&agent));
                if let Some(session) = self.sessions.iter_mut().find(|session| session.id == id) {
                    session.seen = now;
                    session.subagents.retain(|(running, _)| *running != agent);
                }
            }
        }
        self.expire(now);
    }

    /// Drops windows whose reset time passed and sessions not heard of for too long; whether
    /// anything went.
    pub fn expire(&mut self, now: u64) -> bool {
        let before = self.clone();
        let current =
            |limit: &Option<Limit>| limit.filter(|limit| limit.resets_at.is_none_or(|at| at > now));
        self.five_hour = current(&self.five_hour);
        self.seven_day = current(&self.seven_day);
        self.sessions.retain(|session| {
            let idle = if session.subagents.is_empty() {
                IDLE_SECS
            } else {
                IDLE_WITH_SUBAGENTS_SECS
            };
            session.seen.saturating_add(idle) > now
        });
        *self != before
    }
}

#[cfg(test)]
mod tests;
