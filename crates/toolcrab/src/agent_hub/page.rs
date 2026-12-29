//! What the Agents tab shows, as plain data: which agents get a card (connected), which a row with
//! Connect (disabled with a note for one not installed), which wait under "Show more", whether the
//! tab carries the warning mark, and how tall it is. The rows' status, button and error come from
//! the Agents page's [`agent_rows::row`]. No GPUI and no OS access, so every state is tested.

use toolcrab_core::setting::AgentPermission;
use toolcrab_ui::{t, tokens};

use super::usage::Usage;
use crate::agents::connect::Status;
use crate::agents::{AgentId, Os};
use crate::settings_window::agent_rows::{self, Action, AgentState};

/// Calls a card lists at most.
pub(crate) const CALLS: usize = 3;
/// The slash command Claude Code gives the MCP prompt `tour`.
pub(crate) const TOUR_COMMAND: &str = "/mcp__toolcrab__tour";

/// A text line of the tab, and a smaller one (status, notes, calls).
const LINE: f32 = 18.0;
pub(super) const SMALL_LINE: f32 = 16.0;
/// Lines the intro takes at the popover's width.
const INTRO_LINES: f32 = 3.0;
/// "An agent is waiting" over its Answer button.
const WAITING: f32 = LINE + 4.0 + tokens::ROW_HEIGHT;
/// Padding inside a card.
const CARD_PADDING: f32 = 8.0;
/// Space above a card's "Try asking" block.
const TRY_GAP: f32 = 4.0;

/// One agent as a row or a card's head.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Entry {
    /// Its place in [`crate::agents::AGENTS`] and in the model.
    pub index: usize,
    pub name: &'static str,
    /// Where Toolcrab works with Codex, for a user of the ChatGPT desktop app: the Codex CLI
    /// and IDE extension, not the app's chat.
    pub chatgpt: Option<String>,
    /// `None` for an agent not installed: its note says so.
    pub status: Option<String>,
    /// The button at the row's edge and whether it can be pressed now: Connect or Update, or
    /// Disconnect for an entry the agent keeps off; none on a connected agent. An agent not
    /// installed keeps a disabled Connect, its note saying why.
    pub button: Option<(Action, bool)>,
    /// As [`agent_rows::Row::disconnect`].
    pub disconnect: Option<bool>,
    /// The operation that runs for it.
    pub working: Option<Action>,
    /// The last operation's error or what to do after it, else why the status is unknown or
    /// that the agent was not found.
    pub note: Option<String>,
    /// The last operation failed (the note is its error).
    pub failed: bool,
}

/// A connected agent's card.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Card {
    pub entry: Entry,
    /// Whether it may read the clipboard history, for an allowed agent.
    pub clipboard_reads: Option<String>,
    /// Its newest calls in Toolcrab ([`crate::agent_log::agent_calls`]), at most [`CALLS`].
    pub calls: Vec<String>,
    /// Claude Code's usage and sessions block; no other agent has one.
    pub usage: Option<Usage>,
    /// Requests to try with this agent, each copied by a click; empty when none fits.
    pub examples: Vec<String>,
    /// Claude Code's hint to its guided tour; no other agent has one.
    pub tour: Option<String>,
    /// The block shows its examples and tour line, not only its title.
    pub try_open: bool,
}

/// The tab's content.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Page {
    /// Detection still runs: nothing else is known.
    pub checking: bool,
    /// The sentence of what this is, while nothing is connected.
    pub intro: bool,
    /// An agent waits for an answer about its permission or a call.
    pub waiting: bool,
    pub cards: Vec<Card>,
    /// Every agent while nothing is connected: the installed ones, then those not installed.
    pub rows: Vec<Entry>,
    /// Detection found no agent.
    pub none_installed: bool,
    /// Under "Show more" once one is connected: the other installed agents, then those not
    /// installed.
    pub more: Vec<Entry>,
}

/// What the page reads besides the agents.
pub(crate) struct Inputs<'a> {
    pub os: Os,
    pub cli: &'a str,
    pub waiting: bool,
    /// The stored permission of an agent.
    pub permission: &'a dyn Fn(AgentId) -> AgentPermission,
    /// The newest [`CALLS`] calls of an agent.
    pub calls: &'a dyn Fn(AgentId) -> Vec<String>,
    /// Claude Code's usage block.
    pub usage: Option<Usage>,
    /// Whether Connect and Update of Claude Code also act on the bridge
    /// ([`super::usage::with_connect`]).
    pub bridge_with_connect: bool,
    /// Whether the Dictation and Timer modules are on: an example about one needs it.
    pub dictation: bool,
    pub timer: bool,
    /// The "Try asking" block is open (`[agent_hub] try_asking`), one state for every card.
    pub try_open: bool,
}

