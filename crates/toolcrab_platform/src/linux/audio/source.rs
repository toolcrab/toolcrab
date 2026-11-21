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
use super::meter::Recording;
use super::pactl::{self, Facility, Sink};
use super::restore::StateFile;
use super::snapshot::{self, Lists};
use super::tap::{self, Hub};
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
    /// Starts recording the stream `index` (`parec`, see `meter::parec_args`).
    fn record(&self, index: u32) -> Result<Recording>;
    /// Whether streams can be recorded at all (`parec` is there).
    fn can_record(&self) -> bool;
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
    taps: Arc<Hub>,
}

impl PactlAudioSource {
    /// `state` keeps the streams the taps changed (see `restore`).
    pub fn new(pactl: Arc<dyn Pactl>, backoff: Backoff, state: Box<dyn StateFile>) -> Self {
        Self {
            taps: Arc::new(Hub::new(pactl.clone(), state)),
            reader: Reader {
                pactl,
                known: Arc::default(),
            },
            backoff,
        }
    }

    /// The taps' shared state, for giving back what a crashed run changed.
    pub fn hub(&self) -> Arc<Hub> {
        self.taps.clone()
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
            let (pactl, notify, shared, backoff, taps) = (
                self.reader.pactl.clone(),
                notify.clone(),
                shared.clone(),
                self.backoff,
                self.taps.clone(),
            );
            thread::Builder::new()
                .name("toolcrab-audio-events".into())
                .spawn(move || subscribe_loop(&*pactl, &notify, &shared, &halted, backoff, &taps))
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
        pids: &[crate::Pid],
        gain: f32,
        output: &str,
    ) -> Result<Box<dyn VolumeTap>, TapError> {
        tap::start_volume(&self.taps, pids, gain, output)
    }

