//! The worker thread `toolcrab-dictation-worker`: decodes the recorded audio of one job at a
//! time and reports each chunk as it is done, then a draft of the unfinished end when asked. It
//! loads the engines for a preload or the first job, keeps them while jobs come, drops them after
//! `IDLE` without one and loads others for a job with other model files.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use toolcrab_speech::SAMPLE_RATE;
use toolcrab_speech::cut::MAX_CHUNK;
use toolcrab_speech::engine::{Recognizer, Vad};
use toolcrab_speech::pipeline::{Carry, ChunkText, Draft, Policy, preview, transcribe_window};
use toolcrab_speech::wav;

use super::{Clock, Engines, Msg};

/// The engines are dropped after this long without a job. Ours.
pub const IDLE: Duration = Duration::from_secs(5 * 60);
/// The longest stretch of audio read and decoded at once: 5 minutes. Ours.
pub const WINDOW: u32 = SAMPLE_RATE * 300;

/// The files the engines of a job are loaded from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFiles {
    pub model: PathBuf,
    pub vad: PathBuf,
}

/// Decode `from..to` of the recording `audio` of dictation `id`.
pub struct Job {
    pub id: String,
    pub audio: PathBuf,
    /// Where the first window starts: the cut of a window depends on its start.
    pub base: u32,
    pub from: u32,
    pub to: u32,
    /// Every chunk up to `to` is final: the recording has ended, or a voice command closed its
    /// last chunk at `to` (`Controller::drafted`). Otherwise the job stops at the last chunk that
    /// is.
    pub last: bool,
    pub files: ModelFiles,
    pub policy: Policy,
    pub carry: Carry,
    /// Set: the job ends early with `Report::Aborted`; the chunks reported stay reported.
    pub abort: Arc<AtomicBool>,
    /// The final chunks are looked for; otherwise only the draft is made.
    pub finals: bool,
    /// Some: after the final chunks, a draft of the audio after them up to `to` is decoded
    /// (`pipeline::preview`); setting the flag ends only the draft, at once.
    pub draft: Option<Arc<AtomicBool>>,
    /// Where the speech of the last draft decoded ends (`pipeline::preview`'s `after`); 0 when
    /// no draft stands.
    pub drafted_to: u32,
}

/// What the worker tells the controller, in this order for a job: chunks and consumed marks,
/// at most one `Draft`, then exactly one of `Done`, `Failed` or `Aborted`.
#[derive(Debug)]
pub enum Report {
    Chunk {
        id: String,
        chunk: ChunkText,
    },
    /// The samples up to `to` are decoded.
    Consumed {
        id: String,
        to: u32,
    },
    /// `carry` and `base` (the start of the last window) are what the dictation's next job
    /// would continue from.
    Done {
        id: String,
        carry: Carry,
        base: u32,
    },
    /// The draft of the audio after the reported chunks up to `to`, decoded in `took_ms`; its
    /// text stands for those words until their chunk comes. `None`: it was ended (`Job::draft`)
    /// after `took_ms`. Not sent when there was nothing new to decode.
    Draft {
        id: String,
        to: u32,
        draft: Option<Draft>,
        took_ms: u64,
    },
    Failed {
        id: String,
        error: String,
        failure: Failure,
    },
    Aborted {
        id: String,
    },
}

/// What a job failed on (`Report::Failed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The speech model did not load.
    Model,
    /// The recording could not be read.
    Audio,
    /// The decoder gave an error.
    Decoder,
}

impl Report {
    pub fn id(&self) -> &str {
        match self {
            Self::Chunk { id, .. }
            | Self::Consumed { id, .. }
            | Self::Done { id, .. }
            | Self::Draft { id, .. }
            | Self::Failed { id, .. }
            | Self::Aborted { id } => id,
        }
    }
}

enum Order {
    Job(Box<Job>),
    /// Load the engines of these files unless they are loaded.
    Preload(ModelFiles),
    /// The clock jumped: look at the idle time again.
    Tick,
    Stop,
}

/// The running worker thread; dropping it stops the thread after the job at hand.
pub(super) struct Worker {
    orders: Sender<Order>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub(super) fn start(
        engines: Box<dyn Engines>,
        clock: Arc<dyn Clock>,
        reports: Sender<Msg>,
    ) -> io::Result<Self> {
        let (orders, inbox) = mpsc::channel();
        let tick = orders.clone();
        clock.on_jump(Box::new(move || {
            let _ = tick.send(Order::Tick);
        }));
        let thread = thread::Builder::new()
            .name("toolcrab-dictation-worker".into())
            .spawn(move || run(engines.as_ref(), clock.as_ref(), &inbox, &reports))?;
        Ok(Self {
            orders,
            thread: Some(thread),
        })
    }

    pub(super) fn send(&self, job: Job) {
        let _ = self.orders.send(Order::Job(Box::new(job)));
    }

