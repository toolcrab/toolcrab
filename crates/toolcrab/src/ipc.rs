//! Connects the IPC socket server to the feature registry and the settings commands on the
//! main thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Global};
use serde_json::{Map, Value};
use toolcrab_core::{Caller, CallerId, Command, CommandError, ErrorCode};
use toolcrab_ipc::{Endpoint, Handler, Request, Server};

/// How long a socket thread waits for the main thread to run a command.
const MAIN_THREAD_TIMEOUT: Duration = Duration::from_secs(10);

/// Where the app listens: the socket `<runtime dir>/toolcrab.sock`, or the current user's
/// named pipe `\\.\pipe\toolcrab-<user SID>` where there is no runtime dir.
pub fn endpoint() -> anyhow::Result<Endpoint> {
    Ok(match toolcrab_platform::app_dirs()?.runtime {
        Some(dir) => Endpoint::UnixPath(dir.join("toolcrab.sock")),
        None => Endpoint::user_pipe("toolcrab")?,
    })
}

/// The running server; taken out (and so stopped) by [`stop`].
struct IpcServer(Option<Server>);

impl Global for IpcServer {}

type Reply = std_mpsc::Sender<Result<Value, CommandError>>;

/// Who got to a queued command first: the main thread starting it, or the socket thread
/// giving up on it after [`MAIN_THREAD_TIMEOUT`]. Shared by both threads.
#[derive(Default)]
struct Ticket(AtomicU8);

const QUEUED: u8 = 0;
const STARTED: u8 = 1;
const ABANDONED: u8 = 2;

impl Ticket {
    /// Main thread, before running the command: false when the client already gave up, so
    /// the command must be skipped.
    fn start(&self) -> bool {
        self.0
            .compare_exchange(QUEUED, STARTED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Socket thread, on timeout: the error for the client. A command not started yet will
    /// never run; one already started may still complete.
    fn abandon(&self) -> CommandError {
        let state = self
            .0
            .compare_exchange(QUEUED, ABANDONED, Ordering::AcqRel, Ordering::Acquire);
        let message = match state {
            Ok(_) | Err(ABANDONED) => {
                "toolcrab did not answer in time, so the command was not run and will not run; \
                 it is safe to send it again"
            }
            Err(_) => {
                "toolcrab did not finish the command in time; it is still running and may \
                 complete, so check its result before sending it again"
            }
        };
        CommandError::new(ErrorCode::Unavailable, message)
    }
}

/// Starts the socket server. Commands are queued, with their caller, to a main-thread task that
/// runs them one at a time through [`crate::agent_log::dispatch`]. A permitted command's cold
/// reading ([`toolcrab_core::Feature::prepare`]) runs on the background executor first. Fails with
/// [`toolcrab_ipc::AlreadyRunning`] if another instance is listening.
///
/// Decision record: `docs/adr/0051-agent-facing-commands.md`.
/// Decision record: `docs/adr/0062-main-thread-boundary.md`.
pub fn start(cx: &mut App) -> anyhow::Result<()> {
    let (sender, mut requests) = mpsc::unbounded::<(Command, CallerId, Reply, Arc<Ticket>)>();
    let handler: Handler = Arc::new(move |command, caller| {
        let (reply, answer) = std_mpsc::channel();
        let ticket = Arc::new(Ticket::default());
        sender
            .unbounded_send((command, caller, reply, ticket.clone()))
            .map_err(|_| CommandError::new(ErrorCode::Unavailable, "toolcrab is shutting down"))?;
        match answer.recv_timeout(MAIN_THREAD_TIMEOUT) {
            Ok(result) => result,
            Err(_) => {
                let error = ticket.abandon();
                answer.try_recv().unwrap_or(Err(error))
            }
        }
    });
    let server = Server::start(&endpoint()?, handler)?;

    cx.spawn(async move |cx| {
        while let Some((command, caller, reply, ticket)) = requests.next().await {
            if !ticket.start() {
                continue;
            }
            if let Some(delay) = clear_screen_delay(&command.name)
                && cx.update(|cx| {
                    crate::agent_log::permitted(&command.name, &command.args, &caller, cx)
                })
            {
                cx.update(crate::features::close_panels);
                cx.background_executor().timer(delay).await;
            }
            let prepare = cx.update(|cx| {
                crate::agent_log::permitted(&command.name, &command.args, &caller, cx)
                    .then(|| cx.global::<crate::features::Features>().0.prepare(&command))
                    .flatten()
            });
            if let Some(prepare) = prepare {
                cx.background_executor()
                    .spawn(async move { prepare() })
                    .await;
            }
            let result = cx.update(|cx| answer(command, caller, cx));
            let _ = reply.send(result);
        }
    })
    .detach();

    cx.set_global(IpcServer(Some(server)));
    Ok(())
}

/// Stops the socket server, so a new instance can start; at quit, call it last, once the features
/// have stopped. Does nothing when no server runs.
pub fn stop(cx: &mut App) {
    if cx.has_global::<IpcServer>() {
        cx.global_mut::<IpcServer>().0.take();
    }
}

/// How long the answer of a command that ends the app has to reach its caller.
const ANSWER_FIRST: Duration = Duration::from_millis(200);

/// Runs `end` once the answer of the command that is handled now had time to reach its caller.
///
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
pub fn after_the_answer(cx: &mut App, end: impl FnOnce(&mut App) + 'static) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(ANSWER_FIRST).await;
        cx.update(end);
    })
    .detach();
}