    fn start_meter(&self, pids: &[crate::Pid]) -> Result<Box<dyn VolumeTap>, TapError> {
        tap::start_meter(&self.taps, pids)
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
    taps: &Hub,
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
            taps.wake();
            if notify.send(()).is_err() {
                return;
            }
            for line in subscription.lines {
                let Some(event) = pactl::parse_event(&line) else {
                    continue;
                };
                // A change can be a move off a tap's output (a new default, another mixer).
                if event.facility == Facility::SinkInput {
                    taps.wake();
                }
                if pactl::wakes_watch(event) && notify.send(()).is_err() {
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
    use crate::linux::audio::restore::tests::MemoryFile;

    const INFO: &str = r#"{"default_sink_name":"alsa_output.pci-0000_00_1f.3.analog-stereo",
                           "default_source_name":"mic","server_name":"pw","cookie":"1:2"}"#;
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
        no_parec: AtomicBool,
        /// The PCM feeds of the running recordings, by stream.
        feeds: Arc<Mutex<HashMap<u32, Sender<Vec<u8>>>>>,
        recorded: Mutex<Vec<u32>>,
        /// Holds every `set-` / `move-` call while set, as a stalled server does.
        hang: AtomicBool,
        /// Runs once after the next `list sink-inputs` answer.
        after_list: Mutex<Option<Box<dyn FnOnce() + Send>>>,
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
            let started = Instant::now();
            while (key.starts_with("set-") || key.starts_with("move-"))
                && self.hang.load(Ordering::SeqCst)
                && started.elapsed() < Duration::from_secs(10)
            {
                thread::sleep(Duration::from_millis(2));
            }
            lock(&self.calls).push(key.clone());
            let answer = lock(&self.answers).get(&key).cloned();
            if key == "-f json list sink-inputs"
                && let Some(hook) = lock(&self.after_list).take()
            {
                hook();
            }
            match answer {
                Some(Ok(text)) => Ok(text),
                Some(Err(message)) => bail!("{message}"),
                None if key.starts_with("set-") || key.starts_with("move-") => Ok(String::new()),
                None => bail!("unexpected pactl {key}"),
            }
        }

        fn record(&self, index: u32) -> Result<Recording> {
            if self.no_parec.load(Ordering::SeqCst) {
                bail!("parec is not installed");
            }
            lock(&self.recorded).push(index);
            let (sender, receiver) = mpsc::channel();
            lock(&self.feeds).insert(index, sender);
            let feeds = self.feeds.clone();
            Ok(Recording {
                pcm: Box::new(Feed(receiver, Vec::new())),
                stop: Box::new(move || {
                    lock(&feeds).remove(&index);
                }),
            })
        }

        fn can_record(&self) -> bool {
            !self.no_parec.load(Ordering::SeqCst)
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

    /// PCM bytes handed over chunk by chunk; it ends when its sender goes.
    struct Feed(Receiver<Vec<u8>>, Vec<u8>);

    impl std::io::Read for Feed {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            if self.1.is_empty() {
                match self.0.recv() {
                    Ok(bytes) => self.1 = bytes,
                    Err(_) => return Ok(0),
                }
            }
            let count = out.len().min(self.1.len());
            out[..count].copy_from_slice(&self.1[..count]);
            self.1.drain(..count);
            Ok(count)
        }
    }

    fn source(fake: &Arc<FakePactl>) -> PactlAudioSource {
        source_with(fake, MemoryFile::default())
    }

    fn source_with(fake: &Arc<FakePactl>, file: MemoryFile) -> PactlAudioSource {
        PactlAudioSource::new(
            fake.clone(),
            Backoff {
                first: Duration::from_millis(20),
                max: Duration::from_millis(40),
                healthy: Duration::from_secs(10),
            },
            Box::new(file),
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

    const TAP_STREAMS: &str = r#"[
        {"index":80,"sink":53,"corked":false,"channel_map":"front-left,front-right",
         "volume":{"front-left":{"value":65536},"front-right":{"value":60000}},
         "properties":{"application.process.id":"42"}},
        {"index":81,"sink":53,"corked":true,"channel_map":"mono",
         "volume":{"mono":{"value":50000}},"properties":{"application.process.id":"42"}},
        {"index":90,"sink":53,"corked":false,"channel_map":"front-left,front-right",
         "volume":{"front-left":{"value":65536},"front-right":{"value":65536}},
         "properties":{"application.process.id":"7"}}]"#;

    /// `TAP_STREAMS` with a third stream of pid 42 and without stream 81.
    const LATER_STREAMS: &str = r#"[
        {"index":80,"sink":53,"channel_map":"front-left,front-right",
         "volume":{"front-left":{"value":52016},"front-right":{"value":52016}},
         "properties":{"application.process.id":"42"}},
        {"index":82,"sink":53,"channel_map":"front-left,front-right",
         "volume":{"front-left":{"value":40000},"front-right":{"value":40000}},
         "properties":{"application.process.id":"42"}}]"#;

    const SPEAKERS: &str = "alsa_output.pci-0000_00_1f.3.analog-stereo";

    fn tap_fake() -> Arc<FakePactl> {
        let fake = FakePactl::standard();
        fake.answer("-f json list sink-inputs", TAP_STREAMS);
        fake
    }

    fn wait_for_setter(fake: &FakePactl, call: &str) {
        wait_for(|| fake.setters().iter().any(|setter| setter == call));
    }

    #[test]
    fn a_tap_sets_every_stream_of_its_process_and_gives_them_back() {
        let fake = tap_fake();
        let source = source(&fake);
        let tap = source.start_tap(&[crate::Pid(42)], 0.5, SPEAKERS).unwrap();
        assert_eq!(
            fake.setters(),
            [
                "set-sink-input-volume 80 52016 52016",
                "set-sink-input-volume 81 52016"
            ],
            "half the amplitude on both streams of 42, none on 7's"
        );
        assert_eq!(*lock(&fake.recorded), [80, 81]);
        drop(tap);
        assert_eq!(
            fake.setters()[2..],
            [
                "set-sink-input-volume 80 65536 60000",
                "set-sink-input-volume 81 50000"
            ]
        );
        assert!(lock(&fake.feeds).is_empty(), "the recordings ended");
    }

    #[test]
    fn a_new_gain_or_balance_reaches_the_streams() {
        let fake = tap_fake();
        let source = source(&fake);
        let tap = source.start_tap(&[crate::Pid(42)], 0.5, SPEAKERS).unwrap();
        let meter = tap.meter();
        meter.set_gain(2.0);
        wait_for_setter(&fake, "set-sink-input-volume 80 82570 82570");
        wait_for_setter(&fake, "set-sink-input-volume 81 82570");
        meter.set_gain(1.0);
        meter.set_balance(1.0);
        wait_for_setter(&fake, "set-sink-input-volume 80 0 65536");
        wait_for_setter(&fake, "set-sink-input-volume 81 65536");
        let before = fake.setters().len();
        thread::sleep(Duration::from_millis(250));
        assert_eq!(
            fake.setters().len(),
            before,
            "nothing changed: nothing sent"
        );
    }

    #[test]
    fn a_new_stream_of_a_tapped_process_gets_the_volume_and_an_ended_one_is_let_go() {
        let fake = tap_fake();
        let source = source(&fake);
        let (on_update, _updates) = collect_updates();
        let _watch = source.watch(on_update).unwrap();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        let tap = source.start_tap(&[crate::Pid(42)], 0.5, SPEAKERS).unwrap();
        fake.answer("-f json list sink-inputs", LATER_STREAMS);
        assert!(fake.send_line("Event 'new' on sink-input #82"));
        wait_for_setter(&fake, "set-sink-input-volume 82 52016 52016");
        wait_for(|| !lock(&fake.feeds).contains_key(&81));
        drop(tap);
        assert_eq!(
            fake.setters()[3..],
            [
                "set-sink-input-volume 80 65536 60000",
                "set-sink-input-volume 82 40000 40000"
            ],
            "81 ended before: nothing to give back"
        );
    }

    #[test]
    fn a_stream_that_is_gone_at_the_end_does_not_stop_the_others_from_being_given_back() {
        let fake = tap_fake();
        let source = source(&fake);
        let tap = source.start_tap(&[crate::Pid(42)], 0.5, SPEAKERS).unwrap();
        fake.fail("set-sink-input-volume 80 65536 60000", "No such entity");
        drop(tap);
        assert_eq!(
            fake.setters().last().unwrap(),
            "set-sink-input-volume 81 50000"
        );
    }

    #[test]
    fn a_tap_towards_another_device_moves_the_streams_there_and_back() {
        let fake = tap_fake();
        let source = source(&fake);
        let changes = |calls: &[String]| -> Vec<String> {
            calls
                .iter()
                .filter(|call| call.starts_with("move-") || call.starts_with("set-"))
                .cloned()
                .collect()
        };
        let tap = source
            .start_tap(&[crate::Pid(42)], 1.0, "bluez_output.00_1B_66_AA_BB_CC.1")
            .unwrap();
        assert_eq!(
            changes(&fake.calls()),
            [
                "move-sink-input 80 bluez_output.00_1B_66_AA_BB_CC.1",
                "set-sink-input-volume 80 65536 65536",
                "move-sink-input 81 bluez_output.00_1B_66_AA_BB_CC.1",
                "set-sink-input-volume 81 65536",
            ]
        );
        let before = fake.calls().len();
        drop(tap);
        assert_eq!(
            changes(&fake.calls()[before..]),
            [
                "move-sink-input 80 alsa_output.pci-0000_00_1f.3.analog-stereo",
                "set-sink-input-volume 80 65536 60000",
                "move-sink-input 81 alsa_output.pci-0000_00_1f.3.analog-stereo",
                "set-sink-input-volume 81 50000",
            ]
        );
    }

    #[test]
    fn a_tap_fails_without_streams_device_or_server_and_changes_nothing() {
        let fake = tap_fake();
        let source = source(&fake);
        let error = |result: Result<Box<dyn VolumeTap>, TapError>| result.err().unwrap();
        assert_eq!(
            error(source.start_tap(&[crate::Pid(5)], 0.5, SPEAKERS)),
            TapError::ProcessesGone
        );
        assert_eq!(
            error(source.start_tap(&[], 0.5, SPEAKERS)),
            TapError::ProcessesGone
        );
        for output in ["not-there", "--server=x", ""] {
            assert_eq!(
                error(source.start_tap(&[crate::Pid(42)], 0.5, output)),
                TapError::NoOutputDevice
            );
        }
        fake.fail("-f json list sink-inputs", "Connection refused");
        assert_eq!(
            error(source.start_tap(&[crate::Pid(42)], 0.5, SPEAKERS)),
            TapError::ProcessesGone
        );
        assert!(fake.setters().is_empty());
        assert!(lock(&fake.feeds).is_empty());
    }

    #[test]
    fn a_tap_without_parec_still_sets_the_volume() {
        let fake = tap_fake();
        fake.no_parec.store(true, Ordering::SeqCst);
        let source = source(&fake);
        let tap = source.start_tap(&[crate::Pid(42)], 0.0, SPEAKERS).unwrap();
        assert_eq!(fake.setters()[0], "set-sink-input-volume 80 0 0");
        assert!(lock(&fake.recorded).is_empty());
        drop(tap);
    }

    #[test]
    fn the_changed_streams_are_in_the_state_file_while_a_tap_runs() {
        let fake = tap_fake();
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let tap = source.start_tap(&[crate::Pid(42)], 0.5, SPEAKERS).unwrap();
        let left = crate::linux::audio::restore::decode(&file.read().unwrap()).unwrap();
        assert_eq!(left.server, "pw|1:2");
        assert_eq!(left.streams.keys().copied().collect::<Vec<_>>(), [80, 81]);
        drop(tap);
        assert_eq!(file.read(), None);
    }

    fn crashed(server: &str) -> MemoryFile {
        let file = MemoryFile::default();
        *lock(&file.text) = Some(format!(
            r#"{{"server":"{server}","streams":[
                {{"index":80,"pid":42,"volumes":[1000,2000],"sink":null}},
                {{"index":90,"pid":99,"volumes":[3000,3000],"sink":null}}]}}"#
        ));
        file
    }

    #[test]
    fn what_a_crashed_run_changed_is_given_back_once_on_the_same_server() {
        let fake = tap_fake();
        let file = crashed("pw|1:2");
        let source = source_with(&fake, file.clone());
        source.hub().recover();
        source.hub().recover();
        assert_eq!(
            fake.setters(),
            ["set-sink-input-volume 80 1000 2000"],
            "90 belongs to another process now"
        );
        assert_eq!(file.read(), None);
    }

    #[test]
    fn what_a_crashed_run_changed_on_another_server_run_is_dropped() {
        let fake = tap_fake();
        let file = crashed("pw|9:9");
        let source = source_with(&fake, file.clone());
        let tap = source.start_tap(&[crate::Pid(7)], 1.0, SPEAKERS).unwrap();
        assert_eq!(fake.setters(), ["set-sink-input-volume 90 65536 65536"]);
        drop(tap);
        let file = MemoryFile::default();
        *lock(&file.text) = Some("{not json".into());
        source_with(&fake, file.clone()).hub().recover();
        assert_eq!(file.read(), None, "a corrupt file is removed");
    }

    #[test]
    fn a_meter_measures_its_streams_and_never_changes_them() {
        let fake = tap_fake();
        let source = source(&fake);
        let meter_tap = source.start_meter(&[crate::Pid(42)]).unwrap();
        let meter = meter_tap.meter();
        assert_eq!(meter.sample_rate(), Some(32_000.0));
        assert_eq!(*lock(&fake.recorded), [80, 81]);
        let full: Vec<u8> = [i16::MIN, 0, 0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        lock(&fake.feeds)[&80].send(full).unwrap();
        wait_for(|| meter.take_display_peak() == 1.0);
        lock(&fake.feeds).remove(&80);
        lock(&fake.feeds)[&81].send(vec![0, 0, 0]).unwrap();
        drop(meter_tap);
        assert!(fake.setters().is_empty());
        assert!(lock(&fake.feeds).is_empty());
    }

    #[test]
    fn without_parec_there_is_no_meter() {
        let fake = tap_fake();
        fake.no_parec.store(true, Ordering::SeqCst);
        let source = source(&fake);
        assert_eq!(
            source.start_meter(&[crate::Pid(42)]).err(),
            Some(tap::NO_RECORDER)
        );
        assert!(fake.calls().is_empty());
        fake.no_parec.store(false, Ordering::SeqCst);
        assert_eq!(
            source.start_meter(&[crate::Pid(5)]).err(),
            Some(TapError::ProcessesGone)
        );
    }

    const HEADPHONES: &str = "bluez_output.00_1B_66_AA_BB_CC.1";

    fn changes(calls: &[String]) -> Vec<String> {
        calls
            .iter()
            .filter(|call| call.starts_with("move-") || call.starts_with("set-"))
            .cloned()
            .collect()
    }

    /// `TAP_STREAMS` playing on the sink with `index`.
    fn streams_on(index: u32) -> String {
        TAP_STREAMS.replace("\"sink\":53", &format!("\"sink\":{index}"))
    }

    #[test]
    fn a_tap_rebuilt_towards_the_default_brings_the_streams_back_from_the_routed_device() {
        let fake = tap_fake();
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let routed = source
            .start_tap(&[crate::Pid(42)], 0.5, HEADPHONES)
            .unwrap();
        fake.answer("-f json list sink-inputs", &streams_on(61));
        let before = fake.calls().len();
        let back = source.start_tap(&[crate::Pid(42)], 0.5, SPEAKERS).unwrap();
        drop(routed);
        assert_eq!(
            changes(&fake.calls()[before..]),
            [
                format!("move-sink-input 80 {SPEAKERS}"),
                "set-sink-input-volume 80 52016 52016".into(),
                format!("move-sink-input 81 {SPEAKERS}"),
                "set-sink-input-volume 81 52016".into(),
            ],
            "the old tap gives nothing back: the new one holds the streams"
        );
        fake.answer("-f json list sink-inputs", TAP_STREAMS);
        let before = fake.calls().len();
        drop(back);
        assert_eq!(
            changes(&fake.calls()[before..]),
            [
                "set-sink-input-volume 80 65536 60000",
                "set-sink-input-volume 81 50000"
            ],
            "the first volumes; back home already: no move"
        );
        assert_eq!(file.read(), None);
    }

    #[test]
    fn a_tap_on_the_default_device_keeps_its_streams_there_when_the_default_changes() {
        let fake = tap_fake();
        fake.answer("-f json info", &INFO.replace(SPEAKERS, HEADPHONES));
        fake.answer("-f json list sink-inputs", &streams_on(61));
        let source = source(&fake);
        let (on_update, _updates) = collect_updates();
        let _watch = source.watch(on_update).unwrap();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        let tap = source
            .start_tap(&[crate::Pid(42)], 0.5, HEADPHONES)
            .unwrap();
        assert!(!fake.calls().iter().any(|call| call.starts_with("move-")));
        fake.answer("-f json info", INFO);
        fake.answer("-f json list sink-inputs", TAP_STREAMS);
        assert!(fake.send_line("Event 'change' on sink-input #80"));
        wait_for(|| {
            let calls = fake.calls();
            [80, 81]
                .iter()
                .all(|index| calls.contains(&format!("move-sink-input {index} {HEADPHONES}")))
        });
        fake.answer("-f json list sink-inputs", &streams_on(61));
        let before = fake.calls().len();
        drop(tap);
        assert_eq!(
            changes(&fake.calls()[before..])
                .iter()
                .filter(|call| call.starts_with("move-"))
                .count(),
            2,
            "they go back where the server put them: the new default"
        );
    }

    #[test]
    fn a_failed_give_back_stays_listed_and_is_retried_at_the_next_start() {
        let fake = tap_fake();
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let tap = source.start_tap(&[crate::Pid(42)], 0.5, SPEAKERS).unwrap();
        fake.fail("set-sink-input-volume 80 65536 60000", "Timeout");
        drop(tap);
        let left = crate::linux::audio::restore::decode(&file.read().unwrap()).unwrap();
        assert_eq!(left.streams.keys().copied().collect::<Vec<_>>(), [80]);
        source.hub().recover();
        assert!(file.read().is_some(), "still failing: still listed");
        fake.answer("set-sink-input-volume 80 65536 60000", "");
        let tap = source.start_tap(&[crate::Pid(7)], 1.0, SPEAKERS).unwrap();
        let retries = fake
            .setters()
            .iter()
            .filter(|call| *call == "set-sink-input-volume 80 65536 60000")
            .count();
        assert_eq!(
            retries, 3,
            "at the end, at the failed recovery, at the next start"
        );
        drop(tap);
        assert_eq!(file.read(), None);
    }

    #[test]
    fn a_failed_give_back_of_a_stream_that_ended_is_forgotten() {
        let fake = tap_fake();
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let tap = source.start_tap(&[crate::Pid(42)], 0.5, SPEAKERS).unwrap();
        fake.fail("set-sink-input-volume 80 65536 60000", "No such entity");
        fake.answer("-f json list sink-inputs", "[]");
        drop(tap);
        assert_eq!(file.read(), None);
    }

    #[test]
    fn a_crash_list_is_kept_while_the_server_does_not_answer() {
        let fake = tap_fake();
        let file = crashed("pw|1:2");
        let source = source_with(&fake, file.clone());
        fake.fail("-f json info", "Connection refused");
        source.hub().recover();
        assert!(file.read().is_some());
        assert!(fake.setters().is_empty());
        fake.answer("-f json info", INFO);
        source.hub().recover();
        assert_eq!(fake.setters(), ["set-sink-input-volume 80 1000 2000"]);
        assert_eq!(file.read(), None);
    }

    #[test]
    fn a_stream_that_starts_while_a_tap_starts_is_taken() {
        let fake = tap_fake();
        let source = source(&fake);
        let (hub, late) = (source.hub(), fake.clone());
        *lock(&fake.after_list) = Some(Box::new(move || {
            late.answer("-f json list sink-inputs", LATER_STREAMS);
            hub.wake();
        }));
        let tap = source.start_tap(&[crate::Pid(42)], 0.5, SPEAKERS).unwrap();
        wait_for_setter(&fake, "set-sink-input-volume 82 52016 52016");
        drop(tap);
    }

    #[test]
    fn a_restarted_subscription_lets_the_taps_look_for_new_streams() {
        let fake = tap_fake();
        let source = source(&fake);
        let (on_update, _updates) = collect_updates();
        let _watch = source.watch(on_update).unwrap();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        let tap = source.start_tap(&[crate::Pid(42)], 0.5, SPEAKERS).unwrap();
        fake.end_subscription();
        fake.answer("-f json list sink-inputs", LATER_STREAMS);
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 2);
        wait_for_setter(&fake, "set-sink-input-volume 82 52016 52016");
        drop(tap);
    }

    #[test]
    fn the_spectrum_moves_to_another_recorded_stream_when_its_stream_ends() {
        let fake = tap_fake();
        let source = source(&fake);
        let tap = source.start_meter(&[crate::Pid(42)]).unwrap();
        let meter = tap.meter();
        meter.want_samples(Instant::now() + Duration::from_secs(30));
        fake.answer(
            "-f json list sink-inputs",
            r#"[{"index":81,"sink":53,"channel_map":"mono","volume":{"mono":{"value":1}},
                 "properties":{"application.process.id":"42"}}]"#,
        );
        source.hub().wake();
        wait_for(|| !lock(&fake.feeds).contains_key(&80));
        let loud: Vec<u8> = [i16::MAX; 64]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        wait_for(|| {
            let _ = lock(&fake.feeds)[&81].send(loud.clone());
            meter.latest_samples(&mut [0.0; 8], Instant::now(), Duration::from_secs(1))
        });
        drop(tap);
    }

    #[test]
    fn a_free_recording_slot_goes_to_a_stream_that_had_none() {
        let fake = tap_fake();
        let five = |indexes: &[u32]| -> String {
            let streams: Vec<String> = indexes
                .iter()
                .map(|index| {
                    format!(
                        r#"{{"index":{index},"sink":53,"properties":{{"application.process.id":"42"}}}}"#
                    )
                })
                .collect();
            format!("[{}]", streams.join(","))
        };
        fake.answer("-f json list sink-inputs", &five(&[1, 2, 3, 4, 5]));
        let source = source(&fake);
        let tap = source.start_meter(&[crate::Pid(42)]).unwrap();
        assert_eq!(*lock(&fake.recorded), [1, 2, 3, 4]);
        fake.answer("-f json list sink-inputs", &five(&[5]));
        source.hub().wake();
        wait_for(|| lock(&fake.recorded).contains(&5));
        drop(tap);
    }

    #[test]
    fn ending_a_tap_on_a_stalled_server_does_not_wait_for_it_and_finishes_later() {
        let fake = tap_fake();
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let first = source.start_tap(&[crate::Pid(42)], 0.5, SPEAKERS).unwrap();
        let second = source.start_tap(&[crate::Pid(7)], 0.5, SPEAKERS).unwrap();
        fake.hang.store(true, Ordering::SeqCst);
        let dropped = Instant::now();
        drop(first);
        drop(second);
        assert!(
            dropped.elapsed() < Duration::from_millis(900),
            "one short wait, then none while the server stalls"
        );
        assert!(file.read().is_some(), "listed until given back");
        fake.hang.store(false, Ordering::SeqCst);
        wait_for(|| file.read().is_none());
        for call in [
            "set-sink-input-volume 80 65536 60000",
            "set-sink-input-volume 81 50000",
            "set-sink-input-volume 90 65536 65536",
        ] {
            assert!(fake.setters().iter().any(|setter| setter == call), "{call}");
        }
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
