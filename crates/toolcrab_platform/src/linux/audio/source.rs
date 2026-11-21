//! The [`AudioSource`] over the PulseAudio protocol, through a [`Pactl`] that runs `pactl`
//! (the real one in `system`, a fake in tests).
//!
//! Threading: a subscriber thread reads `pactl subscribe` and sends an empty message for each
//! event that can change the snapshot; when the child ends it is started again after a growing
//! pause. The watcher thread merges a burst of messages into one and reads a fresh snapshot.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use super::balance;
use super::pactl::{self, Sink};
use super::snapshot::{self, Lists};
use crate::audio::{
    AudioProcess, AudioSnapshot, AudioSource, AudioWatch, MAX_MERGE, MERGE_WINDOW, OnAudioUpdate,
    TapError, VolumeTap,
};

/// Runs `pactl` with `LC_ALL=C`, its arguments as argv.
pub trait Pactl: Send + Sync + 'static {
    /// The standard output of `pactl <args>`; an error when it cannot start, fails or hangs.
    fn run(&self, args: &[&str]) -> Result<String>;
    /// Starts `pactl subscribe`.
    fn subscribe(&self) -> Result<Subscription>;
}

/// A running `pactl subscribe`.
pub struct Subscription {
    /// Its output lines; they end when the child ends or is stopped.
    pub lines: Box<dyn Iterator<Item = String> + Send>,
    /// Ends the child (if it still runs) and reaps it.
    pub stop: Box<dyn FnOnce() + Send>,
}

/// The pause before `pactl subscribe` is started again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    pub first: Duration,
    pub max: Duration,
    /// A subscription that ran this long was healthy: the next pause is `first` again.
    pub healthy: Duration,
}

impl Backoff {
    pub const PACTL: Self = Self {
        first: Duration::from_secs(1),
        max: Duration::from_secs(30),
        healthy: Duration::from_secs(10),
    };

    /// The pause after a subscription that ran for `ran`, `previous` being the last pause.
    pub fn next(&self, previous: Option<Duration>, ran: Duration) -> Duration {
        match previous {
            Some(previous) if ran < self.healthy => (previous * 2).clamp(self.first, self.max),
            _ => self.first,
        }
    }
}

/// A device name fit for `pactl`'s argv: not empty, not an option, no control characters.
pub fn checked_name(name: &str) -> Result<&str> {
    if name.is_empty() || name.starts_with('-') || name.chars().any(char::is_control) {
        bail!("not an audio device name: {name:?}");
    }
    Ok(name)
}

const UNSUPPORTED_TAP: TapError = TapError::Refused {
    step: "volume taps are not available here yet",
    status: 0,
};

#[derive(Clone)]
struct Reader {
    pactl: Arc<dyn Pactl>,
    /// The output device names of the last read, which `set_default_output` accepts.
    known: Arc<Mutex<Vec<String>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Reader {
    fn json(&self, args: &[&str]) -> Result<String> {
        let mut argv = vec!["-f", "json"];
        argv.extend_from_slice(args);
        self.pactl.run(&argv)
    }

    fn sinks(&self) -> Result<Vec<Sink>> {
        let sinks = pactl::parse_sinks(&self.json(&["list", "sinks"])?)?;
        *lock(&self.known) = sinks.iter().map(|sink| sink.name.clone()).collect();
        Ok(sinks)
    }

    fn lists(&self) -> Result<Lists> {
        Ok(Lists {
            info: pactl::parse_info(&self.json(&["info"])?)?,
            sinks: self.sinks()?,
            sources: pactl::parse_sources(&self.json(&["list", "sources"])?)?,
            streams: pactl::parse_streams(&self.json(&["list", "sink-inputs"])?)?,
        })
    }

    fn snapshot(&self) -> Result<AudioSnapshot> {
        Ok(snapshot::snapshot(&self.lists()?))
    }

    fn default_sink(&self) -> Result<Option<Sink>> {
        let info = pactl::parse_info(&self.json(&["info"])?)?;
        let sinks = self.sinks()?;
        Ok(snapshot::default_sink(&info, &sinks).cloned())
    }
}

/// The audio source over `pactl`.
pub struct PactlAudioSource {
    reader: Reader,
    backoff: Backoff,
}

impl PactlAudioSource {
    pub fn new(pactl: Arc<dyn Pactl>, backoff: Backoff) -> Self {
        Self {
            reader: Reader {
                pactl,
                known: Arc::default(),
            },
            backoff,
        }
    }

