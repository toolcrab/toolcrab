//! Processes and ports: what listens on a port and what uses CPU or memory, for the current
//! user, with a safe Stop. `service` holds the logic and must not import gpui; `ui` holds the
//! section.

pub mod service;
pub mod ui;

use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{Command, CommandSpec, Effect, Feature, Gate, LogArgs, Prepare, When};

use service::list::{Filter, Sort, filter_ports, rows, top};
use service::stop::{Reason, Stopper, listener_on};
use service::{Sampler, Shared, SystemSource};

pub const ID: &str = "processes";
pub const LIST: &str = "processes.list";
pub const PORTS: &str = "processes.ports";
pub const STOP: &str = "processes.stop";
/// Rows the list shows unless asked for another number.
pub const DEFAULT_LIMIT: usize = 15;

/// The `[processes]` section of the config.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct ProcessesSettings {
    /// MCP agents may stop processes: the tool is offered and the app runs it (the CLI may
    /// always stop).
    pub agent_stop: bool,
    /// The sub-view shown last: `ports` or `processes`.
    pub view: Option<String>,
    /// The process list's sort shown last: `cpu` or `memory`.
    pub sort: Option<String>,
}

/// `[processes] agent_stop`; false when absent or broken. The section is read whole on purpose:
/// a bad value there must mean off.
pub fn agent_stop(settings: &toolcrab_core::Settings) -> bool {
    settings
        .section::<ProcessesSettings>(ID)
        .is_ok_and(|section| section.agent_stop)
}

/// The `[processes]` settings for the settings registry.
pub fn settings() -> Vec<SettingSpec> {
    use ui::logic::View;
    vec![
        SettingSpec::new(
            ID,
            "agent_stop",
            "Let agents stop processes (MCP)",
            Kind::Bool,
            json!(false),
            "Let MCP agents stop processes (processes.stop). Stopping one can lose unsaved work in \
             that app, so an agent asks the user first unless the user asked for it. The CLI may \
             always stop.",
        )
        .page(toolcrab_core::setting::AGENTS_PAGE)
        .agent_switch()
        .restart("at once for calls; an agent lists the tool after its MCP server starts again"),
        SettingSpec::new(
            ID,
            "view",
            "Shown list",
            Kind::Enum([View::Ports, View::Processes].map(View::name).to_vec()),
            json!(View::parse(None).name()),
            "The list the section shows: ports or processes (kept from the last visit).",
        )
        .elsewhere("the switch at the top of the processes section"),
        SettingSpec::new(
            ID,
            "sort",
            "Sort",
            Kind::Enum([Sort::Cpu, Sort::Memory].map(Sort::name).to_vec()),
            json!(Sort::default().name()),
            "How the process list is sorted: cpu or memory (kept from the last visit).",
        )
        .elsewhere("the sort buttons of the process list"),
    ]
}

pub struct ProcessesFeature {
    shared: Arc<Shared>,
    sampler: Option<Sampler>,
}

impl Default for ProcessesFeature {
    fn default() -> Self {
        Self {
            shared: Arc::new(Shared::new(Box::new(SystemSource))),
            sampler: None,
        }
    }
}

impl ProcessesFeature {
    pub fn processes_handle(&self) -> ProcessesHandle {
        ProcessesHandle {
            shared: self.shared.clone(),
        }
    }

    #[cfg(test)]
    fn with_shared(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            sampler: None,
        }
    }
}

/// Cheap-to-clone access for the UI.
#[derive(Clone)]
pub struct ProcessesHandle {
    shared: Arc<Shared>,
}

impl ProcessesHandle {
    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        self.shared.set_on_change(Arc::new(callback));
    }
}

/// An agent stops a process only with `[processes] agent_stop`, since unsaved work in it is
/// lost; without it agents are not offered `processes.stop`.
const STOP_GATE: Gate = Gate {
    switch: "processes.agent_stop",
    on: agent_stop,
    when: When::Always,
    refusal: "Refused: agents may not stop processes unless the user allows it, because unsaved \
              work in the process is lost. Tell the user which process to stop (its name, pid or \
              port) so they can stop it, or ask them to turn on {switch}.",
};

