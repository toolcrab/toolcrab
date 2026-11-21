//! The real [`Pactl`]: the `pactl` program, in the C locale so its words are never translated,
//! with a time limit on every call.

use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc};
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
        let mut child = command(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("cannot start pactl")?;
        let (mut stdout, mut stderr) = (child.stdout.take(), child.stderr.take());
        let mut guard = ChildGuard(child);
        let (sender, output) = mpsc::sync_channel(1);
        let reader = std::thread::Builder::new()
            .name("toolcrab-pactl".into())
            .spawn(move || {
                let (mut out, mut err) = (String::new(), String::new());
                if let Some(stdout) = stdout.as_mut() {
                    let _ = stdout.read_to_string(&mut out);
                }
                if let Some(stderr) = stderr.as_mut() {
                    let _ = stderr.read_to_string(&mut err);
                }
                let _ = sender.send((out, err));
            });
        if reader.is_err() {
            guard.end();
            bail!("cannot start the pactl reader thread");
        }
        let Ok((out, err)) = output.recv_timeout(CALL_TIMEOUT) else {
            guard.end();
            bail!("pactl {} did not answer in time", args.join(" "));
        };
        let status = guard.0.wait().context("cannot wait for pactl")?;
        if !status.success() {
            let reason = err.lines().next().unwrap_or("").trim();
            bail!("pactl {} failed ({status}): {reason}", args.join(" "));
        }
        Ok(out)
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
