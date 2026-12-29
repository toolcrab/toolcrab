//! The Agents page: the calls waiting for "Allow once", one row per agent to connect Toolcrab's
//! MCP server, the switches about agents and the newest rows of the agent log. Hand-written: the rows, copy blocks and the log
//! are no setting controls.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gpui::prelude::*;
use gpui::{App, Context, Entity, Global, SharedString, div};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::clipboard::Clipboard;
use gpui_component::setting::{SettingField, SettingGroup, SettingItem, SettingPage};
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_clipboard::ui::apps_logic::app_name;
use toolcrab_core::setting::{self, Place, SettingSpec};
use toolcrab_platform::{AppId, Capabilities, Capability};
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::settings_page::{
    setting_description, setting_label, setting_restart, switch_field,
};
use toolcrab_ui::{Lucide, t};

use super::agent_rows::{self, Action, AgentState, Answer};
use crate::agents::config_file::FileError;
use crate::agents::connect::{Checked, Reason, Status};
use crate::agents::detect::{self, Detection};
use crate::agents::once;
use crate::agents::permission::{self, UNNAMED};
use crate::agents::status_bridge::Bridge;
use crate::agents::{AGENTS, AgentId, Os, RealSystem, System, connect};
use crate::settings;
use toolcrab_core::setting::AgentPermission;

/// Rows of the agent log the Agents page shows.
const RECENT_ROWS: usize = 5;

/// What the Agents page knows of each agent, filled in the background. The app owns it
/// ([`AgentsModel::shared`]), so an operation finishes its bookkeeping after the window closed and
/// a reopened window shows the same state.
pub struct AgentsModel {
    agents: Vec<AgentState>,
    /// Which agents show "Show what will change" open.
    open: Vec<bool>,
    /// The first check was started.
    started: bool,
}

/// The app's one [`AgentsModel`].
struct AgentsUi(Entity<AgentsModel>);

impl Global for AgentsUi {}

impl AgentsModel {
    /// The app's model, made on first use.
    pub fn shared(cx: &mut App) -> Entity<Self> {
        if let Some(ui) = cx.try_global::<AgentsUi>() {
            return ui.0.clone();
        }
        let model = cx.new(|_| Self::new());
        cx.set_global(AgentsUi(model.clone()));
        model
    }

    /// Nothing known yet, and no check started.
    fn new() -> Self {
        Self {
            agents: AGENTS
                .iter()
                .map(|agent| AgentState::new(agent.id))
                .collect(),
            open: vec![false; AGENTS.len()],
            started: false,
        }
    }

    /// The app's model when it was made.
    pub(crate) fn existing(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<AgentsUi>().map(|ui| ui.0.clone())
    }

    /// What is known of each agent, in [`AGENTS`] order.
    pub(crate) fn agents(&self) -> &[AgentState] {
        &self.agents
    }

    /// Starts the first check unless one was started; after it, reads again whether Claude Desktop
    /// still has to be restarted.
    pub(crate) fn start(&mut self, cx: &mut Context<Self>) {
        if self.started {
            self.recheck_restart(cx);
        } else {
            self.refresh(cx);
        }
    }

    /// Starts the first check unless one was started.
    pub(crate) fn check_once(&mut self, cx: &mut Context<Self>) {
        if !self.started {
            self.refresh(cx);
        }
    }

    /// Reads Claude Desktop's processes again while it is connected, as the user may have
    /// started, quit or restarted it since.
    pub(crate) fn recheck_restart(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.agents.iter().position(|state| {
            state.id == AgentId::ClaudeDesktop
                && matches!(state.status, Some(Ok(Status::Connected | Status::Stale)))
                && state.working.is_none()
        }) else {
            return;
        };
        let program = self.agents[index].server_program(&cli()).map(PathBuf::from);
        cx.spawn(async move |model, cx| {
            let seen = cx
                .background_executor()
                .spawn(async move {
                    connect::desktop_seen(Os::CURRENT, &RealSystem, program.as_deref())
                })
                .await;
            let _ = model.update(cx, |model, cx| {
                model.agents[index].seen = seen;
                cx.notify();
            });
        })
        .detach();
    }

