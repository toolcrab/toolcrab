//! The OS-neutral parts of starting helper programs: launching without waiting, guarding a
//! child for its whole life, and what revealing a path in the file manager means.

use std::path::Path;
use std::process::{Child, Command};

use crate::AwakeGuard;

/// Starts `command` without waiting; a small thread waits for it so no zombie process stays,
/// and reports a failure on stderr, naming the program by its file name.
pub fn spawn_and_reap(mut command: Command) -> anyhow::Result<()> {
    let name = program_name(&command);
    let mut child = command.spawn()?;
    std::thread::Builder::new()
        .name(format!("toolcrab-{name}"))
        .spawn(move || match child.wait() {
            Ok(status) if status.success() => {}
            Ok(status) => eprintln!("toolcrab: `{name}` ended with {status}"),
            Err(error) => eprintln!("toolcrab: cannot wait for `{name}`: {error}"),
        })?;
    Ok(())
}

/// Runs `command` (stdout and stderr piped) and gives its output once it ends; past `timeout`
/// the child is killed and reaped and this is an error.
#[cfg(any(test, target_os = "linux"))]
pub(crate) fn output_within(
    mut command: Command,
    timeout: std::time::Duration,
) -> anyhow::Result<std::process::Output> {
    use std::io::Read;
    use std::process::Stdio;

    use anyhow::Context;

    let name = program_name(&command);
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot start `{name}`"))?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let mut guard = ChildGuard(child);
    let (sender, output) = std::sync::mpsc::sync_channel(1);
    let reader = std::thread::Builder::new()
        .name(format!("toolcrab-{name}"))
        .spawn(move || {
            fn all(pipe: Option<impl Read>) -> Vec<u8> {
                let mut bytes = Vec::new();
                if let Some(mut pipe) = pipe {
                    let _ = pipe.read_to_end(&mut bytes);
                }
                bytes
            }
            let _ = sender.send((all(stdout), all(stderr)));
        });
    if reader.is_err() {
        guard.end();
        anyhow::bail!("cannot start the reader of `{name}`");
    }
    let Ok((stdout, stderr)) = output.recv_timeout(timeout) else {
        guard.end();
        anyhow::bail!("`{name}` did not end within {timeout:?}");
    };
    let status = guard
        .0
        .wait()
        .with_context(|| format!("cannot wait for `{name}`"))?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// The file name of `command`'s program: `open` for `/usr/bin/open`.
fn program_name(command: &Command) -> String {
    let program = Path::new(command.get_program());
    program
        .file_name()
        .unwrap_or(program.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// A child process this app started, kept for as long as it runs; `end` kills exactly this
/// child and waits for it.
pub struct ChildGuard(pub Child);

impl AwakeGuard for ChildGuard {
    fn has_ended(&mut self) -> bool {
        !matches!(self.0.try_wait(), Ok(None))
    }

    fn end(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// What the file manager shows for a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevealTarget<'a> {
    /// The path, selected in its folder.
    Select(&'a Path),
    /// The folder of a path that does not exist (yet).
    OpenFolder(&'a Path),
}

/// What to show for `path`: the path itself when it exists, else its folder when that exists;
/// an error when neither does.
pub fn reveal_target(
    path: &Path,
    exists: impl Fn(&Path) -> bool,
) -> anyhow::Result<RevealTarget<'_>> {
    if exists(path) {
        Ok(RevealTarget::Select(path))
    } else if let Some(folder) = path.parent().filter(|folder| exists(folder)) {
        Ok(RevealTarget::OpenFolder(folder))
    } else {
        anyhow::bail!("{} does not exist yet", path.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_named_by_its_file_name() {
        assert_eq!(program_name(&Command::new("/usr/bin/open")), "open");
        assert_eq!(program_name(&Command::new("open")), "open");
        assert_eq!(program_name(&Command::new("bin/xdg-open")), "xdg-open");
        assert_eq!(program_name(&Command::new("explorer.exe")), "explorer.exe");
        assert_eq!(program_name(&Command::new("")), "");
    }

    #[test]
    fn a_program_that_cannot_start_is_an_error() {
        let missing = Command::new("/nonexistent/toolcrab-test-no-such-program");
        assert!(spawn_and_reap(missing).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_starts_is_reaped_in_the_background() {
        spawn_and_reap(Command::new("true")).unwrap();
        spawn_and_reap(Command::new("false")).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_running_child_is_not_ended_until_end_kills_it() {
        let mut guard = ChildGuard(Command::new("sleep").arg("30").spawn().unwrap());
        assert!(!guard.has_ended());
        assert!(!guard.has_ended(), "asking twice does not end it");
        guard.end();
        assert!(guard.has_ended());
        guard.end();
        assert!(guard.has_ended(), "ending twice is harmless");
    }

    #[cfg(unix)]
    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[cfg(unix)]
    #[test]
    fn a_quick_program_gives_its_output_and_status() {
        let limit = std::time::Duration::from_secs(5);
        let output = output_within(shell("echo out; echo err >&2; exit 3"), limit).unwrap();
        assert_eq!(output.stdout, b"out\n");
        assert_eq!(output.stderr, b"err\n");
        assert_eq!(output.status.code(), Some(3));
        let silent = output_within(Command::new("true"), limit).unwrap();
        assert!(silent.status.success() && silent.stdout.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_past_its_time_is_killed_and_an_error() {
        let started = std::time::Instant::now();
        let late = output_within(
            shell("echo early; exec sleep 30"),
            std::time::Duration::from_millis(200),
        );
        assert!(late.unwrap_err().to_string().contains("did not end"));
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn a_missing_program_is_an_error_without_waiting() {
        let missing = Command::new("/nonexistent/toolcrab-test-no-such-program");
        let error = output_within(missing, std::time::Duration::from_secs(30)).unwrap_err();
        assert!(error.to_string().contains("cannot start"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_child_that_exited_by_itself_has_ended() {
        let mut guard = ChildGuard(Command::new("true").spawn().unwrap());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !guard.has_ended() {
            assert!(std::time::Instant::now() < deadline, "`true` did not exit");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        guard.end();
        assert!(guard.has_ended());
    }

    fn only(existing: &[&str]) -> impl Fn(&Path) -> bool {
        move |path| existing.iter().any(|known| Path::new(known) == path)
    }

    #[test]
    fn an_existing_path_is_selected() {
        let path = Path::new("/notes/today.txt");
        let target = reveal_target(path, only(&["/notes/today.txt", "/notes"])).unwrap();
        assert_eq!(target, RevealTarget::Select(path));
    }

    #[test]
    fn a_missing_path_opens_its_existing_folder() {
        let target = reveal_target(Path::new("/notes/later.txt"), only(&["/notes"])).unwrap();
        assert_eq!(target, RevealTarget::OpenFolder(Path::new("/notes")));
    }

    #[test]
    fn a_path_whose_folder_is_missing_too_is_an_error() {
        let error = reveal_target(Path::new("/gone/later.txt"), only(&["/"])).unwrap_err();
        assert_eq!(error.to_string(), "/gone/later.txt does not exist yet");
    }

    #[test]
    fn a_path_without_a_folder_is_an_error_unless_it_exists() {
        let error = reveal_target(Path::new("/"), only(&[])).unwrap_err();
        assert_eq!(error.to_string(), "/ does not exist yet");
        assert_eq!(
            reveal_target(Path::new("/"), only(&["/"])).unwrap(),
            RevealTarget::Select(Path::new("/"))
        );
        let error = reveal_target(Path::new(""), only(&[])).unwrap_err();
        assert_eq!(error.to_string(), " does not exist yet");
    }
}