/// Connected for the tab: registered and on, also with another command or other arguments (its row
/// offers Update).
pub(crate) fn linked(state: &AgentState) -> bool {
    matches!(state.status, Some(Ok(Status::Connected | Status::Stale)))
}

/// Whether an agent is registered with Toolcrab ([`linked`]) or called it in this run; `None` while
/// that is not known: before every agent was detected and every installed one's registration read,
/// or when a read could not tell.
pub(crate) fn connected(agents: &[AgentState]) -> Option<bool> {
    if agents
        .iter()
        .any(|state| linked(state) || state.heard.is_some())
    {
        return Some(true);
    }
    let known = agents.iter().all(|state| {
        state.detection.is_some()
            && (!state.installed()
                || matches!(
                    state.status,
                    Some(Ok(Status::NotConnected
                        | Status::Disabled
                        | Status::Blocked(_)))
                ))
    });
    known.then_some(false)
}

/// Every detection and every installed agent's status is in.
fn settled(agents: &[AgentState]) -> bool {
    agents
        .iter()
        .all(|state| state.detection.is_some() && (!state.installed() || state.status.is_some()))
}

/// The tab's warning mark: once everything is checked, an agent is installed and none is
/// connected. No mark while checking, nor without any agent to connect.
pub(crate) fn wants_mark(agents: &[AgentState]) -> bool {
    settled(agents) && agents.iter().any(AgentState::installed) && !agents.iter().any(linked)
}

/// `state` (at `index`) as the tab shows it.
pub(crate) fn entry(index: usize, state: &AgentState, os: Os, cli: &str) -> Entry {
    let row = agent_rows::row(state, os, cli);
    let absent = state.detection.is_some() && !state.installed();
    Entry {
        index,
        name: state.id.agent().name,
        chatgpt: state
            .detection
            .as_ref()
            .filter(|detection| detection.installed && detection.chatgpt_app)
            .map(|_| t!("agent_hub.chatgpt")),
        status: (!absent).then_some(row.status),
        button: if absent {
            Some((Action::Connect, false))
        } else {
            row.button
                .filter(|(action, _)| *action != Action::Disconnect || !linked(state))
        },
        disconnect: row.disconnect,
        working: state.working,
        note: if absent {
            Some(t!("agent_hub.not_found", name = state.id.agent().name))
        } else {
            row.note
        },
        failed: matches!(state.outcome, Some(Err(_))),
    }
}

/// The card of connected `entry` (agent `id`) with its stored permission, newest calls and
/// the requests to try.
fn card(entry: Entry, id: AgentId, inputs: &Inputs, usage: Option<Usage>) -> Card {
    let mut calls = (inputs.calls)(id);
    calls.truncate(CALLS);
    let reads = agent_rows::permission_row((inputs.permission)(id), false, false)
        .and_then(|row| row.clipboard_reads);
    let examples = [
        Some(t!("agent_hub.try.capabilities")),
        inputs.dictation.then(|| t!("agent_hub.try.shortcuts")),
        inputs.timer.then(|| t!("agent_hub.try.timer")),
    ];
    Card {
        entry,
        clipboard_reads: reads.map(|on| {
            if on {
                t!("agent_hub.clipboard_reads.on")
            } else {
                t!("agent_hub.clipboard_reads.off")
            }
        }),
        calls,
        usage,
        examples: examples.into_iter().flatten().collect(),
        tour: (id == AgentId::ClaudeCode).then(|| t!("agent_hub.try.tour", command = TOUR_COMMAND)),
        try_open: inputs.try_open,
    }
}

/// The page for `agents` (in [`crate::agents::AGENTS`] order).
pub(crate) fn page(agents: &[AgentState], inputs: &Inputs) -> Page {
    let mut page = Page {
        checking: agents.iter().any(|state| state.detection.is_none()),
        intro: !agents.iter().any(linked),
        waiting: inputs.waiting,
        cards: Vec::new(),
        rows: Vec::new(),
        none_installed: false,
        more: Vec::new(),
    };
    if page.checking {
        return page;
    }
    let entry = |index: usize| entry(index, &agents[index], inputs.os, inputs.cli);
    let (installed, absent): (Vec<usize>, Vec<usize>) =
        (0..agents.len()).partition(|&index| agents[index].installed());
    page.none_installed = installed.is_empty();
    for index in installed.into_iter().chain(absent) {
        let state = &agents[index];
        if linked(state) {
            let id = state.id;
            let entry = entry(index);
            let row = entry.button.map(|(action, _)| action);
            let row_failed = entry.failed;
            let usage = inputs.usage.clone().filter(|_| id == AgentId::ClaudeCode);
            page.cards.push(card(
                entry,
                id,
                inputs,
                usage.map(|usage| usage.with_row(row, inputs.bridge_with_connect, row_failed)),
            ));
        } else if page.intro {
            page.rows.push(entry(index));
        } else {
            page.more.push(entry(index));
        }
    }
    page
}