/// How long a start after an update waits for the instance it replaces to quit: its features
/// stop before it frees the socket, and a start that gave up too early would leave no app.
pub const AFTER_UPDATE_WAIT: Duration = Duration::from_secs(60);
/// The pause between two tries of [`start_when_free`].
const FREE_POLL: Duration = Duration::from_millis(200);

/// How long `start` waits for a running instance to quit ([`start_when_free`]): only a start
/// after an update does; any other start finds the running app at once.
pub fn free_wait(start: crate::cli::Start) -> Duration {
    match start {
        crate::cli::Start::AfterUpdate => AFTER_UPDATE_WAIT,
        crate::cli::Start::Window | crate::cli::Start::Background => Duration::ZERO,
    }
}

/// Runs `start` again while another instance still answers ([`toolcrab_ipc::AlreadyRunning`]),
/// pausing with `pause`, until `wait` has passed by `now`; the last error, or the first other one,
/// is given back as it came.
pub fn start_when_free<T>(
    mut start: impl FnMut() -> anyhow::Result<T>,
    now: impl Fn() -> Instant,
    mut pause: impl FnMut(Duration),
    wait: Duration,
) -> anyhow::Result<T> {
    let deadline = now() + wait;
    loop {
        match start() {
            Err(error) if error.is::<toolcrab_ipc::AlreadyRunning>() && now() < deadline => {
                pause(FREE_POLL);
            }
            done => return done,
        }
    }
}

/// How a GUI start ends whose [`start`] failed with `error`: the exit status and the
/// message for stderr. When the app already runs, `raise` asks it to show its main window
/// (on Home), so a second launch (app grid, dock, terminal) shows the running app.
pub fn second_start_exit(
    error: &anyhow::Error,
    raise: impl FnOnce() -> anyhow::Result<()>,
) -> (i32, Option<String>) {
    if !error.is::<toolcrab_ipc::AlreadyRunning>() {
        return (crate::cli::EXIT_COMMAND_ERROR, Some(format!("{error:#}")));
    }
    match raise() {
        Ok(()) => (crate::cli::EXIT_OK, None),
        Err(raise_error) => (
            crate::cli::EXIT_COMMAND_ERROR,
            Some(format!(
                "{error:#}, but it did not open its window: {raise_error:#}"
            )),
        ),
    }
}

/// Asks the running app to show its main window on Home, as every start opens it.
pub fn raise_running() -> anyhow::Result<()> {
    let response = toolcrab_ipc::send(&endpoint()?, &start_request())?;
    if response.ok {
        return Ok(());
    }
    let message = response.error.map_or_else(
        || "it answered with an error but no message".to_string(),
        |error| error.message,
    );
    anyhow::bail!(message)
}

/// The `window.open` a second start sends to the running app.
fn start_request() -> Request {
    let mut args = Map::new();
    args.insert("tool".into(), crate::home::ID.into());
    Request::new(crate::ui_commands::WINDOW_OPEN, Value::Object(args))
}

