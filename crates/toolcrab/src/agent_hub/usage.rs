//! What Claude Code's card shows of the bridge, as plain data: the offer to install it, the
//! wait for the first report, or the usage bars and running sessions. No GPUI; the time and the
//! UTC offset are passed in, so every state is tested.

use std::time::Duration;

use toolcrab_core::calendar::{clock_time, local_day};
use toolcrab_ui::{key, t, tn, tokens};

use super::claude::{Limit, Live, Session};
use crate::agents::status_bridge::{Bridge, Found};
use crate::settings_window::agent_rows::Action;

/// From this percent a bar is a warning, and from [`DANGER_FROM`] a danger.
pub(crate) const WARNING_FROM: u8 = 75;
pub(crate) const DANGER_FROM: u8 = 90;

const DAY_SECS: u64 = 24 * 60 * 60;
const LINE: f32 = 18.0;
const SMALL_LINE: f32 = 16.0;
const BAR: f32 = 6.0;
const PREVIEW_LINE: f32 = 15.0;
const PREVIEW_PADDING: f32 = 18.0;
/// A sentence over its buttons: two lines at the narrow width, then the buttons' row.
const TEXT_OVER_CONTROLS: f32 = 2.0 * SMALL_LINE + 4.0 + tokens::ROW_HEIGHT;

/// How full a usage window is, for its colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    Normal,
    Warning,
    Danger,
}

pub(crate) fn level(percent: u8) -> Level {
    if percent >= DANGER_FROM {
        Level::Danger
    } else if percent >= WARNING_FROM {
        Level::Warning
    } else {
        Level::Normal
    }
}

/// One usage window.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Bar {
    pub label: String,
    /// Used, 0–100.
    pub percent: u8,
    pub level: Level,
    pub resets: Option<String>,
}

/// What the block shows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Show {
    /// The bridge is not installed (or `update`: with an old path or in part): the offer, and
    /// what will change while `preview` is open.
    Offer {
        update: bool,
        /// Claude Code's row Update also updates the bridge ([`row_updates_bridge`]): no button of
        /// its own, the sentence and "Show what will change" stay.
        by_row: bool,
        /// The user's own status line stays and is shown.
        keeps_own: bool,
        preview: Option<String>,
    },
    /// Installed, nothing reported yet.
    Waiting,
    Live {
        bars: Vec<Bar>,
        sessions: Vec<String>,
    },
}

/// The bridge's block in Claude Code's card.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Usage {
    pub show: Show,
    /// An install or removal runs.
    pub busy: bool,
    /// The settings file's or the last operation's error.
    pub error: Option<String>,
}

/// What the block is made from.
pub(crate) struct Inputs<'a> {
    /// The last read of Claude Code's settings; `None` before it finished.
    pub found: Option<&'a Result<Found, String>>,
    pub working: bool,
    pub error: Option<&'a str>,
    /// What will change, while "Show what will change" is open.
    pub preview: Option<String>,
    pub live: &'a Live,
    /// Unix seconds.
    pub now: u64,
    /// Seconds east of UTC.
    pub offset: i32,
}

/// The block; `None` until the settings were read.
pub(crate) fn usage(inputs: Inputs) -> Option<Usage> {
    let (show, read_error) = match inputs.found? {
        Err(error) => (offer(false, false, inputs.preview), Some(error.clone())),
        Ok(found) => (
            match found.bridge {
                Bridge::Off | Bridge::Stale => offer(
                    found.bridge == Bridge::Stale,
                    found.own_status_line,
                    inputs.preview,
                ),
                Bridge::On if inputs.live.is_empty() => Show::Waiting,
                Bridge::On => live(inputs.live, inputs.now, inputs.offset),
            },
            None,
        ),
    };
    Some(Usage {
        show,
        busy: inputs.working,
        error: inputs.error.map(str::to_string).or(read_error),
    })
}

/// Whether Connect for Claude Code also installs the bridge: unless the user turned usage off.
/// `choice` is `[agent_hub] claude_usage`, `None` while never set.
pub(crate) fn with_connect(choice: Option<bool>) -> bool {
    choice != Some(false)
}

/// Whether a shown tab installs the bridge by itself: for a `connected` Claude Code whose
/// settings were read without it, only while nothing was chosen yet (an install or Remove
/// stores the choice, so this happens once and never after Remove), and not while an install
/// or removal runs or after one `failed`.
pub(crate) fn auto_install(
    choice: Option<bool>,
    connected: bool,
    found: Option<&Result<Found, String>>,
    working: bool,
    failed: bool,
) -> bool {
    choice.is_none()
        && connected
        && !working
        && !failed
        && matches!(found, Some(Ok(found)) if found.bridge == Bridge::Off)
}

/// Whether Claude Code's row, offering `row`, updates a `stale` bridge with it: Update on the row,
/// `with_connect` (the press then also installs the bridge), and the row's last operation not
/// `row_failed` (a failed Update leaves the bridge as it was).
pub(crate) fn row_updates_bridge(
    row: Option<Action>,
    stale: bool,
    with_connect: bool,
    row_failed: bool,
) -> bool {
    row == Some(Action::Update) && stale && with_connect && !row_failed
}