    /// The mute of the default output device; `None` when there is none or it cannot be read.
    pub fn output_mute(&self) -> Option<bool> {
        self.reader.default_sink().ok()??.mute
    }

    /// The mute of the default input device; `None` when there is none (a monitor is none).
    pub fn input_mute(&self) -> Option<bool> {
        let lists = self.reader.lists().ok()?;
        snapshot::default_input(&lists.info, &lists.sources)?.mute
    }

    fn set_mute(&self, verb: &str, device: &str, muted: bool) -> Result<()> {
        let flag = if muted { "1" } else { "0" };
        self.reader.pactl.run(&[verb, device, flag]).map(drop)
    }
}

impl AudioSource for PactlAudioSource {
    fn processes(&self) -> Result<Vec<AudioProcess>> {
        let streams = pactl::parse_streams(&self.reader.json(&["list", "sink-inputs"])?)?;
        Ok(snapshot::processes(&streams))
    }

    fn watch(&self, on_update: OnAudioUpdate) -> Result<Box<dyn AudioWatch>> {
        let (notify, notifications) = mpsc::channel();
        let (halt, halted) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let subscriber = {
            let (pactl, notify, shared, backoff) = (
                self.reader.pactl.clone(),
                notify.clone(),
                shared.clone(),
                self.backoff,
            );
            thread::Builder::new()
                .name("toolcrab-audio-events".into())
                .spawn(move || subscribe_loop(&*pactl, &notify, &shared, &halted, backoff))
                .context("cannot start the audio event thread")?
        };
        let (reader, watched) = (self.reader.clone(), shared.clone());
        // Built first so a failed spawn below still stops the subscriber.
        let mut watch = PactlWatch {
            wake: notify,
            halt: Some(halt),
            shared,
            threads: vec![subscriber],
        };
        let watcher = thread::Builder::new()
            .name("toolcrab-audio".into())
            .spawn(move || watch_loop(&reader, &notifications, &watched, &on_update))
            .context("cannot start the audio watcher thread")?;
        watch.threads.push(watcher);
        Ok(Box::new(watch))
    }

    fn start_tap(
        &self,
        _pids: &[crate::Pid],
        _gain: f32,
        _output: &str,
    ) -> Result<Box<dyn VolumeTap>, TapError> {
        Err(UNSUPPORTED_TAP)
    }

    fn start_meter(&self, _pids: &[crate::Pid]) -> Result<Box<dyn VolumeTap>, TapError> {
        Err(UNSUPPORTED_TAP)
    }

    fn set_default_output(&self, uid: &str) -> Result<()> {
        let uid = checked_name(uid)?;
        let known = |reader: &Reader| lock(&reader.known).iter().any(|name| name == uid);
        if !known(&self.reader) {
            self.reader.sinks()?;
            if !known(&self.reader) {
                bail!("there is no output device {uid:?}");
            }
        }
        self.reader.pactl.run(&["set-default-sink", uid]).map(drop)
    }

    fn set_output_mute(&self, muted: bool) -> Result<()> {
        self.set_mute("set-sink-mute", "@DEFAULT_SINK@", muted)
    }

    fn set_input_mute(&self, muted: bool) -> Result<()> {
        let lists = self.reader.lists()?;
        let Some(input) = snapshot::default_input(&lists.info, &lists.sources) else {
            bail!("there is no audio input device");
        };
        self.set_mute("set-source-mute", checked_name(&input.name)?, muted)
    }

    fn output_balance(&self) -> Result<Option<f32>> {
        Ok(self
            .reader
            .default_sink()?
            .filter(|sink| sink.ordered)
            .and_then(|sink| balance::balance(&sink.channels)))
    }