/// Where a command that came over the socket goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// A Claude Code report from Toolcrab's own program: to the agent hub.
    Report,
    /// A Claude Code report from any other caller: refused without asking, logging or a notice.
    Drop,
    /// Everything else: through the agents' permission ([`crate::agent_log::dispatch`]).
    Dispatch,
}

fn route(name: &str, caller: Caller) -> Route {
    match (name == crate::agent_hub::claude::REPORT, caller) {
        (true, Caller::Cli) => Route::Report,
        (true, _) => Route::Drop,
        (false, _) => Route::Dispatch,
    }
}

/// Runs `command` from `caller` where [`route`] sends it.
fn answer(command: Command, caller: CallerId, cx: &mut App) -> Result<Value, CommandError> {
    match route(&command.name, caller.kind) {
        Route::Report => crate::agent_hub::receive(command.args, cx),
        Route::Drop => {
            log::debug!("a Claude Code report from another program was dropped");
            Err(CommandError::new(
                ErrorCode::InvalidArgs,
                "only Toolcrab's own program sends Claude Code reports",
            ))
        }
        Route::Dispatch => crate::agent_log::dispatch(command, caller, cx),
    }
}

/// How long after closing the app's panels a call of `name` runs, when its spec declares it
/// needs a screen without them ([`toolcrab_core::CommandSpec::clears_screen`]).
fn clear_screen_delay(name: &str) -> Option<Duration> {
    crate::settings_commands::declared(name)?.rules.clear_screen
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Runs `start_when_free` on a clock that only `pause` moves, against an instance that
    /// quits after `free_after` (never: `None`) or a start that fails with another error
    /// (`broken`). Gives the result, the tries and the time taken.
    fn wait_for(free_after: Option<Duration>, broken: bool) -> (anyhow::Result<()>, u32, Duration) {
        waited(crate::cli::Start::AfterUpdate, free_after, broken)
    }

    /// `wait_for` for a start of kind `start`.
    fn waited(
        start: crate::cli::Start,
        free_after: Option<Duration>,
        broken: bool,
    ) -> (anyhow::Result<()>, u32, Duration) {
        let origin = Instant::now();
        let clock = Cell::new(origin);
        let tries = Cell::new(0);
        let result = start_when_free(
            || {
                tries.set(tries.get() + 1);
                let elapsed = clock.get() - origin;
                match free_after {
                    _ if broken => anyhow::bail!("cannot bind"),
                    Some(after) if elapsed >= after => Ok(()),
                    _ => Err(toolcrab_ipc::AlreadyRunning.into()),
                }
            },
            || clock.get(),
            |pause| clock.set(clock.get() + pause),
            free_wait(start),
        );
        (result, tries.get(), clock.get() - origin)
    }

    #[test]
    fn a_start_after_an_update_waits_for_the_old_instance_to_quit() {
        let (result, tries, took) = wait_for(Some(Duration::ZERO), false);
        assert!(result.is_ok());
        assert_eq!((tries, took), (1, Duration::ZERO), "free at once: no wait");

        let (result, tries, took) = wait_for(Some(Duration::from_millis(500)), false);
        assert!(result.is_ok());
        assert_eq!((tries, took), (4, Duration::from_millis(600)));

        let (result, _, took) = wait_for(Some(AFTER_UPDATE_WAIT), false);
        assert!(
            result.is_ok(),
            "an instance gone right at the deadline is caught"
        );
        assert_eq!(took, AFTER_UPDATE_WAIT);
    }

    #[test]
    fn a_start_after_an_update_gives_up_after_the_wait_or_at_another_error() {
        let (result, tries, took) = wait_for(None, false);
        assert!(result.unwrap_err().is::<toolcrab_ipc::AlreadyRunning>());
        assert_eq!(took, AFTER_UPDATE_WAIT, "no longer than the wait");
        assert_eq!(tries, 301);

        let (result, _, _) = wait_for(Some(AFTER_UPDATE_WAIT + FREE_POLL), false);
        assert!(result.is_err(), "too late");

        let (result, tries, took) = wait_for(None, true);
        assert_eq!(result.unwrap_err().to_string(), "cannot bind");
        assert_eq!((tries, took), (1, Duration::ZERO), "not retried");
    }

    #[test]
    fn a_start_after_an_update_outwaits_an_old_instance_still_stopping_its_features() {
        let (result, _, took) = wait_for(Some(Duration::from_secs(30)), false);
        assert!(result.is_ok(), "still answering at 10 s, gone at 30 s");
        assert_eq!(took, Duration::from_secs(30));
        assert!(AFTER_UPDATE_WAIT >= Duration::from_secs(60));
    }

    #[test]
    fn any_other_start_tries_once_and_leaves_the_running_app_to_answer() {
        for start in [crate::cli::Start::Window, crate::cli::Start::Background] {
            let (result, tries, took) = waited(start, None, false);
            assert!(result.unwrap_err().is::<toolcrab_ipc::AlreadyRunning>());
            assert_eq!((tries, took), (1, Duration::ZERO), "{start:?}: no wait");
            let (result, tries, _) = waited(start, Some(Duration::ZERO), false);
            assert!(result.is_ok());
            assert_eq!(tries, 1, "{start:?}: free at once");
        }
    }

    #[test]
    fn a_second_start_asks_the_running_app_for_its_window_and_exits_ok() {
        let mut asked = 0;
        let exit = second_start_exit(&toolcrab_ipc::AlreadyRunning.into(), || {
            asked += 1;
            Ok(())
        });
        assert_eq!(exit, (crate::cli::EXIT_OK, None));
        assert_eq!(asked, 1);
    }

    #[test]
    fn a_second_start_opens_the_running_app_on_home() {
        let request = start_request();
        assert_eq!(request.command, crate::ui_commands::WINDOW_OPEN);
        assert_eq!(request.args, serde_json::json!({ "tool": crate::home::ID }));
    }

    #[test]
    fn a_second_start_whose_request_fails_exits_with_both_reasons() {
        let error = anyhow::Error::from(toolcrab_ipc::AlreadyRunning).context("cannot listen");
        let (code, message) = second_start_exit(&error, || anyhow::bail!("no answer in time"));
        assert_eq!(code, crate::cli::EXIT_COMMAND_ERROR);
        let message = message.unwrap();
        assert!(message.contains("toolcrab is already running"), "{message}");
        assert!(message.ends_with("no answer in time"), "{message}");
    }

    #[test]
    fn another_start_failure_asks_nothing_and_exits_with_its_error() {
        let error = anyhow::anyhow!("no runtime dir");
        let exit = second_start_exit(&error, || panic!("must not ask a running app"));
        assert_eq!(
            exit,
            (
                crate::cli::EXIT_COMMAND_ERROR,
                Some("no runtime dir".into())
            )
        );
    }

    #[test]
    fn only_the_colour_pick_clears_the_screen_and_waits_the_panels_out() {
        assert_eq!(
            clear_screen_delay(toolcrab_color::PICK),
            Some(toolcrab_color::PANEL_CLOSE_DELAY)
        );
        let mut names: Vec<String> = crate::all_features()
            .features
            .iter()
            .flat_map(|feature| feature.commands())
            .chain(crate::settings_commands::app_specs())
            .map(|spec| spec.name)
            .collect();
        names.extend(["unknown.command".into(), "".into()]);
        let clearing: Vec<&str> = names
            .iter()
            .filter(|name| clear_screen_delay(name).is_some())
            .map(String::as_str)
            .collect();
        assert_eq!(clearing, [toolcrab_color::PICK]);
    }

    #[test]
    fn command_abandoned_before_it_starts_is_skipped_and_the_error_says_it_did_not_run() {
        let ticket = Ticket::default();
        let error = ticket.abandon();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert!(
            error.message.contains("was not run and will not run"),
            "{}",
            error.message
        );
        assert!(!ticket.start(), "a late main thread must skip it");
        assert!(!ticket.start(), "and keep skipping it");
    }

    #[test]
    fn command_started_before_the_timeout_runs_and_the_error_says_the_result_is_unknown() {
        let ticket = Ticket::default();
        assert!(ticket.start());
        let error = ticket.abandon();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert!(error.message.contains("may complete"), "{}", error.message);
        assert!(
            error.message.contains("check its result"),
            "{}",
            error.message
        );
        assert!(
            !error.message.contains("safe to send it again"),
            "{}",
            error.message
        );
    }

    #[test]
    fn ticket_starts_once() {
        let ticket = Ticket::default();
        assert!(ticket.start());
        assert!(!ticket.start());
    }

    #[cfg(unix)]
    #[gpui::test]
    fn stop_frees_the_socket_for_the_next_instance(cx: &mut gpui::TestAppContext) {
        let dir = toolcrab_core::testing::TempDir::new("ipc-stop");
        let endpoint = Endpoint::UnixPath(dir.join("t.sock"));
        let handler: Handler = Arc::new(|_, _| Ok(Value::Null));
        cx.update(|cx| {
            stop(cx);
            let server = Server::start(&endpoint, handler.clone()).unwrap();
            cx.set_global(IpcServer(Some(server)));
            let Err(taken) = Server::start(&endpoint, handler.clone()) else {
                panic!("a second server started beside the first");
            };
            assert!(taken.is::<toolcrab_ipc::AlreadyRunning>(), "{taken:#}");
            stop(cx);
            assert!(cx.global::<IpcServer>().0.is_none());
            stop(cx);
            Server::start(&endpoint, handler).expect("the socket is free");
        });
    }

    #[gpui::test]
    fn what_ends_the_app_runs_only_after_the_answer_had_its_time(cx: &mut gpui::TestAppContext) {
        let ended = std::rc::Rc::new(Cell::new(0));
        let end = ended.clone();
        cx.update(|cx| after_the_answer(cx, move |_| end.set(end.get() + 1)));
        cx.run_until_parked();
        cx.executor()
            .advance_clock(ANSWER_FIRST - Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(ended.get(), 0, "the caller still reads");
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(ended.get(), 1);
    }

    #[test]
    fn a_claude_code_report_reaches_the_hub_only_from_toolcrabs_own_program() {
        use crate::agent_hub::claude::REPORT;
        assert_eq!(route(REPORT, Caller::Cli), Route::Report);
        assert_eq!(route(REPORT, Caller::Mcp), Route::Drop);
    }

    #[test]
    fn every_other_command_goes_through_the_agents_permission_as_before() {
        let near_misses = [
            "agent_hub.claude_report ",
            " agent_hub.claude_report",
            "AGENT_HUB.CLAUDE_REPORT",
            "agent_hub.claude_report.x",
            "agent_hub.claude_repor",
            "agent_hub",
            "",
            crate::ui_commands::WINDOW_OPEN,
            toolcrab_core::COMMANDS_COMMAND,
        ];
        for name in near_misses {
            for caller in [Caller::Cli, Caller::Mcp] {
                assert_eq!(route(name, caller), Route::Dispatch, "{name:?} {caller:?}");
            }
        }
    }

    #[gpui::test]
    fn a_report_from_another_program_asks_nothing_and_logs_nothing(cx: &mut gpui::TestAppContext) {
        let command = Command::new(
            crate::agent_hub::claude::REPORT,
            serde_json::json!({ "session_id": "s" }),
        );
        let unnamed = CallerId {
            kind: Caller::Mcp,
            agent: None,
        };
        cx.update(|cx| {
            let error = answer(command, unnamed, cx).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidArgs);
            assert!(!error.message.starts_with("Refused:"), "{}", error.message);
            assert!(
                cx.try_global::<crate::agents::permission::Questions>()
                    .is_none()
            );
            assert!(crate::agent_log::recent_labels(usize::MAX, cx).is_empty());
        });
    }

    #[test]
    fn second_abandon_keeps_saying_not_run() {
        let ticket = Ticket::default();
        ticket.abandon();
        assert!(ticket.abandon().message.contains("will not run"));
    }

    #[test]
    fn start_and_abandon_racing_on_threads_agree() {
        for _ in 0..200 {
            let ticket = Arc::new(Ticket::default());
            let other = ticket.clone();
            let main = std::thread::spawn(move || other.start());
            let error = ticket.abandon();
            let started = main.join().unwrap();
            assert_eq!(
                started,
                error.message.contains("may complete"),
                "{}",
                error.message
            );
        }
    }
}