impl Entry {
    /// The row with its buttons, the status under the name (on the name's line when
    /// `compact`; two lines beside two buttons), then the notes below at the full width.
    fn height(&self, compact: bool) -> f32 {
        let lines = 1 + usize::from(self.disconnect.is_some());
        let status = (usize::from(!compact && self.status.is_some()) * lines) as f32;
        let notes = usize::from(self.chatgpt.is_some()) + usize::from(self.note.is_some());
        tokens::ROW_HEIGHT.max(LINE + SMALL_LINE * status) + SMALL_LINE * notes as f32
    }
}

impl Card {
    /// The "Try asking" block: its title, open also the examples and the tour line.
    fn tries(&self) -> f32 {
        if self.examples.is_empty() {
            return 0.0;
        }
        if !self.try_open {
            return 2.0 * TRY_GAP + SMALL_LINE;
        }
        let tour = usize::from(self.tour.is_some());
        2.0 * TRY_GAP + SMALL_LINE * (1 + self.examples.len() + tour) as f32
    }

    /// In the island a card is its head, Claude Code's usage block and the examples, without
    /// the calls.
    fn height(&self, compact: bool) -> f32 {
        let usage = self.usage.as_ref().map_or(0.0, Usage::height);
        let tries = self.tries();
        if compact {
            return self.entry.height(true) + usage + tries;
        }
        let lines = usize::from(self.clipboard_reads.is_some()) + self.calls.len().max(1);
        2.0 * CARD_PADDING + self.entry.height(false) + SMALL_LINE * lines as f32 + usage + tries
    }
}

impl Page {
    /// How tall the page is: `compact` in the island, `more_open` with "Show more" open.
    pub(crate) fn height(&self, compact: bool, more_open: bool) -> f32 {
        let mut blocks: Vec<f32> = Vec::new();
        if self.intro {
            blocks.push(if compact { LINE } else { LINE * INTRO_LINES });
        }
        if self.waiting {
            blocks.push(WAITING);
        }
        if self.checking || self.none_installed {
            blocks.push(LINE);
        }
        blocks.extend(self.cards.iter().map(|card| card.height(compact)));
        blocks.extend(self.rows.iter().map(|entry| entry.height(compact)));
        if !self.more.is_empty() {
            blocks.push(tokens::ROW_HEIGHT);
            if more_open {
                blocks.extend(self.more.iter().map(|entry| entry.height(compact)));
            }
        }
        if compact {
            blocks.push(tokens::ROW_HEIGHT);
        }
        let gaps = blocks.len().saturating_sub(1) as f32 * tokens::GAP;
        blocks.iter().sum::<f32>() + gaps
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::AGENTS;
    use crate::agents::config_file::FileError;
    use crate::agents::connect::{Error, Reason};
    use crate::agents::detect::Detection;
    use toolcrab_core::setting::Decision;

    const CLI: &str = "/Applications/Toolcrab.app/Contents/MacOS/toolcrab";

    /// Every agent detected: those in `installed` with their status, the others not installed.
    fn agents(installed: &[(AgentId, Option<Status>)]) -> Vec<AgentState> {
        AGENTS
            .iter()
            .map(|agent| {
                let found = installed.iter().find(|(id, _)| *id == agent.id);
                AgentState {
                    detection: Some(Detection {
                        id: agent.id,
                        installed: found.is_some(),
                        program: None,
                        config: None,
                        chatgpt_app: false,
                    }),
                    status: found.and_then(|(_, status)| status.clone().map(Ok)),
                    ..AgentState::new(agent.id)
                }
            })
            .collect()
    }

    fn page_of(agents: &[AgentState]) -> Page {
        page(
            agents,
            &Inputs {
                os: Os::Mac,
                cli: CLI,
                waiting: false,
                permission: &|_| AgentPermission::default(),
                calls: &|_| Vec::new(),
                usage: None,
                bridge_with_connect: true,
                dictation: true,
                timer: true,
                try_open: true,
            },
        )
    }

    fn names(entries: &[Entry]) -> Vec<&'static str> {
        entries.iter().map(|entry| entry.name).collect()
    }