/// The command specs; `processes.stop` is the one an MCP agent gets only by a setting.
pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            name: LIST.into(),
            description: "List your processes using the most CPU or memory now. An app's helpers count \
                          with the app. Other users' processes are not listed."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "sort": { "type": "string", "enum": ["cpu", "memory"], "description": "Highest CPU (default) or memory first." },
                    "filter": { "type": "string", "description": "Digits: a pid prefix; else part of the name." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "How many rows (default 15)." },
                },
                "x-positional": ["sort"],
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        },
        CommandSpec {
            name: PORTS.into(),
            description: "List the TCP ports your processes listen on. For each port: the process, its \
                          pid and its working folder."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Digits: a port prefix; else part of the process or folder name." },
                },
                "x-positional": ["filter"],
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        },
        CommandSpec {
            name: STOP.into(),
            description: "Stop one of your processes, by pid or by the port it listens on. The process \
                          gets a polite stop, or a forced one with `force` (SIGTERM / SIGKILL \
                          on Unix; on Windows a close request to its windows / \
                          TerminateProcess). Unsaved work in that process is lost, \
                          so ask the user first unless the user asked for the stop. System \
                          processes, other users' processes and Toolcrab are refused. When you \
                          stop by a pid you listed, also pass its `started_us`, so a new process \
                          that got the same pid meanwhile is not stopped."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "pid": { "type": "integer", "minimum": 2, "maximum": i32::MAX, "description": "The process id." },
                    "port": { "type": "integer", "minimum": 0, "maximum": 65535, "description": "Stop the process listening on this TCP port." },
                    "started_us": { "type": "integer", "description": "The `started_us` that processes.list or processes.ports gave for this pid: refused if the pid now names another process." },
                    "force": { "type": "boolean", "description": "SIGKILL instead of SIGTERM: no chance to clean up." },
                },
                "x-positional": ["pid"],
            }),
            effect: Effect::Destructive,
            rules: Default::default(),
        }
        .gated(STOP_GATE)
        .logs(LogArgs::All),
    ]
}

fn number(args: &Value, name: &str) -> Result<Option<i64>> {
    match &args[name] {
        Value::Null => Ok(None),
        value => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| anyhow!("`{name}` must be a whole number")),
    }
}

fn list_value(shared: &Shared, args: &Value) -> Result<Value> {
    let sort = match args["sort"].as_str() {
        None => Sort::Cpu,
        Some(text) => Sort::parse(text).ok_or_else(|| anyhow!("sort by `cpu` or `memory`"))?,
    };
    let limit = number(args, "limit")?.map_or(DEFAULT_LIMIT, |limit| limit.clamp(1, 500) as usize);
    let filter = Filter::parse(args["filter"].as_str().unwrap_or_default());
    let snapshot = shared.recent(sort == Sort::Cpu);
    let rows = top(rows(&snapshot.processes, true), sort, &filter, limit);
    Ok(json!({
        "sort": sort.name(),
        "processes": rows,
        "text": ui::logic::process_table(&rows),
    }))
}

fn ports_value(shared: &Shared, args: &Value) -> Value {
    let filter = Filter::parse(args["filter"].as_str().unwrap_or_default());
    let snapshot = shared.recent(false);
    let ports: Vec<_> = filter_ports(&snapshot.ports, &filter)
        .into_iter()
        .cloned()
        .collect();
    let listed: Vec<Value> = ports
        .iter()
        .map(|port| {
            let mut value = serde_json::to_value(port).expect("plain data");
            value["folder"] = json!(port.folder());
            value
        })
        .collect();
    json!({ "ports": listed, "text": ui::logic::port_table(&ports) })
}