    fn set_output_balance(&self, value: f32) -> Result<()> {
        let Some(value) = crate::audio::checked_balance(value) else {
            bail!("the balance is not a number");
        };
        let Some(sink) = self.reader.default_sink()? else {
            bail!("there is no audio output device");
        };
        let volumes = balance::with_balance(&sink.channels, value)
            .filter(|_| sink.ordered)
            .context("the audio output device has no balance")?;
        let volumes: Vec<String> = volumes.iter().map(u32::to_string).collect();
        let mut argv = vec!["set-sink-volume", checked_name(&sink.name)?];
        argv.extend(volumes.iter().map(String::as_str));
        self.reader.pactl.run(&argv).map(drop)
    }
}

/// State the watch shares with its threads.
#[derive(Default)]
struct Shared {
    stopping: AtomicBool,
    /// Stops the running `pactl subscribe`.
    stop: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

struct PactlWatch {
    wake: Sender<()>,
    /// Dropped to end the subscriber's pause.
    halt: Option<Sender<()>>,
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl AudioWatch for PactlWatch {}

impl Drop for PactlWatch {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        let stop = lock(&self.shared.stop).take();
        if let Some(stop) = stop {
            stop();
        }
        self.halt.take();
        let _ = self.wake.send(());
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn subscribe_loop(
    pactl: &dyn Pactl,
    notify: &Sender<()>,
    shared: &Shared,
    halted: &Receiver<()>,
    backoff: Backoff,
) {
    let mut pause = None;
    loop {
        let started = Instant::now();
        if let Ok(subscription) = pactl.subscribe() {
            {
                let mut stop = lock(&shared.stop);
                if shared.stopping.load(Ordering::SeqCst) {
                    drop(stop);
                    (subscription.stop)();
                    return;
                }
                *stop = Some(subscription.stop);
            }
            // Changes between the last read and this subscription would be missed otherwise.
            if notify.send(()).is_err() {
                return;
            }
            for line in subscription.lines {
                if pactl::parse_event(&line).is_some_and(pactl::wakes_watch)
                    && notify.send(()).is_err()
                {
                    break;
                }
            }
            let stop = lock(&shared.stop).take();
            if let Some(stop) = stop {
                stop();
            }
        }
        let wait = backoff.next(pause, started.elapsed());
        pause = Some(wait);
        if shared.stopping.load(Ordering::SeqCst)
            || !matches!(halted.recv_timeout(wait), Err(RecvTimeoutError::Timeout))
        {
            return;
        }
    }
}

fn watch_loop(
    reader: &Reader,
    notifications: &Receiver<()>,
    shared: &Shared,
    on_update: &OnAudioUpdate,
) {
    loop {
        on_update(reader.snapshot());
        if notifications.recv().is_err() || shared.stopping.load(Ordering::SeqCst) {
            return;
        }
        if !crate::audio::merge_burst(notifications, MERGE_WINDOW, MAX_MERGE)
            || shared.stopping.load(Ordering::SeqCst)
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::Transport;
    use crate::linux::audio::pactl::tests::PIPEWIRE_SINKS;

    const INFO: &str = r#"{"default_sink_name":"alsa_output.pci-0000_00_1f.3.analog-stereo",
                           "default_source_name":"mic"}"#;
    const SOURCES: &str = r#"[{"name":"mic","mute":false},
        {"name":"alsa_output.pci-0000_00_1f.3.analog-stereo.monitor",
         "monitor_of_sink":"alsa_output.pci-0000_00_1f.3.analog-stereo","mute":false}]"#;
    const STREAMS: &str = r#"[{"corked":false,"properties":{"application.process.id":"42",
                                "application.process.binary":"mpv"}}]"#;

    type Lines = Arc<Mutex<Option<Sender<String>>>>;

    /// Answers `pactl` from a table and records every call; nothing real is run.
    #[derive(Default)]
    struct FakePactl {
        answers: Mutex<HashMap<String, Result<String, String>>>,
        calls: Mutex<Vec<String>>,
        subscribes: AtomicUsize,
        subscribe_fails: AtomicBool,
        /// The line feed of the current subscription.
        lines: Lines,
        stops: Arc<AtomicUsize>,
    }

