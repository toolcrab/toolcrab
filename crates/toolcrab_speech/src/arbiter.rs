//! One voice at a time across the app, and none while a recording is on. A voice (the dictation
//! replay, read-aloud speech) takes the floor before it sounds: the voice that has it is stopped
//! first, then the new one starts, so two never overlap. A recording start stops any voice, and
//! while a recording is on a voice is refused, not queued. Each grant has its own token, so the
//! late end of an older voice never frees the floor of a newer one. A voice that is asked for
//! before it can sound (a model loads first) notes the [`Era`] and takes the floor with
//! [`Arbiter::take_since`]: it is dropped when a recording began or another voice took the floor
//! meanwhile, or when its own check says no inside the turn (a newer request of the same voice), so
//! it never sounds after them or silences a newer one.
//!
//! Threads: any thread may call any method; one [`Arbiter`] is shared by clones. A sound's drop
//! ends before the next voice starts or a recording begins, on whichever thread it runs: the
//! holder's own drop of its [`Floor`], or the stop by [`Arbiter::take`] / [`Arbiter::record`],
//! which waits for a drop the holder has under way. The stop and the start of the sound run on the
//! calling thread, outside the state lock but inside the turn that gives the floor or starts a
//! recording. So the start, a sound's drop, and a sound's own threads its drop waits for (a
//! player's feeder, its event callback), may call [`Arbiter::sounding`], [`Arbiter::recording`],
//! [`Floor::with`] and drop a [`Floor`] or a [`RecordingOn`], but never [`Arbiter::take`],
//! [`Arbiter::record`] or [`Arbiter::hush`], nor anything that waits for a thread which may itself
//! wait in those (the dictation service thread): those wait for the turn, which may wait for that
//! drop, a deadlock. A stop that panics is caught and the floor is still given.

use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};

/// Who sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voice {
    /// The playback of a dictation's recording ([`crate::playback::Player`]).
    Replay,
    /// Synthesized speech ([`crate::speech_player::SpeechPlayer`]).
    ReadAloud,
}

/// Why [`Arbiter::take`] gave no floor.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused<E> {
    /// A recording is on: no voice sounds, and the sound was not started.
    Recording,
    /// The sound could not start; [`Arbiter::take`] has stopped the voice that sounded before all
    /// the same.
    Failed(E),
}

/// What has happened on an arbiter so far: the recordings begun and the floors given to each
/// voice. Only compared, by [`Arbiter::take_since`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Era {
    recordings: u64,
    /// Grants to each voice, by its place in [`Voice`].
    grants: [u64; 2],
}