fn stop_value(shared: &Shared, args: &Value) -> Result<Value> {
    let force = args["force"].as_bool().unwrap_or(false);
    let pid = number(args, "pid")?
        .map(|pid| i32::try_from(pid).map_err(|_| anyhow!("`pid` must be 2 to {}", i32::MAX)))
        .transpose()?;
    let port = number(args, "port")?
        .map(|port| u16::try_from(port).map_err(|_| anyhow!("a port is 0 to 65535")))
        .transpose()?;
    let started = number(args, "started_us")?;
    let (pid, started_us) = match port {
        Some(port) => {
            let (pid, started_us) = listener_on(&shared.current(false).ports, port, pid)
                .map_err(|error| anyhow!(error))?;
            // The snapshot may be a sample old: the port and the run must still match now.
            if !shared.listens(pid, port) {
                bail!(
                    "pid {pid} no longer listens on port {port}; nothing was stopped. Look \
                     again: toolcrab processes ports {port}"
                );
            }
            (pid, Some(started.unwrap_or(started_us)))
        }
        None => (pid.ok_or_else(|| anyhow!("name a pid or a port"))?, started),
    };
    let name = shared
        .stop(pid, started_us, force)
        .map_err(|reason| match (reason, port) {
            (Reason::Ended, Some(port)) => anyhow!(
                "pid {pid} is no longer the process that listened on port {port}; nothing was \
                 stopped. Look again: toolcrab processes ports {port}"
            ),
            (reason, _) => anyhow!(reason),
        })?;
    let words = toolcrab_ui::i18n::words();
    let (signal, sent) = (
        words.stop_signals[force as usize],
        words.stop_sent[force as usize],
    );
    let hint = if force {
        String::new()
    } else {
        format!(" If it keeps running, stop it with force: toolcrab processes stop {pid} --force")
    };
    Ok(json!({
        "pid": pid,
        "name": name,
        "signal": signal,
        "text": format!("{sent} {name} (pid {pid}).{hint}"),
    }))
}