    impl FakePactl {
        fn standard() -> Arc<Self> {
            let fake = Arc::new(Self::default());
            fake.answer("-f json info", INFO);
            fake.answer("-f json list sinks", PIPEWIRE_SINKS);
            fake.answer("-f json list sources", SOURCES);
            fake.answer("-f json list sink-inputs", STREAMS);
            fake
        }

        fn answer(&self, args: &str, text: &str) {
            lock(&self.answers).insert(args.into(), Ok(text.into()));
        }

        fn fail(&self, args: &str, message: &str) {
            lock(&self.answers).insert(args.into(), Err(message.into()));
        }

        fn calls(&self) -> Vec<String> {
            lock(&self.calls).clone()
        }

        fn setters(&self) -> Vec<String> {
            self.calls()
                .into_iter()
                .filter(|call| call.starts_with("set-"))
                .collect()
        }

        fn send_line(&self, line: &str) -> bool {
            lock(&self.lines)
                .as_ref()
                .is_some_and(|lines| lines.send(line.into()).is_ok())
        }

        /// Ends the current subscription as if `pactl subscribe` exited.
        fn end_subscription(&self) {
            lock(&self.lines).take();
        }
    }

    impl Pactl for FakePactl {
        fn run(&self, args: &[&str]) -> Result<String> {
            let key = args.join(" ");
            lock(&self.calls).push(key.clone());
            match lock(&self.answers).get(&key) {
                Some(Ok(text)) => Ok(text.clone()),
                Some(Err(message)) => bail!("{message}"),
                None if key.starts_with("set-") => Ok(String::new()),
                None => bail!("unexpected pactl {key}"),
            }
        }

        fn subscribe(&self) -> Result<Subscription> {
            self.subscribes.fetch_add(1, Ordering::SeqCst);
            if self.subscribe_fails.load(Ordering::SeqCst) {
                bail!("cannot start pactl");
            }
            let (sender, receiver) = mpsc::channel();
            *lock(&self.lines) = Some(sender);
            let (lines, stops) = (self.lines.clone(), self.stops.clone());
            Ok(Subscription {
                lines: Box::new(receiver.into_iter()),
                stop: Box::new(move || {
                    lock(&lines).take();
                    stops.fetch_add(1, Ordering::SeqCst);
                }),
            })
        }
    }

    fn source(fake: &Arc<FakePactl>) -> PactlAudioSource {
        PactlAudioSource::new(
            fake.clone(),
            Backoff {
                first: Duration::from_millis(20),
                max: Duration::from_millis(40),
                healthy: Duration::from_secs(10),
            },
        )
    }

