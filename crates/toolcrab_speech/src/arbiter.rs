//! One voice at a time across the app, and none while a recording is on. A voice (the dictation
//! replay, read-aloud speech) takes the floor before it sounds: the voice that has it is stopped
//! first, then the new one starts, so two never overlap. A recording start stops any voice, and
//! while a recording is on a voice is refused, not queued. Each grant has its own token, so the
//! late end of an older voice never frees the floor of a newer one.
//!
//! Threads: any thread may call any method; one `Arbiter` is shared by clones. The stop of a
//! voice (dropping its sound) and `take`'s `start` run on the calling thread, outside the state
//! lock but inside the turn that gives the floor or starts a recording. So they, and a sound's own
//! threads a stop waits for (a player's feeder), may call `sounding`, `recording`,
//! [`Floor::with`] and drop a `Floor` or a `RecordingOn`, but never `take` or `record`: those
//! wait for the turn they run in. A stop that panics is caught and the floor is still given.

use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Who sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voice {
    /// The playback of a dictation's recording (`playback::Player`).
    Replay,
    /// Synthesized speech (`speech_player::SpeechPlayer`).
    ReadAloud,
}

/// Why `take` gave no floor.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused<E> {
    /// A recording is on; the voice that sounds (none) is left as it is.
    Recording,
    /// `start` failed; the voice that sounded before is stopped all the same.
    Failed(E),
}

/// Who has the floor and whether a recording is on. Cheap to clone; clones share one state.
#[derive(Clone, Default)]
pub struct Arbiter(Arc<Shared>);

#[derive(Default)]
struct Shared {
    /// Held while the floor is given or a recording starts, so the stop of the old voice and the
    /// start of the new one never interleave with another grant.
    turn: Mutex<()>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Recordings on now; `RecordingOn`s not dropped.
    recordings: usize,
    /// The token of the last grant.
    last: u64,
    holder: Option<Holder>,
}

struct Holder {
    token: u64,
    voice: Voice,
    stop: Box<dyn FnOnce() + Send>,
}

impl Arbiter {
    /// Gives the floor to `voice`: stops the voice that has it, then runs `start`, which makes the
    /// sound. The sound is kept in the [`Floor`]; dropping it stops the sound. Refused while a
    /// recording is on (`start` does not run).
    pub fn take<S: Send + 'static, E>(
        &self,
        voice: Voice,
        start: impl FnOnce() -> Result<S, E>,
    ) -> Result<Floor<S>, Refused<E>> {
        let _turn = lock(&self.0.turn);
        let old = {
            let mut state = lock(&self.0.state);
            if state.recordings > 0 {
                return Err(Refused::Recording);
            }
            state.holder.take()
        };
        silence(old);
        let sound = Arc::new(Mutex::new(Some(start().map_err(Refused::Failed)?)));
        let slot = sound.clone();
        let mut state = lock(&self.0.state);
        state.last += 1;
        let token = state.last;
        state.holder = Some(Holder {
            token,
            voice,
            stop: Box::new(move || drop(take_sound(&slot))),
        });
        Ok(Floor {
            token,
            voice,
            sound,
            arbiter: self.clone(),
        })
    }

    /// A recording starts: the voice that sounds stops, and `take` is refused until every
    /// `RecordingOn` is dropped.
    pub fn record(&self) -> RecordingOn {
        let _turn = lock(&self.0.turn);
        let old = {
            let mut state = lock(&self.0.state);
            state.recordings += 1;
            state.holder.take()
        };
        silence(old);
        RecordingOn(self.clone())
    }

    /// The voice that has the floor.
    pub fn sounding(&self) -> Option<Voice> {
        lock(&self.0.state).holder.as_ref().map(|h| h.voice)
    }

    /// A recording is on.
    pub fn recording(&self) -> bool {
        lock(&self.0.state).recordings > 0
    }

    /// Frees the floor when grant `token` still has it.
    fn release(&self, token: u64) {
        let mut state = lock(&self.0.state);
        if state.holder.as_ref().is_some_and(|h| h.token == token) {
            state.holder = None;
        }
    }
}

/// Runs the stop of the voice that lost the floor; a panic in it is caught.
fn silence(holder: Option<Holder>) {
    if let Some(holder) = holder {
        let _ = panic::catch_unwind(AssertUnwindSafe(holder.stop));
    }
}

/// A recording that is on, from [`Arbiter::record`]; dropping it ends it.
pub struct RecordingOn(Arbiter);

impl Drop for RecordingOn {
    fn drop(&mut self) {
        let mut state = lock(&self.0.0.state);
        state.recordings = state.recordings.saturating_sub(1);
    }
}

/// The floor of one voice and its sound `S`. The sound is dropped (stopped) when the arbiter
/// gives the floor to another voice or a recording starts, or when this is dropped; dropping it
/// also frees the floor, unless a newer voice has it. Drop it when the sound ends by itself.
pub struct Floor<S> {
    token: u64,
    voice: Voice,
    sound: Arc<Mutex<Option<S>>>,
    arbiter: Arbiter,
}

impl<S> Floor<S> {
    /// Runs `f` on the sound; `None` once it was stopped. A stop waits for `f` to return.
    pub fn with<R>(&self, f: impl FnOnce(&S) -> R) -> Option<R> {
        lock(&self.sound).as_ref().map(f)
    }

    /// The sound was not stopped yet.
    pub fn is_on(&self) -> bool {
        lock(&self.sound).is_some()
    }

    pub fn voice(&self) -> Voice {
        self.voice
    }

    /// Stops the sound and frees the floor, as dropping it does.
    pub fn stop(self) {
        drop(self);
    }
}

impl<S> Drop for Floor<S> {
    fn drop(&mut self) {
        // The sound stops before the floor is free, so a voice granted next never overlaps it.
        drop(take_sound(&self.sound));
        self.arbiter.release(self.token);
    }
}

/// Takes the sound out of its slot, so it is dropped outside the slot's lock.
fn take_sound<S>(slot: &Mutex<Option<S>>) -> Option<S> {
    lock(slot).take()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
