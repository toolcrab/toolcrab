//! `toolcrab claude-status-line` and `toolcrab claude-hook`, which Claude Code runs once the
//! bridge is installed (`agents::status_bridge`). Both read Claude Code's JSON on stdin, send
//! what the Agents tab shows to the running app within `SEND_TIMEOUT` (nothing when it does not
//! run: they never start it) and exit 0 whatever happens. The status line then prints the
//! user's own status line (kept in `SAVED_FILE`, run with the same stdin) unchanged, else
//! `claude::status_line`; the hook prints nothing, as Claude Code adds a SessionStart hook's
//! output to the conversation.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use toolcrab_ipc::Request;

use crate::agent_hub::claude::{self, Event};
use crate::agents::Os;
use crate::agents::status_bridge::{self, HOOK_ARG, SAVED_FILE, STATUS_LINE_ARG};

/// How long the app may take to take a report; the status line must not wait longer.
const SEND_TIMEOUT: Duration = Duration::from_millis(150);
/// More stdin than this is not Claude Code's: read no further.
const MAX_INPUT: u64 = 4 << 20;

/// Whether `arg` is one of the bridge's subcommands.
pub fn handles(arg: &str) -> bool {
    arg == STATUS_LINE_ARG || arg == HOOK_ARG
}

/// Runs subcommand `arg`; the exit code, always 0.
pub fn run(arg: &str) -> i32 {
    let mut input = Vec::new();
    let _ = std::io::stdin().take(MAX_INPUT).read_to_end(&mut input);
    if arg == HOOK_ARG {
        if let Some(event) = claude::from_hook(&input) {
            send(&event);
        }
        return 0;
    }
    let event = claude::from_status_line(&input);
    if let Some(event) = &event {
        send(event);
    }
    let text = match own_status_line() {
        Some(line) => run_own(&line, &input),
        None => event
            .map(|event| claude::status_line(&event))
            .filter(|line| !line.is_empty())
            .map(|line| format!("{line}\n").into_bytes())
            .unwrap_or_default(),
    };
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(&text);
    let _ = out.flush();
    0
}

/// Hands `event` to the running app; silent when it does not run or answer in time.
fn send(event: &Event) {
    let Ok(args) = serde_json::to_value(event) else {
        return;
    };
    if let Ok(endpoint) = crate::ipc::endpoint() {
        let _ = toolcrab_ipc::send_within(
            &endpoint,
            &Request::new(claude::REPORT, args),
            SEND_TIMEOUT,
        );
    }
}

/// The user's status line command the bridge took over.
fn own_status_line() -> Option<String> {
    let saved = toolcrab_platform::app_dirs().ok()?.data.join(SAVED_FILE);
    status_bridge::saved_command(&std::fs::read_to_string(saved).ok()?)
}

/// The shells to run the user's status line with, in order: `sh` as Claude Code uses, and on
/// Windows Git Bash (where Claude Code finds it) before PowerShell.
fn shells(os: Os, env: impl Fn(&str) -> Option<String>) -> Vec<(String, &'static [&'static str])> {
    const C: &[&str] = &["-c"];
    match os {
        Os::Mac | Os::Linux => vec![("sh".into(), C)],
        Os::Windows => env("CLAUDE_CODE_GIT_BASH_PATH")
            .into_iter()
            .chain(env("ProgramFiles").map(|dir| format!(r"{dir}\Git\bin\bash.exe")))
            .map(|bash| (bash, C))
            .chain([("powershell".into(), &["-NoProfile", "-Command"][..])])
            .collect(),
    }
}

/// What `line` prints with `input` on its stdin; nothing when no shell starts.
fn run_own(line: &str, input: &[u8]) -> Vec<u8> {
    for (shell, flags) in shells(Os::CURRENT, |name| std::env::var(name).ok()) {
        let mut command = Command::new(&shell);
        command
            .args(flags)
            .arg(line)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        toolcrab_platform::no_console_window(&mut command);
        let Ok(mut child) = command.spawn() else {
            continue;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let input = input.to_vec();
            std::thread::spawn(move || {
                let _ = stdin.write_all(&input);
            });
        }
        return child
            .wait_with_output()
            .map(|output| output.stdout)
            .unwrap_or_default();
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_own_status_line_runs_in_sh_or_on_windows_git_bash_before_powershell() {
        let none = |_: &str| None;
        let names = |shells: Vec<(String, &[&str])>| -> Vec<String> {
            shells.into_iter().map(|(shell, _)| shell).collect()
        };
        assert_eq!(names(shells(Os::Mac, none)), ["sh"]);
        assert_eq!(names(shells(Os::Linux, none)), ["sh"]);
        assert_eq!(names(shells(Os::Windows, none)), ["powershell"]);
        let set = |name: &str| match name {
            "CLAUDE_CODE_GIT_BASH_PATH" => Some(r"D:\Git\bin\bash.exe".to_string()),
            "ProgramFiles" => Some(r"C:\Program Files".to_string()),
            _ => None,
        };
        assert_eq!(
            names(shells(Os::Windows, set)),
            [
                r"D:\Git\bin\bash.exe",
                r"C:\Program Files\Git\bin\bash.exe",
                "powershell"
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_own_status_line_gets_the_same_stdin_and_its_output_is_kept() {
        let out = run_own("read -r line; printf 'got %s' \"$line\"", b"{\"a\":1}\n");
        assert_eq!(out, b"got {\"a\":1}");
        assert!(run_own("exit 3", b"").is_empty());
    }

    #[test]
    fn only_the_two_subcommands_are_handled() {
        assert!(handles("claude-status-line"));
        assert!(handles("claude-hook"));
        assert!(!handles("mcp"));
        assert!(!handles("claude"));
    }
}