/// What an ended operation on Claude Code leaves to do for the bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterRun {
    Install,
    /// Read it, and install only if it is stale: an Update never installs an Off bridge.
    UpdateStale,
    Recheck,
}

/// `action` on Claude Code ended (`ok`: it worked); `with_connect` as [`with_connect()`] tells.
pub(crate) fn after_run(action: Action, ok: bool, with_connect: bool) -> AfterRun {
    match action {
        Action::Connect if ok && with_connect => AfterRun::Install,
        Action::Update if ok && with_connect => AfterRun::UpdateStale,
        _ => AfterRun::Recheck,
    }
}

fn offer(update: bool, keeps_own: bool, preview: Option<String>) -> Show {
    Show::Offer {
        update,
        by_row: false,
        keeps_own,
        preview,
    }
}

fn rounded(limit: &Limit) -> u8 {
    limit.used.clamp(0.0, 100.0).round() as u8
}

fn live(live: &Live, now: u64, offset: i32) -> Show {
    let bar = |label: String, limit: &Limit, weekly: bool| Bar {
        label,
        percent: rounded(limit),
        level: level(rounded(limit)),
        resets: limit
            .resets_at
            .filter(|at| *at > now)
            .map(|at| resets(at, now, offset, weekly)),
    };
    let mut bars = Vec::new();
    if let Some(limit) = &live.five_hour {
        bars.push(bar(t!("agent_hub.claude.five_hours"), limit, false));
    }
    if let Some(limit) = &live.seven_day {
        bars.push(bar(t!("agent_hub.claude.week"), limit, true));
    }
    Show::Live {
        bars,
        sessions: live.sessions().into_iter().map(session_line).collect(),
    }
}

/// "resets in 2 h 10 min"; a weekly window more than a day away "resets Mon 14:00".
fn resets(at: u64, now: u64, offset: i32, weekly: bool) -> String {
    let left = at - now;
    if weekly && left >= DAY_SECS {
        let day = local_day(at.saturating_mul(1000), offset);
        let weekday = WEEKDAYS[(day + 4).rem_euclid(7) as usize];
        return t!(
            "agent_hub.claude.resets_on",
            day = t!(weekday),
            time = clock_time(at.saturating_mul(1000), offset)
        );
    }
    t!(
        "agent_hub.claude.resets_in",
        time = crate::home::uptime_text(Duration::from_secs(left))
    )
}

/// Day 0 of the Unix epoch was a Thursday, so `(day + 4) % 7` indexes from Sunday.
const WEEKDAYS: [&str; 7] = [
    key!("agent_hub.claude.weekday.sun"),
    key!("agent_hub.claude.weekday.mon"),
    key!("agent_hub.claude.weekday.tue"),
    key!("agent_hub.claude.weekday.wed"),
    key!("agent_hub.claude.weekday.thu"),
    key!("agent_hub.claude.weekday.fri"),
    key!("agent_hub.claude.weekday.sat"),
];

/// "toolcrab · Opus · context 34% · 2 subagents", the parts there are.
fn session_line(session: &Session) -> String {
    let mut parts = vec![
        session
            .project
            .clone()
            .unwrap_or_else(|| t!("agent_hub.claude.session")),
    ];
    parts.extend(session.model.clone());
    parts.extend(
        session
            .context
            .map(|percent| t!("agent_hub.claude.context", percent = percent)),
    );
    if !session.subagents.is_empty() {
        parts.push(tn!(
            "agent_hub.claude.subagents",
            session.subagents.len() as u64
        ));
    }
    parts.join(" · ")
}

impl Usage {
    /// The block with [`Show::Offer::by_row`] set for Claude Code's `row` button (`row_failed`: its
    /// last operation failed).
    pub(crate) fn with_row(
        mut self,
        row: Option<Action>,
        with_connect: bool,
        row_failed: bool,
    ) -> Self {
        if let Show::Offer { update, by_row, .. } = &mut self.show {
            *by_row = row_updates_bridge(row, *update, with_connect, row_failed);
        }
        self
    }

    /// How tall the block is, the same in every surface.
    pub(crate) fn height(&self) -> f32 {
        let note = if self.error.is_some() {
            SMALL_LINE
        } else {
            0.0
        };
        match &self.show {
            Show::Offer {
                keeps_own, preview, ..
            } => {
                let preview = preview.as_ref().map_or(0.0, |text| {
                    PREVIEW_PADDING + PREVIEW_LINE * text.lines().count() as f32
                });
                TEXT_OVER_CONTROLS + note + if *keeps_own { SMALL_LINE } else { 0.0 } + preview
            }
            Show::Waiting => TEXT_OVER_CONTROLS + note,
            Show::Live { bars, sessions, .. } => {
                bars.len() as f32 * (LINE + BAR + 4.0)
                    + sessions.len() as f32 * SMALL_LINE
                    + tokens::ROW_HEIGHT
                    + note
            }
        }
    }
}

#[cfg(test)]
mod tests;