    pub(super) fn preload(&self, files: ModelFiles) {
        let _ = self.orders.send(Order::Preload(files));
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.orders.send(Order::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Loaded {
    files: ModelFiles,
    rec: Box<dyn Recognizer>,
    vad: Box<dyn Vad>,
}

fn run(engines: &dyn Engines, clock: &dyn Clock, inbox: &Receiver<Order>, reports: &Sender<Msg>) {
    let idle_ms = IDLE.as_millis() as u64;
    let mut loaded: Option<Loaded> = None;
    let mut last_used = clock.now_ms();
    loop {
        let order = if loaded.is_some() {
            let left = idle_ms.saturating_sub(clock.now_ms().saturating_sub(last_used));
            match inbox.recv_timeout(Duration::from_millis(left)) {
                Ok(order) => Some(order),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match inbox.recv() {
                Ok(order) => Some(order),
                Err(_) => return,
            }
        };
        match order {
            Some(Order::Stop) => return,
            Some(Order::Job(job)) => {
                let report = run_job(&mut loaded, engines, clock, *job, reports);
                let _ = reports.send(Msg::Work(report));
                last_used = clock.now_ms();
            }
            Some(Order::Preload(files)) => {
                if let Err(error) = load(&mut loaded, engines, files) {
                    log::warn!("cannot preload the speech model: {error}");
                }
                last_used = clock.now_ms();
            }
            Some(Order::Tick) | None => {}
        }
        if loaded.is_some() && clock.now_ms().saturating_sub(last_used) >= idle_ms {
            loaded = None;
        }
    }
}

fn load(
    loaded: &mut Option<Loaded>,
    engines: &dyn Engines,
    files: ModelFiles,
) -> Result<(), String> {
    if loaded.as_ref().is_some_and(|l| l.files == files) {
        return Ok(());
    }
    // The old engines go first: two models at once may not fit in memory.
    *loaded = None;
    let (rec, vad) = engines
        .load(&files.model, &files.vad)
        .map_err(|error| format!("cannot load the speech model: {error}"))?;
    *loaded = Some(Loaded { files, rec, vad });
    Ok(())
}

fn run_job(
    loaded: &mut Option<Loaded>,
    engines: &dyn Engines,
    clock: &dyn Clock,
    job: Job,
    reports: &Sender<Msg>,
) -> Report {
    let Job {
        id,
        audio,
        base,
        from,
        to,
        last,
        files,
        policy,
        mut carry,
        abort,
        finals,
        draft,
        drafted_to,
    } = job;
    if abort.load(Ordering::Relaxed) {
        return Report::Aborted { id };
    }
    if let Err(error) = load(loaded, engines, files) {
        return Report::Failed {
            id,
            error,
            failure: Failure::Model,
        };
    }
    let engines = loaded.as_mut().expect("loaded above");
    let mut reported = false;
    let mut on_chunk = |chunk: ChunkText| {
        reported = true;
        let _ = reports.send(Msg::Work(Report::Chunk {
            id: id.clone(),
            chunk,
        }));
    };
    let mut pos = base.min(from);
    let mut from = from;
    while finals && from < to {
        let asked = to.min(pos.saturating_add(WINDOW));
        let samples = match wav::read_range(&audio, pos, asked) {
            Ok(samples) => samples,
            Err(error) => {
                return Report::Failed {
                    id,
                    error: format!("cannot read the recording: {error}"),
                    failure: Failure::Audio,
                };
            }
        };
        let end = pos + samples.len() as u32;
        let final_window = last && (end == to || end < asked);
        let full = end - pos == WINDOW;
        let mut decode = |last_window: bool, carry: &mut Carry| {
            transcribe_window(
                &samples,
                pos,
                from,
                last_window,
                carry,
                engines.vad.as_mut(),
                engines.rec.as_mut(),
                &policy,
                &abort,
                &mut on_chunk,
            )
        };
        let mut next = decode(final_window, &mut carry);
        // A full window without a pause would never settle: take all of it as final.
        if matches!(next, Ok(n) if n <= pos) && !final_window && full {
            next = decode(true, &mut carry);
        }
        let next = match next {
            Ok(next) => next,
            Err(error) => {
                return Report::Failed {
                    id,
                    error: error.to_string(),
                    failure: Failure::Decoder,
                };
            }
        };
        if abort.load(Ordering::Relaxed) {
            return Report::Aborted { id };
        }
        if next > from {
            let _ = reports.send(Msg::Work(Report::Consumed {
                id: id.clone(),
                to: next,
            }));
            from = next;
        }
        if final_window || !full {
            break;
        }
        pos = next;
    }
    // A draft ended before it began is no slow one.
    if let Some(stop) = draft.filter(|stop| !last && !stop.load(Ordering::Relaxed)) {
        let started = clock.steady_ms();
        // A chunk report cleared the draft shown: its words need a draft again.
        let after = if reported { 0 } else { drafted_to };
        let start = from.max(to.saturating_sub(MAX_CHUNK));
        let made = wav::read_range(&audio, start, to)
            .map_err(|error| format!("cannot read the recording: {error}"))
            .and_then(|samples| {
                let (vad, rec) = (engines.vad.as_mut(), engines.rec.as_mut());
                preview(&samples, start, after, &carry, vad, rec, &policy, &stop)
                    .map_err(|e| e.to_string())
            });
        let took_ms = clock.steady_ms().saturating_sub(started);
        let ended = stop.load(Ordering::Relaxed);
        match made {
            Ok(draft) if draft.is_some() || ended => {
                let _ = reports.send(Msg::Work(Report::Draft {
                    id: id.clone(),
                    to,
                    draft,
                    took_ms,
                }));
            }
            Ok(_) => {}
            Err(error) => log::warn!("no draft of dictation {id}: {error}"),
        }
    }
    if abort.load(Ordering::Relaxed) {
        return Report::Aborted { id };
    }
    Report::Done {
        id,
        carry,
        base: pos,
    }
}