    /// Notes an MCP call of agent `id` now; while Claude Desktop's row asks for a restart, its
    /// processes are read again, as the call may come from a server it just started.
    pub(crate) fn heard(&mut self, id: AgentId, cx: &mut Context<Self>) {
        let Some(state) = self.agents.iter_mut().find(|state| state.id == id) else {
            return;
        };
        let before = state.asks_restart();
        state.heard = Some(SystemTime::now());
        if state.asks_restart() != before {
            cx.notify();
        }
        if state.asks_restart() {
            self.recheck_restart(cx);
        }
    }

    /// Whether Refresh may start: nothing is being checked or changed.
    fn idle(&self) -> bool {
        !self.agents.iter().any(AgentState::busy)
    }

    /// Detects every agent, then reads each installed one's status independently.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.started = true;
        crate::agent_hub::recheck_bridge(cx);
        for state in &mut self.agents {
            *state = state.refreshed();
        }
        cx.notify();
        cx.spawn(async move |model, cx| {
            let detections = cx
                .background_executor()
                .spawn(async { detect::detect(Os::CURRENT, &RealSystem) })
                .await;
            let _ = model.update(cx, |model, cx| {
                for (index, detection) in detections.into_iter().enumerate() {
                    let installed = detection.installed;
                    model.agents[index].detection = Some(detection);
                    if installed {
                        model.check(index, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads agent `index`'s status in the background.
    fn check(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(detection) = self.agents[index].detection.clone() else {
            return;
        };
        self.agents[index].status = None;
        self.agents[index].add = None;
        self.agents[index].scope = None;
        cx.notify();
        cx.spawn(async move |model, cx| {
            let (status, add, scope, seen) = cx
                .background_executor()
                .spawn(async move {
                    let cli = cli();
                    let (status, add, scope) = look(Os::CURRENT, &RealSystem, &detection, &cli);
                    let program = (!matches!(status, Ok(Status::Stale))).then_some(cli.as_path());
                    let seen = (detection.id == AgentId::ClaudeDesktop)
                        .then(|| connect::desktop_seen(Os::CURRENT, &RealSystem, program))
                        .flatten();
                    (status, add, scope, seen)
                })
                .await;
            let _ = model.update(cx, |model, cx| {
                let state = &mut model.agents[index];
                state.status = Some(status);
                state.add = add;
                state.scope = scope;
                state.seen = seen;
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs `action` on agent `index` in the background, then reads its status again; ignored
    /// while that agent is busy.
    pub(crate) fn run(&mut self, index: usize, action: Action, cx: &mut Context<Self>) {
        let state = &mut self.agents[index];
        let Some(detection) = state.detection.clone().filter(|_| !state.busy()) else {
            return;
        };
        state.working = Some(action);
        state.outcome = None;
        state.left = None;
        let key = state.id.as_str();
        let press =
            agent_rows::before_run(action, setting::agent_permission(settings::get(cx), key));
        if let Some(record) = press.stored {
            permission::store(key, Some(record), cx);
        }
        cx.notify();
        cx.spawn(async move |model, cx| {
            let done = cx
                .background_executor()
                .spawn(async move {
                    let saved = crate::agent_hub::live::saved_path();
                    operate(Os::CURRENT, &RealSystem, action, &detection, &cli(), saved)
                })
                .await;
            let _ = model.update(cx, |model, cx| {
                let now = setting::agent_permission(settings::get(cx), key);
                if let Some(record) = agent_rows::after_run(action, done.is_ok(), press, now) {
                    permission::store(key, record, cx);
                }
                if model.agents[index].id == AgentId::ClaudeCode {
                    crate::agent_hub::after_claude_run(action, done.is_ok(), cx);
                }
                let state = &mut model.agents[index];
                state.working = None;
                let (outcome, left) = match done {
                    Ok(left) => (Ok(action), left),
                    Err(error) => (Err(error), None),
                };
                state.outcome = Some(outcome);
                state.left = left;
                state.ended = Some(SystemTime::now());
                model.check(index, cx);
            });
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn set_left(&mut self, id: AgentId, error: FileError) {
        for state in self.agents.iter_mut().filter(|state| state.id == id) {
            state.left = Some(error.clone());
        }
    }

    /// Notes that Claude Code's settings hold no usage bridge any more.
    pub(crate) fn bridge_gone(&mut self, cx: &mut Context<Self>) {
        for state in &mut self.agents {
            if state.left.take().is_some() {
                cx.notify();
            }
        }
    }
}

/// [`connect::check`]; logs a config file that could not be read. Blocking.
fn look(os: Os, system: &dyn System, detection: &Detection, cli: &Path) -> Checked {
    let (status, add, scope) = connect::check(os, system, detection, cli);
    match &status {
        Ok(Status::Unknown(Reason::File(error))) => error.log(),
        Ok(_) => {}
        Err(error) => log_file_error(error),
    }
    (status, add, scope)
}

/// Connects or disconnects the detected agent; a Disconnect answers what
/// [`connect::disconnect_with_bridge`] does with `saved`. Logs a config file that could not be read
/// or written. Blocking.
fn operate(
    os: Os,
    system: &dyn System,
    action: Action,
    detection: &Detection,
    cli: &Path,
    saved: Result<PathBuf, FileError>,
) -> Result<Option<FileError>, connect::Error> {
    let done = match action {
        Action::Connect | Action::Update => {
            connect::connect(os, system, detection, cli).map(|()| None)
        }
        Action::Disconnect => connect::disconnect_with_bridge(os, system, detection, cli, saved),
    };
    match &done {
        Ok(Some(left)) => left.log(),
        Ok(None) => {}
        Err(error) => log_file_error(error),
    }
    done
}

/// Logs the config file's failure in `error`, if it is one: for a caller with a screen, as
/// [`FileError::log`].
pub(crate) fn log_file_error(error: &connect::Error) {
    use connect::Error;
    if let Error::File(error) | Error::Removal(error) | Error::Bridge(error) = error {
        error.log();
    }
}

fn cli() -> PathBuf {
    PathBuf::from(cli_path())
}

pub(super) fn agents_page(
    title: String,
    capabilities: &Capabilities,
    model: &Entity<AgentsModel>,
    cx: &App,
) -> SettingPage {
    let switches = offered_switches(capabilities).into_iter().map(switch_item);
    let recent = crate::agent_log::recent_labels(RECENT_ROWS, cx);
    let muted = cx.theme().muted_foreground;
    let page = SettingPage::new(title).description(t!("settings.agents.intro"));
    let page = match once_group(cx) {
        Some(group) => page.group(group),
        None => page,
    };
    page.group(connect_group(model, cx))
        .group(
            SettingGroup::new()
                .title(t!("settings.agents.switches"))
                .description(t!("settings.agents.switches_description"))
                .items(switches),
        )
        .group(
            SettingGroup::new()
                .title(t!("settings.agents.recent"))
                .description(t!("settings.agents.recent_description"))
                .item(SettingItem::render(move |_, _, cx| {
                    let mono = cx.theme().mono_font_family.clone();
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_1()
                        .text_xs()
                        .font_family(mono)
                        .when(recent.is_empty(), |this| {
                            this.text_color(muted)
                                .child(crate::agent_log::empty_label())
                        })
                        .children(recent.iter().map(|line| div().child(line.clone())))
                })),
        )
}

/// The row of agent switch `spec`.
fn switch_item(spec: SettingSpec) -> SettingItem {
    let (label, description) = (setting_label(&spec.name()), switch_description(&spec));
    let name = spec.name();
    let field = switch_field(
        label.clone(),
        move |cx| agent_switch_on(&spec, settings::get(cx)),
        move |on, cx| super::store(&name, json!(on), cx),
    );
    SettingItem::new(label, field).description(description)
}

/// A row per call waiting for "Allow once" ([`agent_rows::once_row`]) with Allow once and Dismiss,
/// and how a grant works under them; `None` while none waits.
fn once_group(cx: &App) -> Option<SettingGroup> {
    let waiting = once::waiting(cx);
    if waiting.is_empty() {
        return None;
    }
    let now = Instant::now();
    let clipboard = cx
        .try_global::<toolcrab_clipboard::ui::contract::ClipboardUi>()
        .map(|ui| ui.0.read(cx));
    let entries = clipboard.map(|model| model.handle().entries());
    let app_name = |app: &AppId| match clipboard {
        Some(model) => model.app_look(app).name.to_string(),
        None => app_name(app, None),
    };
    let history = agent_rows::History {
        entries: entries.as_deref().unwrap_or_default(),
        now: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs()),
        app_name: &app_name,
    };
    let rows = waiting.iter().map(|request| {
        let row = agent_rows::once_row(request, now, &history);
        let description = [Some(&row.call), row.entry.as_ref(), row.reveal.as_ref()]
            .into_iter()
            .flatten()
            .chain(&row.why)
            .chain([&row.asked])
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        let (id, allowable) = (row.id, row.allowable);
        let field = SettingField::render(move |_, _, _| {
            h_flex()
                .gap_2()
                .when(allowable, |this| {
                    this.child(row_button(
                        format!("agent-once-allow-{id}"),
                        t!("settings.agents.once.allow"),
                        move |cx| {
                            once::allow(id, cx);
                        },
                    ))
                })
                .child(row_button(
                    format!("agent-once-dismiss-{id}"),
                    t!("settings.agents.once.dismiss"),
                    move |cx| {
                        once::dismiss(id, cx);
                    },
                ))
        });
        SettingItem::new(row.agent, field).description(description)
    });
    Some(
        SettingGroup::new()
            .title(t!("settings.agents.once.title"))
            .items(rows)
            .footer(|_, cx| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("settings.agents.once.help"))
            }),
    )
}

/// A small button whose `run` runs once for a row of fast clicks, also when another button or row
/// takes its place. Its debug selector is `id`.
///
/// Decision record: `docs/adr/0040-launcher-double-click.md`.
pub(crate) fn row_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    run: impl Fn(&mut App) + 'static,
) -> Button {
    let id = id.into();
    let selector = id.to_string();
    Button::new(id)
        .debug_selector(move || selector)
        .label(label)
        .small()
        .on_first_click(move |_, _, cx| run(cx))
}

/// The button for `action` on agent `index`, which `run` does.
fn action_button(
    index: usize,
    action: Action,
    enabled: bool,
    run: impl Fn(&mut App) + 'static,
) -> Button {
    let id = format!("agent-action-{action:?}-{index}");
    row_button(id, action_label(action), run).disabled(!enabled)
}

/// "Show what will change" of agent `index`, which opens and closes its preview; `open`: how it
/// is now.
fn preview_button(index: usize, open: bool, model: Entity<AgentsModel>) -> Button {
    let id = format!("agent-preview-{index}");
    row_button(id, t!("settings.agents.connect.show"), move |cx| {
        model.update(cx, |model, cx| {
            model.open[index] = !model.open[index];
            cx.notify();
        });
    })
    .icon(Icon::from(if open {
        Lucide::ChevronUp
    } else {
        Lucide::ChevronDown
    }))
    .ghost()
}

/// "Connect agents": a row per agent with its status and buttons, "Show what will change" under
/// it when open, and Refresh. Drawing it the first time starts the checks.
fn connect_group(model: &Entity<AgentsModel>, cx: &App) -> SettingGroup {
    let state = model.read(cx);
    let idle = state.idle();
    let mut group = SettingGroup::new()
        .title(t!("settings.agents.connect.title"))
        .description(t!("settings.agents.connect.description"));
    for (index, agent) in state.agents.iter().enumerate() {
        let row = agent_rows::row(agent, Os::CURRENT, cli_path());
        let open = state.open[index];
        let description = match &row.note {
            Some(note) => format!("{}\n{note}", row.status),
            None => row.status.clone(),
        };
        let (toggle, act) = (model.clone(), model.clone());
        let has_preview = row.preview.is_some();
        let (button, disconnect) = (row.button, row.disconnect);
        let field = SettingField::render(move |_, _, _| {
            let button_for = |action, enabled| {
                let model = act.clone();
                action_button(index, action, enabled, move |cx| {
                    model.update(cx, |model, cx| model.run(index, action, cx));
                })
            };
            h_flex()
                .gap_2()
                .when_some(disconnect, |this, enabled| {
                    this.child(button_for(Action::Disconnect, enabled))
                })
                .when(has_preview, |this| {
                    this.child(preview_button(index, open, toggle.clone()))
                })
                .when_some(button, |this, (action, enabled)| {
                    this.child(button_for(action, enabled))
                })
        });
        group = group.item(SettingItem::new(agent.id.agent().name, field).description(description));
        if agent.id == AgentId::ClaudeCode {
            let failed = matches!(agent.outcome, Some(Err(_)));
            group = bridge_item(group, button.map(|(action, _)| action), failed, cx);
        }
        group = permission_items(group, agent.id.as_str(), None, cx);
        if let Some(preview) = row.preview.filter(|_| open) {
            let id = SharedString::from(format!("agent-copy-{index}"));
            let text = preview.text.map(SharedString::from);
            let place = preview.place;
            let with_bridge = crate::agent_hub::bridge_with_connect(cx);
            let bridge = agent_rows::connect_bridge(
                agent,
                Os::CURRENT,
                cli_path(),
                with_bridge,
                crate::agent_hub::bridge_state(cx),
            )
            .map(SharedString::from);
            group = group.item(SettingItem::render(move |_, _, cx| {
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .when_some(place.clone(), |this, place| {
                        this.child(div().text_xs().child(place))
                    })
                    .when_some(text.clone(), |this, text| {
                        this.child(copy_block(id.clone(), text, cx))
                    })
                    .when_some(bridge.clone(), |this, bridge| {
                        this.child(div().text_xs().child(t!("agent_hub.claude.preview_place")))
                            .child(copy_block(
                                SharedString::from(format!("agent-copy-bridge-{index}")),
                                bridge,
                                cx,
                            ))
                    })
            }));
        }
    }
    group = permission_items(
        group,
        UNNAMED,
        Some(t!("settings.agents.permission.unnamed_description")),
        cx,
    );
    let started = state.started;
    let refresh = model.clone();
    group.footer(move |_, cx| {
        if !started {
            refresh.update(cx, |model, cx| model.start(cx));
        }
        crate::agent_hub::live::link(cx).update(cx, |link, cx| link.start(cx));
        let refresh = refresh.clone();
        h_flex().justify_end().child(
            Button::new("agents-refresh")
                .label(t!("settings.agents.connect.refresh"))
                .small()
                .disabled(!idle)
                .on_first_click(move |_, _, cx| {
                    refresh.update(cx, |model, cx| {
                        if model.idle() {
                            model.refresh(cx);
                        }
                    });
                }),
        )
    })
}

/// Under Claude Code's row while its usage bridge is installed (also in part or with an old
/// path): what it does, Update when needed (not while Claude Code's row `row` Update does it
/// too, see [`crate::agent_hub::usage::row_updates_bridge`]; `row_failed`: its last operation
/// failed), and Remove.
fn bridge_item(
    group: SettingGroup,
    row: Option<Action>,
    row_failed: bool,
    cx: &App,
) -> SettingGroup {
    let Some(link) = crate::agent_hub::live::existing_link(cx) else {
        return group;
    };
    let state = link.read(cx);
    let bridge = match &state.found {
        Some(Ok(found)) if found.bridge != Bridge::Off => found.bridge,
        _ => return group,
    };
    let busy = state.working;
    let by_row = crate::agent_hub::usage::row_updates_bridge(
        row,
        bridge == Bridge::Stale,
        crate::agent_hub::bridge_with_connect(cx),
        row_failed,
    );
    let description = match &state.error {
        Some(error) => format!("{}\n{error}", t!("settings.agents.bridge.description")),
        None => t!("settings.agents.bridge.description"),
    };
    let field = SettingField::render(move |_, _, _| {
        let link = link.clone();
        bridge_buttons(
            bridge == Bridge::Stale && !by_row,
            busy,
            move |install, cx| link.update(cx, |link, cx| link.run(install, cx)),
        )
    });
    group.item(SettingItem::new(t!("settings.agents.bridge.title"), field).description(description))
}

/// Remove of the usage bridge, and Update before it when `update`; `run` gets whether to install.
fn bridge_buttons(
    update: bool,
    busy: bool,
    run: impl Fn(bool, &mut App) + Clone + 'static,
) -> gpui::Div {
    let install = run.clone();
    h_flex()
        .gap_2()
        .when(update, |this| {
            this.child(
                row_button(
                    "agents-bridge-update",
                    action_label(Action::Update),
                    move |cx| install(true, cx),
                )
                .disabled(busy),
            )
        })
        .child(
            row_button(
                "agents-bridge-remove",
                t!("agent_hub.claude.remove"),
                move |cx| run(false, cx),
            )
            .loading(busy)
            .disabled(busy),
        )
}

/// The permission of agent `key` under its row ([`agent_rows::permission_row`]). `shared` is the
/// explanation of the unnamed agents' record, which gets a row of its own and may be forgotten.
fn permission_items(
    mut group: SettingGroup,
    key: &'static str,
    shared: Option<String>,
    cx: &App,
) -> SettingGroup {
    let stored = setting::agent_permission(settings::get(cx), key);
    let asked = permission::waiting(cx).contains(&key);
    let Some(row) = agent_rows::permission_row(stored, asked, shared.is_some()) else {
        return group;
    };
    if !row.answers.is_empty() || shared.is_some() {
        let (label, description) = match shared {
            Some(shared) => {
                let status = row
                    .status
                    .clone()
                    .unwrap_or_else(|| t!("settings.agents.permission.allowed"));
                (permission::name(key), Some(format!("{status}\n{shared}")))
            }
            None => (row.status.clone().unwrap_or_default(), None),
        };
        let answers = row.answers.clone();
        let field = SettingField::render(move |_, _, _| {
            h_flex().gap_2().children(answers.iter().map(|&answer| {
                row_button(
                    format!("agent-answer-{key}-{answer:?}"),
                    answer_label(answer),
                    move |cx| {
                        let now = setting::agent_permission(settings::get(cx), key);
                        permission::store(key, agent_rows::answered(answer, now), cx);
                    },
                )
            }))
        });
        let item = SettingItem::new(label, field);
        group = group.item(match description {
            Some(description) => item.description(description),
            None => item,
        });
    }
    if row.clipboard_reads.is_some() {
        let label = t!("settings.agents.permission.clipboard_reads");
        let field = switch_field(
            format!("{}: {label}", permission::name(key)),
            move |cx| setting::agent_permission(settings::get(cx), key).clipboard_reads,
            move |on, cx| {
                let now = setting::agent_permission(settings::get(cx), key);
                let changed = AgentPermission {
                    clipboard_reads: on,
                    ..now
                };
                permission::store(key, Some(changed), cx);
            },
        );
        group = group.item(
            SettingItem::new(label, field)
                .description(t!("settings.agents.permission.clipboard_reads_description")),
        );
    }
    group
}

fn answer_label(answer: Answer) -> String {
    match answer {
        Answer::Allow => t!("settings.agents.permission.allow"),
        Answer::Deny => t!("settings.agents.permission.deny"),
        Answer::Forget => t!("settings.agents.permission.forget"),
    }
}

pub(crate) fn action_label(action: Action) -> String {
    match action {
        Action::Connect => t!("settings.agents.connect.connect"),
        Action::Update => t!("settings.agents.connect.update"),
        Action::Disconnect => t!("settings.agents.connect.disconnect"),
    }
}

/// Read-only monospace `text` that wraps inside the page, and a copy button.
pub(crate) fn copy_block(
    id: SharedString,
    text: SharedString,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
        .p_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .child(text.clone()),
        )
        .child(
            div().flex_none().child(
                Clipboard::new(id)
                    .value(text)
                    .tooltip(toolcrab_ui::tooltip::text(t!("settings.agents.copy"))),
            ),
        )
}

/// The registry description of agent switch `spec`, with when a change takes effect when it
/// does not at once, in the user's language.
pub(super) fn switch_description(spec: &SettingSpec) -> String {
    let name = spec.name();
    match spec.restart {
        Some(_) => t!(
            "settings.agents.switch_description",
            description = setting_description(&name),
            restart = setting_restart(&name),
        ),
        None => setting_description(&name),
    }
}

/// The settings registry's switches on the Agents page, `[agents]` first.
pub(super) fn agent_switches() -> Vec<SettingSpec> {
    let mut specs: Vec<SettingSpec> = crate::settings_commands::all(&[])
        .into_iter()
        .filter(
            |spec| matches!(spec.place, Place::Settings { page } if page == setting::AGENTS_PAGE),
        )
        .collect();
    specs.sort_by_key(|spec| spec.section != setting::AGENTS);
    specs
}

/// The agent switches shown where the session offers `capabilities`.
pub(super) fn offered_switches(capabilities: &Capabilities) -> Vec<SettingSpec> {
    agent_switches()
        .into_iter()
        .filter(|spec| capabilities.offers(switch_needs(spec)))
        .collect()
}

/// The capability agent switch `spec` needs: that of the feature whose data or actions it opens
/// to agents (the passwords are the clipboard's), none for a switch of no one feature.
pub(super) fn switch_needs(spec: &SettingSpec) -> Option<Capability> {
    match (spec.section, spec.key) {
        (setting::AGENTS, setting::REVEAL_PASSWORDS) => crate::features::needs("clipboard"),
        (section, _) => crate::features::needs(section),
    }
}

/// Whether the agent switch `spec` is on as the agent guard reads it: a broken `[agents]` or
/// `[processes]` section turns all its switches off there, so the switch shows off too.
pub(super) fn agent_switch_on(spec: &SettingSpec, settings: &toolcrab_core::Settings) -> bool {
    match (spec.section, spec.key) {
        (setting::AGENTS, setting::PRIVACY_WRITE) => setting::privacy_write(settings),
        (setting::AGENTS, setting::REVEAL_PASSWORDS) => setting::reveal_passwords(settings),
        ("processes", "agent_stop") => toolcrab_processes::agent_stop(settings),
        _ => setting::read(settings, spec) == json!(true),
    }
}

/// The `toolcrab` program, which is also the CLI and the MCP server (in a bundle
/// `Toolcrab.app/Contents/MacOS/toolcrab`, on Linux the AppImage it runs from), by the path
/// that starts it again ([`toolcrab_platform::lasting_program`]); `toolcrab` (found through `PATH`)
/// when unknown.
pub(crate) fn cli_path() -> &'static str {
    static PATH: OnceLock<String> = OnceLock::new();
    PATH.get_or_init(|| {
        toolcrab_platform::lasting_program()
            .map(|path| path.canonicalize().unwrap_or(path))
            .map_or_else(
                |_| "toolcrab".into(),
                |path| without_verbatim_prefix(&path.to_string_lossy()),
            )
    })
}

/// `path` without the `\\?\` prefix that `canonicalize` gives Windows paths (`\\?\C:\…` as
/// `C:\…`, `\\?\UNC\server\share\…` as `\\server\share\…`): `cmd` cannot start a program by
/// such a path. Unchanged when it has no such prefix, or needs it to name the same file: at
/// least `MAX_PATH` (260, its closing NUL included) long, or with a name Windows reads
/// otherwise without it (a trailing dot or space, a reserved name such as `NUL` or `com1.txt`).
pub(super) fn without_verbatim_prefix(path: &str) -> String {
    let Some(rest) = path.strip_prefix(r"\\?\") else {
        return path.to_string();
    };
    let (plain, names, least) = match (rest.strip_prefix(r"UNC\"), rest.as_bytes()) {
        (Some(unc), _) => (format!(r"\\{unc}"), unc, 2),
        (None, [drive, b':', b'\\', ..]) if drive.is_ascii_alphabetic() => {
            (rest.to_string(), &rest[3..], 0)
        }
        _ => return path.to_string(),
    };
    let names: Vec<&str> = match names {
        "" => Vec::new(),
        names => names.split('\\').collect(),
    };
    let plain_names = names.len() >= least && names.iter().all(|name| plain_name(name));
    if plain_names && plain.encode_utf16().count() < 260 {
        plain
    } else {
        path.to_string()
    }
}

/// Whether Windows reads file or folder `name` the same with or without the `\\?\` prefix.
fn plain_name(name: &str) -> bool {
    const RESERVED: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let numbered = stem.get(..3).is_some_and(|head| {
        let mut number = stem[3..].chars();
        ["COM", "LPT"]
            .iter()
            .any(|port| head.eq_ignore_ascii_case(port))
            && matches!(
                (number.next(), number.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
    });
    let reserved = RESERVED.iter().any(|word| stem.eq_ignore_ascii_case(word));
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(|c: char| c < ' ' || r#"/<>:"|?*"#.contains(c))
        && !numbered
        && !reserved
}

#[cfg(test)]
pub(crate) mod tests;