impl Era {
    /// Whether a recording began, or a voice other than `voice` took the floor, after `self`.
    fn passed_for(self, now: Era, voice: Voice) -> bool {
        let other = 1 - voice as usize;
        now.recordings != self.recordings || now.grants[other] != self.grants[other]
    }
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
    /// Recordings on now; [`RecordingOn`]s not dropped.
    recordings: usize,
    /// The token of the last grant.
    last: u64,
    era: Era,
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
        self.grant(voice, None::<(Era, fn() -> bool)>, start)
            .map(|floor| floor.expect("granted without an era"))
    }

    /// [`Arbiter::take`], unless a recording began or a voice other than `voice` took the floor
    /// since `since` (from [`Arbiter::era`]), or `still_wanted` answers false: then `None`, the
    /// voice that sounds keeps the floor and `start` does not run. `still_wanted` runs inside the
    /// turn, before any stop, so a request it says is outdated never silences a grant made after
    /// the change it reads; it must not call the arbiter.
    pub fn take_since<S: Send + 'static, E>(
        &self,
        voice: Voice,
        since: Era,
        still_wanted: impl FnOnce() -> bool,
        start: impl FnOnce() -> Result<S, E>,
    ) -> Result<Option<Floor<S>>, Refused<E>> {
        self.grant(voice, Some((since, still_wanted)), start)
    }

    /// What has happened so far, for a later [`Arbiter::take_since`].
    pub fn era(&self) -> Era {
        lock(&self.0.state).era
    }

    /// Whether [`Arbiter::take_since`] of `voice` would be dropped now: a recording began or
    /// another voice took the floor since `since`.
    pub fn overtaken(&self, voice: Voice, since: Era) -> bool {
        since.passed_for(lock(&self.0.state).era, voice)
    }

    fn grant<S: Send + 'static, E>(
        &self,
        voice: Voice,
        since: Option<(Era, impl FnOnce() -> bool)>,
        start: impl FnOnce() -> Result<S, E>,
    ) -> Result<Option<Floor<S>>, Refused<E>> {
        let _turn = lock(&self.0.turn);
        let since = match since {
            Some((era, still_wanted)) => {
                if !still_wanted() {
                    return Ok(None);
                }
                Some(era)
            }
            None => None,
        };
        let old = {
            let mut state = lock(&self.0.state);
            if since.is_some_and(|since| since.passed_for(state.era, voice)) {
                return Ok(None);
            }
            if state.recordings > 0 {
                return Err(Refused::Recording);
            }
            state.holder.take()
        };
        silence(old);
        let sound = Arc::new(Slot {
            state: Mutex::new(SoundState {
                sound: Some(start().map_err(Refused::Failed)?),
                dropping: None,
            }),
            dropped: Condvar::new(),
        });
        let slot = sound.clone();
        let mut state = lock(&self.0.state);
        state.last += 1;
        state.era.grants[voice as usize] += 1;
        let token = state.last;
        state.holder = Some(Holder {
            token,
            voice,
            stop: Box::new(move || slot.stop_and_wait()),
        });
        Ok(Some(Floor {
            token,
            sound,
            arbiter: self.clone(),
        }))
    }

    /// A recording starts: the voice that sounds stops, and [`Arbiter::take`] is refused until
    /// every [`RecordingOn`] is dropped.
    pub fn record(&self) -> RecordingOn {
        self.stop_holder(true);
        RecordingOn(self.clone())
    }

    /// Stops the voice that has the floor, if any, without starting a recording: voices are not
    /// refused after it.
    pub fn hush(&self) {
        self.stop_holder(false);
    }

    /// Takes the floor from its voice and stops it in one turn; `record` counts a recording first.
    fn stop_holder(&self, record: bool) {
        let _turn = lock(&self.0.turn);
        let old = {
            let mut state = lock(&self.0.state);
            if record {
                state.recordings += 1;
                state.era.recordings += 1;
            }
            state.holder.take()
        };
        silence(old);
    }

    /// The voice that has the floor now.
    pub fn sounding(&self) -> Option<Voice> {
        lock(&self.0.state).holder.as_ref().map(|h| h.voice)
    }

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
    sound: Arc<Slot<S>>,
    arbiter: Arbiter,
}

/// The sound of one floor, shared by the [`Floor`] and the arbiter's stop.
struct Slot<S> {
    state: Mutex<SoundState<S>>,
    /// Notified when [`SoundState::dropping`] is cleared.
    dropped: Condvar,
}

struct SoundState<S> {
    sound: Option<S>,
    /// The thread dropping the sound, taken out and its drop not ended yet.
    dropping: Option<ThreadId>,
}

/// Clears [`SoundState::dropping`] when the drop of the sound ends, by a panic too.
struct DropEnd<'a, S>(&'a Slot<S>);

impl<S> Drop for DropEnd<'_, S> {
    fn drop(&mut self) {
        lock(&self.0.state).dropping = None;
        self.0.dropped.notify_all();
    }
}

impl<S> Slot<S> {
    /// Drops the sound, if still there, outside the slot's lock: a sound's threads may call
    /// [`Floor::with`] while its drop waits for them.
    fn stop(&self) {
        let sound = {
            let mut state = lock(&self.state);
            let Some(sound) = state.sound.take() else {
                return;
            };
            state.dropping = Some(thread::current().id());
            sound
        };
        let _end = DropEnd(self);
        drop(sound);
    }

    /// Stops the sound, or waits for its drop the holder has under way on another thread. On the
    /// dropping thread itself (a drop that wrongly calls [`Arbiter::take`] / [`Arbiter::record`])
    /// it does not wait.
    fn stop_and_wait(&self) {
        self.stop();
        let me = thread::current().id();
        let state = lock(&self.state);
        drop(
            self.dropped
                .wait_while(state, |s| s.dropping.is_some_and(|by| by != me))
                .unwrap_or_else(PoisonError::into_inner),
        );
    }
}

impl<S> Floor<S> {
    /// Runs `f` on the sound; `None` once it was stopped. A stop waits for `f` to return.
    pub fn with<R>(&self, f: impl FnOnce(&S) -> R) -> Option<R> {
        lock(&self.sound.state).sound.as_ref().map(f)
    }

    /// The sound was not stopped yet.
    pub fn is_on(&self) -> bool {
        lock(&self.sound.state).sound.is_some()
    }

    /// Stops the sound and frees the floor, as dropping it does.
    pub fn stop(self) {
        drop(self);
    }
}

impl<S> Drop for Floor<S> {
    /// Decision record: `docs/adr/0098-speech-player-sound.md`.
    fn drop(&mut self) {
        self.sound.stop();
        self.arbiter.release(self.token);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
