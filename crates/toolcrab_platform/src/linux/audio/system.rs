//! The real [`Pactl`]: the `pactl` program, in the C locale so its words are never translated,
//! with a time limit on every call; `parec` for the level meters; the state file of the
//! changed streams; and the probe.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use super::meter::{Recording, parec_args};
use super::restore::StateFile;
use super::source::{Backoff, Pactl, PactlAudioSource, Subscription};
use crate::{AudioSource, AwakeGuard, ChildGuard, Support};

/// How long one `pactl` call may take; a stuck server must not stall the watcher.
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the probe waits for the server.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

struct CommandPactl;

fn command(args: &[&str]) -> Command {
    let mut command = Command::new("pactl");
    command.args(args).env("LC_ALL", "C").stdin(Stdio::null());
    command
}

impl Pactl for CommandPactl {
    fn run(&self, args: &[&str]) -> Result<String> {
        let output = crate::launch::output_within(command(args), CALL_TIMEOUT)
            .with_context(|| format!("pactl {}", args.join(" ")))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            let reason = err.lines().next().unwrap_or("").trim();
            bail!(
                "pactl {} failed ({}): {reason}",
                args.join(" "),
                output.status
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn subscribe(&self) -> Result<Subscription> {
        let mut child = command(&["subscribe"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("cannot start pactl subscribe")?;
        let stdout = child
            .stdout
            .take()
            .context("pactl subscribe has no output")?;
        let mut guard = ChildGuard(child);
        Ok(Subscription {
            lines: Box::new(BufReader::new(stdout).lines().map_while(Result::ok)),
            stop: Box::new(move || guard.end()),
        })
    }

    fn record(&self, index: u32) -> Result<Recording> {
        let program = crate::linux::programs::find(&["parec"]).context("parec is not installed")?;
        let mut child = Command::new(program)
            .args(parec_args(index))
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("cannot start parec")?;
        let stdout = child.stdout.take().context("parec has no output")?;
        let mut guard = ChildGuard(child);
        Ok(Recording {
            pcm: Box::new(stdout),
            stop: Box::new(move || guard.end()),
        })
    }

    fn can_record(&self) -> bool {
        crate::linux::programs::find(&["parec"]).is_some()
    }
}

/// The list of changed streams, in the app's state folder.
struct ChangedStreamsFile(Option<PathBuf>);

impl StateFile for ChangedStreamsFile {
    fn read(&self) -> Option<String> {
        std::fs::read_to_string(self.0.as_ref()?).ok()
    }

    fn write(&self, text: &str) -> Result<()> {
        let path = self.0.as_ref().context("there is no state folder")?;
        crate::owner_only::write_atomically(path, text.as_bytes())
    }

    fn remove(&self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn pactl_source(state: Option<PathBuf>) -> PactlAudioSource {
    PactlAudioSource::new(
        Arc::new(CommandPactl),
        Backoff::PACTL,
        Box::new(ChangedStreamsFile(state)),
    )
}

/// The source of the audio feature. What a crashed run left changed is given back on a
/// thread of its own, as it talks to the server.
pub(crate) fn source() -> Box<dyn AudioSource> {
    let state = crate::app_dirs()
        .ok()
        .map(|dirs| dirs.state.join("audio").join("changed-streams.json"));
    let source = pactl_source(state);
    let hub = source.hub();
    let _ = std::thread::Builder::new()
        .name("toolcrab-audio-restore".into())
        .spawn(move || hub.recover());
    Box::new(source)
}

/// Whether the audio feature can work: `pactl` and `parec` are on `PATH` (looked up, not
/// started) and the server answers `pactl` in time.
pub(crate) fn support() -> Support {
    let find = |name| crate::linux::programs::find(&[name]).is_some();
    let (pactl, parec) = (find("pactl"), find("parec"));
    let answers = pactl
        && crate::linux::PROBES_START_PROGRAMS
        && crate::launch::output_within(command(&["-f", "json", "info"]), PROBE_TIMEOUT).is_ok_and(
            |output| {
                output.status.success()
                    && super::pactl::parse_info(&String::from_utf8_lossy(&output.stdout)).is_ok()
            },
        );
    super::support(pactl, parec, answers)
}

pub(crate) fn output_mute() -> Option<bool> {
    pactl_source(None).output_mute()
}

pub(crate) fn input_mute() -> Option<bool> {
    pactl_source(None).input_mute()
}
