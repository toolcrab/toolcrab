//! macOS: the CLI and `toolcrab mcp` never check in with LaunchServices. A process that asks
//! the window server anything (`NSScreen`, `NSApplication`) is checked in as a Dock app, and the
//! Dock shows a bouncing icon for it as long as it runs; an agent keeps `toolcrab mcp` running
//! for its whole session. A plain build checks in like the bundle does, so the built binary
//! shows it. `lsappinfo listen` reports each check-in with the process's pid.

#![cfg(target_os = "macos")]

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const EXE: &str = env!("CARGO_BIN_EXE_toolcrab");

/// Long enough for `lsappinfo listen` to subscribe, and for its last notice to arrive.
const SETTLE: Duration = Duration::from_secs(1);

#[test]
fn no_cli_or_mcp_process_checks_in_as_an_app() {
    let home = empty_home();
    let log = home.join("lsappinfo.txt");
    let mut listener = Listener {
        child: Command::new("lsappinfo")
            .args(["listen", "+all", "forever"])
            .stdout(File::create(&log).expect("a listener log"))
            .stderr(Stdio::null())
            .spawn()
            .expect("lsappinfo starts"),
        home: home.clone(),
    };
    std::thread::sleep(SETTLE);

    let mut pids = Vec::new();
    // `clipboard list` finds no app in the empty home: a one-shot command that fails.
    for args in [
        &["--version"][..],
        &["--help"],
        &["doctor"],
        &["doctor", "--json"],
        &["report", "--print"],
        &["clipboard", "list"],
        &["mcp", "--unknown"],
    ] {
        let child = command(&home, args)
            .stdin(Stdio::null())
            .spawn()
            .expect("starts");
        pids.push((args.join(" "), finish(child)));
    }
    for full in [false, true] {
        let pid = serve_mcp(&home, full);
        pids.push((format!("mcp full={full}"), pid));
    }

    std::thread::sleep(SETTLE);
    listener.stop();
    let notices = std::fs::read_to_string(&log).expect("the listener log");
    let checked_in: Vec<&str> = pids
        .iter()
        .filter(|(_, pid)| names_pid(&notices, *pid))
        .map(|(args, _)| args.as_str())
        .collect();
    assert!(
        checked_in.is_empty(),
        "checked in with LaunchServices (a Dock icon): {checked_in:?}"
    );
}

/// Runs `toolcrab mcp` through the handshake, the tool list and a tool call (which finds no
/// app), checks it is not checked in while it still runs, and returns its pid.
fn serve_mcp(home: &Path, full: bool) -> u32 {
    let mut args = vec!["mcp", "--agent", "probe"];
    if full {
        args.push("--full");
    }
    let mut child = command(home, &args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("toolcrab mcp starts");
    let pid = child.id();
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));
    let tool = if full {
        "clipboard_list"
    } else {
        "list_commands"
    };
    for request in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"probe","version":"1"}}}"#.to_string(),
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#.to_string(),
        format!(r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"{tool}","arguments":{{}}}}}}"#),
    ] {
        writeln!(stdin, "{request}").expect("a request");
        stdin.flush().expect("sent");
        if request.contains(r#""id""#) {
            let mut answer = String::new();
            stdout.read_line(&mut answer).expect("an answer");
            assert!(answer.contains(r#""jsonrpc""#), "answer: {answer:?}");
        }
    }
    let found = Command::new("lsappinfo")
        .arg("find")
        .arg(format!("pid={pid}"))
        .output()
        .expect("lsappinfo find");
    let found = String::from_utf8_lossy(&found.stdout);
    assert!(
        found.trim().is_empty(),
        "running toolcrab mcp is checked in: {found}"
    );
    drop(stdin);
    finish(child)
}

/// `toolcrab <args>` with its folders in `home`, so it reads no real config, writes no real
/// log and reaches no running app.
fn command(home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(EXE);
    command
        .args(args)
        .env("HOME", home)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// Waits for `child` to exit and returns its pid.
fn finish(mut child: Child) -> u32 {
    let pid = child.id();
    child.wait().expect("exits");
    pid
}

/// Whether a LaunchServices notice in `notices` is about process `pid` (`"pid"=<pid>`).
fn names_pid(notices: &str, pid: u32) -> bool {
    let needle = format!("\"pid\"={pid}");
    notices.match_indices(&needle).any(|(at, _)| {
        !notices[at + needle.len()..]
            .chars()
            .next()
            .is_some_and(|next| next.is_ascii_digit())
    })
}

/// `lsappinfo listen`, stopped and its `home` removed also when the test fails.
struct Listener {
    child: Child,
    home: PathBuf,
}

impl Listener {
    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn empty_home() -> PathBuf {
    let home = std::env::temp_dir().join(format!("toolcrab-no-dock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("a home folder");
    home
}

#[test]
fn a_pid_is_found_only_as_a_whole_number() {
    let notices = r#"dataRef={ "LSASN"=ASN:0x0-0x1:, "pid"=60241 } x"#;
    assert!(names_pid(notices, 60241));
    assert!(!names_pid(notices, 6024));
    assert!(!names_pid(notices, 602411));
    assert!(!names_pid("", 1));
}
