//! The Agents tab: connects Toolcrab's MCP server to the AI agents on this computer with one
//! button, and shows what each connected agent did in Toolcrab. It draws what the Agents page's
//! model (`AgentsModel`) knows and runs its Connect and Update; the settings stay on that page.
//! Its id is not `agents`, which the page, the `[agents]` settings and the commands use.

pub(crate) mod claude;
pub(crate) mod live;
mod page;
pub(crate) mod usage;
mod view;

use std::cell::Cell;
use std::rc::Rc;

use anyhow::Result;
use gpui::{AnyView, App, AppContext, Subscription, Window};
use serde_json::{Value, json};
use toolcrab_core::setting::{self, Kind, SettingSpec};
use toolcrab_core::{CommandError, ErrorCode, Feature};
use toolcrab_ui::feature::{FeatureUi, HasUi, OnChange, SectionContext, SectionSpec};
use toolcrab_ui::{Lucide, Presentation, Section, key};

use crate::agents::once;
use crate::agents::permission;
use crate::agents::status_bridge::{self, Bridge};
use crate::agents::{AGENTS, AgentId, Os};
use crate::settings_window::AgentsModel;
use crate::settings_window::agent_rows::{Action, AgentState};
use crate::settings_window::agents_page::cli_path;
use crate::{agent_log, settings};

pub const ID: &str = "agent_hub";
/// `[agent_hub] claude_usage`: whether Claude Code's usage bridge should be there; absent until
/// the bridge is first installed or removed.
pub(crate) const USAGE: &str = "claude_usage";

/// `[agent_hub] try_asking`: whether the "Try asking" block of every card is open.
pub(crate) const TRY_ASKING: &str = "try_asking";

/// Whether the "Try asking" block is open: until the user closes it.
pub(crate) fn try_open(cx: &App) -> bool {
    settings::get(cx)
        .other
        .get(ID)
        .and_then(|section| section.get(TRY_ASKING)?.as_bool())
        .unwrap_or(true)
}

/// Opens or closes the "Try asking" block of every card.
pub(crate) fn set_try_open(open: bool, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, TRY_ASKING, open));
    cx.refresh_windows();
}

/// The usage choice: `None` while never set.
pub(crate) fn usage_choice(cx: &App) -> Option<bool> {
    settings::get(cx).other.get(ID)?.get(USAGE)?.as_bool()
}

/// Remembers that the user turned usage `on` (an install) or off (Remove).
pub(crate) fn store_usage_choice(on: bool, cx: &mut App) {
    if usage_choice(cx) != Some(on) {
        settings::update(cx, |settings| settings.set_key(ID, USAGE, on));
    }
}

/// `[agent_hub] claude_usage` for the settings registry.
fn usage_setting() -> SettingSpec {
    SettingSpec::new(
        ID,
        USAGE,
        "Claude Code usage",
        Kind::Bool,
        json!(true),
        "Claude Code's usage limits and running sessions in the Agents tab, through a status line \
         and hooks in Claude Code's settings. Connect adds them; Remove turns this off, and \
         Toolcrab then never adds them by itself.",
    )
    .elsewhere("the Claude Code card in the Agents tab")
}

/// `[agent_hub] try_asking` for the settings registry.
fn try_asking_setting() -> SettingSpec {
    SettingSpec::new(
        ID,
        TRY_ASKING,
        "Try asking",
        Kind::Bool,
        json!(true),
        "The example requests under a connected agent's card in the Agents tab. The header of the \
         block opens and closes them, for every card at once.",
    )
    .elsewhere("the Try asking header in the Agents tab")
}

/// The feature: nothing runs while it is on; it only gives the tab.
#[derive(Default)]
pub struct AgentHubFeature;

impl Feature for AgentHubFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Agents"
    }

    fn description(&self) -> &'static str {
        "Connects your AI agents to Toolcrab and shows what each one did."
    }

    fn start(&mut self) -> Result<()> {
        Ok(())
    }

    fn stop(&mut self) {}
}

impl HasUi for AgentHubFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(AgentHubUi)
    }
}

struct AgentHubUi;

impl FeatureUi for AgentHubUi {
    fn id(&self) -> &'static str {
        ID
    }

    /// Checks the agents at start, so the tab's mark is right from the first look.
    fn install(&self, cx: &mut App) {
        if settings::get(cx).feature_enabled(ID) {
            let model = AgentsModel::shared(cx);
            model.update(cx, |model, cx| model.start(cx));
        }
    }

    fn settings(&self) -> Vec<SettingSpec> {
        vec![usage_setting(), try_asking_setting()]
    }

    /// The usage choice is read where it is used: at a Connect and when the tab is drawn.
    fn live(&self, key: &str) -> Option<fn(&mut App)> {
        matches!(key, USAGE | TRY_ASKING).then_some(|_| {})
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: key!("agent_hub.section.title"),
            icon: Lucide::Bot,
            shows_clipboard: false,
        })
    }

    fn first_height(&self, cx: &App) -> f32 {
        current(cx).height(false, false)
    }

    fn build_section(
        &self,
        at: &SectionContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<Section> {
        let model = AgentsModel::shared(cx);
        let compact = at.presentation == Presentation::Island;
        let more_open = Rc::new(Cell::new(false));
        let shown = more_open.clone();
        let view = cx.new(|cx| view::AgentHubView::new(model, at.presentation, more_open, cx));
        Some(Section {
            id: ID,
            title_key: key!("agent_hub.section.title"),
            icon: Lucide::Bot.into(),
            view: AnyView::from(view),
            height: Rc::new(move |cx| current(cx).height(compact, shown.get())),
            focus: Rc::new(|_, _| {}),
            preferred_width: None,
        })
    }

    fn tab_mark(&self, cx: &App) -> bool {
        AgentsModel::existing(cx).is_some_and(|model| page::wants_mark(model.read(cx).agents()))
    }

    fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let model = AgentsModel::shared(cx);
        Some(cx.observe(&model, move |_, cx| on_change(cx)))
    }
}