    fn card_names(page: &Page) -> Vec<&'static str> {
        page.cards.iter().map(|card| card.entry.name).collect()
    }

    fn unknown() -> Status {
        Status::Unknown(Reason::File(FileError::NoPath))
    }

    /// What an agent not installed shows: no status word, a disabled Connect and why.
    fn assert_absent(entry: &Entry) {
        assert_eq!(entry.status, None, "the note says it: {entry:?}");
        assert_eq!(entry.button, Some((Action::Connect, false)), "{entry:?}");
        assert_eq!(
            entry.note,
            Some(format!("{} was not found on this computer.", entry.name))
        );
        assert!(entry.working.is_none() && !entry.failed && entry.chatgpt.is_none());
    }

    #[test]
    fn nothing_connected_lists_every_agent_installed_ones_first_and_nothing_under_more() {
        let all = agents(&[
            (AgentId::Codex, Some(Status::NotConnected)),
            (AgentId::ClaudeCode, Some(Status::NotConnected)),
        ]);
        let page = page_of(&all);
        assert!(page.intro && !page.checking && !page.none_installed);
        assert!(page.cards.is_empty());
        assert_eq!(
            names(&page.rows),
            [
                "Claude Code",
                "Codex",
                "Claude Desktop",
                "OpenCode",
                "Hermes Agent"
            ],
            "installed ones first, each part in AGENTS order"
        );
        for row in &page.rows[..2] {
            assert_eq!(row.button, Some((Action::Connect, true)));
            assert_eq!(row.note, None);
        }
        page.rows[2..].iter().for_each(assert_absent);
        assert!(
            page.more.is_empty(),
            "no \"Show more\" while nothing is connected"
        );
        assert!(wants_mark(&all));
    }

    #[test]
    fn the_middle_agent_alone_installed_still_leads_the_rows() {
        let all = agents(&[(AgentId::ClaudeDesktop, Some(Status::NotConnected))]);
        let page = page_of(&all);
        assert_eq!(
            names(&page.rows),
            [
                "Claude Desktop",
                "Claude Code",
                "Codex",
                "OpenCode",
                "Hermes Agent"
            ]
        );
        assert_eq!(page.rows[0].button, Some((Action::Connect, true)));
        page.rows[1..].iter().for_each(assert_absent);
        assert!(page.more.is_empty());
    }

    #[test]
    fn one_connected_agent_gets_a_card_and_the_others_wait_under_more() {
        let all = agents(&[
            (AgentId::ClaudeCode, Some(Status::NotConnected)),
            (AgentId::Codex, Some(Status::Connected)),
            (AgentId::Hermes, Some(unknown())),
        ]);
        let page = page_of(&all);
        assert!(!page.intro);
        assert_eq!(card_names(&page), ["Codex"]);
        assert_eq!(page.cards[0].entry.button, None, "no Disconnect in the tab");
        assert!(page.rows.is_empty());
        assert_eq!(
            names(&page.more),
            ["Claude Code", "Hermes Agent", "Claude Desktop", "OpenCode"],
            "the other installed ones first, then those not installed"
        );
        assert_eq!(page.more[0].button, Some((Action::Connect, true)));
        assert_eq!(page.more[1].button, None, "unknown: as before");
        page.more[2..].iter().for_each(assert_absent);
        assert!(!wants_mark(&all));
    }

    #[test]
    fn every_agent_connected_leaves_nothing_under_more() {
        let all = agents(
            &AGENTS
                .iter()
                .map(|agent| (agent.id, Some(Status::Connected)))
                .collect::<Vec<_>>(),
        );
        let page = page_of(&all);
        assert_eq!(card_names(&page).len(), AGENTS.len());
        assert!(page.rows.is_empty() && page.more.is_empty());
        assert!(!page.intro && !wants_mark(&all));
    }

    #[test]
    fn a_stale_entry_counts_as_connected_and_offers_update() {
        let all = agents(&[
            (AgentId::ClaudeCode, Some(Status::Stale)),
            (AgentId::Codex, Some(Status::NotConnected)),
        ]);
        let page = page_of(&all);
        assert_eq!(card_names(&page), ["Claude Code"]);
        assert_eq!(page.cards[0].entry.button, Some((Action::Update, true)));
        assert_eq!(page.cards[0].entry.disconnect, Some(true));
        assert!(!page.intro && page.rows.is_empty());
        assert_eq!(
            names(&page.more),
            ["Codex", "Claude Desktop", "OpenCode", "Hermes Agent"]
        );
        page.more[1..].iter().for_each(assert_absent);
        assert!(!wants_mark(&all), "it counts as connected: no mark");
    }

    #[test]
    fn an_entry_turned_off_in_the_agent_is_not_connected_and_offers_connect() {
        let all = agents(&[(AgentId::Hermes, Some(Status::Disabled))]);
        let page = page_of(&all);
        assert!(page.cards.is_empty(), "it starts no server");
        assert_eq!(names(&page.rows)[0], "Hermes Agent");
        assert_eq!(page.rows[0].button, Some((Action::Connect, true)));
        assert_eq!(page.rows[0].disconnect, Some(true));
        assert_eq!(connected(&all), Some(false));
        assert!(wants_mark(&all));
    }

    #[test]
    fn an_entry_the_agent_keeps_off_says_why_and_offers_only_disconnect() {
        let all = agents(&[(AgentId::Codex, Some(Status::Blocked("a rule".into())))]);
        let page = page_of(&all);
        assert!(page.cards.is_empty(), "it starts no server");
        let codex = &page.rows[0];
        assert_eq!(codex.status.as_deref(), Some("Turned off in Codex"));
        let note = codex.note.as_deref().unwrap();
        assert!(note.ends_with(". Codex said: “a rule”"), "{note}");
        assert_eq!(codex.button, Some((Action::Disconnect, true)));
        assert_eq!(codex.disconnect, None);
        assert_eq!(connected(&all), Some(false));
    }

    #[test]
    fn only_a_registered_agent_that_is_not_simply_connected_offers_disconnect_in_the_tab() {
        let shown = |status: Status, working| {
            let mut all = agents(&[(AgentId::Codex, Some(status))]);
            all[2].working = working;
            let entry = entry(2, &all[2], Os::Mac, CLI);
            (entry.button, entry.disconnect)
        };
        let update = Some((Action::Update, true));
        assert_eq!(shown(Status::Stale, None), (update, Some(true)));
        assert_eq!(shown(Status::Connected, None), (None, None));
        assert_eq!(shown(unknown(), None), (None, None));
        let connect = |enabled| Some((Action::Connect, enabled));
        assert_eq!(shown(Status::NotConnected, None), (connect(true), None));
        assert_eq!(shown(Status::Disabled, None), (connect(true), Some(true)));
        for working in [Action::Connect, Action::Disconnect] {
            assert_eq!(
                shown(Status::Disabled, Some(working)),
                (connect(false), Some(false)),
                "both buttons stay in place while {working:?} runs"
            );
        }
        assert_eq!(
            shown(Status::Connected, Some(Action::Disconnect)),
            (None, None),
            "started on the Agents page"
        );
    }

    #[test]
    fn a_row_with_two_buttons_leaves_its_status_a_second_line() {
        let height = |status, compact| {
            let all = agents(&[(AgentId::Codex, Some(status))]);
            entry(2, &all[2], Os::Mac, CLI).height(compact)
        };
        assert!(height(Status::Disabled, false) > height(Status::NotConnected, false));
        assert_eq!(
            height(Status::Disabled, true),
            height(Status::NotConnected, true),
            "the island cuts the status to one line"
        );
    }

    #[test]
    fn an_unknown_status_is_a_row_without_a_button_and_keeps_the_mark() {
        let all = agents(&[(AgentId::OpenCode, Some(unknown()))]);
        let page = page_of(&all);
        assert_eq!(page.rows[0].name, "OpenCode");
        assert_eq!(page.rows[0].button, None, "no dead button");
        assert!(page.rows[0].note.is_some(), "it says why");
        assert!(!page.rows[0].failed);
        assert!(wants_mark(&all), "nothing is known to be connected");
    }

    #[test]
    fn an_agent_counts_as_connected_when_registered_or_heard_from_and_unknown_until_all_are_read() {
        let fresh: Vec<AgentState> = AGENTS.iter().map(|a| AgentState::new(a.id)).collect();
        assert_eq!(connected(&fresh), None, "nothing checked, nothing heard");
        assert_eq!(connected(&agents(&[])), Some(false), "no agent installed");
        assert_eq!(
            connected(&agents(&[(AgentId::Codex, Some(Status::NotConnected))])),
            Some(false)
        );
        assert_eq!(
            connected(&agents(&[(AgentId::Codex, None)])),
            None,
            "still read"
        );
        assert_eq!(
            connected(&agents(&[
                (AgentId::Codex, Some(Status::NotConnected)),
                (AgentId::OpenCode, Some(unknown())),
            ])),
            None,
            "a read that could not tell"
        );
        let mut failed = agents(&[(AgentId::Codex, Some(Status::NotConnected))]);
        for state in failed.iter_mut().filter(|state| state.installed()) {
            state.status = Some(Err(crate::agents::connect::Error::CliUnknown));
        }
        assert_eq!(connected(&failed), None, "a read that failed");
        let mut undetected = agents(&[]);
        undetected[AGENTS.len() - 1].detection = None;
        assert_eq!(connected(&undetected), None, "one not detected yet");
        assert_eq!(
            connected(&agents(&[(AgentId::Codex, Some(Status::Connected))])),
            Some(true)
        );
        assert_eq!(
            connected(&agents(&[
                (AgentId::Codex, Some(Status::NotConnected)),
                (AgentId::ClaudeCode, Some(Status::Stale)),
                (AgentId::OpenCode, None),
            ])),
            Some(true),
            "a stale entry still starts a server, whatever the others are"
        );
        let mut heard = fresh;
        heard[AGENTS.len() - 1].heard = Some(std::time::SystemTime::UNIX_EPOCH);
        assert_eq!(
            connected(&heard),
            Some(true),
            "a call this run, before any check"
        );
    }

    #[test]
    fn a_new_check_keeps_this_runs_calls_and_the_update_still_warns() {
        let ready = toolcrab_update::machine::State::Ready {
            version: toolcrab_update::version::Version::parse("0.2.0").unwrap(),
        };
        let warns = |agents: &[AgentState]| {
            crate::update::view::warns_agents(&ready, true, connected(agents))
        };
        let call = Some(std::time::SystemTime::UNIX_EPOCH);
        let checks = [
            (Some(Status::NotConnected), Some(false)),
            (None, Some(false)),
            (Some(Status::Connected), Some(true)),
        ];
        for (found, unheard) in checks {
            let before = agents(&[(AgentId::Codex, Some(Status::Connected))]);
            for heard in [call, None] {
                let mut all = before.clone();
                let codex = all.iter_mut().find(|s| s.id == AgentId::Codex).unwrap();
                codex.heard = heard;
                let mut all: Vec<_> = all.iter().map(AgentState::refreshed).collect();
                assert!(
                    all.iter()
                        .all(|s| s.heard == heard.filter(|_| s.id == AgentId::Codex)
                            && s.detection.is_none()
                            && s.status.is_none()),
                    "only the calls are kept: {found:?} {heard:?}"
                );
                let after = agents(&match found.clone() {
                    Some(status) => vec![(AgentId::Codex, Some(status))],
                    None => Vec::new(),
                });
                for (state, checked) in all.iter_mut().zip(after) {
                    state.detection = checked.detection;
                    state.status = checked.status;
                }
                let expected = if heard.is_some() { Some(true) } else { unheard };
                assert_eq!(connected(&all), expected, "{found:?} {heard:?}");
                assert_eq!(warns(&all), expected == Some(true), "{found:?} {heard:?}");
            }
        }
    }

    #[test]
    fn without_any_agent_the_page_says_so_lists_all_disabled_and_shows_no_mark() {
        let all = agents(&[]);
        let page = page_of(&all);
        assert!(page.none_installed && page.intro);
        assert!(page.cards.is_empty() && page.more.is_empty());
        assert_eq!(page.rows.len(), AGENTS.len());
        page.rows.iter().for_each(assert_absent);
        assert!(!wants_mark(&all), "nothing can be set up");
    }

    #[test]
    fn while_checking_nothing_is_listed_and_no_mark_shows() {
        let fresh: Vec<AgentState> = AGENTS.iter().map(|a| AgentState::new(a.id)).collect();
        let page = page_of(&fresh);
        assert!(page.checking);
        assert!(page.rows.is_empty() && page.more.is_empty() && page.cards.is_empty());
        assert!(!page.none_installed);
        assert!(!wants_mark(&fresh));

        let reading = agents(&[(AgentId::Codex, None)]);
        assert!(!page_of(&reading).checking, "detection is done");
        assert_eq!(page_of(&reading).rows[0].name, "Codex");
        assert_eq!(page_of(&reading).rows[0].button, None, "its status is read");
        assert!(!wants_mark(&reading), "a status is still read");

        let mut one_left = agents(&[(AgentId::Codex, Some(Status::NotConnected))]);
        one_left[4].detection = None;
        assert!(page_of(&one_left).checking);
        assert!(!wants_mark(&one_left));
    }

    #[test]
    fn a_running_connect_is_busy_and_a_failed_one_shows_its_error() {
        let mut all = agents(&[(AgentId::Codex, Some(Status::NotConnected))]);
        all[2].working = Some(Action::Connect);
        let page = page_of(&all);
        let codex = &page.rows[0];
        assert_eq!(codex.working, Some(Action::Connect));
        assert_eq!(codex.button, Some((Action::Connect, false)));
        assert_eq!(codex.status.as_deref(), Some("Connecting…"));

        all[2].working = None;
        all[2].outcome = Some(Err(Error::CliUnknown));
        let page = page_of(&all);
        let codex = &page.rows[0];
        assert!(codex.working.is_none() && codex.failed);
        assert_eq!(
            codex.note.as_deref(),
            Some("Connecting needs the installed app.")
        );
        assert_eq!(codex.button, Some((Action::Connect, true)), "try again");
    }

    #[test]
    fn the_chatgpt_app_shows_on_an_installed_codex_only() {
        let mut all = agents(&[
            (AgentId::Codex, Some(Status::NotConnected)),
            (AgentId::ClaudeCode, Some(Status::NotConnected)),
        ]);
        for state in &mut all {
            state.detection.as_mut().unwrap().chatgpt_app = state.id == AgentId::Codex;
        }
        let page = page_of(&all);
        let note = "Works in the Codex CLI and the Codex IDE extension; the ChatGPT app's chat \
                    does not load local MCP servers.";
        assert_eq!(page.rows[1].chatgpt.as_deref(), Some(note));
        assert_eq!(page.rows[0].chatgpt, None, "Claude Code");
        assert_eq!(
            page.rows.iter().filter(|row| row.name == "Codex").count(),
            1,
            "one row for Codex and the app"
        );
        assert_eq!(page.rows.len(), AGENTS.len());

        for status in [Status::Connected, Status::Stale] {
            all[2].status = Some(Ok(status));
            let page = page_of(&all);
            assert_eq!(
                page.cards[0].entry.chatgpt.as_deref(),
                Some(note),
                "connected: the same, once"
            );
        }

        all[2].detection.as_mut().unwrap().installed = false;
        all[2].status = None;
        let page = page_of(&all);
        assert!(
            page.rows.iter().all(|entry| entry.chatgpt.is_none()),
            "not installed"
        );
    }

    #[test]
    fn a_card_shows_clipboard_reads_of_an_allowed_agent_and_at_most_three_calls() {
        let all = agents(&[
            (AgentId::ClaudeCode, Some(Status::Connected)),
            (AgentId::Codex, Some(Status::Connected)),
            (AgentId::Hermes, Some(Status::Connected)),
        ]);
        let calls: Vec<String> = (1..=5).map(|n| format!("call {n}")).collect();
        let page = page(
            &all,
            &Inputs {
                os: Os::Mac,
                cli: CLI,
                waiting: true,
                permission: &|id| match id {
                    AgentId::ClaudeCode => AgentPermission {
                        decision: Some(Decision::Allowed),
                        clipboard_reads: true,
                    },
                    AgentId::Codex => AgentPermission::ALLOWED,
                    _ => AgentPermission::DENIED,
                },
                calls: &|id| match id {
                    AgentId::ClaudeCode => calls.clone(),
                    AgentId::Codex => calls[..1].to_vec(),
                    _ => Vec::new(),
                },
                usage: None,
                bridge_with_connect: true,
                dictation: true,
                timer: true,
                try_open: true,
            },
        );
        assert!(page.waiting);
        let [claude, codex, hermes] = &page.cards[..] else {
            panic!("three cards: {page:?}");
        };
        assert_eq!(
            claude.clipboard_reads.as_deref(),
            Some("May read the clipboard history")
        );
        assert_eq!(
            claude.calls,
            ["call 1", "call 2", "call 3"],
            "the newest three"
        );
        assert_eq!(
            codex.clipboard_reads.as_deref(),
            Some("May not read the clipboard history")
        );
        assert_eq!(codex.calls, ["call 1"]);
        assert_eq!(hermes.clipboard_reads, None, "denied: no switch to tell");
        assert!(
            hermes.calls.is_empty(),
            "the card says there is no call yet"
        );
    }

    #[test]
    fn the_height_grows_with_what_is_shown() {
        let none = page_of(&agents(&[]));
        let one = page_of(&agents(&[(AgentId::Codex, Some(Status::NotConnected))]));
        let card = page_of(&agents(&[(AgentId::Codex, Some(Status::Connected))]));
        for compact in [false, true] {
            assert!(none.height(compact, false) > 0.0);
            assert_eq!(
                none.height(compact, true),
                none.height(compact, false),
                "no \"Show more\" to open"
            );
            assert!(
                card.height(compact, true) > card.height(compact, false),
                "\"Show more\" opened"
            );
        }
        assert!(
            none.height(false, false) > one.height(false, false),
            "a disabled row's note is a line more than an installed row's"
        );
        assert!(
            card.cards[0].height(true) < card.cards[0].height(false),
            "the island's card is its head only"
        );
        let mut waiting = one.clone();
        waiting.waiting = true;
        assert_eq!(
            waiting.height(false, false),
            one.height(false, false) + WAITING + tokens::GAP
        );
        let empty = Page {
            checking: false,
            intro: false,
            waiting: false,
            cards: Vec::new(),
            rows: Vec::new(),
            none_installed: false,
            more: Vec::new(),
        };
        assert_eq!(empty.height(false, true), 0.0, "nothing, no gap");
    }
    #[test]
    fn only_claude_codes_card_gets_the_usage_block_and_grows_with_it() {
        use crate::agent_hub::usage::{Show, Usage};
        let all = agents(&[
            (AgentId::ClaudeCode, Some(Status::Connected)),
            (AgentId::Codex, Some(Status::Connected)),
        ]);
        let usage = Usage {
            show: Show::Waiting,
            busy: false,
            error: None,
        };
        let with = page(
            &all,
            &Inputs {
                os: Os::Mac,
                cli: CLI,
                waiting: false,
                permission: &|_| AgentPermission::default(),
                calls: &|_| Vec::new(),
                usage: Some(usage.clone()),
                bridge_with_connect: true,
                dictation: true,
                timer: true,
                try_open: true,
            },
        );
        assert_eq!(with.cards[0].usage.as_ref(), Some(&usage));
        assert_eq!(with.cards[1].usage, None, "no other agent gets it");
        let without = page_of(&all);
        for compact in [false, true] {
            assert_eq!(
                with.height(compact, false),
                without.height(compact, false) + usage.height(),
                "every surface shows the same block"
            );
        }
    }
    #[test]
    fn the_bridge_button_goes_only_where_the_rows_update_does_it() {
        use crate::agent_hub::usage::{Show, Usage};
        let by_row = |status, bridge_update: bool, with_connect: bool, failed: bool| {
            let usage = Usage {
                show: Show::Offer {
                    update: bridge_update,
                    by_row: false,
                    keeps_own: false,
                    preview: None,
                },
                busy: false,
                error: None,
            };
            let mut agents = agents(&[(AgentId::ClaudeCode, Some(status))]);
            if failed {
                agents
                    .iter_mut()
                    .find(|state| state.id == AgentId::ClaudeCode)
                    .unwrap()
                    .outcome = Some(Err(Error::CliUnknown));
            }
            let page = page(
                &agents,
                &Inputs {
                    os: Os::Mac,
                    cli: CLI,
                    waiting: false,
                    permission: &|_| AgentPermission::default(),
                    calls: &|_| Vec::new(),
                    usage: Some(usage),
                    bridge_with_connect: with_connect,
                    dictation: true,
                    timer: true,
                    try_open: true,
                },
            );
            let card = &page.cards[0];
            let hidden = matches!(
                card.usage.as_ref().map(|usage| &usage.show),
                Some(Show::Offer { by_row: true, .. })
            );
            (card.entry.button, hidden)
        };
        let (button, hidden) = by_row(Status::Stale, true, true, false);
        assert_eq!(button, Some((Action::Update, true)));
        assert!(hidden, "one Update does both");
        assert!(
            !by_row(Status::Connected, true, true, false).1,
            "the bridge's is the only one"
        );
        assert!(
            !by_row(Status::Stale, false, true, false).1,
            "bridge off: its install offer stays"
        );
        assert!(
            !by_row(Status::Stale, true, false, false).1,
            "usage off: both stay"
        );
        assert!(
            !by_row(Status::Stale, true, true, true).1,
            "the row's Update failed: both stay"
        );
    }

    #[test]
    fn a_card_offers_examples_by_module_and_the_tour_only_on_claude_code() {
        let all = agents(&[
            (AgentId::ClaudeCode, Some(Status::Connected)),
            (AgentId::Codex, Some(Status::Connected)),
        ]);
        let with = |dictation, timer, try_open| {
            page(
                &all,
                &Inputs {
                    os: Os::Mac,
                    cli: CLI,
                    waiting: false,
                    permission: &|_| AgentPermission::default(),
                    calls: &|_| Vec::new(),
                    usage: None,
                    bridge_with_connect: true,
                    dictation,
                    timer,
                    try_open,
                },
            )
        };
        let page = with(true, true, true);
        let [claude, codex] = &page.cards[..] else {
            panic!("two cards");
        };
        assert_eq!(
            claude.examples,
            [
                "What can you do with Toolcrab?",
                "Show my Toolcrab shortcuts and help me change the dictation one.",
                "Set a 25-minute timer in Toolcrab.",
            ]
        );
        assert_eq!(
            claude.tour.as_deref(),
            Some("In Claude Code, type /mcp__toolcrab__tour for a guided tour.")
        );
        assert_eq!(codex.tour, None);
        assert_eq!(with(false, true, true).cards[0].examples.len(), 2);
        assert_eq!(with(false, false, true).cards[0].examples.len(), 1);
    }

    #[test]
    fn the_try_block_is_its_title_alone_when_closed_and_the_tour_shows_in_the_island_too() {
        let all = agents(&[(AgentId::ClaudeCode, Some(Status::Connected))]);
        let open = |try_open| {
            page(
                &all,
                &Inputs {
                    os: Os::Mac,
                    cli: CLI,
                    waiting: false,
                    permission: &|_| AgentPermission::default(),
                    calls: &|_| Vec::new(),
                    usage: None,
                    bridge_with_connect: true,
                    dictation: true,
                    timer: true,
                    try_open,
                },
            )
        };
        let (open, closed) = (open(true), open(false));
        assert!(open.cards[0].try_open && !closed.cards[0].try_open);
        assert_eq!(
            open.cards[0].height(false) - closed.cards[0].height(false),
            SMALL_LINE * 4.0,
            "three examples and the tour line"
        );
        assert_eq!(
            open.cards[0].height(true) - closed.cards[0].height(true),
            SMALL_LINE * 4.0,
            "the island: the tour line too"
        );
        let mut none = closed.cards[0].clone();
        none.examples.clear();
        assert_eq!(
            closed.cards[0].height(false) - none.height(false),
            2.0 * TRY_GAP + SMALL_LINE
        );
    }
}