impl Feature for ProcessesFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn needs(&self) -> Option<toolcrab_platform::Capability> {
        Some(toolcrab_platform::Capability::Processes)
    }

    /// Its own tests run it on any OS, with fakes.
    fn available(&self) -> bool {
        cfg!(test) || toolcrab_platform::capabilities().offers(self.needs())
    }

    fn name(&self) -> &'static str {
        "Processes"
    }

    fn description(&self) -> &'static str {
        "What listens on a port and what uses CPU or memory, with a safe Stop."
    }

    fn start(&mut self) -> Result<()> {
        self.sampler = Some(Sampler::start(self.shared.clone())?);
        Ok(())
    }

    fn stop(&mut self) {
        self.sampler = None;
    }

    fn commands(&self) -> Vec<CommandSpec> {
        specs()
    }

    fn prepare(&self, command: &Command) -> Option<Prepare> {
        let cpu = match command.name.as_str() {
            LIST => match command.args["sort"].as_str() {
                None => true,
                Some(text) => Sort::parse(text)? == Sort::Cpu,
            },
            PORTS => false,
            // A stop reads the lists as they are now, not a reading another call left.
            _ => return None,
        };
        if self.sampler.is_none() || self.shared.is_ready(cpu) {
            return None;
        }
        let shared = self.shared.clone();
        Some(Box::new(move || shared.warm(cpu)))
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        if self.sampler.is_none() {
            bail!("the processes feature is not running");
        }
        let args = &command.args;
        match command.name.as_str() {
            LIST => list_value(&self.shared, args),
            PORTS => Ok(ports_value(&self.shared, args)),
            STOP => stop_value(&self.shared, args),
            other => bail!("unknown command `{other}`"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stop_texts_warn_about_unsaved_work_and_ask_for_the_users_ok() {
        let setting = settings()
            .into_iter()
            .find(|spec| spec.key == "agent_stop")
            .unwrap();
        let stop = specs().into_iter().find(|spec| spec.name == STOP).unwrap();
        for description in [setting.description, stop.description.as_str()] {
            assert!(
                description.to_lowercase().contains("unsaved work"),
                "{description}"
            );
            assert!(description.contains("the user first"), "{description}");
        }
    }
    use service::tests::{FakeSource, ME};
    use toolcrab_core::Registry;
    use toolcrab_platform::{ListeningPort, Pid, StopMode};

    fn registry() -> (Registry, Arc<FakeSource>) {
        let (registry, _, source) = running();
        (registry, source)
    }

    fn running() -> (Registry, Arc<Shared>, Arc<FakeSource>) {
        let (shared, source) = service::tests::shared();
        let mut registry = Registry::default();
        registry.register(Box::new(ProcessesFeature::with_shared(shared.clone())));
        assert!(registry.sync(&|_| true).is_empty());
        (registry, shared, source)
    }

    fn reads(source: &FakeSource) -> usize {
        source.reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[test]
    fn a_list_prepared_on_a_worker_is_answered_without_reading_on_the_main_thread() {
        let (mut registry, shared, source) = running();
        let list = Command::new(LIST, json!({ "limit": 3 }));
        let prepare = registry.prepare(&list).expect("cold: a warm-up");
        std::thread::spawn(prepare).join().unwrap();
        assert_eq!(reads(&source), 2, "two readings for CPU, on the worker");
        assert!(!shared.is_sampling(), "the warm-up starts no sampler");
        assert!(registry.prepare(&list).is_none(), "now fresh");

        let listed = registry.dispatch(list).unwrap();
        // A one-off CPU reading sleeps only between its two readings: no reading, no sleep.
        assert_eq!(reads(&source), 2, "no reading on the main thread");
        assert_eq!(listed["sort"], "cpu");
        assert_eq!(listed["processes"].as_array().unwrap().len(), 3);
        assert!(listed["processes"][0]["cpu_percent"].is_number());
        assert!(listed["text"].is_string());

        let ports = Command::new(PORTS, json!({}));
        assert!(
            registry.prepare(&ports).is_none(),
            "the CPU reading serves ports too"
        );
        assert_eq!(
            run(&mut registry, PORTS, json!({})).unwrap()["ports"][0]["port"],
            3000
        );
        assert_eq!(reads(&source), 2);
    }

    #[test]
    fn which_calls_ask_for_a_warmup() {
        let (registry, shared, _) = running();
        let asks = |name: &str, args: Value| registry.prepare(&Command::new(name, args)).is_some();
        assert!(asks(LIST, json!({})));
        assert!(asks(LIST, json!({ "sort": "cpu" })));
        assert!(asks(LIST, json!({ "sort": "memory" })));
        assert!(!asks(LIST, json!({ "sort": "name" })), "refused anyway");
        assert!(asks(PORTS, json!({ "filter": "30" })));
        assert!(!asks(STOP, json!({ "port": 3000 })));
        assert!(!asks(STOP, json!({ "pid": 11 })));

        shared.recent(false);
        assert!(!asks(PORTS, json!({})) && !asks(LIST, json!({ "sort": "memory" })));
        assert!(asks(LIST, json!({})), "no CPU share yet");
        service::tests::age(&shared, toolcrab_core::lease::FRESH * 2);
        assert!(asks(PORTS, json!({})), "stale");
        shared.keep_sampling();
        assert!(!asks(LIST, json!({})), "the sampler runs");

        let (shared, _) = service::tests::shared();
        let stopped = ProcessesFeature::with_shared(shared);
        assert!(stopped.prepare(&Command::new(LIST, json!({}))).is_none());
    }

    fn run(registry: &mut Registry, name: &str, args: Value) -> Result<Value, String> {
        registry
            .dispatch(Command::new(name, args))
            .map_err(|error| error.message)
    }

    fn signals(source: &FakeSource) -> Vec<(Pid, StopMode)> {
        source.signals.lock().unwrap().clone()
    }

    #[test]
    fn list_sorts_limits_and_filters() {
        let (mut registry, _) = registry();
        let listed = run(&mut registry, LIST, json!({ "sort": "memory", "limit": 2 })).unwrap();
        let pids: Vec<i64> = listed["processes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["pid"].as_i64().unwrap())
            .collect();
        assert_eq!(pids, [ME as i64, 400], "the most memory first");
        assert!(listed["text"].as_str().unwrap().contains("toolcrab"));
        let node = run(&mut registry, LIST, json!({ "filter": "NODE" })).unwrap();
        assert_eq!(node["processes"].as_array().unwrap().len(), 2);
        assert!(
            node["processes"][0]["cpu_percent"].is_number(),
            "two readings for CPU"
        );
        assert!(run(&mut registry, LIST, json!({ "sort": "name" })).is_err());
        assert!(run(&mut registry, LIST, json!({ "limit": "many" })).is_err());
    }

    #[test]
    fn ports_lists_the_listeners_with_their_folder() {
        let (mut registry, _) = registry();
        let ports = run(&mut registry, PORTS, json!({})).unwrap();
        assert_eq!(ports["ports"][0]["port"], 3000);
        assert_eq!(ports["ports"][0]["folder"], "shop");
        let text = ports["text"].as_str().unwrap();
        assert!(text.contains("3000") && text.contains("8080"), "{text}");
        let filtered = run(&mut registry, PORTS, json!({ "filter": "80" })).unwrap();
        assert_eq!(filtered["ports"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn pids_outside_2_to_i32_max_are_refused_and_never_wrap_to_another_process() {
        use toolcrab_core::ErrorCode;
        let (mut registry, source) = registry();
        let code = |registry: &mut Registry, args: Value| {
            registry
                .dispatch(Command::new(STOP, args))
                .map_err(|error| (error.code, error.message))
        };
        // 2^32 + 11 wrapped to 11, the listener on port 3000.
        let wraps = 4_294_967_307_u64;
        for args in [
            json!({ "port": 3000, "pid": wraps }),
            json!({ "pid": wraps }),
            json!({ "pid": 2_147_483_648_u64 }),
            json!({ "port": 3000, "pid": 2_147_483_648_u64 }),
        ] {
            let (code, message) = code(&mut registry, args.clone()).unwrap_err();
            assert_eq!(code, ErrorCode::InvalidArgs, "{args}: {message}");
            assert!(message.contains("2147483647"), "{message}");
        }
        for pid in [
            json!(u64::MAX),
            json!(1),
            json!(0),
            json!(-1),
            json!(i64::MIN),
        ] {
            for args in [json!({ "pid": pid }), json!({ "port": 3000, "pid": pid })] {
                let (code, _) = code(&mut registry, args.clone()).unwrap_err();
                assert_eq!(code, ErrorCode::InvalidArgs, "{args}");
            }
        }
        // The largest pid passes the checks; it does not listen on the port.
        let (code_max, message) =
            code(&mut registry, json!({ "port": 3000, "pid": 2_147_483_647 })).unwrap_err();
        assert_eq!(code_max, ErrorCode::Failed);
        assert!(
            message.contains("pid 2147483647 does not listen on port 3000"),
            "{message}"
        );
        assert!(signals(&source).is_empty(), "nothing was signalled");
        // Pid 2, the smallest allowed, gets past the checks too.
        let (code_min, _) = code(&mut registry, json!({ "port": 3000, "pid": 2 })).unwrap_err();
        assert_eq!(code_min, ErrorCode::Failed);
        assert!(signals(&source).is_empty());
    }

    #[test]
    fn stop_by_port_with_one_listener_sends_sigterm() {
        let (mut registry, source) = registry();
        let stopped = run(&mut registry, STOP, json!({ "port": 3000 })).unwrap();
        assert_eq!(
            (stopped["pid"].as_i64(), stopped["signal"].as_str()),
            (Some(11), Some("SIGTERM"))
        );
        let text = stopped["text"].as_str().unwrap();
        assert!(text.starts_with("Sent SIGTERM to "), "{text}");
        assert!(
            text.contains(" (pid 11). ") && text.contains("--force"),
            "{text}"
        );
        assert_eq!(signals(&source), [(Pid(11), StopMode::AskToClose)]);
    }

    #[test]
    fn stop_by_port_with_no_listener_or_several_sends_nothing() {
        let (mut registry, source) = registry();
        assert!(run(&mut registry, STOP, json!({ "port": 9999 })).is_err());
        source.sockets.lock().unwrap().push(ListeningPort {
            port: 3000,
            address: "*".into(),
            pid: Pid(12),
        });
        let error = run(&mut registry, STOP, json!({ "port": 3000 })).unwrap_err();
        assert!(error.contains("11, 12"), "{error}");
        assert!(signals(&source).is_empty());
        run(
            &mut registry,
            STOP,
            json!({ "port": 3000, "pid": 12, "force": true }),
        )
        .unwrap();
        assert_eq!(signals(&source), [(Pid(12), StopMode::Force)]);
        assert!(run(&mut registry, STOP, json!({ "port": 70000 })).is_err());
    }

    fn stale_port_stop(change: impl FnOnce(&FakeSource)) -> (Result<Value>, Vec<(Pid, StopMode)>) {
        let (shared, source) = service::tests::shared();
        let before = service::tests::freeze(&shared);
        assert!(before.ports.iter().any(|p| p.port == 3000 && p.pid == 11));
        change(&source);
        assert_eq!(shared.current(false), before, "the snapshot is stale");
        let result = stop_value(&shared, &json!({ "port": 3000, "force": true }));
        (result, signals(&source))
    }

    #[test]
    fn stop_by_port_from_a_stale_snapshot_signals_the_listener_it_saw() {
        let (stopped, sent) = stale_port_stop(|_| {});
        assert_eq!(stopped.unwrap()["pid"], 11);
        assert_eq!(sent, [(Pid(11), StopMode::Force)]);
    }

    #[test]
    fn stop_by_port_refuses_a_pid_reused_by_another_process() {
        let (refused, sent) = stale_port_stop(|source| {
            let mut processes = source.processes.lock().unwrap();
            let node = processes.iter_mut().find(|p| p.pid == Pid(11)).unwrap();
            node.started_us += 1;
        });
        let message = format!("{:#}", refused.unwrap_err());
        assert!(
            message.contains("pid 11") && message.contains("port 3000"),
            "{message}"
        );
        assert!(message.contains("toolcrab processes ports"), "{message}");
        assert!(sent.is_empty(), "nothing signalled: {sent:?}");
    }

    #[test]
    fn stop_by_port_refuses_when_the_port_moved_to_another_pid() {
        let (refused, sent) = stale_port_stop(|source| {
            for socket in source.sockets.lock().unwrap().iter_mut() {
                if socket.port == 3000 {
                    socket.pid = Pid(12);
                }
            }
        });
        let message = format!("{:#}", refused.unwrap_err());
        assert!(
            message.contains("no longer listens on port 3000"),
            "{message}"
        );
        assert!(sent.is_empty(), "nothing signalled: {sent:?}");
    }

    #[test]
    fn stop_by_port_refuses_when_the_port_was_released() {
        let (refused, sent) = stale_port_stop(|source| {
            source.sockets.lock().unwrap().retain(|s| s.port != 3000);
        });
        let message = format!("{:#}", refused.unwrap_err());
        assert!(
            message.contains("no longer listens on port 3000"),
            "{message}"
        );
        assert!(sent.is_empty(), "nothing signalled: {sent:?}");
    }

    #[test]
    fn stop_by_port_refuses_a_listener_that_ended() {
        let (refused, sent) = stale_port_stop(|source| {
            source
                .processes
                .lock()
                .unwrap()
                .retain(|p| p.pid != Pid(11));
            source.sockets.lock().unwrap().retain(|s| s.pid != Pid(11));
        });
        assert!(refused.is_err());
        assert!(sent.is_empty(), "nothing signalled: {sent:?}");
    }

    #[test]
    fn stop_by_pid_refuses_what_may_not_be_stopped() {
        let (mut registry, source) = registry();
        for pid in [0, 1, ME, 400, 13, 77] {
            assert!(
                run(&mut registry, STOP, json!({ "pid": pid })).is_err(),
                "pid {pid}"
            );
        }
        assert!(
            run(&mut registry, STOP, json!({})).is_err(),
            "nothing named"
        );
        assert!(run(&mut registry, STOP, json!({ "pid": i64::MAX })).is_err());
        assert!(signals(&source).is_empty());
        let stopped = run(&mut registry, STOP, json!({ "pid": 12, "force": true })).unwrap();
        assert_eq!(stopped["signal"], "SIGKILL");
        let text = stopped["text"].as_str().unwrap();
        assert!(text.starts_with("Sent SIGKILL to "), "{text}");
        assert!(text.ends_with(" (pid 12)."), "no force hint: {text}");
        assert_eq!(signals(&source), [(Pid(12), StopMode::Force)]);
    }

    #[test]
    fn stop_by_pid_with_the_listed_start_time_stops_only_that_run() {
        use toolcrab_core::ErrorCode;
        let (mut registry, source) = registry();
        let listed = run(&mut registry, LIST, json!({ "filter": "12", "limit": 500 })).unwrap();
        let started = listed["processes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["pid"] == 12)
            .map(|row| row["started_us"].as_i64().unwrap())
            .unwrap();
        let ports = run(&mut registry, PORTS, json!({})).unwrap();
        assert!(
            ports["ports"][0]["started_us"].is_i64(),
            "ports give it too"
        );

        for wrong in [started + 1, started - 1, 0, -1, i64::MAX] {
            let error = run(
                &mut registry,
                STOP,
                json!({ "pid": 12, "started_us": wrong }),
            )
            .unwrap_err();
            assert!(error.contains("has ended"), "{wrong}: {error}");
        }
        assert!(signals(&source).is_empty(), "nothing signalled");

        for bad in [json!("soon"), json!(1.5), json!(true), json!([started])] {
            let error = registry
                .dispatch(Command::new(
                    STOP,
                    json!({ "pid": 12, "started_us": bad.clone() }),
                ))
                .unwrap_err();
            assert_eq!(
                error.code,
                ErrorCode::InvalidArgs,
                "{bad}: {}",
                error.message
            );
        }
        assert!(signals(&source).is_empty(), "nothing signalled");

        let stopped = run(
            &mut registry,
            STOP,
            json!({ "pid": 12, "started_us": started }),
        )
        .unwrap();
        assert_eq!(stopped["pid"], 12);
        assert_eq!(signals(&source), [(Pid(12), StopMode::AskToClose)]);
    }

    #[test]
    fn stop_by_port_with_another_start_time_sends_nothing() {
        let (mut registry, source) = registry();
        let ports = run(&mut registry, PORTS, json!({ "filter": "3000" })).unwrap();
        let started = ports["ports"][0]["started_us"].as_i64().unwrap();
        let error = run(
            &mut registry,
            STOP,
            json!({ "port": 3000, "started_us": started + 1 }),
        )
        .unwrap_err();
        assert!(error.contains("no longer the process"), "{error}");
        assert!(signals(&source).is_empty());
        run(
            &mut registry,
            STOP,
            json!({ "port": 3000, "started_us": started }),
        )
        .unwrap();
        assert_eq!(signals(&source), [(Pid(11), StopMode::AskToClose)]);
    }

    #[test]
    fn a_stopped_feature_answers_nothing() {
        let (shared, source) = service::tests::shared();
        let mut feature = ProcessesFeature::with_shared(shared);
        assert!(
            feature
                .handle(Command::new(STOP, json!({ "pid": 11 })))
                .is_err()
        );
        assert!(signals(&source).is_empty());
    }

    /// Reads this Mac (read only) and prints counts, port numbers and the read time, to
    /// compare with `/usr/sbin/lsof -iTCP -sTCP:LISTEN -nP`:
    /// `cargo test -p toolcrab_processes -- --ignored read_this_mac --nocapture`.
    #[test]
    #[ignore = "reads this Mac's processes for a manual comparison"]
    fn read_this_mac() {
        let shared = Shared::new(Box::new(SystemSource));
        let started = std::time::Instant::now();
        let snapshot = shared.current(false);
        let took = started.elapsed();
        let snapshot_cpu = shared.current(true);
        let ports: Vec<u16> = snapshot.ports.iter().map(|port| port.port).collect();
        let with_folder = snapshot
            .ports
            .iter()
            .filter(|port| port.folder().is_some())
            .count();
        let rows = rows(&snapshot_cpu.processes, true);
        let with_cpu = snapshot_cpu
            .processes
            .iter()
            .filter(|p| p.cpu_percent.is_some())
            .count();
        println!(
            "{} processes ({} with CPU), {} rows grouped, read in {took:?}; {} port entries ({} with a folder): {ports:?}",
            snapshot.processes.len(),
            with_cpu,
            rows.len(),
            snapshot.ports.len(),
            with_folder,
        );
        assert!(
            shared
                .me()
                .ancestors
                .unwrap()
                .iter()
                .all(|(pid, _)| *pid > 1)
        );
    }

    #[test]
    fn agents_may_not_stop_by_default() {
        let mut settings = toolcrab_core::Settings::default();
        assert!(
            !settings
                .section::<ProcessesSettings>(ID)
                .unwrap()
                .agent_stop
        );
        settings.set_key(ID, "agent_stop", true);
        assert!(
            settings
                .section::<ProcessesSettings>(ID)
                .unwrap()
                .agent_stop
        );
        assert_eq!(specs().len(), 3);
        assert!(specs()[2].description.contains("Unsaved work"));
    }
}
