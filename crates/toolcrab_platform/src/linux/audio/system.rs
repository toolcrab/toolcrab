//! The real [`Pactl`]: the `pactl` program, in the C locale so its words are never translated,
//! with a time limit on every call.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use super::source::{Backoff, Pactl, PactlAudioSource, Subscription};
use crate::{AudioSource, AwakeGuard, ChildGuard};

/// How long one `pactl` call may take; a stuck server must not stall the watcher.
const CALL_TIMEOUT: Duration = Duration::from_secs(3);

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
}

fn pactl_source() -> PactlAudioSource {
    PactlAudioSource::new(Arc::new(CommandPactl), Backoff::PACTL)
}

pub(crate) fn source() -> Box<dyn AudioSource> {
    Box::new(pactl_source())
}

pub(crate) fn output_mute() -> Option<bool> {
    pactl_source().output_mute()
}

pub(crate) fn input_mute() -> Option<bool> {
    pactl_source().input_mute()
}