    #[test]
    fn backoff_doubles_up_to_the_most_and_resets_after_a_healthy_run() {
        let backoff = Backoff::PACTL;
        let quick = Duration::from_millis(5);
        let mut pause = None;
        let mut pauses = Vec::new();
        for _ in 0..8 {
            let next = backoff.next(pause, quick);
            pauses.push(next.as_secs());
            pause = Some(next);
        }
        assert_eq!(pauses, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(
            backoff.next(Some(Duration::from_secs(30)), Duration::from_secs(10)),
            Duration::from_secs(1)
        );
        assert_eq!(
            backoff.next(Some(Duration::from_secs(30)), Duration::from_secs(9)),
            Duration::from_secs(30)
        );
        assert_eq!(backoff.next(None, Duration::ZERO), Duration::from_secs(1));
    }

    #[test]
    fn device_names_for_argv_are_checked() {
        assert!(checked_name("alsa_output.pci-0000_00_1f.3.analog-stereo").is_ok());
        assert!(checked_name("@DEFAULT_SINK@").is_ok());
        for bad in ["", "-h", "--server=evil", "a\nb", "a\0b", "\u{7f}"] {
            assert!(checked_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn processes_reads_only_the_streams() {
        let fake = FakePactl::standard();
        let processes = source(&fake).processes().unwrap();
        assert_eq!(processes.len(), 1);
        assert_eq!(processes[0].pid, crate::Pid(42));
        assert!(processes[0].is_playing);
        assert_eq!(fake.calls(), ["-f json list sink-inputs"]);
    }

    #[test]
    fn a_server_that_is_down_is_an_error_not_a_panic() {
        let fake = FakePactl::standard();
        fake.answer("-f json info", "Connection failure: Connection refused");
        let source = source(&fake);
        assert!(source.output_balance().is_err());
        assert_eq!(source.output_mute(), None);
        assert_eq!(source.input_mute(), None);
        fake.fail(
            "-f json list sink-inputs",
            "pactl ended with exit status: 1",
        );
        assert!(source.processes().is_err());
        assert!(fake.setters().is_empty());
    }

    #[test]
    fn the_default_output_must_come_from_the_server() {
        let fake = FakePactl::standard();
        let source = source(&fake);
        source
            .set_default_output("bluez_output.00_1B_66_AA_BB_CC.1")
            .unwrap();
        assert!(source.set_default_output("not-there").is_err());
        assert!(source.set_default_output("--help").is_err());
        assert!(source.set_default_output("").is_err());
        assert_eq!(
            fake.setters(),
            ["set-default-sink bluez_output.00_1B_66_AA_BB_CC.1"]
        );
        let reads = fake
            .calls()
            .iter()
            .filter(|call| *call == "-f json list sinks")
            .count();
        assert_eq!(
            reads, 2,
            "one read for the first name, one for the unknown one"
        );
    }

    #[test]
    fn mutes_go_to_the_default_devices() {
        let fake = FakePactl::standard();
        let source = source(&fake);
        source.set_output_mute(true).unwrap();
        source.set_output_mute(false).unwrap();
        source.set_input_mute(true).unwrap();
        assert_eq!(
            fake.setters(),
            [
                "set-sink-mute @DEFAULT_SINK@ 1",
                "set-sink-mute @DEFAULT_SINK@ 0",
                "set-source-mute mic 1"
            ]
        );
        assert_eq!(source.output_mute(), Some(false));
        assert_eq!(source.input_mute(), Some(false));
    }

    #[test]
    fn a_monitor_as_the_default_source_is_no_microphone() {
        let fake = FakePactl::standard();
        fake.answer(
            "-f json info",
            r#"{"default_sink_name":"x",
                "default_source_name":"alsa_output.pci-0000_00_1f.3.analog-stereo.monitor"}"#,
        );
        let source = source(&fake);
        assert!(source.set_input_mute(true).is_err());
        assert_eq!(source.input_mute(), None);
        assert!(fake.setters().is_empty());
    }

    #[test]
    fn balance_is_read_and_set_on_the_default_output() {
        let fake = FakePactl::standard();
        let source = source(&fake);
        let balance = source.output_balance().unwrap().unwrap();
        assert!((balance - 0.25).abs() < 1e-4);
        source.set_output_balance(0.5).unwrap();
        source.set_output_balance(0.0).unwrap();
        source.set_output_balance(9.0).unwrap();
        assert!(source.set_output_balance(f32::NAN).is_err());
        assert_eq!(
            fake.setters(),
            [
                "set-sink-volume alsa_output.pci-0000_00_1f.3.analog-stereo 32768 32768",
                "set-sink-volume alsa_output.pci-0000_00_1f.3.analog-stereo 32768 0",
                "set-sink-volume alsa_output.pci-0000_00_1f.3.analog-stereo 0 32768",
            ]
        );
    }

    #[test]
    fn mono_unordered_or_missing_outputs_have_no_balance() {
        let fake = FakePactl::standard();
        let source = source(&fake);
        fake.answer(
            "-f json list sinks",
            r#"[{"name":"alsa_output.pci-0000_00_1f.3.analog-stereo","channel_map":"mono",
                 "volume":{"mono":{"value":65536}}}]"#,
        );
        assert_eq!(source.output_balance().unwrap(), None);
        assert!(source.set_output_balance(0.5).is_err());
        fake.answer(
            "-f json list sinks",
            r#"[{"name":"alsa_output.pci-0000_00_1f.3.analog-stereo",
                 "volume":{"front-left":{"value":1},"front-right":{"value":2}}}]"#,
        );
        assert_eq!(source.output_balance().unwrap(), None);
        assert!(source.set_output_balance(0.5).is_err());
        fake.answer("-f json list sinks", "[]");
        assert_eq!(source.output_balance().unwrap(), None);
        assert!(source.set_output_balance(0.5).is_err());
        assert!(fake.setters().is_empty());
    }

    #[test]
    fn taps_and_meters_are_not_available_yet() {
        let fake = FakePactl::standard();
        let source = source(&fake);
        assert!(source.start_tap(&[crate::Pid(1)], 1.0, "x").is_err());
        assert!(source.start_meter(&[crate::Pid(1)]).is_err());
        assert!(fake.calls().is_empty());
    }

    fn collect_updates() -> (OnAudioUpdate, Receiver<Result<AudioSnapshot, String>>) {
        let (sender, receiver) = mpsc::channel();
        let sender = Mutex::new(sender);
        let on_update: OnAudioUpdate = Box::new(move |update| {
            let _ = lock(&sender).send(update.map_err(|error| error.to_string()));
        });
        (on_update, receiver)
    }

    fn wait_for(what: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !what() {
            assert!(Instant::now() < deadline, "timed out");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn snapshots_until_quiet(updates: &Receiver<Result<AudioSnapshot, String>>) -> usize {
        let mut count = 0;
        while updates.recv_timeout(MERGE_WINDOW * 3).is_ok() {
            count += 1;
        }
        count
    }

    #[test]
    fn the_watch_sends_a_snapshot_then_one_per_burst_of_relevant_events() {
        let fake = FakePactl::standard();
        let (on_update, updates) = collect_updates();
        let watch = source(&fake).watch(on_update).unwrap();
        let first = updates
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(first.outputs.len(), 3);
        assert_eq!(first.outputs[0].transport, Transport::BuiltInSpeakers);
        assert_eq!(first.processes.len(), 1);
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        snapshots_until_quiet(&updates);
        for line in [
            "Event 'change' on client #80",
            "Event 'remove' on client #80",
            "garbage",
        ] {
            assert!(fake.send_line(line));
        }
        assert_eq!(snapshots_until_quiet(&updates), 0, "clients do not wake it");
        for _ in 0..20 {
            assert!(fake.send_line("Event 'change' on sink-input #81"));
        }
        assert!(fake.send_line("Event 'change' on server #-1"));
        assert_eq!(snapshots_until_quiet(&updates), 1, "a burst is one update");
        drop(watch);
        assert_eq!(fake.stops.load(Ordering::SeqCst), 1, "the child is stopped");
        assert!(!fake.send_line("Event 'change' on sink #1"));
    }

    #[test]
    fn a_failed_read_is_reported_through_the_watch() {
        let fake = FakePactl::standard();
        fake.fail("-f json info", "pactl did not answer in time");
        let (on_update, updates) = collect_updates();
        let _watch = source(&fake).watch(on_update).unwrap();
        let first = updates.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(first.unwrap_err().contains("did not answer"));
    }

    #[test]
    fn an_ended_subscription_is_started_again_after_a_pause() {
        let fake = FakePactl::standard();
        let (on_update, updates) = collect_updates();
        let watch = source(&fake).watch(on_update).unwrap();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        snapshots_until_quiet(&updates);
        fake.end_subscription();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 2);
        assert!(
            updates.recv_timeout(Duration::from_secs(5)).is_ok(),
            "a restart reads again"
        );
        drop(watch);
        assert_eq!(fake.stops.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_missing_pactl_is_retried_slowly_and_the_watch_still_stops() {
        let fake = FakePactl::standard();
        fake.subscribe_fails.store(true, Ordering::SeqCst);
        let (on_update, _updates) = collect_updates();
        let watch = source(&fake).watch(on_update).unwrap();
        thread::sleep(Duration::from_millis(200));
        let tries = fake.subscribes.load(Ordering::SeqCst);
        // 20 ms, then 40 ms pauses: about 6 tries in 200 ms, never a spin.
        assert!((2..=10).contains(&tries), "{tries} tries");
        let dropped = Instant::now();
        drop(watch);
        assert!(dropped.elapsed() < Duration::from_secs(2));
        let after = fake.subscribes.load(Ordering::SeqCst);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(fake.subscribes.load(Ordering::SeqCst), after);
    }
}
