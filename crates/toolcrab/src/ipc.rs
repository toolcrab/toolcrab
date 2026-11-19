//! Connects the IPC socket server to the feature registry and the settings commands on the
//! main thread.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Global};
use serde_json::Value;
use toolcrab_core::{Caller, Command, CommandError, ErrorCode};
use toolcrab_ipc::{Handler, Server};

/// How long a socket thread waits for the main thread to run a command.
const MAIN_THREAD_TIMEOUT: Duration = Duration::from_secs(10);

/// Where the app listens: `<app data>/toolcrab.sock`.
pub fn socket_path() -> anyhow::Result<PathBuf> {
    Ok(toolcrab_platform::app_data_dir()?.join("toolcrab.sock"))
}

/// The running server; taken out (and so stopped) when the app quits.
struct IpcServer(Option<Server>);

impl Global for IpcServer {}

type Reply = std_mpsc::Sender<Result<Value, CommandError>>;

/// Starts the socket server. Commands are queued, with their caller, to a main-thread task
/// that runs them with `settings_commands::dispatch` through `agent_log::dispatch`. Fails with
/// `toolcrab_ipc::AlreadyRunning` if another instance is listening.
pub fn start(cx: &mut App) -> anyhow::Result<()> {
    // Features may only be touched on the main thread, so socket threads send each command
    // here together with a channel for the answer.
    let (sender, mut requests) = mpsc::unbounded::<(Command, Caller, Reply)>();
    let handler: Handler = Arc::new(move |command, caller| {
        let (reply, answer) = std_mpsc::channel();
        sender
            .unbounded_send((command, caller, reply))
            .map_err(|_| CommandError::new(ErrorCode::Unavailable, "toolcrab is shutting down"))?;
        answer.recv_timeout(MAIN_THREAD_TIMEOUT).map_err(|_| {
            CommandError::new(ErrorCode::Unavailable, "toolcrab did not answer in time")
        })?
    });
    let server = Server::start(&socket_path()?, handler)?;

    cx.spawn(async move |cx| {
        while let Some((command, caller, reply)) = requests.next().await {
            if command.name == toolcrab_color::PICK {
                // The loupe must not sample our own panels.
                cx.update(crate::color::close_panels);
                cx.background_executor()
                    .timer(toolcrab_color::PANEL_CLOSE_DELAY)
                    .await;
            }
            let result = cx.update(|cx| crate::agent_log::dispatch(command, caller, cx));
            let _ = reply.send(result);
        }
    })
    .detach();

    cx.set_global(IpcServer(Some(server)));
    cx.on_app_quit(|cx| {
        cx.global_mut::<IpcServer>().0.take();
        async {}
    })
    .detach();
    Ok(())
}