/// Takes a report of `toolcrab claude-status-line` or `toolcrab claude-hook` (`claude::REPORT`).
pub(crate) fn receive(args: Value, cx: &mut App) -> Result<Value, CommandError> {
    let event = serde_json::from_value(args)
        .map_err(|_| CommandError::new(ErrorCode::InvalidArgs, "not a Claude Code report"))?;
    live::live(cx).update(cx, |live, cx| live.apply(event, cx));
    Ok(json!({}))
}

/// Reads again whether the bridge is installed, once something may have changed it.
pub(crate) fn recheck_bridge(cx: &mut App) {
    if let Some(link) = live::existing_link(cx) {
        link.update(cx, |link, cx| link.check(cx));
    }
}

/// Whether Connect for Claude Code installs the usage bridge too (`usage::with_connect`).
pub(crate) fn bridge_with_connect(cx: &App) -> bool {
    usage::with_connect(usage_choice(cx))
}

/// After `action` on Claude Code ended (`ok`: it worked): installs the usage bridge in the
/// same step for a Connect, updates a stale one for an Update, unless the user turned usage
/// off; else reads it again.
pub(crate) fn after_claude_run(action: Action, ok: bool, cx: &mut App) {
    let link = live::link(cx);
    match usage::after_run(action, ok, bridge_with_connect(cx)) {
        usage::AfterRun::Install => link.update(cx, |link, cx| link.run(true, cx)),
        usage::AfterRun::UpdateStale => link.update(cx, |link, cx| link.update_stale(cx)),
        usage::AfterRun::Recheck => link.update(cx, |link, cx| link.check(cx)),
    }
}

/// What the last read found of the bridge; `None` before it finished or when it failed.
pub(crate) fn bridge_state(cx: &App) -> Option<Bridge> {
    match live::existing_link(cx)?.read(cx).found.as_ref()? {
        Ok(found) => Some(found.bridge),
        Err(_) => None,
    }
}

/// Claude Code's usage block as the app knows it now.
fn usage(cx: &App) -> Option<usage::Usage> {
    let link = live::existing_link(cx)?.read(cx);
    let live = live::existing_live(cx);
    let empty = claude::Live::default();
    let now = agent_log::unix_now();
    usage::usage(usage::Inputs {
        found: link.found.as_ref(),
        working: link.working,
        error: link.error.as_deref(),
        preview: link
            .preview_open
            .then(|| status_bridge::preview(Os::CURRENT, cli_path())),
        live: live.as_ref().map_or(&empty, |live| &live.read(cx).live),
        now,
        offset: toolcrab_platform::utc_offset(now as i64),
    })
}

/// Whether an agent is connected to Toolcrab, as the agents' last check and this run's calls
/// tell (`page::connected`); `None` while not known, as before the first check.
pub(crate) fn agents_connected(cx: &App) -> Option<bool> {
    AgentsModel::existing(cx).and_then(|model| page::connected(model.read(cx).agents()))
}

/// Starts the agents' first check in the background unless one was started; the Agents
/// module may be off while agents still run `toolcrab mcp`.
pub(crate) fn learn_agents(cx: &mut App) {
    let model = AgentsModel::shared(cx);
    model.update(cx, |model, cx| model.check_once(cx));
}

/// The page as the app knows it now.
fn current(cx: &App) -> page::Page {
    let agents = AgentsModel::existing(cx)
        .map(|model| model.read(cx).agents().to_vec())
        .unwrap_or_else(|| {
            AGENTS
                .iter()
                .map(|agent| AgentState::new(agent.id))
                .collect()
        });
    let stored = settings::get(cx);
    page::page(
        &agents,
        &page::Inputs {
            os: Os::CURRENT,
            cli: cli_path(),
            waiting: !permission::waiting(cx).is_empty() || !once::waiting(cx).is_empty(),
            permission: &|id: AgentId| setting::agent_permission(stored, id.as_str()),
            calls: &|id| agent_log::agent_calls(id, page::CALLS, cx),
            usage: usage(cx),
            bridge_with_connect: bridge_with_connect(cx),
            dictation: stored.feature_enabled(toolcrab_dictation::ID),
            timer: stored.feature_enabled(toolcrab_timer::ID),
            try_open: try_open(cx),
        },
    )
}
