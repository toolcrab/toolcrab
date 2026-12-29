//! The plain parts of per-app volume on Windows: the session volume a gain asks for, the factor a
//! boosted app's captured sound is played back with, the processes a process loopback must capture,
//! when a capture runs only for the spectrum, when an app that plays nothing has no streams
//! ([`LastPlayed`]), where a boost plays and when it is tried again, when an app sent to another
//! device gets its own device back, and the list of changed sessions and routed apps kept for a
//! crash. Plain Rust, so it builds and is tested on every OS; the Windows-only modules next to it
//! talk to Core Audio.
//!
//! Up to 100 % an app's volume is its session volume (`ISimpleAudioVolume`), with no delay. Above
//! 100 %, and from [`REPLAY_FLOOR`] up with an equalizer, it plays through a "boost": its session
//! is made almost silent ([`QUIET`]), its sound is captured with a process loopback (which follows
//! the session volume), brought back to its own level, filtered ([`ReplayFilter`]) and played again
//! × gain, and × the volume the user gave it in the Windows mixer when it has none in Toolcrab
//! ([`heard_gain`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::audio_model::{ChannelSide, SESSION_ACTIVE, channel_side};
use crate::audio::{TapGain, peak_of};
use crate::capabilities::Support;
use crate::equalizer::{EqCurve, Equalizer};
use crate::{BoostProblem, ChannelGains, Mixdown, TapError};

/// The session volume of a boosted app (-60 dB): its own sound is inaudible, and the captured
/// copy keeps its full float precision when it is multiplied back.
pub const QUIET: f32 = 0.001;

/// The lowest gain an equalizer plays through a boost at (-40 dB, 10 % on the slider): the app's
/// own unfiltered sound at [`QUIET`] is then at least 20 dB below the copy. Below it the app plays
/// directly at its gain, without the equalizer.
pub const REPLAY_FLOOR: f32 = 0.01;

/// A captured block whose peak is above this many times the session volume it was meant to be
/// captured at is not played: the session is not at that volume (it is still being lowered,
/// or someone raised it), and multiplying it back would blast.
pub const GUARD: f32 = 4.0;

/// The first Windows build with process loopback capture (Windows Server 2022, Windows 11).
pub const LOOPBACK_BUILD: u32 = 20348;

/// Whether Windows build `build` (`None`: unknown) captures one process's sound.
pub fn has_process_loopback(build: Option<u32>) -> bool {
    build.is_some_and(|build| build >= LOOPBACK_BUILD)
}

/// Whether Windows build `build` can play an app through a boost, above 100 % or with an
/// equalizer; `audio`: per-app volume itself.
pub fn boost_support(audio: Support, build: Option<u32>) -> Support {
    if audio.usable() && has_process_loopback(build) {
        Support::Available
    } else {
        Support::Absent
    }
}

/// Whether `gain` and the equalizer `curve` play through a boost, where the boost works: a gain
/// above 1, or a curve that is not flat at a gain from [`REPLAY_FLOOR`] up.
pub fn boosted(gain: f32, curve: &EqCurve, can_boost: bool) -> bool {
    can_boost && (gain > 1.0 || (gain >= REPLAY_FLOOR && !curve.is_flat()))
}

/// The session's master volume for `gain`: [`QUIET`] while boosted, else `gain` within 0..=1.
pub fn session_volume(gain: f32, boosted: bool) -> f32 {
    if boosted {
        QUIET
    } else {
        crate::clamp_volume(gain)
    }
}

/// The master volume a held session gets for `gain`. While boosted, one that does not play
/// (`active`) is not lowered, as Windows saves an idle session's volume for the app's next run
/// and that would start near silent: it waits at `gain`, so the app does not start louder than
/// that, or above 1 at what it had before Toolcrab (`None`).
pub fn held_volume(gain: f32, boosted: bool, active: bool) -> Option<f32> {
    if boosted && !active {
        (gain <= 1.0).then(|| session_volume(gain, false))
    } else {
        Some(session_volume(gain, boosted))
    }
}

/// The gain an app is heard at through a tap of `gain`: a `relative` tap scales `own`, the volume
/// the app had in the system mixer ([`loudest_own`]); any other replaces it.
pub fn heard_gain(gain: f32, relative: bool, own: f32) -> f32 {
    if relative {
        crate::relative_level(own, gain)
    } else {
        gain
    }
}

/// The volume of an app whose sessions had `volumes` before the tap: the loudest. One copy carries
/// all its sessions, so a quieter one is captured quieter by its share ([`session_write`]).
pub fn loudest_own(volumes: impl IntoIterator<Item = f32>) -> f32 {
    volumes.into_iter().fold(0.0, f32::max)
}

/// How a tap plays the sessions of its app.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Playing {
    pub gain: f32,
    pub balance: f32,
    /// See [`TapGain::relative`].
    pub relative: bool,
    /// Whether a boost plays the app.
    pub boosted: bool,
    /// Whether it has no boost only because the app plays nothing ([`LastPlayed`]).
    pub resting: bool,
    /// The app's own volume ([`loudest_own`]).
    pub own: f32,
}

impl Playing {
    /// The share of the app's own volume that a session which had `volume` keeps while lowered:
    /// 1 for the loudest, and for all where the tap replaces their volumes.
    pub fn share(&self, volume: f32) -> f32 {
        if self.relative && self.own > 0.0 {
            volume / self.own
        } else {
            1.0
        }
    }
}

/// [`Playing::boosted`] and [`Playing::resting`] of an app that asks for a boost (`wanted`) and
/// whose streams may run or not ([`LastPlayed`]); `can_run`: its boost runs, or may be tried now.
pub fn boost_state(wanted: bool, streams_run: bool, can_run: bool) -> (bool, bool) {
    (wanted && streams_run && can_run, wanted && !streams_run)
}

/// Whether the sessions of an app, last written for `applied`, have to be written for `now`.
/// An app without a boost differs once it rests: it gets its own volume back then.
pub fn outdated(applied: Option<&Playing>, now: &Playing) -> bool {
    applied != Some(now)
}

/// What a session that had `original` gets now; `active`: it plays. `None` gives `original` back
/// ([`held_volume`]), also while the app is resting ([`Playing::resting`]). While boosted the copy
/// carries the balance, so the channels keep theirs.
pub fn session_write(original: &Original, playing: &Playing, active: bool) -> Option<Written> {
    let &Playing {
        gain,
        balance,
        relative,
        boosted,
        resting,
        ..
    } = playing;
    let heard = heard_gain(gain, relative, original.volume);
    if !boosted {
        if resting && held_volume(heard, true, false).is_none() {
            return None;
        }
        let (volume, channels) = if relative {
            relative_volumes(original, gain, balance)
        } else {
            (
                session_volume(gain, false),
                channel_volumes(original.channels.len(), balance),
            )
        };
        return Some(Written {
            gain,
            balance,
            lowered: false,
            volumes: Original { volume, channels },
        });
    }
    let share = if active {
        playing.share(original.volume)
    } else {
        1.0
    };
    Some(Written {
        gain,
        balance: 0.0,
        lowered: active,
        volumes: Original {
            volume: held_volume(heard, true, active)? * share,
            channels: original.channels.clone(),
        },
    })
}

/// Whether a boost still has to lower its sessions (`lowered`; `None`: no boost) while one of them
/// plays (`playing`). An idle app is left alone: it hushes when it starts playing, which applies
/// its volumes again.
pub fn leading(lowered: Option<bool>, playing: impl IntoIterator<Item = bool>) -> bool {
    lowered == Some(false) && playing.into_iter().any(|playing| playing)
}

/// Whether a session of a boost that may not lower yet (`ready` false) keeps the volume it has:
/// one that plays (`active`) does, as the copy is not heard yet. An idle one follows the gain at
/// once, so it does not start at an old volume.
pub fn keeps_volume(boosted: bool, ready: bool, active: bool) -> bool {
    boosted && !ready && active
}

/// The master volume a session holds and since when, on the `clock` of the captured blocks (100 ns
/// units). Every write and every read of that volume is noted here ([`HeldLevel::hold`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeldLevel {
    volume: f32,
    since: u64,
    /// The loudest its blocks may still be from before `since`.
    earlier: f32,
}

impl HeldLevel {
    /// A session found at `volume` at `now`.
    pub fn new(volume: f32, now: u64) -> Self {
        Self {
            volume,
            since: now,
            earlier: volume,
        }
    }

    /// The session is at `volume` at `now`; the same volume again changes nothing. A change
    /// reaches the captured blocks within `settle`.
    pub fn hold(&mut self, volume: f32, now: u64, settle: u64) {
        if volume != self.volume {
            self.earlier = self.loudest(now, settle);
            self.volume = volume;
            self.since = now;
        }
    }

    /// The highest volume a block captured at `now` may have been taken at.
    pub fn loudest(&self, now: u64, settle: u64) -> f32 {
        if now < self.since.saturating_add(settle) {
            self.volume.max(self.earlier)
        } else {
            self.volume
        }
    }
}

/// What a boost divides its blocks by until its sessions are lowered ([`Replay::before`]): the
/// loudest any of its sessions (`levels`) may be captured at. Too high plays a moment too quiet;
/// too low would blast.
pub fn volume_before(levels: impl IntoIterator<Item = HeldLevel>, now: u64, settle: u64) -> f32 {
    levels
        .into_iter()
        .map(|level| level.loudest(now, settle))
        .fold(0.0, f32::max)
}

/// Whether a session lowered to `written` for a boost and read at `observed` is still there: within
/// half of what was written, so a quieter session ([`Playing::share`]) set to 0 is not.
pub fn still_lowered(written: f32, observed: f32) -> bool {
    (observed - written).abs() <= written / 2.0
}

/// Whether a boost may take its sessions as lowered, from each held session's (playing, written at
/// [`QUIET`]): one plays and every playing one was written. Else the copy would play its full gain
/// over an app still heard at its own volume.
pub fn all_lowered(sessions: impl IntoIterator<Item = (bool, bool)>) -> bool {
    let mut any = false;
    for (playing, written) in sessions {
        if playing && !written {
            return false;
        }
        any |= playing;
    }
    any
}

/// Whether a session going to `state` hushes its app's boosted copy: one Toolcrab holds lowered
/// (`boosted`) starts playing at the volume it had before, until the worker lowers it again.
pub fn state_hushes(boosted: bool, state: i32) -> bool {
    boosted && state == SESSION_ACTIVE
}

/// How many changed processes [`Changed`] tells apart.
const MOST_CHANGED: usize = 64;

/// The processes whose sessions were changed from outside since the worker last looked: the copies
/// of their apps ([`Hush`]) play silence, every other copy plays on. The session callbacks and the
/// audio threads use it, so it is atomics only.
pub struct Changed {
    /// The pids, plus 1 (0: a free slot).
    slots: [AtomicU64; MOST_CHANGED],
    /// A process that is not known, or more than fit: every app counts as changed.
    all: AtomicBool,
}

impl Changed {
    pub const fn new() -> Self {
        Self {
            slots: [const { AtomicU64::new(0) }; MOST_CHANGED],
            all: AtomicBool::new(false),
        }
    }

    /// A session of `pid` (`None`: unknown, so it may be any app's) changed.
    pub fn mark(&self, pid: Option<u32>) {
        let Some(pid) = pid else {
            self.all.store(true, Ordering::SeqCst);
            return;
        };
        let value = u64::from(pid) + 1;
        for slot in &self.slots {
            match slot.compare_exchange(0, value, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return,
                Err(found) if found == value => return,
                Err(_) => {}
            }
        }
        self.all.store(true, Ordering::SeqCst);
    }

    /// Whether a change waits for the worker.
    pub fn pending(&self) -> bool {
        self.all.load(Ordering::SeqCst)
            || self
                .slots
                .iter()
                .any(|slot| slot.load(Ordering::SeqCst) != 0)
    }

    fn touches(&self, pids: &[u32]) -> bool {
        self.all.load(Ordering::SeqCst)
            || self.slots.iter().any(|slot| {
                let value = slot.load(Ordering::SeqCst);
                value != 0 && pids.iter().any(|&pid| u64::from(pid) + 1 == value)
            })
    }

    /// Takes the changes for the worker, which reads the sessions and applies the volumes next.
    /// `hold` has to hold the copies they touch ([`ChangedApps::hold`]): it runs before they are
    /// cleared here, so no block slips through in between.
    pub fn take(&self, hold: impl FnOnce(&ChangedApps)) -> ChangedApps {
        let mut taken = ChangedApps {
            pids: Vec::new(),
            all: self.all.load(Ordering::SeqCst),
        };
        let mut read = Vec::new();
        for slot in &self.slots {
            let value = slot.load(Ordering::SeqCst);
            if value != 0 {
                read.push(slot);
                taken.pids.push((value - 1) as u32);
            }
        }
        hold(&taken);
        for slot in read {
            slot.store(0, Ordering::SeqCst);
        }
        if taken.all {
            self.all.store(false, Ordering::SeqCst);
        }
        taken
    }
}

impl Default for Changed {
    fn default() -> Self {
        Self::new()
    }
}

/// Changes taken from [`Changed`] whose apps did not have their volumes applied again yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangedApps {
    pids: Vec<u32>,
    all: bool,
}

impl ChangedApps {
    pub fn is_empty(&self) -> bool {
        !self.all && self.pids.is_empty()
    }

    /// Whether the app with the processes `pids` is one of them.
    pub fn touches(&self, pids: &[u32]) -> bool {
        self.all || self.pids.iter().any(|pid| pids.contains(pid))
    }

    pub fn add(&mut self, newer: ChangedApps) {
        self.pids.extend(newer.pids);
        self.all |= newer.all;
    }

    /// Silences the copies of these apps among `copies` until [`ChangedApps::release`].
    pub fn hold<'a>(&self, copies: impl IntoIterator<Item = &'a Hush>) {
        self.set(copies, u64::MAX);
    }

    /// The volumes are applied: the copies of these apps play the blocks captured from `from`
    /// on (a newer change still silences them).
    pub fn release<'a>(self, copies: impl IntoIterator<Item = &'a Hush>, from: u64) {
        self.set(copies, from);
    }

    fn set<'a>(&self, copies: impl IntoIterator<Item = &'a Hush>, until: u64) {
        for copy in copies {
            if self.touches(&copy.pids) {
                copy.until.store(until, Ordering::SeqCst);
            }
        }
    }
}

/// Whether one app's copy is silent because a session of that app changed: its blocks may be
/// captured at a volume Toolcrab does not know.
pub struct Hush {
    pids: Vec<u32>,
    /// Blocks captured before this time are not played.
    until: AtomicU64,
}

impl Hush {
    /// For the copy of the app with the processes `pids`. It starts silent while the app is one
    /// of `changed`, and until any of `others` with one of its processes (the copy it takes over
    /// from) is released, where that time is known.
    ///
    /// Decision record: `docs/adr/0023-windows-audio-hush.md`.
    pub fn new<'a>(
        pids: &[u32],
        changed: &ChangedApps,
        others: impl IntoIterator<Item = &'a Hush>,
    ) -> Self {
        let until = if changed.touches(pids) {
            u64::MAX
        } else {
            others
                .into_iter()
                .filter(|other| other.pids.iter().any(|pid| pids.contains(pid)))
                .map(|other| other.until.load(Ordering::SeqCst))
                .filter(|&until| until != u64::MAX)
                .max()
                .unwrap_or(0)
        };
        Self {
            pids: pids.to_vec(),
            until: AtomicU64::new(until),
        }
    }

    /// Whether a block captured at `captured` is not played, with the changes in `changed`.
    pub fn hushes(&self, changed: &Changed, captured: u64) -> bool {
        // In this order: `Changed::take` holds the copy before it clears the change.
        changed.touches(&self.pids) || captured < self.until.load(Ordering::SeqCst)
    }
}

/// The volumes of a session's `count` channels for `balance` (-1 full left ..= 1 full right):
/// the side the balance moves away from fades, the centre and the LFE keep the quieter side's.
pub fn channel_volumes(count: usize, balance: f32) -> Vec<f32> {
    let gains = ChannelGains::new(1.0, balance, count);
    (0..count)
        .map(|index| match channel_side(index, count) {
            Some(ChannelSide::Left) => gains.left,
            Some(ChannelSide::Right) => gains.right,
            None => gains.left.min(gains.right),
        })
        .collect()
}

/// The master and channel volumes a relative tap ([`TapGain::relative`]) gives a session that had
/// `original`: each × its factor for `gain` and `balance` ([`crate::relative_level`]), so a gain of
/// 1 at the centre keeps what it had.
pub fn relative_volumes(original: &Original, gain: f32, balance: f32) -> (f32, Vec<f32>) {
    let factors = channel_volumes(original.channels.len(), balance);
    let channels = original
        .channels
        .iter()
        .zip(factors)
        .map(|(channel, factor)| crate::clamp_volume(crate::relative_level(*channel, factor)))
        .collect();
    let master = crate::clamp_volume(crate::relative_level(original.volume, gain));
    (master, channels)
}

/// What a tap last wrote on a session: `volumes`, from `gain` and `balance`.
#[derive(Debug, Clone, PartialEq)]
pub struct Written {
    pub gain: f32,
    pub balance: f32,
    /// The master is almost silent for a boost ([`QUIET`]), not a volume of `gain`.
    pub lowered: bool,
    pub volumes: Original,
}

/// The writes of one pass that lowers a boost's sessions, for the volume its copy then divides by.
#[derive(Debug, Default)]
pub struct Lowering {
    /// Each session's (playing, written), for [`all_lowered`].
    sessions: Vec<(bool, bool)>,
    /// The share of the loudest playing session ([`Playing::share`]) and what a share of 1 is
    /// captured at; `None` there: that session is no longer where it was written.
    loudest: Option<(f32, Option<f32>)>,
}

impl Lowering {
    /// A session of `share` that plays or not was set to `target` (`written`: Windows took it);
    /// `observe` reads its volume back, asked only where the answer counts: the loudest one
    /// tells the most exactly what a share of 1 is captured at.
    pub fn wrote(
        &mut self,
        playing: bool,
        written: bool,
        share: f32,
        target: f32,
        observe: impl FnOnce() -> Option<f32>,
    ) {
        self.sessions.push((playing, written));
        if playing
            && written
            && share > 0.0
            && self.loudest.is_none_or(|(most, _)| share > most)
            && let Some(volume) = observe()
        {
            let lowered = still_lowered(target, volume);
            self.loudest = Some((share, lowered.then_some(volume / share)));
        }
    }

    /// The session volume a share of 1 is captured at once lowered; `None`: not all are lowered
    /// (one changed from outside since its write too), so the next pass writes again.
    pub fn quiet(self) -> Option<f32> {
        let (_, quiet) = self.loudest?;
        quiet.filter(|_| all_lowered(self.sessions))
    }
}

/// What to keep of a tap's write on a session that had `original`, to tell a later change from
/// outside ([`rebased_original`]): a `relative` tap's, and any tap's that gave the session its own
/// volume back (`write` is `None`, as from [`session_write`]) while no session of the app plays
/// (`idle`). A change over a volume the tap set in place of the app's own is put back, and so is
/// one on the idle session of an app that plays on another: the mixer moves both, and the playing
/// one is put back too.
pub fn kept_write(
    original: &Original,
    write: Option<Written>,
    relative: bool,
    idle: bool,
) -> Option<Written> {
    match write {
        Some(write) => relative.then_some(write),
        None => idle.then(|| Written {
            gain: 1.0,
            balance: 0.0,
            lowered: false,
            volumes: original.clone(),
        }),
    }
}

/// What a session has as its own once it reads `observed` after a tap wrote `written`
/// ([`kept_write`]) from `original`: each volume [`crate::rebased_before`] (a change from outside
/// is the user's), the master's factor being the gain and each channel's the balance's, as in
/// [`relative_volumes`]. Channels whose count changed keep what they had. A lowered session shows
/// about 0 % in the Windows mixer, so a master changed there is the volume the user wants as it is,
/// 0 included, never divided by the lowering.
pub fn rebased_original(original: &Original, written: &Written, observed: &Original) -> Original {
    let rebased = |before: f32, written: f32, observed: f32, factor: f32| {
        crate::rebased_before(
            before.into(),
            written.into(),
            observed.into(),
            factor.into(),
            1.0,
        ) as f32
    };
    let count = original.channels.len();
    let channels = if written.volumes.channels.len() == count && observed.channels.len() == count {
        let factors = channel_volumes(count, written.balance);
        (0..count)
            .map(|index| {
                rebased(
                    original.channels[index],
                    written.volumes.channels[index],
                    observed.channels[index],
                    factors[index],
                )
            })
            .collect()
    } else {
        original.channels.clone()
    };
    let volume = if !written.lowered {
        rebased(
            original.volume,
            written.volumes.volume,
            observed.volume,
            written.gain,
        )
    } else if still_lowered(written.volumes.volume, observed.volume) {
        original.volume
    } else {
        observed.volume
    };
    Original { volume, channels }
}

/// The volumes Windows has of a session for the app's next run, as far as known (`None`: not).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeftWith(Option<Original>);

impl LeftWith {
    /// The session was read at `volumes`.
    pub fn found(&mut self, volumes: Original) {
        self.0 = Some(volumes);
    }

    /// Toolcrab set the session to `volume` and `channels` (`None`: left as they were). `kept`:
    /// that worked and the session had not expired by then, as a later write is not kept for
    /// the next run.
    pub fn wrote(&mut self, volume: f32, channels: Option<&[f32]>, kept: bool) {
        let before = self.0.take();
        let channels = match (channels, &before) {
            (Some(channels), _) => channels.to_vec(),
            (None, Some(before)) => before.channels.clone(),
            (None, None) => Vec::new(),
        };
        let now = Original { volume, channels };
        self.0 = (kept || before.as_ref() == Some(&now)).then_some(now);
    }

    /// Whether setting the session to `volume` and `channels` (empty: left as they are) changes
    /// nothing.
    pub fn stays(&self, volume: f32, channels: &[f32]) -> bool {
        self.0.as_ref().is_some_and(|left| {
            left.volume == volume && (channels.is_empty() || left.channels == channels)
        })
    }

    pub fn volumes(&self) -> Option<&Original> {
        self.0.as_ref()
    }

    /// Whether that is exactly `original`; one without channels tells only the volume.
    pub fn is(&self, original: &Original) -> bool {
        self.stays(original.volume, &original.channels)
    }
}

/// What came of giving a session its own volumes back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Restored {
    /// Windows has them for it ([`LeftWith::is`]).
    pub own: bool,
    /// They were written even where the session already had them, and Windows took them.
    pub wrote: bool,
    /// It had not expired by then.
    pub open: bool,
}

impl Restored {
    /// Whether the app starts next with proper volumes, whatever an earlier session of it was
    /// left at: these are the last ones Windows was given for it.
    pub fn settles(self) -> bool {
        self.own && self.wrote && self.open
    }
}

/// The factor a captured block is played back with: `gain` over the session volume it was captured
/// at; 0 (silence) when the block's `peak` does not fit that volume ([`fits_session`]).
pub fn replay_factor(gain: f32, session: f32, peak: f32) -> f32 {
    if !gain.is_finite() || !fits_session(session, peak, false) {
        return 0.0;
    }
    gain.max(0.0) / session
}

/// How a boost's copy plays the blocks it captures, by capture time (QPC, 100 ns units).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Replay {
    /// The highest session volume before the lowering; 0 plays nothing.
    pub before: f32,
    /// The session volume after the lowering; 0 plays nothing.
    pub quiet: f32,
    /// The first capture time surely taken at `quiet`; `u64::MAX` while not lowered.
    pub from: u64,
    /// The first mix time at which the app is surely no longer heard at `before`; `u64::MAX`
    /// while not lowered.
    pub gone: u64,
}

impl Replay {
    /// The factor for a block captured at `captured` with `peak`, boosted to `gain`, that is
    /// mixed no earlier than `mixed` (same clock). Captured before `from`, it was taken at up
    /// to `before`: while the app may still be heard (`mixed` before `gone`) the copy adds only
    /// what is missing up to `gain`; once it is not, the copy plays `gain` over `before`. Either
    /// way the sum never exceeds `gain`, whichever volume the block had.
    pub fn factor(&self, gain: f32, captured: u64, mixed: u64, peak: f32) -> f32 {
        if captured >= self.from {
            replay_factor(gain, self.quiet, peak)
        } else if mixed >= self.gone {
            replay_factor(gain, self.before, peak)
        } else {
            replay_factor(gain - self.before, self.before, peak)
        }
    }

    /// The session volume a block captured at `captured` was taken at, as far as known.
    pub fn session(&self, captured: u64) -> f32 {
        if captured >= self.from {
            self.quiet
        } else {
            self.before
        }
    }
}

/// Whether a block with `peak` can be brought back to the app's own level from the session volume
/// `session`: not while `hushed` (that volume is not known) and not when it is too loud for it
/// ([`GUARD`]).
pub fn fits_session(session: f32, peak: f32, hushed: bool) -> bool {
    !hushed && session.is_finite() && session > 0.0 && peak <= session * GUARD
}

/// A filtered block quieter than this (-200 dB) after a silent one has rung out.
const RUNG_OUT: f32 = 1e-10;

/// The equalizer of a boost's copy, one per playback stream, owned by its thread;
/// [`ReplayFilter::filter`] never allocates.
pub struct ReplayFilter {
    equalizer: Equalizer,
    /// The last sound has rung out: silence passes unfiltered until the next one, as filters fed
    /// with zeros settle on subnormal numbers, which some processors calculate slowly.
    at_rest: bool,
    filtered: Vec<f32>,
}

impl ReplayFilter {
    /// Flat, with room for blocks of up to `samples` samples (a larger one plays unfiltered).
    pub fn new(samples: usize) -> Self {
        Self {
            equalizer: Equalizer::new(),
            at_rest: true,
            filtered: vec![0.0; samples],
        }
    }

    /// `block` (`channels` interleaved, at `rate` Hz), captured at the session volume `session`, as
    /// the app's own sound through `curve`. It is brought to its own level first, so a session
    /// volume that changes between blocks is no step in the filter. A block that does not fit
    /// ([`fits_session`]) is silence, and the filter forgets what it heard. Every captured block
    /// goes through here, played or not.
    pub fn filter<'a>(
        &'a mut self,
        block: &'a mut [f32],
        channels: usize,
        rate: f32,
        curve: EqCurve,
        session: f32,
        fits: bool,
    ) -> &'a [f32] {
        if !fits {
            self.equalizer = Equalizer::new();
            self.at_rest = true;
            block.fill(0.0);
            return block;
        }
        for sample in block.iter_mut() {
            *sample /= session;
        }
        self.equalizer.set(curve, rate);
        let silent = peak_of(block) == 0.0;
        if self.equalizer.is_flat() || (silent && self.at_rest) {
            return block;
        }
        let Some(filtered) = self.filtered.get_mut(..block.len()) else {
            return block;
        };
        self.equalizer.process(block, channels, filtered);
        self.at_rest = silent && peak_of(filtered) < RUNG_OUT;
        if self.at_rest {
            self.equalizer = Equalizer::tuned(curve, rate);
        }
        filtered
    }
}

/// Where a boost's copy left off at the last frame it played, carried to its next block: the gains
/// on the app's own sound (so a block captured at another session volume continues without a step)
/// and the limiter's factor ([`Mixdown::limiter`]). One per playback stream, owned by its thread. A
/// hushed block, or one too loud for its session volume, is cut to silence at once and the next
/// block fades in from it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplayGlide {
    own: ChannelGains,
    limiter: f32,
}

impl ReplayGlide {
    /// A playback that has not played yet: it fades in from silence, the limiter at rest.
    pub const START: Self = Self {
        own: ChannelGains {
            left: 0.0,
            right: 0.0,
        },
        limiter: 1.0,
    };

    /// The mix of the first `frames` frames of `block` (the app's own sound, `channels`
    /// interleaved, at `rate` Hz) towards `gains`: the gains glide over the frames played from
    /// where the copy left off, the limiter continues from its last factor and keeps the copy
    /// within full scale, and the copy is left at the last frame played. No frame played leaves the
    /// copy where it was. A block that does not fit its session volume ([`fits_session`]) is silent
    /// from its first frame, whatever `gains` say.
    pub fn mix(
        &mut self,
        block: &[f32],
        channels: usize,
        gains: ChannelGains,
        fits: bool,
        frames: usize,
        rate: f32,
    ) -> Mixdown {
        let (from, gains) = if fits {
            (self.own, gains)
        } else {
            (Self::START.own, Self::START.own)
        };
        // A peak of 1.0 makes full scale the ceiling at every gain, also for a hot app.
        let mix = Mixdown::gliding(block, channels, from, gains, usize::MAX, channels, frames)
            .limiter(self.limiter, rate, Some(1.0));
        if (block.len() / channels.max(1)).min(frames) > 0 {
            self.own = gains;
            self.limiter = mix.scale();
        }
        mix
    }
}

/// A session meter's `peak` as the app's own level and as what is heard, for a session at
/// `volume`; `after_volume` when the meter reads the sound after the session volume.
pub fn meter_peaks(peak: f32, volume: f32, after_volume: bool) -> (f32, f32) {
    if after_volume {
        let own = if volume > 0.0 { peak / volume } else { 0.0 };
        (own, peak)
    } else {
        (peak, peak * volume.max(0.0))
    }
}

/// [`meter_peaks`] of a session without a copy under a volume tap at `level`: both levels count the
/// volume it had before, as those of a copy do ([`heard_gain`]). That is its `claimed` one, or its
/// `app`'s ([`loudest_own`]) while the tap has not taken it.
pub fn direct_peaks(
    peak: f32,
    level: TapGain,
    claimed: Option<&Original>,
    app: f32,
    after_volume: bool,
) -> (f32, f32) {
    let TapGain { gain, relative, .. } = level;
    let own = claimed.map_or(app, |original| original.volume);
    let volume = session_volume(heard_gain(gain, relative, own), false);
    let (sound, heard) = meter_peaks(peak, volume, after_volume);
    (heard_gain(sound, relative, own), heard)
}

/// How many parents up a pid's ancestry is followed (a reused pid can make a loop).
const MAX_DEPTH: usize = 64;

/// Whether `ancestor` is `pid` or one of its parents.
fn descends(pid: u32, ancestor: u32, parent: &impl Fn(u32) -> Option<u32>) -> bool {
    let mut at = pid;
    for _ in 0..MAX_DEPTH {
        if at == ancestor {
            return true;
        }
        match parent(at) {
            Some(up) if up != 0 && up != at => at = up,
            _ => return false,
        }
    }
    false
}

/// The processes whose loopback (each with its process tree) captures `pids` once: those with
/// no ancestor among `pids`, in order. An error (the step that cannot be done) when `own`
/// (Toolcrab) is in one of their trees, as its own playback would be captured and boosted
/// again, or when a process of `playing` (those with an audio session) that is not in `pids`
/// is: its sound would be captured at full volume and multiplied.
pub fn loopback_roots(
    pids: &[u32],
    playing: &[u32],
    parent: impl Fn(u32) -> Option<u32>,
    own: u32,
) -> Result<Vec<u32>, &'static str> {
    let mut roots: Vec<u32> = Vec::new();
    for &pid in pids {
        let covered = pids
            .iter()
            .any(|&other| other != pid && pid != 0 && descends(pid, other, &parent));
        if pid != 0 && !covered && !roots.contains(&pid) {
            roots.push(pid);
        }
    }
    let in_tree = |pid: u32| roots.iter().any(|&root| descends(pid, root, &parent));
    if in_tree(own) {
        return Err(STARTED_TOOLCRAB);
    }
    if playing
        .iter()
        .any(|&pid| pid != 0 && !pids.contains(&pid) && in_tree(pid))
    {
        return Err(HELPER_PLAYS);
    }
    Ok(roots)
}

/// The order in which the taps `holds` (each id, and its processes while a copy of them plays) are
/// applied when the sessions `playing` were just read; `parent` and `own` as in [`loopback_roots`].
/// A copy whose process tree now holds another app must stop, so its tap goes first: starting any
/// other copy can take seconds, and it would play that app multiplied meanwhile. The rest keeps its
/// order.
pub fn apply_order<'a>(
    holds: impl IntoIterator<Item = (u64, Option<&'a [u32]>)>,
    playing: &[u32],
    parent: impl Fn(u32) -> Option<u32>,
    own: u32,
) -> Vec<u64> {
    let (mut first, rest): (Vec<_>, Vec<_>) = holds.into_iter().partition(|(_, copied)| {
        copied.is_some_and(|pids| loopback_roots(pids, playing, &parent, own).is_err())
    });
    first.extend(rest);
    first.into_iter().map(|(id, _)| id).collect()
}

/// The step [`loopback_roots`] cannot do when Toolcrab is in an app's process tree.
pub const STARTED_TOOLCRAB: &str = "boost an app that started Toolcrab";
/// The step [`loopback_roots`] cannot do when another process in the tree plays on its own.
pub const HELPER_PLAYS: &str = "boost an app whose child process plays on its own";
/// The step a boost cannot do when its sessions are on more than one endpoint.
pub const SEVERAL_ENDPOINTS: &str = "boost an app that plays on more than one device";
/// The step a boost waits for while its app's sound may still be moving to another device.
pub const SETTLING: &str = "boost an app whose sound is moving to another device";

/// How long a boost that failed or ended waits before it is tried again.
pub const BOOST_RETRY: Duration = Duration::from_secs(5);
/// How long a boost that waits for its app's sound to settle on one device waits between tries.
pub const SETTLE_RETRY: Duration = Duration::from_millis(50);
/// How long an app's sound may be on more than one device, or not yet on the device it was sent to,
/// before the boost takes it as it is and a route counts as kept out ([`kept_device`]). Measured: a
/// playing stream moves in 30–40 ms.
pub const MOVE_SETTLE: Duration = Duration::from_millis(400);

/// Why a boost could not start or stopped (`error`): the app plays at most at 100 % and without
/// its equalizer; `None` when the app's processes are gone, as nothing of it plays then, and
/// while its sound settles.
pub fn boost_problem(error: &TapError) -> Option<BoostProblem> {
    match error {
        TapError::ProcessesGone => None,
        TapError::Failed { step, .. } if *step == SETTLING => None,
        TapError::Failed { step, .. } if *step == HELPER_PLAYS => Some(BoostProblem::Helper),
        TapError::Failed { step, .. } if *step == SEVERAL_ENDPOINTS => {
            Some(BoostProblem::SeveralDevices)
        }
        TapError::Failed { step, .. } if *step == STARTED_TOOLCRAB => {
            Some(BoostProblem::StartedToolcrab)
        }
        _ => Some(BoostProblem::CaptureFailed),
    }
}

/// Whether `error` only says the app's sound is still settling on one device.
pub fn settling(error: &TapError) -> bool {
    matches!(error, TapError::Failed { step, .. } if *step == SETTLING)
}

/// How long a boost that could not start or stopped (`error`) waits before the next try.
pub fn boost_retry(error: &TapError) -> Duration {
    if settling(error) {
        SETTLE_RETRY
    } else {
        BOOST_RETRY
    }
}

/// What a hold's meter shows about its boost: nothing unless a boost is `wanted` ([`boosted`]) and
/// not `running`; then the last failure (`failed`). Nothing either while the app's streams may not
/// run ([`LastPlayed::may_run`]), as the boost is not tried again before the app plays.
pub fn shown_boost_problem(
    wanted: bool,
    streams_run: bool,
    running: bool,
    failed: Option<BoostProblem>,
) -> Option<BoostProblem> {
    failed.filter(|_| wanted && streams_run && !running)
}

/// The one endpoint all of `endpoints` are on; `None` when there are none or more than one.
fn one_endpoint<'a>(endpoints: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mut endpoints = endpoints.into_iter();
    let first = endpoints.next()?;
    endpoints.all(|endpoint| endpoint == first).then_some(first)
}

/// Where a boost plays its copy, or the step it cannot do ([`SETTLING`], [`SEVERAL_ENDPOINTS`]). It
/// plays on the one endpoint of the `sessions` it holds (endpoint, playing) that play, or of all of
/// them while none plays, as an app sent to another device keeps an idle session on the one it
/// left. While the app's sound may still be moving (`unsettled_for` since the move or since several
/// endpoints were first seen, below [`MOVE_SETTLE`]; `None`: not timed yet) it waits for that one
/// endpoint, and for `routed` (the device the hold sends the app to) when there is one, so the copy
/// never plays where the app no longer does. After that, several endpoints refuse the boost and one
/// endpoint is played on, wherever it is.
pub fn boost_endpoint<'a>(
    sessions: impl IntoIterator<Item = (&'a str, bool)>,
    routed: Option<&str>,
    unsettled_for: Option<Duration>,
) -> Result<&'a str, &'static str> {
    let sessions: Vec<(&str, bool)> = sessions.into_iter().collect();
    let any_playing = sessions.iter().any(|(_, playing)| *playing);
    let found = one_endpoint(
        sessions
            .iter()
            .filter(|(_, playing)| *playing || !any_playing)
            .map(|(endpoint, _)| *endpoint),
    );
    let settling = unsettled_for.is_none_or(|waited| waited < MOVE_SETTLE);
    match found {
        Some(endpoint)
            if !settling || routed.is_none_or(|routed| routed.eq_ignore_ascii_case(endpoint)) =>
        {
            Ok(endpoint)
        }
        _ if settling => Err(SETTLING),
        _ => Err(SEVERAL_ENDPOINTS),
    }
}

/// The device an app's row shows instead of `routed`, the one it was sent to `waited` ago, from the
/// sessions of the apps of the row (endpoint, playing) and the device shown now (`kept`). `None`
/// while one of them plays on `routed`. After [`MOVE_SETTLE`], while none plays there, the device
/// one plays on (`kept` while it still does). Else `kept` while a session is still on it. The route
/// stays either way: a paused app moves at its next stream.
pub fn kept_device<'a>(
    sessions: impl IntoIterator<Item = (&'a str, bool)>,
    routed: &str,
    waited: Duration,
    kept: Option<&'a str>,
) -> Option<&'a str> {
    let sessions: Vec<(&str, bool)> = sessions.into_iter().collect();
    let on = |device: &str, playing_only: bool| {
        sessions.iter().any(|(endpoint, playing)| {
            (*playing || !playing_only) && endpoint.eq_ignore_ascii_case(device)
        })
    };
    if on(routed, true) {
        return None;
    }
    let playing = sessions.iter().find(|(_, playing)| *playing);
    if waited >= MOVE_SETTLE
        && let Some((first, _)) = playing
    {
        return Some(kept.filter(|kept| on(kept, true)).unwrap_or(first));
    }
    kept.filter(|kept| on(kept, false))
}

/// Whether a new session of process `pid` (`None`: unknown) may belong to the apps `of` tells
/// (the boosted or the tapped ones); never Toolcrab's own (`own`: the copies).
pub fn new_session_of(pid: Option<u32>, own: u32, of: impl Fn(u32) -> bool) -> bool {
    pid != Some(own) && pid.is_none_or(of)
}

/// Whether a new boost lowers its sessions at `now` (`clock`, 100 ns units): `lead` after its
/// copy handed the first block to the playback (`first`), so the copy is heard by the time the
/// app goes quiet, or once `waited` since the start reaches `most` when it never does.
/// Never while the copy is `hushed`: the app would go quiet under a silent copy.
pub fn lowers(
    first: Option<u64>,
    now: u64,
    lead: u64,
    waited: Duration,
    most: Duration,
    hushed: bool,
) -> bool {
    !hushed && (first.is_some_and(|first| now >= first.saturating_add(lead)) || waited >= most)
}

/// How long the taps' volumes stay the same before the ledger notes them ([`Ledger::note`]), so a
/// fade or a dragged slider does not write its file at every step.
pub const NOTE_SETTLE: Duration = Duration::from_secs(1);

/// How long an app may play nothing before its streams stop: longer than the pause between two
/// tracks, and well below the shortest time after which Windows sleeps (one minute).
pub const IDLE_HOLD: Duration = Duration::from_secs(10);

/// When an app was last seen playing. Its capture and playback run only from then until
/// [`IDLE_HOLD`] later, as Windows does not go to sleep by itself while one of them runs, silent or
/// not.
#[derive(Debug, Clone, Copy, Default)]
pub struct LastPlayed(Option<Instant>);

impl LastPlayed {
    /// Whether the app's streams may run at `now`; `playing`: whether each of its sessions
    /// plays now.
    pub fn streams_run(&mut self, playing: impl IntoIterator<Item = bool>, now: Instant) -> bool {
        if playing.into_iter().any(|playing| playing) {
            self.0 = Some(now);
        }
        self.may_run(now)
    }

    /// The same at `now`, from when the app was last seen playing.
    pub fn may_run(&self, now: Instant) -> bool {
        self.0
            .is_some_and(|at| now.saturating_duration_since(at) < IDLE_HOLD)
    }
}

/// How long a capture for the spectrum outlives the last sample request, so it does not stop
/// and start again between two reads of the UI.
pub const SAMPLES_GRACE: Duration = Duration::from_secs(1);
/// How long a capture for the spectrum that failed to start or ended by itself waits before the
/// next try.
pub const SAMPLES_RETRY: Duration = Duration::from_secs(5);

/// When the capture for the spectrum last failed, for [`sample_capture`]: `now` when it was found
/// `ended` by itself, however long it ran, else as before (`failed`).
pub fn sampling_failure(ended: bool, failed: Option<Instant>, now: Instant) -> Option<Instant> {
    if ended { Some(now) } else { failed }
}

/// The log line for a `failure` to start a hold's capture for the spectrum (`None`: it started);
/// once while the starts fail with the same error. `logged` keeps that hold's last failure.
pub fn sampling_failure_line(
    logged: &mut Option<TapError>,
    failure: Option<&TapError>,
) -> Option<String> {
    let before = std::mem::replace(logged, failure.cloned());
    failure
        .filter(|error| before.as_ref() != Some(*error))
        .map(|error| format!("no spectrum for this app for now: {error}"))
}

/// Whether a hold that is not boosted runs a capture that only feeds the spectrum, at `now`:
/// samples are asked for until `until` (one `running` keeps going [`SAMPLES_GRACE`] longer),
/// `can_capture` (process loopback, an app whose streams may run, [`LastPlayed`]), and the last
/// failure (`failed`, [`sampling_failure`]) is [`SAMPLES_RETRY`] ago.
pub fn sample_capture(
    running: bool,
    until: Option<Instant>,
    now: Instant,
    can_capture: bool,
    failed: Option<Instant>,
) -> bool {
    let grace = if running {
        SAMPLES_GRACE
    } else {
        Duration::ZERO
    };
    let retry_wait =
        !running && failed.is_some_and(|at| now.saturating_duration_since(at) < SAMPLES_RETRY);
    can_capture && !retry_wait && until.is_some_and(|until| now < until + grace)
}

/// What a session had before Toolcrab changed it.
#[derive(Debug, Clone, PartialEq)]
pub struct Original {
    /// The master volume, 0..=1.
    pub volume: f32,
    /// The channel volumes, 0..=1 each; empty when they could not be read.
    pub channels: Vec<f32>,
}

/// An app's own output device for the console and the multimedia role, as
/// `GetPersistedDefaultAudioEndpoint` gives it ("" is the system default).
pub type AppDevice = [String; 2];

/// The key of the app of exe path `exe` among the routed apps: Windows keeps an app's own device
/// per exe path without regard to case, so two spellings of one path are one app.
pub fn route_key(exe: &str) -> String {
    exe.to_lowercase()
}

/// How long a route whose last tap ended waits for a new tap to route the app again (a tap that
/// is rebuilt) before the app gets its own device back.
pub const ROUTE_GRACE: Duration = Duration::from_secs(1);

/// When an app's route whose last tap ended at `released` is given back: at once when another tap
/// plays the app where it is (`unrouted_tap`: its device was set back to the default) or no volume
/// tap is left that could take it again (`taps_left` false: Toolcrab quits, or every app is back at
/// its own volume), else [`ROUTE_GRACE`] later.
pub fn route_give_back_at(released: Instant, unrouted_tap: bool, taps_left: bool) -> Instant {
    if unrouted_tap || !taps_left {
        released
    } else {
        released + ROUTE_GRACE
    }
}

/// The volumes listed for sessions with one identifier that have `originals`: one entry has to
/// do for all of them after a crash, and the quietest makes none louder than it was.
pub fn quietest<'a>(originals: impl IntoIterator<Item = &'a Original>) -> Option<&'a Original> {
    originals
        .into_iter()
        .min_by(|a, b| a.volume.total_cmp(&b.volume))
}

/// The `open` sessions (instance, identifier, pid) no tap holds (`held`, by instance) of the apps
/// whose sessions `ended` ([`Ledger::forget_ended`]), in two parts:
/// - The (instance, identifier) of those to give their volume ([`Ledger::give_back`]) before the
///   entry goes, as Windows may have opened one lowered before a tap could take it.
/// - The identifiers of those a live volume tap takes next (`tapped`, by pid). At their own volume
///   they would be heard until it does, so nothing is written, and their entry has to stay.
pub fn never_held<'a>(
    open: impl IntoIterator<Item = (&'a str, &'a str, u32)>,
    ended: &[(String, bool)],
    held: impl Fn(&str) -> bool,
    tapped: impl Fn(u32) -> bool,
) -> (Vec<(String, String)>, BTreeSet<String>) {
    let mut give_back = Vec::new();
    let mut awaited = BTreeSet::new();
    for (instance, id, pid) in open {
        if held(instance) || !ended.iter().any(|(ended, _)| ended == id) {
            continue;
        }
        if tapped(pid) {
            awaited.insert(id.to_owned());
        } else {
            give_back.push((instance.to_owned(), id.to_owned()));
        }
    }
    (give_back, awaited)
}

/// The `ended` items of the apps that have no `held` session (by identifier) left: their entry may
/// go now, so the open sessions no tap took yet need their volume first ([`never_held`]). The
/// others wait, as a tap may still take them with the listed volume.
pub fn last_closed(ended: &[(String, bool)], held: impl Fn(&str) -> bool) -> Vec<(String, bool)> {
    let last = ended.iter().filter(|(id, _)| !held(id));
    last.cloned().collect()
}

/// The sessions Toolcrab changed, by session identifier (`GetSessionIdentifier`: the app and the
/// device, the same across runs and for two instances of an app), with what each had first
/// ([`quietest`]), and the apps it sent to another device, by exe path ([`route_key`]: Windows
/// keeps that choice per exe, across runs), with the device each had first. Kept in a file while
/// not empty, so a crash leaves the list for the next start; with the volumes Toolcrab last set, so
/// a change made meanwhile is told from them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ledger {
    sessions: BTreeMap<String, Original>,
    routes: BTreeMap<String, AppDevice>,
    /// The different volumes the listed sessions were left at ([`LeftWith`]); an identifier that is
    /// not here has sessions whose volumes are not known or just change.
    wrote: BTreeMap<String, Vec<Original>>,
    /// The listed sessions of which one ended without its own volume, so the next one of the
    /// app may start lowered; not in the file, as every entry read from it counts as such.
    owed: BTreeSet<String>,
}

impl Ledger {
    /// The list in `text`; entries that do not read are left out, a text that is no list is
    /// an empty list.
    pub fn decode(text: &str) -> Self {
        let level = |value: &Value| -> Option<f32> {
            let level = value.as_f64()? as f32;
            (0.0..=1.0).contains(&level).then_some(level)
        };
        let value = serde_json::from_str::<Value>(text).unwrap_or_default();
        let list = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        let volumes = |entry: &Value| -> Option<Original> {
            let channels = match entry.get("channels") {
                Some(Value::Array(channels)) => {
                    channels.iter().map(level).collect::<Option<Vec<f32>>>()?
                }
                _ => Vec::new(),
            };
            Some(Original {
                volume: level(entry.get("volume")?)?,
                channels,
            })
        };
        let mut sessions = BTreeMap::new();
        let mut wrote = BTreeMap::new();
        for entry in list("sessions") {
            let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
            let Some(original) = volumes(&entry).filter(|_| !id.is_empty()) else {
                continue;
            };
            sessions.insert(id.to_owned(), original);
            let left = entry.get("wrote").and_then(Value::as_array);
            match left.and_then(|left| left.iter().map(volumes).collect::<Option<Vec<_>>>()) {
                Some(left) if !left.is_empty() => wrote.insert(id.to_owned(), left),
                _ => wrote.remove(id),
            };
        }
        let mut routes = BTreeMap::new();
        for (exe, had) in list("routes").iter().filter_map(|entry| {
            let exe = entry.get("exe")?.as_str()?;
            let text = |role: &str| Some(entry.get(role)?.as_str()?.to_owned());
            let had = [text("console")?, text("multimedia")?];
            (!exe.is_empty()).then(|| (route_key(exe), had))
        }) {
            routes.entry(exe).or_insert(had);
        }
        Self {
            routes,
            wrote,
            owed: BTreeSet::new(),
            sessions,
        }
    }

    pub fn encode(&self) -> String {
        let volumes = |of: &Original| json!({ "volume": of.volume, "channels": of.channels });
        let sessions: Vec<Value> = self
            .sessions
            .iter()
            .map(|(id, original)| {
                let mut entry = volumes(original);
                entry["id"] = json!(id);
                if let Some(wrote) = self.wrote.get(id) {
                    entry["wrote"] = wrote.iter().map(volumes).collect();
                }
                entry
            })
            .collect();
        let routes: Vec<Value> = self
            .routes
            .iter()
            .map(|(exe, [console, multimedia])| {
                json!({ "exe": exe, "console": console, "multimedia": multimedia })
            })
            .collect();
        json!({ "sessions": sessions, "routes": routes }).to_string()
    }

    pub fn get(&self, id: &str) -> Option<&Original> {
        self.sessions.get(id)
    }

    /// What each of the sessions a tap takes together had before Toolcrab: (the identifier, the
    /// volumes it was `found` at). One listed before has the listed volumes, as Windows may have
    /// started it lowered; the others have their own, also two of one identifier (two instances of
    /// an app), which is then listed with the [`quietest`]. `None`: not known, and not listed.
    /// Taking a session writes nothing, so what is owed ([`Ledger::must_write`]) stays owed.
    pub fn claim(&mut self, found: Vec<(String, Option<Original>)>) -> Vec<Option<Original>> {
        let mut taken: BTreeMap<String, Vec<Original>> = BTreeMap::new();
        let mut originals = Vec::new();
        for (id, found) in found {
            let original = self.get(&id).cloned().or(found);
            if let Some(original) = &original {
                taken.entry(id).or_default().push(original.clone());
            }
            originals.push(original);
        }
        for (id, taken) in taken {
            self.replace(&id, &taken);
        }
        originals
    }

    /// Notes the volumes all sessions of `id` were `left` at, once they no longer change (`None`:
    /// one is not known, so nothing is noted). While a session that ended lowered is owed its
    /// volume, what it was left at stays noted too. True when the list changed.
    pub fn note<'a>(
        &mut self,
        id: &str,
        left: impl IntoIterator<Item = Option<&'a Original>>,
    ) -> bool {
        let owed = self.owed.contains(id);
        if !self.sessions.contains_key(id) || (owed && !self.wrote.contains_key(id)) {
            return false;
        }
        let Some(left) = left.into_iter().collect::<Option<Vec<_>>>() else {
            return self.unnote(id);
        };
        let before = self.wrote.get(id).cloned().unwrap_or_default();
        let mut now = if owed { before.clone() } else { Vec::new() };
        for volumes in left {
            if !now.contains(volumes) {
                now.push(volumes.clone());
            }
        }
        if now.is_empty() || now == before {
            return false;
        }
        self.wrote.insert(id.to_owned(), now);
        true
    }

    /// The volumes of `id`'s sessions are about to change: until [`Ledger::note`] the listed ones
    /// are given back whatever is found, so a crash meanwhile leaves no app lowered. True when the
    /// list changed.
    pub fn unnote(&mut self, id: &str) -> bool {
        self.wrote.remove(id).is_some()
    }

    /// What to give a session of `id` that no tap holds and that is `found` at some volumes: what
    /// it had, but a master volume or channels Toolcrab did not leave there
    /// ([`crate::audio::same_volume`]) were changed since, so they stay. `None`: `id` is not
    /// listed.
    pub fn give_back(&self, id: &str, found: Option<&Original>) -> Option<Original> {
        let mut original = self.get(id)?.clone();
        let (Some(found), Some(wrote)) = (found, self.wrote.get(id)) else {
            return Some(original);
        };
        let same = |a: f32, b: f32| crate::audio::same_volume(a.into(), b.into(), 1.0);
        if !wrote.iter().any(|left| same(left.volume, found.volume)) {
            original.volume = found.volume;
        }
        let ours = |left: &Original| {
            left.channels.len() != found.channels.len()
                || (left.channels.iter().zip(&found.channels)).all(|(&a, &b)| same(a, b))
        };
        if !wrote.iter().any(ours) {
            original.channels = found.channels.clone();
        }
        Some(original)
    }

    /// Lists `id` with the [`quietest`] of `originals`, what its sessions have now, in place of
    /// what it had; true when the list changed ([`Ledger::unnote`] then).
    pub fn replace<'a>(
        &mut self,
        id: &str,
        originals: impl IntoIterator<Item = &'a Original>,
    ) -> bool {
        let Some(original) = quietest(originals).filter(|&now| self.get(id) != Some(now)) else {
            return false;
        };
        self.sessions.insert(id.to_owned(), original.clone());
        self.unnote(id);
        true
    }

    /// True when `id` was listed.
    pub fn remove(&mut self, id: &str) -> bool {
        self.owed.remove(id);
        self.unnote(id);
        self.sessions.remove(id).is_some()
    }

    /// Whether a session of `id` that is given its volumes back must have them written even where
    /// they are equal: Windows was last given those of a session that ended lowered.
    pub fn must_write(&self, id: &str) -> bool {
        self.owed.contains(id)
    }

    /// A tap wrote the volumes of a session of `id` as [`Ledger::must_write`] says: Windows took
    /// them (`wrote`) and the session was still `open`. Whatever they are, that session accounts
    /// for what Windows has from now on, so nothing is owed for an earlier one.
    pub fn rewritten(&mut self, id: &str, wrote: bool, open: bool) {
        if wrote && open {
            self.owed.remove(id);
        }
    }

    /// Takes what came of giving a session of `id` its volumes back as its tap ends, written as
    /// [`Ledger::must_write`] says (`None`: the session is gone), and returns its item for
    /// [`Ledger::forget_ended`]. One that [`Restored::settles`] pays what an earlier session is
    /// owed; the listed volume may be that sibling's, so it is not given to the open one. One that
    /// is gone without its own volume is owed it from here on, so a session written after it pays
    /// that. The item is false only for an open one that Windows left at another volume: no other
    /// session makes up for that.
    pub fn given_back(&mut self, id: &str, restored: Option<Restored>) -> (String, bool) {
        let own = restored.is_some_and(|restored| restored.own);
        let gone = restored.is_none_or(|restored| !restored.open);
        if restored.is_some_and(Restored::settles) {
            self.owed.remove(id);
        } else if gone && !own {
            self.owed.insert(id.to_owned());
        }
        (id.to_owned(), own || gone)
    }

    /// A tap's session of `id` closed by itself, with its `own` volume ([`LeftWith::is`]) or not;
    /// returns its item for [`Ledger::forget_ended`], as [`Ledger::given_back`] does.
    pub fn closed(&mut self, id: &str, own: bool) -> (String, bool) {
        let gone = Restored {
            own,
            wrote: false,
            open: false,
        };
        self.given_back(id, Some(gone))
    }

    /// Forgets the entries that `ended` sessions of taps no longer need: (the identifier, false
    /// when it needs its entry still, [`Ledger::given_back`]). One stays while a tap holds another
    /// session of it or is about to (`held`), or when any of its sessions ended without its own
    /// volume and no open one got its own written since ([`Ledger::given_back`]). True when the
    /// list changed.
    pub fn forget_ended(&mut self, ended: &[(String, bool)], held: impl Fn(&str) -> bool) -> bool {
        for (id, _) in ended.iter().filter(|(_, own)| !own) {
            self.owed.insert(id.clone());
        }
        let mut changed = false;
        for (id, _) in ended {
            if !held(id) && !self.owed.contains(id) {
                changed |= self.remove(id);
            }
        }
        changed
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.routes.is_empty()
    }

    pub fn ids(&self) -> Vec<String> {
        self.sessions.keys().cloned().collect()
    }

    /// The device the app of exe path `exe` had before Toolcrab sent it elsewhere.
    pub fn route(&self, exe: &str) -> Option<&AppDevice> {
        self.routes.get(&route_key(exe))
    }

    /// Lists the app of exe path `exe` with the device it `had` unless it is listed already (the
    /// first stays); true when the list changed.
    pub fn note_route(&mut self, exe: &str, had: AppDevice) -> bool {
        let key = route_key(exe);
        if self.routes.contains_key(&key) {
            return false;
        }
        self.routes.insert(key, had);
        true
    }

    /// True when the app of exe path `exe` was listed.
    pub fn remove_route(&mut self, exe: &str) -> bool {
        self.routes.remove(&route_key(exe)).is_some()
    }

    /// The listed apps, by [`route_key`].
    pub fn route_exes(&self) -> Vec<String> {
        self.routes.keys().cloned().collect()
    }

    /// The program names of the listed sessions and routed apps that are `free`, by identifier and
    /// by exe path: they still wait for what they had.
    pub fn waiting(
        &self,
        free: impl Fn(&str) -> bool,
        free_route: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let sessions = self.sessions.keys().filter(|id| free(id));
        let routes = self.routes.keys().filter(|exe| free_route(exe));
        sessions
            .map(|id| session_program(id))
            .chain(routes.map(|exe| file_name(exe)))
            .map(str::to_lowercase)
            .collect()
    }
}

/// The program file name in a session identifier, which has the form
/// `device|path of the program%binstance`; the whole of one that has another form.
fn session_program(id: &str) -> &str {
    let program = id.split_once('|').and_then(|(_, rest)| {
        let (path, _) = rest.rsplit_once("%b")?;
        Some(file_name(path))
    });
    program.filter(|name| !name.is_empty()).unwrap_or(id)
}

fn file_name(path: &str) -> &str {
    path.rsplit('\\').next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::TapMeter;
    use crate::equalizer::{BandKind, EqBand, EqGains, EqPreset};

    fn rock() -> EqCurve {
        EqPreset::Rock.gains().into()
    }

    #[test]
    fn process_loopback_starts_with_build_20348() {
        assert!(!has_process_loopback(None));
        assert!(!has_process_loopback(Some(19045)), "Windows 10 22H2");
        assert!(!has_process_loopback(Some(20347)));
        assert!(has_process_loopback(Some(20348)));
        assert!(has_process_loopback(Some(26100)), "Windows 11 24H2");
    }

    #[test]
    fn only_a_gain_above_one_boosts_and_only_where_it_can() {
        for flat in [EqCurve::flat(), EqGains::flat().into()] {
            assert!(boosted(1.01, &flat, true));
            assert!(boosted(2.0, &flat, true));
            assert!(!boosted(1.0, &flat, true), "100 % plays directly");
            assert!(!boosted(0.5, &flat, true));
            assert!(!boosted(2.0, &flat, false), "no loopback: no boost");
            assert!(!boosted(f32::NAN, &flat, true));
        }
    }

    #[test]
    fn an_equalizer_boosts_from_the_floor_up_and_only_where_it_can() {
        for gain in [REPLAY_FLOOR, 0.5, 1.0, 1.01, 2.0] {
            assert!(boosted(gain, &rock(), true), "{gain}");
            assert!(!boosted(gain, &rock(), false), "{gain} without loopback");
        }
        assert!(
            !boosted(0.0, &rock(), true),
            "muted: silent at 0, not QUIET"
        );
        assert!(!boosted(f32::NAN, &rock(), true));
        let mut one = EqCurve::flat();
        one.bands[9] = Some(EqBand {
            kind: BandKind::HighShelf,
            hz: 8_000.0,
            db: -0.5,
            q: 0.7,
        });
        assert!(boosted(1.0, &one, true), "one band half a dB down");
    }

    #[test]
    fn a_curve_that_goes_flat_ends_the_boost_up_to_100_and_keeps_it_above() {
        let meter = TapMeter::new(1.0);
        let boosts = || boosted(meter.level().gain, &meter.equalizer().1, true);
        assert!(!boosts());
        meter.set_equalizer(rock());
        assert!(boosts());
        assert_eq!(held_volume(meter.level().gain, boosts(), true), Some(QUIET));
        meter.set_equalizer(EqGains::flat().into());
        assert!(!boosts());
        assert_eq!(
            held_volume(meter.level().gain, boosts(), true),
            Some(1.0),
            "its own sound again, as loud as the copy was"
        );
        meter.set_level(1.01, false, 0.0);
        meter.set_equalizer(rock());
        assert!(boosts());
        meter.set_equalizer(EqCurve::flat());
        assert!(boosts(), "above 100 % the copy stays");
        meter.set_level(1.0, false, 0.0);
        assert!(!boosts());
    }

    #[test]
    fn the_boost_and_the_equalizer_need_the_mixer_and_build_20348() {
        let limited = Support::Limited("platform.x");
        for (audio, build, expected) in [
            (Support::Available, Some(20348), Support::Available),
            (Support::Available, Some(26300), Support::Available),
            (limited, Some(20348), Support::Available),
            (Support::Available, Some(20347), Support::Absent),
            (Support::Available, Some(19045), Support::Absent),
            (Support::Available, None, Support::Absent),
            (Support::Absent, Some(20348), Support::Absent),
        ] {
            assert_eq!(boost_support(audio, build), expected, "{audio:?} {build:?}");
        }
    }

    #[test]
    fn the_session_volume_is_the_gain_up_to_one_and_quiet_while_boosted() {
        assert_eq!(session_volume(0.25, false), 0.25);
        assert_eq!(session_volume(1.0, false), 1.0);
        assert_eq!(session_volume(0.0, false), 0.0, "muted");
        assert_eq!(
            session_volume(1.7, false),
            1.0,
            "a gain above one without a boost"
        );
        assert_eq!(session_volume(f32::NAN, false), 0.0);
        assert_eq!(session_volume(-1.0, false), 0.0);
        assert_eq!(session_volume(1.7, true), QUIET);
    }

    #[test]
    fn a_boosted_session_that_does_not_play_keeps_its_own_volume() {
        assert_eq!(held_volume(1.5, true, true), Some(QUIET));
        assert_eq!(
            held_volume(1.5, true, false),
            None,
            "idle: Windows saves it"
        );
        assert_eq!(held_volume(1.01, true, false), None);
        assert_eq!(
            held_volume(1.0, true, false),
            Some(1.0),
            "idle with an equalizer: starts no louder than its gain"
        );
        assert_eq!(held_volume(0.4, true, false), Some(0.4));
        assert_eq!(held_volume(0.4, true, true), Some(QUIET));
        assert_eq!(held_volume(0.4, false, false), Some(0.4), "not boosted");
        assert_eq!(held_volume(0.4, false, true), Some(0.4));
    }

    #[test]
    fn the_apps_own_sound_stays_20_db_below_its_copy_or_there_is_no_copy() {
        let below = f32::from_bits(REPLAY_FLOOR.to_bits() - 1);
        for (gain, replays) in [
            (0.0, false),
            (f32::MIN_POSITIVE, false),
            (0.0001, false),
            (0.001, false),
            (0.09f32.powi(2), false),
            (below, false),
            (REPLAY_FLOOR, true),
            (0.01, true),
            ((10.0f32 / 100.0).powi(2), true),
            (0.25, true),
            (1.0, true),
            (1.01, true),
            (2.0, true),
        ] {
            let boosted = boosted(gain, &rock(), true);
            assert_eq!(boosted, replays, "{gain}");
            let own = held_volume(gain, boosted, true).unwrap();
            if replays {
                assert!(own <= gain * 0.1 * 1.000_001, "{gain}: own sound at {own}");
            } else {
                assert_eq!(own, gain, "plays directly at its gain");
            }
        }
    }

    /// What a tap of `gain` with `curve` does to an app at `own` in the Windows mixer;
    /// `relative`: the app has no volume in Toolcrab.
    fn playing(gain: f32, relative: bool, own: f32, curve: &EqCurve) -> Playing {
        Playing {
            gain,
            balance: 0.0,
            relative,
            boosted: boosted(heard_gain(gain, relative, own), curve, true),
            resting: false,
            own,
        }
    }

    /// How loud a session with `write` is heard: itself, or through the copy once lowered.
    fn loudness(write: &Written, playing: &Playing) -> f32 {
        if write.lowered {
            let heard = heard_gain(playing.gain, playing.relative, playing.own);
            write.volumes.volume * replay_factor(heard, QUIET, 0.0)
        } else {
            write.volumes.volume
        }
    }

    const MIXER: [f32; 6] = [0.0, 0.01, 0.09, 0.1, 0.3, 1.0];

    #[test]
    fn an_equalizer_keeps_the_windows_mixers_volume_of_an_app_without_its_own() {
        let off = EqCurve::flat();
        for own in MIXER {
            for curve in [off, rock(), EqPreset::Jazz.gains().into(), off] {
                let had = original(own, &[1.0, 0.8]);
                let now = playing(1.0, true, own, &curve);
                let replays = own >= 0.01 && !curve.is_flat();
                assert_eq!(now.boosted, replays, "{own}");
                let active = session_write(&had, &now, true).unwrap();
                assert_eq!(active.lowered, replays);
                let heard = loudness(&active, &now);
                assert!((heard - own).abs() <= own * 1e-5, "{own}: heard at {heard}");
                let idle = session_write(&had, &now, false).unwrap();
                assert_eq!(idle.volumes, had, "idle: just as the user left it");
                assert!(!idle.lowered);
            }
        }
    }

    #[test]
    fn an_equalizer_keeps_the_volume_an_app_has_in_toolcrab() {
        for own in MIXER {
            for gain in [0.0, 0.0001, 0.0099, 0.01, 0.25, 0.9801] {
                for curve in [EqCurve::flat(), rock()] {
                    let had = original(own, &[1.0, 1.0]);
                    let now = playing(gain, false, own, &curve);
                    assert_eq!(now.boosted, gain >= 0.01 && !curve.is_flat(), "{gain}");
                    let active = session_write(&had, &now, true).unwrap();
                    let heard = loudness(&active, &now);
                    assert!((heard - gain).abs() <= gain * 1e-5, "{own} {gain}: {heard}");
                    let idle = session_write(&had, &now, false).unwrap();
                    assert_eq!(idle.volumes.volume, gain, "{own}");
                }
            }
            let had = original(own, &[1.0]);
            let above = playing(1.5, false, own, &rock());
            let write = session_write(&had, &above, true).unwrap();
            assert_eq!(write.volumes.volume, QUIET);
            assert_eq!(
                session_write(&had, &above, false),
                None,
                "gets its own back"
            );
        }
    }

    #[test]
    fn a_ducked_equalizer_lowers_the_windows_mixers_volume() {
        for (own, boosts) in [(0.2, false), (0.3, true), (1.0, true)] {
            let now = playing(0.04, true, own, &rock());
            assert_eq!(now.boosted, boosts, "{own}");
            for active in [true, false] {
                let write = session_write(&original(own, &[]), &now, active).unwrap();
                let heard = loudness(&write, &now);
                assert!((heard - own * 0.04).abs() < 1e-6, "{own} {active}: {heard}");
            }
        }
    }

    #[test]
    fn sessions_of_one_app_keep_their_volumes_in_the_one_copy() {
        let owns = [0.3, 0.0, 0.6, 0.01];
        let now = playing(1.0, true, loudest_own(owns), &rock());
        assert_eq!(now.own, 0.6);
        for own in owns {
            let write = session_write(&original(own, &[]), &now, true).unwrap();
            let heard = loudness(&write, &now);
            assert!((heard - own).abs() <= own * 1e-5, "{own}: heard at {heard}");
            assert!(write.volumes.volume <= own * 0.1, "itself 20 dB below");
            let idle = session_write(&original(own, &[]), &now, false).unwrap();
            assert_eq!(idle.volumes.volume, own, "idle: its own, not a share of it");
        }
        let replaced = playing(0.5, false, 0.6, &rock());
        for own in owns {
            let write = session_write(&original(own, &[]), &replaced, true).unwrap();
            assert_eq!(write.volumes.volume, QUIET, "all at Toolcrab's volume");
        }
        assert_eq!(loudest_own([]), 0.0);
        assert_eq!(playing(1.0, true, 0.0, &rock()).share(0.0), 1.0);
    }

    #[test]
    fn a_boosts_sessions_keep_their_channels_and_the_copy_carries_the_balance() {
        let had = original(0.3, &[1.0, 0.8]);
        for relative in [true, false] {
            let mut now = playing(1.0, relative, 0.3, &rock());
            now.balance = 1.0;
            for active in [true, false] {
                let write = session_write(&had, &now, active).unwrap();
                assert_eq!(write.volumes.channels, had.channels);
                assert_eq!(rebased_original(&had, &write, &write.volumes), had);
            }
            now.boosted = false;
            let write = session_write(&had, &now, true).unwrap();
            assert_eq!(
                write.volumes.channels,
                [0.0, if relative { 0.8 } else { 1.0 }]
            );
        }
    }

    #[test]
    fn the_windows_mixer_moved_under_an_equalizer_is_the_new_volume_and_never_louder() {
        let had = original(0.3, &[1.0]);
        for gain in [1.0, 0.04] {
            let now = playing(gain, true, 0.3, &rock());
            let write = session_write(&had, &now, true).unwrap();
            assert!(write.lowered);
            let read = |volume| rebased_original(&had, &write, &original(volume, &[1.0])).volume;
            assert_eq!(read(QUIET), 0.3, "untouched");
            assert_eq!(read(QUIET * 1.01), 0.3, "rounded by Windows");
            for slider in [0.0, 0.01, 0.02, 0.3, 0.5, 1.0] {
                let own = read(slider);
                assert_eq!(own, slider, "never divided by the lowering");
                let next = playing(gain, true, own, &rock());
                let write = session_write(&original(own, &[1.0]), &next, true).unwrap();
                assert!(loudness(&write, &next) <= slider * 1.00001, "{slider}");
            }
        }
        let ducked = playing(0.5, true, 0.3, &rock());
        let idle = session_write(&had, &ducked, false).unwrap();
        let turned = rebased_original(&had, &idle, &original(0.1, &[1.0])).volume;
        assert!((turned - 0.2).abs() < 1e-6, "idle: at the gain, {turned}");
    }

    #[test]
    fn a_quieter_session_moved_to_zero_while_lowered_stays_at_zero() {
        for share in [1.0, 0.5, 0.3, 1e-3] {
            let had = original(share, &[1.0]);
            let now = playing(1.0, true, 1.0, &rock());
            let write = session_write(&had, &now, true).unwrap();
            let lowered = write.volumes.volume;
            assert!((lowered / QUIET - share).abs() < 1e-6, "{share}: {lowered}");
            let read = |volume| rebased_original(&had, &write, &original(volume, &[1.0])).volume;
            assert_eq!(read(lowered), share, "untouched");
            assert_eq!(read(lowered * 1.01), share, "rounded by Windows");
            assert_eq!(read(0.0), 0.0, "{share}: moved to 0");
            let edge = lowered / 2.0;
            assert_eq!(read(edge), share, "{share}: at the edge");
            assert_eq!(read(edge.next_down()), edge.next_down(), "{share}");
            assert_eq!(read(lowered * 1.6), lowered * 1.6, "{share}: louder");
        }
        let silent = original(0.0, &[1.0]);
        let now = playing(1.0, true, 1.0, &rock());
        let write = session_write(&silent, &now, true).unwrap();
        let read = |volume| rebased_original(&silent, &write, &original(volume, &[1.0])).volume;
        assert_eq!((read(0.0), read(0.4)), (0.0, 0.4), "at 0 before");
    }

    #[test]
    fn the_ledger_gives_the_windows_mixers_volume_back_after_an_equalizer() {
        for own in MIXER {
            let had = original(own, &[1.0, 0.8]);
            let mut ledger = Ledger::default();
            note(&mut ledger, "browser", had.clone());
            let now = playing(1.0, true, own, &rock());
            let write = session_write(&had, &now, true).unwrap();
            let kept = rebased_original(&had, &write, &write.volumes);
            assert!(
                !ledger.replace("browser", [&kept]),
                "{own}: the lowering is not kept"
            );
            assert!(
                !note(&mut ledger, "browser", write.volumes.clone()),
                "nor by a new tap"
            );
            let next_run = Ledger::decode(&ledger.encode());
            assert_eq!(next_run.get("browser"), Some(&had));
        }
    }

    #[test]
    fn the_gain_heard_scales_the_apps_own_volume_only_in_a_relative_tap() {
        assert_eq!(heard_gain(1.0, true, 0.3), 0.3);
        assert_eq!(heard_gain(0.5, true, 0.3), 0.15);
        assert_eq!(heard_gain(1.0, false, 0.3), 1.0);
        assert_eq!(heard_gain(1.5, false, 0.0), 1.5);
        assert_eq!(
            heard_gain(1.0, true, 0.0),
            0.0,
            "0 % in the mixer is silence"
        );
    }

    #[test]
    fn only_a_playing_app_whose_boost_is_not_lowered_is_looked_at_on_every_tick() {
        assert!(leading(Some(false), [true]));
        assert!(leading(Some(false), [false, true]), "one of two plays");
        assert!(!leading(Some(false), [false, false]), "idle");
        assert!(!leading(Some(false), []));
        assert!(!leading(Some(true), [true]), "lowered already");
        assert!(!leading(None, [true]), "no boost");
    }

    #[test]
    fn only_a_playing_session_waits_for_the_copy_with_its_volume() {
        assert!(keeps_volume(true, false, true));
        assert!(!keeps_volume(true, false, false), "idle: follows the gain");
        assert!(!keeps_volume(true, true, true), "the copy is heard");
        assert!(!keeps_volume(false, false, true), "no boost");
    }

    #[test]
    fn a_held_level_is_the_louder_of_old_and_new_until_a_change_has_settled() {
        let mut level = HeldLevel::new(0.25, 0);
        assert_eq!(level.loudest(0, 60), 0.25);
        level.hold(1.0, 100, 60);
        assert_eq!(level.loudest(100, 60), 1.0, "raised: at once");
        level.hold(0.5, 200, 60);
        assert_eq!(level.loudest(259, 60), 1.0, "lowered: not settled");
        assert_eq!(level.loudest(260, 60), 0.5);
        level.hold(0.5, 300, 60);
        assert_eq!(level.loudest(300, 60), 0.5, "the same again is no change");
        level.hold(0.4, 400, 60);
        level.hold(0.3, 430, 60);
        assert_eq!(level.loudest(489, 60), 0.5, "both changes in flight");
        assert_eq!(level.loudest(490, 60), 0.3);
        level.hold(0.2, u64::MAX - 1, 60);
        assert_eq!(level.loudest(u64::MAX - 1, 60), 0.3, "no overflow");
    }

    #[test]
    fn a_boost_divides_by_its_loudest_session() {
        let at = |volume| HeldLevel::new(volume, 0);
        assert_eq!(volume_before([at(0.25), at(0.9), at(0.5)], 0, 60), 0.9);
        assert_eq!(volume_before([at(0.0)], 0, 60), 0.0, "muted: no copy");
        assert_eq!(volume_before([], 0, 60), 0.0);
        let mut lowered = at(1.0);
        lowered.hold(0.1, 100, 60);
        assert_eq!(volume_before([at(0.5), lowered], 159, 60), 1.0);
        assert_eq!(volume_before([at(0.5), lowered], 160, 60), 0.5);
    }

    /// Runs an app that plays from `play` on while its session gets `writes` (time in ms,
    /// volume; the first when its boost starts), is lowered 80 ms after `play` (the hush and a
    /// tick) and has `gain` from then on. Whatever the delay of the capture, the app and its copy
    /// together are never louder than the gain or the app alone, and the copy reaches the gain.
    fn plays_no_louder(writes: &[(u64, f32)], gain: f32, play: u64) {
        const SETTLE: u64 = 60;
        let lowered = play + 80;
        let mut held = writes.to_vec();
        held.push((lowered, held_volume(gain, true, true).unwrap()));
        let volume_at = |time: u64| {
            let past = held.iter().rev().find(|(at, _)| *at <= time);
            past.unwrap_or(&held[0]).1
        };
        let mut level = HeldLevel::new(held[0].1, held[0].0);
        let mut before = 0.0;
        for now in held[0].0..=lowered {
            level.hold(volume_at(now), now, SETTLE);
            before = volume_before([level], now, SETTLE);
            if now >= play && now < lowered {
                let replay = Replay {
                    before,
                    quiet: 0.0,
                    from: u64::MAX,
                    gone: u64::MAX,
                };
                let own = volume_at(now);
                for delay in [0, 31, 42, SETTLE - 1] {
                    let taken = volume_at(now.saturating_sub(delay));
                    let copy = replay.factor(gain, now, now, taken * 0.01) * taken;
                    assert!(own + copy <= gain.max(own) * 1.0001, "{now} {delay}");
                }
            }
        }
        let replay = Replay {
            before,
            quiet: volume_at(lowered),
            from: lowered + SETTLE,
            gone: lowered + 10,
        };
        for now in lowered + 10..lowered + 200 {
            for delay in [0, 31, 42, SETTLE - 1] {
                let taken = volume_at(now - delay);
                let copy = replay.factor(gain, now, now, taken * 0.01) * taken;
                assert!(copy <= gain * 1.0001, "{now} {delay}: {copy} over {gain}");
                if now >= lowered + SETTLE {
                    assert!(copy >= gain * 0.999, "{now} {delay}: {copy} under {gain}");
                }
            }
        }
    }

    #[test]
    fn an_app_whose_volume_changed_while_idle_starts_without_a_burst() {
        plays_no_louder(&[(1_000, 0.25)], 0.25, 2_000);
        plays_no_louder(&[(1_000, 0.25), (1_500, 1.0)], 1.0, 2_000);
        plays_no_louder(&[(1_000, 0.01), (1_500, 1.0)], 1.0, 2_000);
        plays_no_louder(&[(1_000, 1.0), (1_500, 0.25)], 0.25, 2_000);
        plays_no_louder(&[(1_000, 0.25), (1_500, 1.0), (1_600, 0.5)], 0.5, 2_000);
        plays_no_louder(&[(1_000, 1.0), (1_500, 0.1), (1_520, 0.5)], 0.5, 2_000);
        plays_no_louder(&[(1_000, 0.25), (1_500, 0.6)], 1.5, 2_000);
    }

    #[test]
    fn a_volume_changed_right_before_or_during_the_hush_starts_without_a_burst() {
        for at in [1_990, 2_000, 2_010, 2_070] {
            plays_no_louder(&[(1_000, 0.25), (at, 1.0)], 1.0, 2_000);
            plays_no_louder(&[(1_000, 1.0), (at, 0.25)], 0.25, 2_000);
        }
        plays_no_louder(&[(1_000, 0.25)], 1.0, 2_000);
        plays_no_louder(&[(1_000, 1.0)], 0.25, 2_000);
    }

    #[test]
    fn an_app_ducked_while_idle_and_unducked_starts_without_a_burst() {
        let (full, ducked) = (0.64, 0.64 * 0.04);
        let idle = |gain| held_volume(gain, true, false).unwrap();
        plays_no_louder(&[(1_000, idle(ducked)), (1_500, idle(full))], full, 2_000);
        plays_no_louder(
            &[
                (1_000, idle(full)),
                (1_300, idle(ducked)),
                (1_600, idle(full)),
            ],
            full,
            2_000,
        );
        plays_no_louder(&[(1_000, idle(full)), (1_500, idle(ducked))], ducked, 2_000);
    }

    #[test]
    fn a_gain_changed_after_the_lowering_moves_only_the_copy() {
        let mut level = HeldLevel::new(0.25, 0);
        level.hold(held_volume(0.25, true, true).unwrap(), 100, 60);
        let lowered = level;
        let replay = Replay {
            before: volume_before([level], 100, 60),
            quiet: QUIET,
            from: 160,
            gone: 110,
        };
        assert_eq!(replay.before, 0.25, "not the volume just written");
        for (now, gain) in [(300, 1.0), (400, REPLAY_FLOOR), (500, 2.0)] {
            level.hold(held_volume(gain, true, true).unwrap(), now, 60);
            assert_eq!(level, lowered, "the session is not written again");
            let copy = replay.factor(gain, now, now, QUIET * 0.5) * QUIET;
            assert!((copy - gain).abs() < gain * 1e-4, "{gain}");
        }
    }

    #[test]
    fn only_a_boosted_session_that_starts_playing_hushes() {
        assert!(state_hushes(true, SESSION_ACTIVE));
        assert!(!state_hushes(true, 0), "goes idle");
        assert!(!state_hushes(true, 2), "expires");
        assert!(
            !state_hushes(false, SESSION_ACTIVE),
            "not lowered by Toolcrab"
        );
    }

    const MUSIC: &[u32] = &[10, 11];
    const CHAT: &[u32] = &[20];
    const GAME: &[u32] = &[30];

    /// The copies of some apps and the worker, as `audio` drives them.
    struct Copies {
        changed: Changed,
        catching_up: ChangedApps,
        copies: Vec<Hush>,
    }

    impl Copies {
        fn of(apps: &[&[u32]]) -> Self {
            let nothing = ChangedApps::default();
            Self {
                changed: Changed::new(),
                catching_up: ChangedApps::default(),
                copies: apps
                    .iter()
                    .map(|pids| Hush::new(pids, &nothing, []))
                    .collect(),
            }
        }

        fn take(&mut self) {
            let taken = self.changed.take(|changed| changed.hold(&self.copies));
            self.catching_up.add(taken);
        }

        fn release(&mut self, from: u64) {
            std::mem::take(&mut self.catching_up).release(&self.copies, from);
        }

        /// Which copies do not play a block captured at `captured`.
        fn silent(&self, captured: u64) -> Vec<bool> {
            self.copies
                .iter()
                .map(|copy| copy.hushes(&self.changed, captured))
                .collect()
        }
    }

    #[test]
    fn a_changed_app_is_hushed_until_its_volumes_settled_and_the_others_play_on() {
        for (pid, app) in [(10, 0), (11, 0), (20, 1), (30, 2)] {
            let mut all = Copies::of(&[MUSIC, CHAT, GAME]);
            let only: Vec<bool> = (0..3).map(|index| index == app).collect();
            assert_eq!(all.silent(100), [false; 3], "before any change");
            assert!(!all.changed.pending());
            all.changed.mark(Some(pid));
            assert!(all.changed.pending());
            assert_eq!(all.silent(100), only, "{pid}: at once");
            all.take();
            assert!(!all.changed.pending());
            assert_eq!(all.silent(5_000), only, "{pid}: while the worker is at it");
            all.release(5_060);
            assert_eq!(all.silent(5_059), only, "{pid}: captured before it settled");
            assert_eq!(all.silent(5_060), [false; 3], "{pid}: settled");
        }
    }

    #[test]
    fn a_change_of_an_app_without_a_copy_hushes_nobody() {
        let mut all = Copies::of(&[MUSIC, CHAT]);
        for pid in [0, 9, 12, u32::MAX] {
            all.changed.mark(Some(pid));
            assert_eq!(all.silent(100), [false; 2], "{pid}");
        }
        all.take();
        assert_eq!(all.silent(100), [false; 2]);
        all.release(160);
        assert_eq!(all.silent(100), [false; 2]);
        assert!(!all.changed.pending(), "nothing is left for the worker");
    }

    #[test]
    fn two_apps_that_change_close_together_catch_up_each_on_its_own() {
        let mut all = Copies::of(&[MUSIC, CHAT, GAME]);
        all.changed.mark(Some(10));
        all.take();
        all.changed.mark(Some(20));
        assert_eq!(all.silent(100), [true, true, false]);
        all.release(160);
        assert_eq!(all.silent(160), [false, true, false], "the second waits");
        all.take();
        all.release(190);
        assert_eq!(all.silent(159), [true, true, false]);
        assert_eq!(all.silent(189), [false, true, false], "the first plays on");
        assert_eq!(all.silent(190), [false; 3]);

        all.changed.mark(Some(10));
        all.changed.mark(Some(20));
        all.take();
        assert_eq!(all.silent(200), [true, true, false], "both in one go");
        all.release(260);
        assert_eq!(all.silent(260), [false; 3]);
    }

    #[test]
    fn an_app_that_changes_again_while_it_catches_up_stays_hushed() {
        let mut all = Copies::of(&[MUSIC, CHAT]);
        all.changed.mark(Some(20));
        all.take();
        all.changed.mark(Some(20));
        all.release(160);
        assert_eq!(all.silent(500), [false, true], "the newer change");
        all.take();
        all.release(560);
        assert_eq!(all.silent(559), [false, true]);
        assert_eq!(all.silent(560), [false; 2]);
    }

    #[test]
    fn a_change_whose_sessions_could_not_be_read_is_not_forgotten() {
        let mut all = Copies::of(&[MUSIC, CHAT, GAME]);
        all.changed.mark(Some(10));
        all.take();
        all.changed.mark(Some(20));
        all.take();
        assert_eq!(all.silent(100), [true, true, false]);
        all.release(160);
        assert_eq!(all.silent(160), [false; 3], "one good read ends both");
        assert!(all.catching_up.is_empty());
    }

    #[test]
    fn changes_that_were_taken_wait_until_they_are_released() {
        for marks in [&[Some(10)][..], &[None], &[Some(10), None]] {
            let mut all = Copies::of(&[MUSIC, CHAT]);
            all.take();
            assert!(all.catching_up.is_empty(), "nothing changed yet");
            for &pid in marks {
                all.changed.mark(pid);
            }
            all.take();
            assert!(!all.catching_up.is_empty(), "{marks:?} wait");
            all.take();
            assert!(!all.catching_up.is_empty(), "{marks:?} after an empty look");
            all.release(160);
            assert!(all.catching_up.is_empty(), "{marks:?} are applied");
        }
    }

    #[test]
    fn a_change_is_seen_at_every_moment_it_is_taken() {
        let all = Copies::of(&[MUSIC, CHAT]);
        for pid in [Some(10), None] {
            all.changed.mark(pid);
            let taken = all.changed.take(|changed| {
                assert_eq!(all.silent(100), [true, pid.is_none()], "not cleared yet");
                changed.hold(&all.copies);
                all.changed.mark(Some(20));
            });
            assert!(!taken.touches(CHAT) || pid.is_none(), "it came later");
            assert!(
                all.changed.pending() && all.silent(100)[1],
                "it still waits"
            );
            let _ = all.changed.take(|_| {});
            taken.release(&all.copies, 0);
        }
    }

    #[test]
    fn a_change_of_an_unknown_process_hushes_every_copy() {
        let mut all = Copies::of(&[MUSIC, CHAT, GAME]);
        all.changed.mark(None);
        assert!(all.changed.pending());
        assert_eq!(all.silent(100), [true; 3]);
        all.take();
        assert!(!all.changed.pending());
        assert_eq!(all.silent(100), [true; 3]);
        all.release(160);
        assert_eq!(all.silent(159), [true; 3]);
        assert_eq!(all.silent(160), [false; 3]);
    }

    #[test]
    fn more_changes_than_fit_hush_every_copy_and_the_same_one_again_does_not_count() {
        let mut all = Copies::of(&[MUSIC, CHAT]);
        for _ in 0..=MOST_CHANGED {
            all.changed.mark(Some(20));
        }
        for pid in 0..MOST_CHANGED as u32 - 1 {
            all.changed.mark(Some(1_000 + pid));
        }
        assert_eq!(all.silent(100), [false, true], "just full");
        all.changed.mark(Some(5_000));
        assert_eq!(all.silent(100), [true, true], "one too many");
        all.take();
        all.release(160);
        assert_eq!(all.silent(160), [false; 2]);
        all.changed.mark(Some(20));
        assert_eq!(all.silent(160), [false, true], "the slots are free again");
    }

    #[test]
    fn a_new_copy_takes_over_the_hush_of_its_app_only() {
        let mut all = Copies::of(&[MUSIC, CHAT]);
        all.changed.mark(Some(20));
        all.take();
        let starting = |all: &Copies, pids: &[u32]| Hush::new(pids, &all.catching_up, &all.copies);
        let (chat, music) = (starting(&all, CHAT), starting(&all, MUSIC));
        all.copies.extend([chat, music]);
        assert_eq!(all.silent(100), [false, true, true, false]);
        all.release(160);
        assert_eq!(all.silent(159), [false, true, true, false]);
        let (chat, game) = (starting(&all, CHAT), starting(&all, GAME));
        assert!(chat.hushes(&all.changed, 159), "still settling");
        assert!(!chat.hushes(&all.changed, 160));
        assert!(!game.hushes(&all.changed, 0));

        all.changed.mark(Some(11));
        all.take();
        assert!(!starting(&all, &[10]).hushes(&all.changed, 200));
    }

    #[test]
    fn the_filter_of_the_music_keeps_its_state_while_a_chat_app_changes() {
        let curve: EqCurve = EqPreset::BassBoost.gains().into();
        let mut all = Copies::of(&[MUSIC, CHAT]);
        let mut filters = [ReplayFilter::new(960), ReplayFilter::new(960)];
        let mut alone = ReplayFilter::new(960);
        for index in 0..10usize {
            let captured = index as u64 * 10;
            match index {
                3 => all.changed.mark(Some(20)),
                4 => all.take(),
                5 => all.release(70),
                _ => {}
            }
            let want = filtered(&mut alone, index, curve, QUIET);
            let heard = [0, 1].map(|app| {
                let hushed = all.silent(captured)[app];
                let mut block: Vec<f32> = tone(index).iter().map(|s| s * QUIET).collect();
                let fits = fits_session(QUIET, peak_of(&block), hushed);
                filters[app]
                    .filter(&mut block, 2, RATE, curve, QUIET, fits)
                    .to_vec()
            });
            assert_eq!(heard[0], want, "the music, block {index}");
            let silent = heard[1].iter().all(|&sample| sample == 0.0);
            assert_eq!(silent, (3..7).contains(&index), "the chat, block {index}");
        }
    }

    #[test]
    fn channel_volumes_fade_the_far_side_and_keep_the_centre_at_the_quieter_side() {
        assert_eq!(channel_volumes(2, 0.0), [1.0, 1.0]);
        assert_eq!(channel_volumes(2, 1.0), [0.0, 1.0]);
        assert_eq!(channel_volumes(2, -0.5), [1.0, 0.5]);
        assert_eq!(channel_volumes(1, 1.0), [1.0], "mono has no balance");
        assert!(channel_volumes(0, 0.3).is_empty());
        assert_eq!(
            channel_volumes(6, 0.5),
            [0.5, 1.0, 0.5, 0.5, 0.5, 1.0],
            "5.1: centre and LFE at the quieter side"
        );
        assert_eq!(channel_volumes(2, f32::NAN), [1.0, 1.0]);
    }

    #[test]
    fn a_relative_tap_scales_the_session_volume_it_had() {
        let had = original(0.3, &[1.0, 0.8]);
        assert_eq!(
            relative_volumes(&had, 1.0, 0.0),
            (0.3, vec![1.0, 0.8]),
            "gain 1 keeps everything"
        );
        let (master, channels) = relative_volumes(&had, 0.04, 0.0);
        assert!((master - 0.012).abs() < 1e-7, "{master}");
        assert_eq!(channels, [1.0, 0.8], "the channels keep their own");
        assert_eq!(relative_volumes(&had, 0.0, 0.0).0, 0.0);
        assert_eq!(
            relative_volumes(&original(0.0, &[]), 0.5, 0.0),
            (0.0, vec![])
        );
        assert_eq!(
            relative_volumes(&had, 1.0, 1.0),
            (0.3, vec![0.0, 0.8]),
            "full right fades the left"
        );
        assert_eq!(relative_volumes(&had, f32::NAN, 0.0).0, 0.0);
        assert_eq!(relative_volumes(&had, 4.0, 0.0).0, 1.0, "at most full");
    }

    #[test]
    fn a_session_volume_changed_from_outside_under_a_relative_tap_becomes_its_own() {
        let had = original(0.6, &[1.0, 0.8]);
        let at = |gain: f32, balance: f32| Written {
            gain,
            balance,
            lowered: false,
            volumes: {
                let (volume, channels) = relative_volumes(&had, gain, balance);
                Original { volume, channels }
            },
        };
        let written = at(0.5, 0.0);
        assert_eq!(
            rebased_original(&had, &written, &written.volumes),
            had,
            "as written"
        );
        let turned = rebased_original(&had, &written, &original(0.2, &[1.0, 0.8]));
        assert!((turned.volume - 0.4).abs() < 1e-6, "{}", turned.volume);
        assert_eq!(turned.channels, [1.0, 0.8]);
        let right = at(0.5, 0.5);
        assert_eq!(right.volumes.channels, [0.5, 0.8]);
        let moved = rebased_original(&had, &right, &original(0.3, &[0.25, 0.4]));
        assert_eq!(moved.channels, [0.5, 0.4], "each by its own factor");
        assert_eq!(moved.volume, 0.6);
        let silenced = at(0.0, 0.0);
        assert_eq!(
            rebased_original(&had, &silenced, &original(0.5, &[1.0, 0.8])).volume,
            0.5,
            "silenced: as is"
        );
        let mono = rebased_original(&had, &written, &original(0.3, &[0.7]));
        assert_eq!(
            mono.channels,
            [1.0, 0.8],
            "another layout keeps its channels"
        );
        assert_eq!(
            rebased_original(&had, &written, &original(0.9, &[1.0, 0.8])).volume,
            1.0,
            "at most full"
        );
        let mut ledger = Ledger::default();
        assert!(note(&mut ledger, "a", had.clone()));
        assert!(!ledger.replace("a", [&had]), "the same");
        assert!(ledger.replace("a", [&turned]));
        assert_eq!(ledger.get("a"), Some(&turned));
    }

    #[test]
    fn the_replay_factor_undoes_the_session_volume_and_adds_the_gain() {
        assert!((replay_factor(1.5, QUIET, 0.0008) - 1500.0).abs() < 1e-2);
        assert!((replay_factor(2.0, 0.5, 0.4) - 4.0).abs() < 1e-6);
        assert_eq!(replay_factor(1.5, 0.0, 0.0), 0.0, "a silent session");
        assert_eq!(replay_factor(1.5, f32::NAN, 0.0), 0.0);
        assert_eq!(replay_factor(f32::NAN, QUIET, 0.0), 0.0);
        assert_eq!(replay_factor(-1.0, QUIET, 0.0), 0.0);
    }

    #[test]
    fn a_session_volume_or_a_peak_that_is_no_number_is_silence() {
        for session in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN, 0.0, -QUIET] {
            assert!(!fits_session(session, 0.0, false), "{session}");
            assert_eq!(replay_factor(1.5, session, 0.0), 0.0, "{session}");
        }
        for peak in [f32::NAN, f32::INFINITY] {
            assert_eq!(replay_factor(1.5, QUIET, peak), 0.0, "{peak}");
        }
        assert_eq!(replay_factor(f32::INFINITY, QUIET, 0.0), 0.0);
        assert!(replay_factor(1.5, f32::MIN_POSITIVE, 0.0) > 0.0);
    }

    #[test]
    fn a_block_too_loud_for_the_quiet_session_is_not_played() {
        assert!(
            replay_factor(2.0, QUIET, QUIET * GUARD) > 0.0,
            "at the guard"
        );
        assert_eq!(
            replay_factor(2.0, QUIET, QUIET * GUARD * 1.01),
            0.0,
            "captured before the session was lowered"
        );
        assert_eq!(replay_factor(2.0, QUIET, 0.5), 0.0, "someone raised it");
    }

    const BLOCK: usize = 8;

    /// The left channel `glide` writes for `frames` frames of a stereo block of `BLOCK` frames
    /// at `sample`, captured at `session` and played with `factor` (as the boost thread
    /// plays a block), and the limiter's factor it ends with.
    fn played(
        glide: &mut ReplayGlide,
        sample: f32,
        factor: f32,
        session: f32,
        frames: usize,
    ) -> (Vec<f32>, f32) {
        played_as(glide, sample, factor, session, false, frames)
    }

    fn played_as(
        glide: &mut ReplayGlide,
        sample: f32,
        factor: f32,
        session: f32,
        hushed: bool,
        frames: usize,
    ) -> (Vec<f32>, f32) {
        let mut block = [sample; BLOCK * 2];
        let gains = ChannelGains::new(factor * session, 0.0, 2);
        let fits = fits_session(session, sample.abs(), hushed);
        let mut filter = ReplayFilter::new(block.len());
        let sound = filter.filter(&mut block, 2, 48_000.0, EqCurve::flat(), session, fits);
        let mix = glide.mix(sound, 2, gains, fits, frames, 48_000.0);
        let mut out = vec![0.0; frames * 2];
        mix.render(sound, &mut out, 0, 2);
        (out.into_iter().step_by(2).collect(), mix.scale())
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn a_boosts_copy_fades_in_and_glides_across_block_edges() {
        let mut glide = ReplayGlide::START;
        let mut heard = Vec::new();
        for (factor, hushed) in [
            (1000.0, false),
            (1500.0, false),
            (0.0, true),
            (1500.0, false),
        ] {
            heard.extend(played_as(&mut glide, 0.0005, factor, QUIET, hushed, BLOCK).0);
        }
        assert!(close(heard[0], 0.5 / BLOCK as f32), "fades in from silence");
        assert!(
            close(heard[BLOCK - 1], 0.5),
            "at the gain by the block's end"
        );
        assert!(close(heard[2 * BLOCK - 1], 0.75));
        assert!(
            heard[2 * BLOCK..3 * BLOCK]
                .iter()
                .all(|&sample| sample == 0.0),
            "hushed: silent from its first frame"
        );
        assert!(
            close(heard[3 * BLOCK], 0.75 / BLOCK as f32),
            "back from silence"
        );
        let largest = 0.75 / BLOCK as f32 + 1e-4;
        for (index, pair) in heard.windows(2).enumerate() {
            let cut = index == 2 * BLOCK - 1;
            assert!(
                cut || (pair[1] - pair[0]).abs() <= largest,
                "a step of {} at frame {index} (only the cut into the hush may step)",
                pair[1] - pair[0]
            );
        }
    }

    #[test]
    fn a_hushed_block_is_silent_from_its_first_frame_even_within_the_guard() {
        for sample in [QUIET * GUARD / 2.0, QUIET * GUARD] {
            let mut glide = ReplayGlide::START;
            played(&mut glide, 0.0005, 1500.0, QUIET, BLOCK);
            let (hushed, _) = played_as(&mut glide, sample, 1500.0, QUIET, true, BLOCK);
            assert!(
                hushed.iter().all(|&out| out == 0.0),
                "a hushed block at {sample} played {hushed:?}"
            );
            let (next, _) = played(&mut glide, 0.0005, 1500.0, QUIET, BLOCK);
            assert!(close(next[0], 0.75 / BLOCK as f32), "fades in from silence");
        }
    }

    #[test]
    fn a_change_of_session_volume_between_blocks_is_no_step() {
        let mut glide = ReplayGlide::START;
        played(&mut glide, 0.2, 3.0, 0.5, BLOCK);
        let (before, _) = played(&mut glide, 0.2, 3.0, 0.5, BLOCK);
        let (after, _) = played(&mut glide, 0.0004, 1500.0, QUIET, BLOCK);
        assert!(
            before
                .iter()
                .chain(&after)
                .all(|&sample| close(sample, 0.6))
        );
    }

    #[test]
    fn a_block_too_loud_for_its_session_is_silent_from_its_first_frame() {
        let mut glide = ReplayGlide::START;
        played(&mut glide, 0.0005, 200.0, QUIET, BLOCK);
        let at_guard = QUIET * GUARD;
        let (kept, _) = played(&mut glide, at_guard, 200.0, QUIET, BLOCK);
        assert!(close(kept[0], at_guard * 200.0), "at the guard: played on");
        let (loud, _) = played(&mut glide, 0.5, 0.0, QUIET, BLOCK);
        assert!(loud.iter().all(|&sample| sample == 0.0));
        let (next, _) = played(&mut glide, 0.0005, 1500.0, QUIET, BLOCK);
        assert!(close(next[0], 0.75 / BLOCK as f32), "fades in again");
        let mut unknown = ReplayGlide::START;
        played(&mut unknown, 0.0005, 1500.0, QUIET, BLOCK);
        let (lost, _) = played(&mut unknown, 0.0005, 0.0, f32::NAN, BLOCK);
        assert!(
            lost.iter().all(|&sample| sample == 0.0),
            "no session volume"
        );
    }

    #[test]
    fn an_over_full_block_is_limited_and_the_limiter_releases_after_it() {
        let mut glide = ReplayGlide::START;
        played(&mut glide, 0.001, 1000.0, QUIET, BLOCK);
        let (full, scale) = played(&mut glide, 0.002, 1000.0, QUIET, BLOCK);
        assert!(full.iter().all(|&sample| sample <= 1.0));
        assert!(close(scale, 0.5), "limited to full scale");
        let (quiet, released) = played(&mut glide, 0.0001, 1000.0, QUIET, BLOCK);
        assert!(
            close(quiet[0], 0.1 * 0.5),
            "continues at the factor it ended with"
        );
        let release = 10f32.powf(crate::audio::LIMITER_RELEASE_DB / 20.0 * BLOCK as f32 / 48_000.0);
        assert!(
            close(released, 0.5 * release),
            "rises back slowly, not at once"
        );
    }

    #[test]
    fn a_block_played_in_part_carries_its_last_played_frame() {
        let mut glide = ReplayGlide::START;
        let (part, _) = played(&mut glide, 0.0005, 1000.0, QUIET, BLOCK / 2);
        assert_eq!(part.len(), BLOCK / 2);
        assert!(
            close(part[BLOCK / 2 - 1], 0.5),
            "at the gain by the last frame played"
        );
        let (next, _) = played(&mut glide, 0.0005, 2000.0, QUIET, BLOCK);
        assert!(close(next[0], 0.5 + 0.5 / BLOCK as f32));
        let kept = glide;
        let (none, _) = played(&mut glide, 0.0005, 0.0, QUIET, 0);
        assert!(none.is_empty());
        assert_eq!(
            glide, kept,
            "a block not played leaves the copy where it was"
        );
    }

    #[test]
    fn a_block_without_a_whole_frame_leaves_the_copy_where_it_was() {
        let gains = ChannelGains::new(0.5, 0.0, 2);
        let mut glide = ReplayGlide::START;
        for samples in [0, 1] {
            glide.mix(&[0.5; 2][..samples], 2, gains, true, BLOCK, RATE);
            assert_eq!(glide, ReplayGlide::START, "{samples} of 2 samples");
        }
        for samples in [2, 3] {
            let mut glide = ReplayGlide::START;
            glide.mix(&[0.5; 3][..samples], 2, gains, true, BLOCK, RATE);
            assert_eq!(glide.own, gains, "{samples} samples are one frame");
        }
    }

    const RATE: f32 = 48_000.0;

    /// Block `index` (480 stereo frames, 10 ms) of a 100 Hz tone, the right side half as loud.
    fn tone(index: usize) -> Vec<f32> {
        (index * 480..(index + 1) * 480)
            .flat_map(|frame| {
                let sample = (std::f32::consts::TAU * 100.0 * frame as f32 / RATE).sin() * 0.5;
                [sample, sample / 2.0]
            })
            .collect()
    }

    /// Block `index` of the tone captured at `session` and put through `filter`.
    fn filtered(filter: &mut ReplayFilter, index: usize, curve: EqCurve, session: f32) -> Vec<f32> {
        let mut block: Vec<f32> = tone(index).iter().map(|sample| sample * session).collect();
        let fits = fits_session(session, peak_of(&block), false);
        filter
            .filter(&mut block, 2, RATE, curve, session, fits)
            .to_vec()
    }

    fn furthest(a: &[f32], b: &[f32]) -> f32 {
        assert_eq!(a.len(), b.len());
        a.iter()
            .zip(b)
            .fold(0.0, |far, (a, b)| far.max((a - b).abs()))
    }

    #[test]
    fn a_session_volume_that_changes_is_not_heard_by_the_filter() {
        let curve = EqPreset::BassBoost.gains().into();
        let mut steady = ReplayFilter::new(960);
        let mut lowered = ReplayFilter::new(960);
        let mut heard = 0.0f32;
        for (index, session) in [1.0, 1.0, 0.3, QUIET, QUIET, 0.7].into_iter().enumerate() {
            let want = filtered(&mut steady, index, curve, 1.0);
            let got = filtered(&mut lowered, index, curve, session);
            // The rounding of the division, enlarged by the narrow 31 Hz band.
            let off = furthest(&want, &got);
            assert!(off < 1e-3, "block {index} at {session}: off by {off}");
            heard = heard.max(furthest(&want, &tone(index)));
        }
        assert!(heard > 0.05, "the curve is heard at all: {heard}");
    }

    #[test]
    fn a_flat_curve_hands_over_the_apps_own_sound() {
        let mut filter = ReplayFilter::new(960);
        for index in 0..3 {
            let got = filtered(&mut filter, index, EqGains::flat().into(), 0.25);
            assert_eq!(got, tone(index), "block {index}");
        }
    }

    #[test]
    fn a_new_curve_glides_in_without_a_restart_of_the_filter() {
        let (bass, flat) = (EqPreset::BassBoost.gains().into(), EqCurve::flat());
        let mut filter = ReplayFilter::new(960);
        let mut last = 0.0f32;
        let mut steepest = 0.0f32;
        for (index, curve) in [flat, bass, bass, rock(), rock(), flat, flat]
            .into_iter()
            .enumerate()
        {
            let out = filtered(&mut filter, index, curve, QUIET);
            for left in out.iter().step_by(2) {
                steepest = steepest.max((left - last).abs());
                last = *left;
            }
            if index == 6 {
                assert!(furthest(&out, &tone(6)) < 1e-6, "flat again");
            }
        }
        assert!(steepest < 0.03, "a step of {steepest}");
    }

    #[test]
    fn a_block_that_does_not_fit_is_silence_and_the_filter_forgets() {
        let curve = EqPreset::BassBoost.gains().into();
        let mut fresh = ReplayFilter::new(960);
        let expected = filtered(&mut fresh, 4, curve, QUIET);
        for (session, peak, hushed) in [
            (QUIET, 0.0005, true),
            (QUIET, QUIET * GUARD * 1.01, false),
            (0.0, 0.0, false),
            (f32::NAN, 0.0005, false),
        ] {
            let fits = fits_session(session, peak, hushed);
            assert!(!fits, "{session} {peak} {hushed}");
            let mut filter = ReplayFilter::new(960);
            for index in 0..3 {
                filtered(&mut filter, index, curve, QUIET);
            }
            let mut block = vec![peak; 960];
            let out = filter.filter(&mut block, 2, RATE, curve, session, fits);
            assert!(out.iter().all(|&sample| sample == 0.0));
            let next = filtered(&mut filter, 4, curve, QUIET);
            assert_eq!(next, expected, "as a new filter: {session} {peak} {hushed}");
        }
        assert!(fits_session(QUIET, QUIET * GUARD, false), "at the guard");
    }

    #[test]
    fn a_filter_rings_out_after_the_sound_and_then_rests() {
        let curve = EqPreset::BassBoost.gains().into();
        let mut filter = ReplayFilter::new(960);
        for index in 0..5 {
            filtered(&mut filter, index, curve, QUIET);
        }
        let silence = |filter: &mut ReplayFilter| {
            let mut block = vec![0.0; 960];
            peak_of(filter.filter(&mut block, 2, RATE, curve, QUIET, true))
        };
        assert!(silence(&mut filter) > 1e-4, "the tail is not cut");
        assert!(!filter.at_rest);
        for _ in 0..200 {
            silence(&mut filter);
        }
        assert!(filter.at_rest, "two seconds later");
        assert_eq!(silence(&mut filter), 0.0);
        let again = filtered(&mut filter, 0, curve, QUIET);
        let mut expected = vec![0.0; 960];
        Equalizer::tuned(curve, RATE).process(&tone(0), 2, &mut expected);
        assert!(
            furthest(&again, &expected) < 1e-4,
            "the next sound is filtered from its first frame"
        );
    }

    #[test]
    fn silence_is_filtered_only_until_the_last_sound_has_rung_out() {
        const UNTOUCHED: f32 = 7.0;
        let curve = EqPreset::BassBoost.gains().into();
        let mut filter = ReplayFilter::new(960);
        let went_through = |filter: &mut ReplayFilter| {
            filter.filtered.fill(UNTOUCHED);
            let mut block = [0.0; 960];
            let out = filter.filter(&mut block, 2, RATE, curve, QUIET, true);
            assert!(out.iter().all(|sample| sample.abs() < 1.0));
            filter.filtered.iter().all(|&sample| sample != UNTOUCHED)
        };
        assert!(!went_through(&mut filter), "before any sound");
        filtered(&mut filter, 0, curve, QUIET);
        assert!(went_through(&mut filter), "the tail");
        for _ in 0..200 {
            went_through(&mut filter);
        }
        assert!(!went_through(&mut filter), "two seconds later");
    }

    #[test]
    fn a_block_larger_than_its_room_plays_unfiltered() {
        let mut filter = ReplayFilter::new(958);
        let out = filtered(&mut filter, 1, rock(), 0.5);
        assert!(furthest(&out, &tone(1)) < 1e-6);
    }

    #[test]
    fn an_equalizers_copy_stays_within_full_scale_at_a_gain_of_one() {
        let mut glide = ReplayGlide::START;
        let block = [1.5f32; BLOCK * 2];
        let gains = ChannelGains::new(1.0, 0.0, 2);
        for _ in 0..3 {
            let mix = glide.mix(&block, 2, gains, true, BLOCK, RATE);
            let mut out = [0.0; BLOCK * 2];
            assert!(mix.render(&block, &mut out, 0, 2) <= 1.0);
        }
    }

    #[test]
    fn before_the_lowering_the_copy_only_tops_the_app_up_to_the_gain() {
        let replay = Replay {
            before: 0.9,
            quiet: QUIET,
            from: u64::MAX,
            gone: u64::MAX,
        };
        let top_up = replay.factor(1.5, 100, 200, 0.5);
        assert!((top_up - 0.6 / 0.9).abs() < 1e-6);
        assert!(0.9 + 0.9 * top_up <= 1.5 + 1e-6, "never above the gain");
        assert!(
            QUIET * top_up < 0.001,
            "a block already lowered stays near silent"
        );
        assert_eq!(
            replay.factor(0.8, 100, 200, 0.5),
            0.0,
            "below the volume it had"
        );
        assert_eq!(
            replay.factor(1.5, 100, 200, 0.9 * GUARD * 1.01),
            0.0,
            "raised"
        );
        let silent = Replay {
            before: 0.0,
            ..replay
        };
        assert_eq!(silent.factor(1.5, 100, 200, 0.0), 0.0, "was muted");
    }

    #[test]
    fn from_the_lowering_on_the_copy_plays_the_whole_gain() {
        let replay = Replay {
            before: 0.9,
            quiet: QUIET,
            from: 1_000,
            gone: 1_000,
        };
        assert!((replay.factor(1.5, 1_000, 1_000, 0.0008) - 1500.0).abs() < 1e-2);
        assert!((replay.factor(1.5, 999, 999, 0.0008) - 0.6 / 0.9).abs() < 1e-6);
        assert_eq!(
            replay.factor(1.5, 2_000, 2_000, 0.5),
            0.0,
            "too loud for quiet"
        );
        let off = Replay {
            before: 0.0,
            quiet: 0.0,
            from: 1_000,
            gone: 1_000,
        };
        assert_eq!(off.factor(1.5, 2_000, 2_000, 0.0008), 0.0, "silenced");
        assert_eq!(off.factor(1.5, 10, 10, 0.0008), 0.0);
        assert_eq!(off.factor(1.5, 10, 2_000, 0.0008), 0.0);
    }

    #[test]
    fn a_block_taken_before_the_lowering_and_heard_once_the_app_is_gone_plays_gain_over_before() {
        const GONE: u64 = 800;
        const FROM: u64 = 1_000;
        for before in [1.0, 0.5, 0.05] {
            let replay = Replay {
                before,
                quiet: QUIET,
                from: FROM,
                gone: GONE,
            };
            for gain in [1.01, 1.5, 2.0] {
                let factor = |captured, mixed, peak| replay.factor(gain, captured, mixed, peak);
                let near = |a: f32, b: f32| (a - b).abs() <= b * 1e-5;
                let top_up = (gain - before) / before;
                assert!(near(factor(799, 799, 0.01), top_up), "app still heard");
                assert!(near(factor(799, 800, 0.01), gain / before), "app gone");
                assert!(near(factor(999, 999, 0.01), gain / before));
                assert!(near(factor(0, u64::MAX, 0.01), gain / before));
                assert!(near(factor(1_000, 1_000, 0.0008), gain / QUIET), "lowered");
                for (captured, mixed) in [(799, 799), (799, 800), (999, 999), (1_000, 1_000)] {
                    let levels: &[f32] = if captured >= FROM {
                        &[QUIET]
                    } else {
                        &[before, QUIET]
                    };
                    let heard = if mixed >= GONE { 0.0 } else { before };
                    for &level in levels {
                        let out = heard + factor(captured, mixed, 0.9 * level) * level;
                        assert!(
                            out <= gain * 1.0001,
                            "{before} {gain} {captured} {mixed} {level}"
                        );
                    }
                }
                assert_eq!(factor(799, 800, before * GUARD * 1.01), 0.0, "guard");
                assert!(factor(799, 800, before * GUARD) > 0.0, "at the guard");
            }
        }
    }

    #[test]
    fn a_boost_lowers_its_sessions_once_its_copy_has_played_a_lead() {
        let most = Duration::from_millis(250);
        let short = Duration::from_millis(10);
        assert!(
            !lowers(None, 1_000, 500, short, most, false),
            "nothing played yet"
        );
        assert!(!lowers(Some(1_000), 1_499, 500, short, most, false));
        assert!(lowers(Some(1_000), 1_500, 500, short, most, false));
        assert!(
            lowers(None, 0, 500, most, most, false),
            "a copy that never plays"
        );
        assert!(!lowers(Some(u64::MAX), 0, 500, short, most, false));
        assert!(!lowers(Some(1_000), 1_500, 500, most, most, true), "hushed");
    }

    #[test]
    fn a_session_meter_gives_the_own_and_the_heard_level() {
        assert_eq!(meter_peaks(0.2, 0.5, true), (0.4, 0.2));
        assert_eq!(meter_peaks(0.2, 0.5, false), (0.2, 0.1));
        assert_eq!(meter_peaks(0.3, 1.0, true), (0.3, 0.3));
        assert_eq!(meter_peaks(0.0, 0.0, true), (0.0, 0.0), "a silent session");
        assert_eq!(meter_peaks(0.3, 0.0, false), (0.3, 0.0));
    }

    #[test]
    fn the_meter_of_an_app_without_a_copy_counts_its_own_volume_only_in_a_relative_tap() {
        let near = |(own, heard): (f32, f32), (a, b): (f32, f32)| {
            assert!(close(own, a) && close(heard, b), "{own} / {heard}");
        };
        let direct = |peak, gain, relative, own, after_volume| {
            let level = TapGain {
                gain,
                balance: 0.0,
                relative,
            };
            let claimed = original(own, &[]);
            let peaks = direct_peaks(peak, level, Some(&claimed), 0.9, after_volume);
            let not_taken = direct_peaks(peak, level, None, own, after_volume);
            assert_eq!(not_taken, peaks, "the app's volume until it is taken");
            peaks
        };
        near(direct(0.8, 1.0, true, 0.3, false), (0.24, 0.24));
        near(direct(0.8, 0.5, true, 0.3, false), (0.24, 0.12));
        near(direct(0.24, 1.0, true, 0.3, true), (0.24, 0.24));
        near(direct(0.12, 0.5, true, 0.3, true), (0.24, 0.12));
        for (own, heard) in [(0.0, 0.0), (1.0, 0.8)] {
            near(direct(0.8, 1.0, true, own, false), (heard, heard));
        }
        for own in [0.0, 0.3, 1.0] {
            near(direct(0.8, 0.5, false, own, false), (0.8, 0.4));
            near(direct(0.8, 1.5, false, own, false), (0.8, 0.8));
        }
    }

    fn tree(pairs: &[(u32, u32)]) -> impl Fn(u32) -> Option<u32> {
        let map: HashMap<u32, u32> = pairs.iter().copied().collect();
        move |pid| map.get(&pid).copied()
    }

    #[test]
    fn a_loopback_runs_on_each_process_whose_parent_is_not_listed() {
        // explorer 1 → browser 10 → audio helper 11, renderer 12; player 20 on its own.
        let parent = tree(&[(10, 1), (11, 10), (12, 10), (20, 1), (99, 1)]);
        assert_eq!(
            loopback_roots(&[11, 10, 12], &[], &parent, 99),
            Ok(vec![10]),
            "the tree of the browser covers its helpers"
        );
        assert_eq!(
            loopback_roots(&[11, 12], &[], &parent, 99),
            Ok(vec![11, 12]),
            "siblings each need their own"
        );
        assert_eq!(
            loopback_roots(&[20, 11], &[], &parent, 99),
            Ok(vec![20, 11])
        );
        assert_eq!(loopback_roots(&[20, 20], &[], &parent, 99), Ok(vec![20]));
        assert_eq!(loopback_roots(&[], &[], &parent, 99), Ok(vec![]));
        assert_eq!(loopback_roots(&[0, 20], &[], &parent, 99), Ok(vec![20]));
    }

    #[test]
    fn no_loopback_where_toolcrab_would_capture_itself() {
        // explorer 1 started Toolcrab 50; the browser 10 started a Toolcrab 60 too.
        let parent = tree(&[(50, 1), (10, 1), (60, 10)]);
        let toolcrab = Err("boost an app that started Toolcrab");
        assert_eq!(
            loopback_roots(&[1], &[], &parent, 50),
            toolcrab,
            "its parent"
        );
        assert_eq!(loopback_roots(&[50], &[], &parent, 50), toolcrab, "itself");
        assert_eq!(loopback_roots(&[10], &[], &parent, 60), toolcrab);
        assert_eq!(loopback_roots(&[10], &[], &parent, 50), Ok(vec![10]));
    }

    #[test]
    fn a_copy_that_now_holds_another_app_is_stopped_before_any_other_starts() {
        // 10 started 20, which started 30; 40 is on its own. 1 is Toolcrab, started by 90.
        let parent = tree(&[(20, 10), (30, 20), (40, 2), (1, 90)]);
        let order = |holds: &[(u64, u32, bool)], playing: &[u32]| {
            let holds: Vec<(u64, [u32; 1], bool)> = holds
                .iter()
                .map(|&(id, pid, copied)| (id, [pid], copied))
                .collect();
            let holds = holds
                .iter()
                .map(|(id, pids, copied)| (*id, copied.then_some(pids.as_slice())));
            apply_order(holds, playing, &parent, 1)
        };
        let (copied, waits) = (true, false);

        assert_eq!(order(&[(1, 20, waits), (2, 10, copied)], &[10, 20]), [2, 1]);
        assert_eq!(order(&[(1, 10, copied), (2, 20, waits)], &[10, 20]), [1, 2]);
        assert_eq!(order(&[(1, 20, waits), (2, 10, copied)], &[10]), [1, 2]);
        assert_eq!(
            order(
                &[(1, 30, waits), (2, 20, copied), (3, 10, copied)],
                &[10, 20, 30]
            ),
            [2, 3, 1]
        );
        assert_eq!(
            order(
                &[(1, 30, waits), (2, 20, waits), (3, 10, copied)],
                &[10, 20, 30]
            ),
            [3, 1, 2]
        );
        assert_eq!(
            order(&[(1, 30, copied), (2, 20, copied)], &[20, 30]),
            [2, 1]
        );
        assert_eq!(order(&[(1, 40, waits), (2, 10, copied)], &[10, 40]), [1, 2]);
        assert_eq!(order(&[(1, 40, waits), (2, 90, copied)], &[40, 90]), [2, 1]);
        assert_eq!(order(&[], &[10, 20]), [0u64; 0]);
    }

    #[test]
    fn no_loopback_where_the_tree_holds_another_playing_process() {
        // launcher 10 → game 11 → its helper 12; player 20 on its own; system sounds 0.
        let parent = tree(&[(10, 1), (11, 10), (12, 11), (20, 1)]);
        let child = Err("boost an app whose child process plays on its own");
        assert_eq!(
            loopback_roots(&[10], &[10, 11, 20, 0], &parent, 99),
            child,
            "the game is not part of the launcher's hold"
        );
        assert_eq!(loopback_roots(&[10], &[10, 12], &parent, 99), child);
        assert_eq!(
            loopback_roots(&[10, 11], &[10, 11, 20, 0], &parent, 99),
            Ok(vec![10]),
            "held together"
        );
        assert_eq!(
            loopback_roots(&[11], &[10, 11, 20], &parent, 99),
            Ok(vec![11]),
            "a parent is not in the tree"
        );
        assert_eq!(
            loopback_roots(&[10], &[10, 20], &parent, 99),
            Ok(vec![10]),
            "once the game is gone"
        );
    }

    #[test]
    fn a_parent_loop_ends() {
        let parent = tree(&[(5, 6), (6, 5)]);
        assert_eq!(loopback_roots(&[5], &[], &parent, 7), Ok(vec![5]));
        assert_eq!(loopback_roots(&[5, 6], &[], &parent, 7), Ok(vec![]));
        assert_eq!(
            loopback_roots(&[5], &[6], &parent, 7),
            Err("boost an app whose child process plays on its own")
        );
    }

    #[test]
    fn a_boost_plays_only_where_all_its_sessions_are() {
        assert_eq!(one_endpoint(["speakers", "speakers"]), Some("speakers"));
        assert_eq!(one_endpoint(["headset"]), Some("headset"));
        assert_eq!(one_endpoint(["speakers", "headset"]), None);
        assert_eq!(one_endpoint([]), None);
    }

    const SETTLED: Option<Duration> = Some(MOVE_SETTLE);

    #[test]
    fn a_boost_plays_where_its_app_plays_now_not_where_it_left_an_idle_session() {
        let at =
            |sessions: &[(&'static str, bool)]| boost_endpoint(sessions.to_vec(), None, SETTLED);
        assert_eq!(
            at(&[("speakers", false), ("headset", true)]),
            Ok("headset"),
            "moved to the headset"
        );
        assert_eq!(
            at(&[("speakers", true), ("headset", true)]),
            Err(SEVERAL_ENDPOINTS),
            "plays on both"
        );
        assert_eq!(at(&[("speakers", false)]), Ok("speakers"));
        assert_eq!(
            at(&[("speakers", false), ("headset", false)]),
            Err(SEVERAL_ENDPOINTS),
            "paused after a move"
        );
        assert_eq!(at(&[]), Err(SEVERAL_ENDPOINTS));
    }

    #[test]
    fn right_after_a_move_a_boost_waits_instead_of_refusing() {
        let both = [("speakers", true), ("headset", true)];
        for waited in [
            None,
            Some(Duration::ZERO),
            Some(MOVE_SETTLE - Duration::from_millis(1)),
        ] {
            assert_eq!(
                boost_endpoint(both, None, waited),
                Err(SETTLING),
                "{waited:?}: the old session still reads active"
            );
        }
        assert_eq!(boost_endpoint(both, None, SETTLED), Err(SEVERAL_ENDPOINTS));
        assert_eq!(
            boost_endpoint([("speakers", true)], None, None),
            Ok("speakers"),
            "one device needs no wait"
        );
    }

    #[test]
    fn a_routed_boost_waits_for_its_app_on_the_device_it_was_sent_to() {
        let left_behind = [("speakers", true)];
        assert_eq!(
            boost_endpoint(left_behind, Some("headset"), Some(Duration::ZERO)),
            Err(SETTLING),
            "the new session is not there yet: no copy on the speakers"
        );
        assert_eq!(
            boost_endpoint(
                [("speakers", false), ("headset", true)],
                Some("HEADSET"),
                None
            ),
            Ok("headset")
        );
        assert_eq!(
            boost_endpoint(left_behind, Some("headset"), SETTLED),
            Ok("speakers"),
            "the app kept its stream where it was: the copy follows it"
        );
    }

    #[test]
    fn a_settling_boost_is_tried_again_soon_and_shows_no_problem() {
        let settling_error = TapError::Failed {
            step: SETTLING,
            status: 0,
        };
        assert!(settling(&settling_error));
        assert_eq!(boost_problem(&settling_error), None);
        assert_eq!(boost_retry(&settling_error), SETTLE_RETRY);
        let several = TapError::Failed {
            step: SEVERAL_ENDPOINTS,
            status: 0,
        };
        assert!(!settling(&several));
        assert_eq!(boost_retry(&several), BOOST_RETRY);
        assert_eq!(boost_retry(&TapError::ProcessesGone), BOOST_RETRY);
        assert!(SETTLE_RETRY < MOVE_SETTLE && MOVE_SETTLE < BOOST_RETRY);
    }

    #[test]
    fn each_boost_failure_names_why_the_app_plays_at_100() {
        let failed = |step| TapError::Failed { step, status: 0 };
        let parent = |pid: u32| (pid == 11).then_some(10);
        let helper = loopback_roots(&[10], &[10, 11], parent, 99).unwrap_err();
        let started = loopback_roots(&[10], &[], parent, 11).unwrap_err();
        assert_eq!(boost_problem(&failed(helper)), Some(BoostProblem::Helper));
        assert_eq!(
            boost_problem(&failed(started)),
            Some(BoostProblem::StartedToolcrab)
        );
        assert_eq!(
            boost_problem(&failed(SEVERAL_ENDPOINTS)),
            Some(BoostProblem::SeveralDevices)
        );
        let capture = TapError::Failed {
            step: "start the process loopback",
            status: -2147024891,
        };
        assert_eq!(boost_problem(&capture), Some(BoostProblem::CaptureFailed));
        assert_eq!(boost_problem(&TapError::ProcessesGone), None);
    }

    #[test]
    fn a_boost_problem_shows_only_while_a_wanted_boost_does_not_run() {
        let helper = Some(BoostProblem::Helper);
        assert_eq!(shown_boost_problem(true, true, false, helper), helper);
        assert_eq!(
            shown_boost_problem(true, true, true, helper),
            None,
            "retry worked"
        );
        assert_eq!(
            shown_boost_problem(false, true, false, helper),
            None,
            "at most 100 %"
        );
        assert_eq!(
            shown_boost_problem(true, true, false, None),
            None,
            "starting"
        );
        for (wanted, running) in [(true, false), (true, true), (false, false)] {
            assert_eq!(
                shown_boost_problem(wanted, false, running, helper),
                None,
                "at rest"
            );
        }
    }

    /// What the meter shows at each (ms, whether the app plays, the last failure) of an app
    /// above 100 % without a running boost.
    fn shown<const N: usize>(
        looks: [(u64, bool, Option<BoostProblem>); N],
    ) -> [Option<BoostProblem>; N] {
        let start = Instant::now();
        let mut last = LastPlayed::default();
        looks.map(|(ms, plays, failed)| {
            let now = start + Duration::from_millis(ms);
            last.streams_run([plays], now);
            shown_boost_problem(true, last.may_run(now), false, failed)
        })
    }

    #[test]
    fn a_boost_problem_goes_when_the_app_rests_and_is_back_when_the_boost_fails_again() {
        let hold = IDLE_HOLD.as_millis() as u64;
        let capture = Some(BoostProblem::CaptureFailed);
        let helper = Some(BoostProblem::Helper);
        assert_eq!(
            shown([
                (0, true, None),
                (hold / 2, false, capture),
                (hold - 1, false, capture),
                (hold, false, capture),
                (hold + 1, false, capture),
                (9 * hold, false, capture),
                (9 * hold + 20, true, helper),
                (9 * hold + 40, true, None),
            ]),
            [None, capture, capture, None, None, None, helper, None],
            "failed during the pause; the next try fails for another reason, then works"
        );
        assert_eq!(
            shown([
                (0, true, capture),
                (hold - 1, false, capture),
                (hold, false, capture)
            ]),
            [capture, capture, None],
            "failed while it played"
        );
        assert_eq!(
            shown([(0, false, None), (20, false, capture), (40, true, capture)]),
            [None, None, capture],
            "failed at rest, before it ever played"
        );
    }

    #[test]
    fn a_spectrum_capture_runs_while_samples_are_asked_for_and_a_grace_longer() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let until = Some(at(600));
        assert!(sample_capture(false, until, at(0), true, None));
        assert!(
            !sample_capture(false, None, at(0), true, None),
            "never asked"
        );
        assert!(
            !sample_capture(false, until, at(0), false, None),
            "no loopback"
        );
        assert!(
            !sample_capture(false, until, at(700), true, None),
            "not started once the request ran out"
        );
        assert!(sample_capture(true, until, at(1599), true, None), "grace");
        assert!(!sample_capture(true, until, at(1600), true, None));
        assert!(!sample_capture(true, until, at(0), false, None));
    }

    /// `LastPlayed::streams_run` at each (ms, whether each session plays).
    fn runs<const N: usize>(looks: [(u64, &[bool]); N]) -> [bool; N] {
        let start = Instant::now();
        let mut last = LastPlayed::default();
        looks.map(|(ms, playing)| {
            last.streams_run(playing.iter().copied(), start + Duration::from_millis(ms))
        })
    }

    #[test]
    fn the_streams_of_an_app_stop_once_it_played_nothing_for_the_hold_time() {
        let hold = IDLE_HOLD.as_millis() as u64;
        assert_eq!(
            runs([
                (0, &[true]),
                (3_000, &[true]),
                (3_020, &[false]),
                (3_000 + hold / 2, &[false]),
                (3_000 + hold - 1, &[false]),
                (3_000 + hold, &[false]),
                (3_000 + hold + 1, &[false]),
            ]),
            [true, true, true, true, true, false, false],
            "counted from the last time it played"
        );
    }

    #[test]
    fn a_pause_shorter_than_the_hold_time_never_stops_the_streams() {
        let hold = IDLE_HOLD.as_millis() as u64;
        assert_eq!(
            runs([
                (0, &[true]),
                (hold - 1, &[false]),
                (hold, &[true]),
                (2 * hold - 1, &[false]),
                (2 * hold, &[false]),
            ]),
            [true, true, true, true, false],
            "the next track starts the time again"
        );
        assert!(
            IDLE_HOLD >= Duration::from_secs(5),
            "a pause between tracks"
        );
        assert!(
            IDLE_HOLD <= Duration::from_secs(30),
            "half the shortest sleep time"
        );
    }

    #[test]
    fn the_streams_start_again_at_once_when_the_app_plays() {
        let hold = IDLE_HOLD.as_millis() as u64;
        assert_eq!(
            runs([
                (0, &[true]),
                (hold, &[false]),
                (100 * hold, &[false]),
                (100 * hold + 20, &[true]),
                (100 * hold + 40, &[false]),
            ]),
            [true, false, false, true, true]
        );
    }

    #[test]
    fn an_app_that_never_played_has_no_streams() {
        assert_eq!(
            runs([(0, &[false]), (20, &[false, false]), (60_000, &[])]),
            [false; 3]
        );
        assert_eq!(runs([(0, &[false]), (20, &[true])]), [false, true]);
    }

    #[test]
    fn one_playing_session_keeps_the_streams_of_its_app() {
        let hold = IDLE_HOLD.as_millis() as u64;
        assert_eq!(
            runs([
                (0, &[true, true]),
                (hold, &[false, true]),
                (3 * hold, &[true, false]),
                (4 * hold - 1, &[false, false]),
                (4 * hold, &[false, false]),
            ]),
            [true, true, true, true, false]
        );
    }

    #[test]
    fn a_session_that_ends_counts_as_one_that_does_not_play() {
        let hold = IDLE_HOLD.as_millis() as u64;
        assert_eq!(
            runs([
                (0, &[true]),
                (20, &[]),
                (hold - 1, &[]),
                (hold, &[]),
                (hold + 20, &[false]),
                (hold + 40, &[true]),
            ]),
            [true, true, true, false, false, true],
            "gone while the streams run, and again while they are stopped"
        );
    }

    #[test]
    fn a_relative_app_whose_copy_stopped_keeps_its_own_volume_and_starts_at_it() {
        let before = original(0.3, &[1.0, 1.0]);
        let stopped = Playing {
            gain: 1.0,
            balance: 0.0,
            relative: true,
            boosted: false,
            resting: true,
            own: 0.3,
        };
        let direct = session_write(&before, &stopped, false).expect("a write");
        assert_eq!(direct.volumes.volume, 0.3);
        assert!(!direct.lowered);
        let starting = Playing {
            boosted: true,
            resting: false,
            ..stopped
        };
        let waiting = session_write(&before, &starting, false).expect("a write");
        assert_eq!(waiting.volumes.volume, direct.volumes.volume);
        let moved = Original {
            volume: 0.6,
            ..direct.volumes.clone()
        };
        assert_eq!(rebased_original(&before, &direct, &moved).volume, 0.6);
    }

    /// The master volume a session at `volume` has after `session_write`.
    fn left_at(original: &Original, playing: &Playing) -> f32 {
        session_write(original, playing, false)
            .map_or(original.volume, |write| write.volumes.volume)
    }

    /// An app whose boost the idle rule stopped, at `gain` in Toolcrab.
    fn resting(gain: f32, own: f32) -> Playing {
        Playing {
            boosted: false,
            resting: true,
            ..playing(gain, false, own, &rock())
        }
    }

    #[test]
    fn an_app_above_100_whose_streams_stopped_rests_at_its_own_volume() {
        let hold = IDLE_HOLD.as_millis() as u64;
        for (gain, last) in [(1.5, 0.3), (1.01, 0.3), (1.0, 1.0), (0.4, 0.4)] {
            let had = original(0.3, &[1.0, 0.8]);
            let mut last_played = LastPlayed::default();
            let start = Instant::now();
            let mut volume = had.volume;
            for (ms, plays) in [
                (0, true),
                (1_000, false),
                (hold - 1, false),
                (hold, false),
                (hold + 60_000, false),
            ] {
                let runs = last_played.streams_run([plays], start + Duration::from_millis(ms));
                assert_eq!(runs, ms < hold);
                let now = Playing {
                    boosted: runs,
                    resting: !runs,
                    ..playing(gain, false, 0.3, &rock())
                };
                volume = session_write(&had, &now, plays)
                    .map_or(had.volume, |write| write.volumes.volume);
                assert_eq!(volume, if plays { QUIET } else { last }, "{gain} at {ms}");
            }
            assert_eq!(volume, last, "what Windows saves when the app closes");
        }
    }

    #[test]
    fn an_app_without_a_boost_for_another_reason_plays_at_100() {
        let had = original(0.3, &[]);
        let failed = Playing {
            resting: false,
            ..resting(1.5, 0.3)
        };
        for active in [true, false] {
            let write = session_write(&had, &failed, active).expect("a write");
            assert_eq!(write.volumes.volume, 1.0);
        }
    }

    /// The master volumes an app at 30 % of its own has under a tap of `gain` at each (ms,
    /// whether it plays, whether its boost runs or may be tried), looked at like the worker's
    /// tick does: written only when `outdated`.
    fn ticked<const N: usize>(gain: f32, looks: [(u64, bool, bool); N]) -> [f32; N] {
        let had = original(0.3, &[]);
        let start = Instant::now();
        let mut last = LastPlayed::default();
        let mut applied: Option<Playing> = None;
        let mut volume = had.volume;
        looks.map(|(ms, plays, can_run)| {
            let runs = last.streams_run([plays], start + Duration::from_millis(ms));
            let direct = playing(gain, false, 0.3, &EqCurve::flat());
            let (boosted, resting) = boost_state(direct.boosted, runs, can_run);
            let now = Playing {
                boosted,
                resting,
                ..direct
            };
            if outdated(applied.as_ref(), &now) {
                volume = session_write(&had, &now, plays)
                    .map_or(had.volume, |write| write.volumes.volume);
                applied = Some(now);
            }
            volume
        })
    }

    #[test]
    fn an_app_whose_boost_failed_has_its_own_volume_back_in_the_look_that_sees_it_rest() {
        let hold = IDLE_HOLD.as_millis() as u64;
        assert_eq!(
            ticked(
                1.5,
                [
                    (0, true, false),
                    (20, false, false),
                    (hold - 1, false, false),
                    (hold, false, false),
                    (hold + 20, false, true),
                    (hold + 40, true, false),
                    (hold + 60, true, true),
                    (2 * hold + 60, false, true),
                ]
            ),
            [1.0, 1.0, 1.0, 0.3, 0.3, 1.0, QUIET, 0.3],
            "it plays again before the next try, then boosted"
        );
        assert_eq!(
            ticked(
                1.5,
                [
                    (0, true, true),
                    (hold - 1, false, false),
                    (hold, false, false)
                ]
            ),
            [QUIET, 1.0, 0.3],
            "failed during the pause"
        );
        assert_eq!(
            ticked(
                1.0,
                [
                    (0, true, false),
                    (hold - 1, false, false),
                    (hold, false, false)
                ]
            ),
            [1.0; 3],
            "no boost asked for"
        );
    }

    /// What a session that had `had` has as its own after a tap `now` wrote it (`active`) and
    /// it then read `observed`.
    fn own_after(had: &Original, now: &Playing, active: bool, observed: &Original) -> Original {
        let write = session_write(had, now, active);
        kept_write(had, write, now.relative, !active).map_or(had.clone(), |written| {
            rebased_original(had, &written, observed)
        })
    }

    #[test]
    fn a_mixer_change_while_a_boosted_app_is_idle_is_its_own_volume_from_then_on() {
        let had = original(0.3, &[1.0, 0.8]);
        let paused = playing(1.5, false, 0.3, &EqCurve::flat());
        assert!(paused.boosted, "idle for less than the hold time");
        let relative = Playing {
            gain: 1.5,
            ..playing(1.0, true, 0.8, &rock())
        };
        for now in [paused, resting(1.5, 0.3), resting(4.0, 0.3)] {
            for volume in [0.0, 0.29, 0.31, 0.6, 1.0] {
                let moved = original(volume, &[1.0, 0.8]);
                let own = own_after(&had, &now, false, &moved);
                assert_eq!(own, moved, "{now:?}");
                assert_eq!(session_write(&own, &now, false), None);
                assert_eq!(own_after(&own, &now, false, &own), own);
            }
            let turned = original(0.3, &[0.5, 0.8]);
            assert_eq!(own_after(&had, &now, false, &turned), turned, "a channel");
            assert_eq!(own_after(&had, &now, false, &had), had, "Toolcrab's write");
        }
        let loud = original(0.8, &[]);
        assert_eq!(session_write(&loud, &relative, false), None);
        let moved = original(0.7, &[]);
        assert_eq!(own_after(&loud, &relative, false, &moved), moved);
    }

    #[test]
    fn a_mixer_change_over_a_volume_toolcrab_set_is_put_back() {
        let had = original(0.3, &[]);
        let failed = Playing {
            resting: false,
            ..resting(1.5, 0.3)
        };
        let moved = original(0.6, &[]);
        for (now, active) in [
            (playing(1.5, false, 0.3, &rock()), true),
            (failed, true),
            (failed, false),
            (resting(1.0, 0.3), false),
            (resting(0.4, 0.3), false),
        ] {
            assert_eq!(own_after(&had, &now, active, &moved), had, "{now:?}");
        }
    }

    #[test]
    fn a_mixer_change_of_an_app_that_plays_leaves_its_idle_session_as_it_was() {
        let had = original(0.3, &[]);
        let boost = playing(1.5, false, 0.3, &EqCurve::flat());
        for (active, idle, kept) in [
            (true, false, false),
            (false, false, false),
            (false, true, true),
        ] {
            let write = session_write(&had, &boost, active);
            assert_eq!(
                kept_write(&had, write, false, idle).is_some(),
                kept,
                "the session plays: {active}, none of the app does: {idle}"
            );
        }
    }

    #[test]
    fn a_tap_that_ends_gives_back_what_the_mixer_was_moved_to_just_before() {
        let had = original(0.6, &[]);
        let ducked = playing(0.5, true, 0.6, &EqCurve::flat());
        let paused = playing(1.5, false, 0.6, &EqCurve::flat());
        let set = playing(0.5, false, 0.6, &EqCurve::flat());
        let ends_at = |now: &Playing, active: bool, observed: f32| {
            own_after(&had, now, active, &original(observed, &[])).volume
        };
        assert_eq!(ends_at(&ducked, true, 0.3), 0.6, "not moved");
        assert_eq!(ends_at(&ducked, true, 0.304), 0.6, "within half a percent");
        assert!((ends_at(&ducked, true, 0.306) - 0.612).abs() < 1e-6);
        assert!((ends_at(&ducked, true, 0.4) - 0.8).abs() < 1e-6);
        assert_eq!(ends_at(&paused, false, 0.6), 0.6, "not moved");
        assert_eq!(ends_at(&paused, false, 0.604), 0.6, "within half a percent");
        assert_eq!(ends_at(&paused, false, 0.606), 0.606);
        assert_eq!(ends_at(&paused, false, 0.2), 0.2);
        assert_eq!(ends_at(&paused, true, 0.2), 0.6, "it plays");
        assert_eq!(ends_at(&set, true, 0.2), 0.6);
        assert_eq!(ends_at(&set, false, 0.2), 0.6);
    }

    #[test]
    fn a_change_kept_at_rest_is_what_the_app_gets_back_after_it_played_again() {
        let had = original(0.3, &[]);
        let mut ledger = Ledger::default();
        note(&mut ledger, "music", had.clone());
        let own = own_after(&had, &resting(1.5, 0.3), false, &original(0.6, &[]));
        assert!(ledger.replace("music", [&own]));
        let boost = playing(1.5, false, own.volume, &EqCurve::flat());
        let lowered = session_write(&own, &boost, true).expect("a write");
        assert_eq!(lowered.volumes.volume, QUIET);
        assert_eq!(own_after(&own, &boost, true, &lowered.volumes), own);
        assert_eq!(session_write(&own, &boost, false), None, "gives it back");
        assert_eq!(ledger.get("music"), Some(&own), "also after a crash");
    }

    #[test]
    fn a_boost_runs_only_where_it_is_wanted_and_an_app_rests_only_without_streams() {
        for (wanted, runs, can_run, state) in [
            (true, true, true, (true, false)),
            (true, true, false, (false, false)),
            (true, false, true, (false, true)),
            (true, false, false, (false, true)),
            (false, true, true, (false, false)),
            (false, false, true, (false, false)),
        ] {
            assert_eq!(boost_state(wanted, runs, can_run), state);
        }
    }

    #[test]
    fn an_unchanged_app_is_not_written_again() {
        let now = resting(1.5, 0.3);
        assert!(outdated(None, &now), "never written");
        assert!(!outdated(Some(&now), &now));
        for other in [
            Playing { gain: 1.4, ..now },
            Playing {
                balance: 0.1,
                ..now
            },
            Playing {
                relative: true,
                ..now
            },
            Playing {
                boosted: true,
                ..now
            },
            Playing {
                resting: false,
                ..now
            },
        ] {
            assert!(outdated(Some(&other), &now), "{other:?}");
        }
    }

    #[test]
    fn an_app_that_rested_at_its_own_volume_starts_without_a_burst() {
        for (gain, own) in [(1.5, 0.3), (1.01, 0.3), (4.0, 0.05), (1.5, 1.0)] {
            let had = original(own, &[]);
            let rested = left_at(&had, &resting(gain, own));
            let starting = Playing {
                boosted: true,
                resting: false,
                ..resting(gain, own)
            };
            assert_eq!(left_at(&had, &starting), rested);
            assert_eq!(rested, own);
            plays_no_louder(&[(0, QUIET), (1_000, rested)], gain, 12_000);
            plays_no_louder(&[(0, rested), (1_980, 0.6), (1_995, rested)], gain, 2_000);
        }
    }

    #[test]
    fn a_failed_spectrum_capture_waits_before_the_next_try() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let until = Some(at(10_000));
        assert!(!sample_capture(false, until, at(4_999), true, Some(at(0))));
        assert!(sample_capture(false, until, at(5_000), true, Some(at(0))));
        assert!(
            sample_capture(true, until, at(100), true, Some(at(0))),
            "a running one is not stopped"
        );
    }

    /// The ms at which a hold looked at every 50 ms until `last` starts its capture for the
    /// spectrum, when each capture ends by itself `lives` ms after its start.
    fn sampling_starts(lives: u64, last: u64) -> Vec<u64> {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let (mut since, mut failed, mut starts) = (None, None, Vec::new());
        for ms in (0..=last).step_by(50) {
            let ended = since.take_if(|since| ms >= *since + lives).is_some();
            failed = sampling_failure(ended, failed, at(ms));
            let running = since.is_some();
            let wanted = sample_capture(running, Some(at(last + 1)), at(ms), true, failed);
            if wanted && !running {
                since = Some(ms);
                failed = None;
                starts.push(ms);
            }
        }
        starts
    }

    #[test]
    fn a_spectrum_capture_that_ended_waits_like_a_failed_start() {
        assert_eq!(sampling_starts(0, 5_000), [0], "found ended at 50");
        assert_eq!(sampling_starts(0, 5_050), [0, 5_050], "the wait is over");
        assert_eq!(sampling_starts(0, 12_000), [0, 5_050, 10_100]);
        assert_eq!(sampling_starts(7_000, 11_950), [0], "it ran long");
        assert_eq!(sampling_starts(7_000, 12_000), [0, 12_000]);
        assert_eq!(sampling_starts(60_000, 30_000), [0], "it did not end");
    }

    #[test]
    fn only_a_spectrum_capture_that_ended_changes_when_it_last_failed() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        for before in [None, Some(at(0)), Some(at(100))] {
            assert_eq!(sampling_failure(false, before, at(100)), before);
            assert_eq!(sampling_failure(true, before, at(100)), Some(at(100)));
        }
        let until = Some(at(10_000));
        let failed = sampling_failure(true, None, at(100));
        let may_start = |ms| sample_capture(false, until, at(ms), true, failed);
        assert!(!may_start(100), "at once");
        assert!(!may_start(5_099));
        assert!(may_start(5_100));
        assert!(may_start(5_101));
    }

    fn no_capture(step: &'static str, status: i32) -> TapError {
        TapError::Failed { step, status }
    }

    #[test]
    fn a_spectrum_capture_that_never_starts_is_logged_once_per_cause() {
        let mut logged = None;
        let mut line = |error: &TapError| sampling_failure_line(&mut logged, Some(error));
        let first = no_capture("set up the app's capture", 5);
        assert_eq!(
            line(&first).as_deref(),
            Some(
                "no spectrum for this app for now: the audio system could not set up the app's \
                 capture (error 0x00000005)"
            )
        );
        for again in 1..=100 {
            assert_eq!(line(&first), None, "repeat {again}");
        }
        let other_code = no_capture("set up the app's capture", 6);
        assert!(line(&other_code).is_some_and(|line| line.contains("0x00000006")));
        assert_eq!(line(&other_code), None);
        let other_step = no_capture("make the capture event", 6);
        assert!(line(&other_step).is_some_and(|line| line.contains("make the capture event")));
        assert_eq!(line(&other_step), None);
        assert!(line(&TapError::ProcessesGone).is_some(), "another kind");
        assert!(line(&first).is_some(), "the first cause came back");
    }

    #[test]
    fn a_spectrum_capture_that_started_has_its_next_failure_logged_again() {
        let error = no_capture("set up the app's capture", 5);
        let mut logged = None;
        assert_eq!(sampling_failure_line(&mut logged, None), None, "it started");
        assert!(sampling_failure_line(&mut logged, Some(&error)).is_some());
        assert_eq!(sampling_failure_line(&mut logged, Some(&error)), None);
        assert_eq!(sampling_failure_line(&mut logged, None), None, "recovered");
        assert!(sampling_failure_line(&mut logged, Some(&error)).is_some());
        assert_eq!(sampling_failure_line(&mut logged, Some(&error)), None);
    }

    #[test]
    fn the_spectrum_failures_of_two_holds_are_logged_apart() {
        let error = no_capture("set up the app's capture", 5);
        let other = no_capture("set up the app's capture", 6);
        let (mut one, mut two) = (None, None);
        assert!(sampling_failure_line(&mut one, Some(&error)).is_some());
        assert!(sampling_failure_line(&mut two, Some(&error)).is_some());
        assert!(sampling_failure_line(&mut two, Some(&other)).is_some());
        assert_eq!(sampling_failure_line(&mut one, Some(&error)), None);
        assert_eq!(sampling_failure_line(&mut two, None), None, "recovered");
        assert_eq!(sampling_failure_line(&mut one, Some(&error)), None);
        assert!(sampling_failure_line(&mut two, Some(&other)).is_some());
    }

    #[test]
    fn a_new_session_counts_only_for_the_apps_asked_about() {
        let boosted = |pid: u32| pid == 60 || pid == 50;
        assert!(new_session_of(Some(60), 50, boosted));
        assert!(!new_session_of(Some(70), 50, boosted), "another app");
        assert!(!new_session_of(Some(50), 50, boosted), "Toolcrab's copy");
        assert!(!new_session_of(Some(0), 50, boosted), "system sounds");
        assert!(new_session_of(None, 50, boosted), "unknown");
    }

    #[test]
    fn a_route_shows_where_the_app_plays_once_a_move_had_time() {
        let ms = Duration::from_millis;
        let (early, late) = (MOVE_SETTLE - ms(1), MOVE_SETTLE);
        let kept = |sessions: &[(&'static str, bool)], waited, now| {
            kept_device(sessions.iter().copied(), "headset", waited, now)
        };
        assert_eq!(
            kept(&[("speakers", false), ("HEADSET", true)], early, None),
            None
        );
        assert_eq!(
            kept(&[("speakers", true)], early, None),
            None,
            "still moving"
        );
        assert_eq!(
            kept(&[("speakers", true), ("headset", false)], late, None),
            Some("speakers"),
            "plays on its own device; an idle session on the chosen one does not count"
        );
        assert_eq!(
            kept(&[("speakers", false)], ms(10_000), None),
            None,
            "plays nothing"
        );
        assert_eq!(kept(&[], late, None), None);
    }

    #[test]
    fn a_slow_mover_shows_the_chosen_device_once_it_plays_there() {
        let ms = Duration::from_millis;
        let mut shown = None;
        for (at, sessions) in [
            (400, [("speakers", true), ("headset", false)]),
            (600, [("speakers", false), ("headset", true)]),
            (3_000, [("speakers", false), ("headset", true)]),
        ] {
            shown = kept_device(sessions, "headset", ms(at), shown);
            assert_eq!(shown.is_some(), at == 400, "at {at} ms");
        }
        let silent = [("speakers", false), ("headset", false)];
        assert_eq!(kept_device(silent, "headset", ms(400), None), None);
        let moved = [("speakers", false), ("headset", true)];
        assert_eq!(kept_device(moved, "headset", ms(600), None), None);
    }

    #[test]
    fn a_paused_app_shows_its_old_device_until_it_moves() {
        let ms = Duration::from_millis;
        let paused = [("speakers", false)];
        let mut shown = kept_device(paused, "headset", ms(400), None);
        assert_eq!(shown, None, "paused at the route");
        shown = kept_device([("speakers", true)], "headset", ms(5_000), shown);
        assert_eq!(shown, Some("speakers"), "resumed on its old stream");
        shown = kept_device(paused, "headset", ms(6_000), shown);
        assert_eq!(shown, Some("speakers"), "paused again, still there");
        shown = kept_device(
            [("speakers", false), ("headset", true)],
            "headset",
            ms(9_000),
            shown,
        );
        assert_eq!(shown, None, "its next stream went to the chosen device");
    }

    #[test]
    fn an_app_that_never_moves_keeps_showing_its_device() {
        let ms = Duration::from_millis;
        let mut shown = None;
        for at in [400, 1_000, 60_000] {
            shown = kept_device([("speakers", true)], "headset", ms(at), shown);
            assert_eq!(shown, Some("speakers"));
        }
        assert_eq!(
            kept_device([], "headset", ms(61_000), shown),
            None,
            "its device went away"
        );
    }

    #[test]
    fn two_apps_of_a_row_show_the_chosen_device_while_one_plays_there() {
        let ms = Duration::from_millis;
        let both = [("speakers", true), ("headset", true)];
        assert_eq!(
            kept_device(both, "headset", ms(1_000), Some("speakers")),
            None
        );
        let elsewhere = [("speakers", true), ("desk", true)];
        assert_eq!(
            kept_device(elsewhere, "headset", ms(1_000), Some("desk")),
            Some("desk"),
            "the device shown stays while an app still plays there"
        );
    }

    #[test]
    fn a_boost_divides_only_by_the_volume_that_was_written() {
        for share in [1.0, 0.5, 0.3, 1e-4] {
            let written = QUIET * share;
            assert!(still_lowered(written, written), "{share}");
            let (low, high) = (written / 2.0, written + written / 2.0);
            for near in [
                low,
                low.next_up(),
                written * 0.9,
                written * 1.1,
                high.next_down(),
            ] {
                assert!(still_lowered(written, near), "{share}: {near}");
            }
            for other in [0.0, low.next_down(), high.next_up(), 0.01, 0.5, 1.0] {
                assert!(!still_lowered(written, other), "{share}: {other}");
            }
            for none in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -written] {
                assert!(!still_lowered(written, none), "{share}: {none}");
            }
        }
        assert!(!still_lowered(f32::NAN, QUIET));
        assert!(still_lowered(0.0, 0.0));
        assert!(!still_lowered(0.0, f32::MIN_POSITIVE));
    }

    /// What a boost divides by after a pass over sessions of (playing, written, share, read
    /// back), each set to `QUIET` times its share.
    fn quiet_after(sessions: &[(bool, bool, f32, Option<f32>)]) -> Option<f32> {
        let mut lowering = Lowering::default();
        for &(playing, written, share, observed) in sessions {
            lowering.wrote(playing, written, share, QUIET * share, || observed);
        }
        lowering.quiet()
    }

    #[test]
    fn a_boost_divides_by_what_its_loudest_playing_session_reads_back() {
        let at = |share: f32| (true, true, share, Some(QUIET * share));
        assert_eq!(quiet_after(&[]), None, "nothing plays");
        assert!(close(quiet_after(&[at(0.3)]).unwrap(), QUIET));
        let loudest = (true, true, 0.5, Some(QUIET * 0.6));
        for sessions in [[at(0.3), loudest], [loudest, at(0.3)]] {
            assert!((quiet_after(&sessions).unwrap() - QUIET * 1.2).abs() < 1e-8);
        }
        let first = (true, true, 0.5, Some(QUIET * 0.5));
        assert_eq!(quiet_after(&[first, loudest]), Some(QUIET), "of two equals");
        for moved in [0.0, 0.5, 1.0] {
            let moved = (true, true, 0.5, Some(moved));
            assert_eq!(quiet_after(&[at(0.3), moved]), None);
            assert_eq!(quiet_after(&[moved, at(0.3)]), None);
        }
        assert_eq!(quiet_after(&[at(0.3), (true, false, 0.5, None)]), None);
        let paused = (false, true, 1.0, Some(1.0));
        assert_eq!(quiet_after(&[paused]), None, "nothing plays");
        assert!(close(quiet_after(&[paused, at(0.3)]).unwrap(), QUIET));
        assert_eq!(quiet_after(&[at(0.0)]), None, "nothing to divide by");
        let unread = (true, true, 0.5, None);
        assert_eq!(quiet_after(&[unread]), None);
        assert!(close(quiet_after(&[unread, at(0.3)]).unwrap(), QUIET));
    }

    #[test]
    fn a_boost_reads_back_only_the_sessions_it_may_divide_by() {
        for (playing, written, share, reads) in [
            (true, true, 0.6, true),
            (true, true, 0.5, false),
            (true, true, 0.4, false),
            (false, true, 0.6, false),
            (true, false, 0.6, false),
        ] {
            let mut lowering = Lowering::default();
            lowering.wrote(true, true, 0.5, QUIET * 0.5, || Some(QUIET * 0.5));
            let mut read = false;
            lowering.wrote(playing, written, share, QUIET * share, || {
                read = true;
                Some(QUIET * share)
            });
            assert_eq!(read, reads, "{playing}, {written}, {share}");
        }
    }

    #[test]
    fn a_boost_counts_as_lowered_only_when_every_playing_session_was_written() {
        assert!(all_lowered([(true, true), (false, false)]));
        assert!(
            !all_lowered([(true, true), (true, false)]),
            "one write failed"
        );
        assert!(
            !all_lowered([(false, true), (false, false)]),
            "nothing plays"
        );
        assert!(!all_lowered([]));
    }

    fn original(volume: f32, channels: &[f32]) -> Original {
        Original {
            volume,
            channels: channels.to_vec(),
        }
    }

    /// Lists `id` as a tap that takes one session of it found at `volumes`; true when that
    /// changed the list.
    fn note(ledger: &mut Ledger, id: &str, volumes: Original) -> bool {
        let before = ledger.sessions.clone();
        ledger.claim(vec![(id.to_owned(), Some(volumes))]);
        ledger.sessions != before
    }

    #[test]
    fn the_ledger_keeps_the_first_original_and_reads_back_what_it_wrote() {
        let mut ledger = Ledger::default();
        assert!(ledger.is_empty());
        assert!(note(&mut ledger, "a", original(0.8, &[1.0, 0.5])));
        assert!(
            !note(&mut ledger, "a", original(QUIET, &[1.0, 1.0])),
            "a lowered volume never replaces the original"
        );
        assert!(note(&mut ledger, "b|{x}", original(1.0, &[])));
        assert_eq!(ledger.get("a"), Some(&original(0.8, &[1.0, 0.5])));
        assert_eq!(Ledger::decode(&ledger.encode()), ledger);
        assert_eq!(ledger.ids(), ["a", "b|{x}"]);
        assert!(ledger.remove("a"));
        assert!(!ledger.remove("a"));
        assert_eq!(ledger.ids(), ["b|{x}"]);
    }

    /// A session that had `had` before its tap wrote `writes` on it.
    fn left_with(had: &Original, writes: &[Option<Written>]) -> LeftWith {
        let mut left = LeftWith::default();
        left.found(had.clone());
        for write in writes {
            let volumes = write.as_ref().map_or(had, |write| &write.volumes);
            left.wrote(volumes.volume, Some(&volumes.channels), true);
        }
        left
    }

    /// Whether the entry of an app that had `had` stays once its only session ended `left`.
    fn stays(had: &Original, left: &LeftWith) -> bool {
        let mut ledger = Ledger::default();
        note(&mut ledger, "music", had.clone());
        let changed = ledger.forget_ended(&[("music".into(), left.is(had))], |_| false);
        assert_eq!(changed, ledger.is_empty());
        !Ledger::decode(&ledger.encode()).is_empty()
    }

    #[test]
    fn an_app_closed_at_its_own_volume_leaves_no_entry() {
        let had = original(0.3, &[1.0, 0.8]);
        let boost = playing(1.0, true, 0.3, &rock());
        let direct = Playing {
            boosted: false,
            resting: true,
            ..boost
        };
        let lowered = session_write(&had, &boost, true);
        let paused = session_write(&had, &boost, false);
        let stopped = session_write(&had, &direct, false);
        let flat = session_write(&had, &playing(1.0, true, 0.3, &EqCurve::flat()), true);
        let above = session_write(&had, &playing(1.5, false, 0.3, &rock()), false);
        let rested = session_write(&had, &resting(1.5, 0.3), false);
        assert_eq!((&above, &rested), (&None, &None));
        for last in [&paused, &stopped, &flat, &above, &rested] {
            let left = left_with(&had, &[lowered.clone(), last.clone()]);
            assert!(!stays(&had, &left), "{last:?}");
        }
        assert!(!stays(&had, &left_with(&had, &[])), "never written");
        let same = playing(0.3, false, 0.3, &EqCurve::flat());
        let had = original(0.3, &[1.0, 1.0]);
        let left = left_with(&had, &[session_write(&had, &same, true)]);
        assert!(!stays(&had, &left), "Toolcrab's volume is its own");
    }

    #[test]
    fn an_app_closed_at_another_volume_keeps_its_entry() {
        let had = original(0.3, &[1.0, 0.8]);
        let boost = playing(1.0, true, 0.3, &rock());
        let own = session_write(&had, &boost, false);
        let lowered = session_write(&had, &boost, true);
        assert!(stays(
            &had,
            &left_with(&had, std::slice::from_ref(&lowered))
        ));
        assert!(stays(&had, &left_with(&had, &[own, lowered])));
        let half = session_write(&had, &playing(0.5, false, 0.3, &EqCurve::flat()), false);
        assert!(stays(&had, &left_with(&had, &[half])));
        for off in [0.3f32.next_down(), 0.3f32.next_up(), 0.29, 0.31, 0.0] {
            let mut left = left_with(&had, &[]);
            left.wrote(off, None, true);
            assert!(stays(&had, &left), "{off}");
        }
        let mut left = left_with(&had, &[]);
        left.wrote(0.3, Some(&[1.0, 0.79]), true);
        assert!(stays(&had, &left), "a channel is off");
        left.wrote(0.3, None, true);
        assert!(stays(&had, &left), "and was not put back");
        assert!(stays(&had, &LeftWith::default()), "nothing known");
    }

    #[test]
    fn a_write_that_windows_does_not_keep_does_not_count() {
        let had = original(0.3, &[1.0]);
        let mut left = left_with(&had, &[]);
        left.wrote(QUIET, None, true);
        left.wrote(0.3, Some(&[1.0]), false);
        assert!(stays(&had, &left), "given back after it expired");
        let mut left = left_with(&had, &[]);
        left.wrote(0.3, Some(&[1.0]), false);
        assert!(!stays(&had, &left), "it had that before it expired");
        left.wrote(QUIET, None, false);
        assert!(stays(&had, &left), "the lowering may have been kept");
        let no_channels = original(0.3, &[]);
        assert!(!stays(&no_channels, &left_with(&had, &[])));
    }

    #[test]
    fn a_mixer_volume_set_after_the_app_closed_is_not_overwritten() {
        let had = original(0.3, &[]);
        let mut ledger = Ledger::default();
        note(&mut ledger, "music", had.clone());
        ledger.forget_ended(&[("music".into(), false)], |_| false);
        let mut next_run = Ledger::decode(&ledger.encode());
        assert_eq!(next_run.get("music"), Some(&had));
        assert!(!note(&mut next_run, "music", original(QUIET, &[])));
        assert!(next_run.forget_ended(&[("music".into(), true)], |_| false));
        let mut later = Ledger::decode(&next_run.encode());
        assert_eq!(later.get("music"), None);
        assert!(note(&mut later, "music", original(0.8, &[])));
        assert_eq!(later.get("music"), Some(&original(0.8, &[])));
    }

    #[test]
    fn an_entry_of_two_sessions_goes_with_the_last_one_unless_one_ended_lowered() {
        let ended = |own: bool| [("player".to_string(), own)];
        let listed = || {
            let mut ledger = Ledger::default();
            note(&mut ledger, "player", original(0.3, &[]));
            ledger
        };
        let mut ledger = listed();
        assert!(!ledger.forget_ended(&ended(true), |id| id == "player"));
        assert!(ledger.forget_ended(&ended(true), |_| false));

        let mut ledger = listed();
        let both = [ended(true), ended(false)].concat();
        assert!(!ledger.forget_ended(&both, |_| false), "in one look");

        let mut ledger = listed();
        ledger.forget_ended(&ended(false), |id| id == "player");
        assert!(!ledger.forget_ended(&ended(true), |_| false), "one by one");
        assert!(ledger.get("player").is_some());
        note(&mut ledger, "player", original(QUIET, &[]));
        ledger.rewritten("player", true, true);
        assert!(ledger.forget_ended(&ended(true), |_| false));
    }

    #[test]
    fn a_tap_that_takes_a_session_leaves_the_debt_until_a_volume_is_written() {
        let taken = || {
            let mut ledger = Ledger::default();
            claimed(&mut ledger, &[0.3, 0.3]);
            ledger.forget_ended(&[("player".into(), false)], |_| true);
            assert_eq!(claimed(&mut ledger, &[0.3]), [0.3]);
            ledger
        };
        let mut ledger = taken();
        assert!(ledger.must_write("player"));
        assert_eq!(after_the_tap(&mut ledger, &[(true, true)], 0.3), 0.3);
        assert!(ledger.is_empty(), "the end of the tap wrote it");
        for (wrote, open) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut ledger = taken();
            ledger.rewritten("music", true, true);
            ledger.rewritten("player", wrote, open);
            let paid = wrote && open;
            assert_eq!(ledger.must_write("player"), !paid);
            assert_eq!(
                ledger.forget_ended(&[("player".into(), true)], |_| false),
                paid,
                "wrote: {wrote}, open: {open}"
            );
            assert_eq!(listed(&ledger), (!paid).then_some(0.3));
        }
        let mut ledger = Ledger::default();
        claimed(&mut ledger, &[0.3]);
        claimed(&mut ledger, &[0.3]);
        assert!(!ledger.must_write("player"));
        assert!(ledger.forget_ended(&[("player".into(), true)], |_| false));
    }

    #[test]
    fn a_lowered_session_that_paid_a_debt_is_noted_alone_and_owes_again_when_it_closes() {
        let mut ledger = Ledger::default();
        claimed(&mut ledger, &[0.3]);
        ledger.forget_ended(&[("player".into(), false)], |_| false);
        claimed(&mut ledger, &[QUIET]);
        let quiet = original(QUIET, &[]);
        assert!(!ledger.note("player", [Some(&quiet)]), "not written yet");
        ledger.rewritten("player", true, true);
        assert!(ledger.note("player", [Some(&quiet)]));
        assert!(!ledger.forget_ended(&[("player".into(), false)], |_| false));
        assert!(ledger.must_write("player"));
        assert_eq!(listed(&ledger), Some(0.3));
    }

    /// What comes of giving a session of "player" its own volume back: Windows takes it (`own`)
    /// or not, and the session is still `open` or not.
    fn restored(ledger: &Ledger, own: bool, open: bool) -> Option<Restored> {
        Some(Restored {
            own,
            wrote: own && ledger.must_write("player"),
            open,
        })
    }

    /// The end of a tap that held sessions of "player", none held by another tap: each is
    /// `restored` as (own, open). Then the volume that an open session at `found` has after
    /// Toolcrab's next look (`Ledger::give_back`).
    fn after_the_tap(ledger: &mut Ledger, sessions: &[(bool, bool)], found: f32) -> f32 {
        let mut ended = Vec::new();
        for &(own, open) in sessions {
            let restored = restored(ledger, own, open);
            ended.push(ledger.given_back("player", restored));
        }
        ledger.forget_ended(&ended, |_| false);
        ledger
            .give_back("player", Some(&original(found, &[])))
            .map_or(found, |given| given.volume)
    }

    #[test]
    fn an_open_session_keeps_its_volume_when_a_sibling_closed_while_lowered() {
        let lowered = [original(QUIET, &[]), original(QUIET * 0.3, &[])];
        for (noted, rebuilt) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut ledger = Ledger::default();
            claimed(&mut ledger, &[1.0, 0.3]);
            if noted {
                assert!(ledger.note("player", lowered.iter().map(Some)));
            }
            assert!(!ledger.forget_ended(&[("player".into(), false)], |_| true));
            if rebuilt {
                assert_eq!(ledger.unnote("player"), noted);
                assert!(!ledger.note("player", [Some(&lowered[0])]));
            }
            assert_eq!(listed(&ledger), Some(0.3));
            let case = format!("noted: {noted}, rebuilt: {rebuilt}");
            assert_eq!(
                after_the_tap(&mut ledger, &[(true, true)], 1.0),
                1.0,
                "{case}"
            );
            assert!(ledger.is_empty(), "nothing for the next start: {case}");
        }
    }

    #[test]
    fn two_open_sessions_keep_their_volumes_when_a_third_closed_while_lowered() {
        let mut ledger = Ledger::default();
        claimed(&mut ledger, &[1.0, 0.6, 0.3]);
        ledger.forget_ended(&[("player".into(), false)], |_| true);
        let mut next = ledger.clone();
        for own in [1.0, 0.6] {
            assert_eq!(
                after_the_tap(&mut ledger, &[(true, true), (true, true)], own),
                own
            );
        }
        let back = restored(&next, true, true);
        let ended = next.given_back("player", back);
        assert!(!next.forget_ended(&[ended], |_| true));
        assert_eq!(listed(&next), Some(0.3));
        assert!(next.note("player", [Some(&original(QUIET, &[]))]));
        assert!(next.forget_ended(&[("player".into(), true)], |_| false));
    }

    #[test]
    fn an_app_whose_last_session_closed_while_lowered_is_given_its_volume_at_its_next_start() {
        for sessions in [
            &[(false, false)][..],
            &[(false, false), (true, false)],
            &[(false, true)],
            &[(true, true), (false, true)],
        ] {
            let mut ledger = Ledger::default();
            claimed(&mut ledger, &[0.3]);
            assert_eq!(
                after_the_tap(&mut ledger, sessions, QUIET),
                0.3,
                "{sessions:?}"
            );
            let next_run = Ledger::decode(&ledger.encode());
            assert_eq!(listed(&next_run), Some(0.3), "{sessions:?}");
        }
        for (own, open) in [(true, false), (false, true), (false, false)] {
            let mut ledger = Ledger::default();
            claimed(&mut ledger, &[0.3, 0.3]);
            ledger.forget_ended(&[("player".into(), false)], |_| true);
            let back = restored(&ledger, own, open);
            let ended = ledger.given_back("player", back);
            assert_eq!(ended, ("player".to_string(), own || !open));
            assert!(!ledger.forget_ended(&[ended], |_| false));
            let given = ledger.give_back("player", Some(&original(QUIET, &[])));
            assert_eq!(given.unwrap().volume, 0.3, "own: {own}, open: {open}");
        }
        let mut ledger = Ledger::default();
        claimed(&mut ledger, &[0.3]);
        assert_eq!(after_the_tap(&mut ledger, &[(true, true)], 0.3), 0.3);
        assert!(ledger.is_empty());
        let back = restored(&ledger, true, true);
        ledger.given_back("player", back);
        assert!(ledger.is_empty());
    }

    #[test]
    fn a_debt_is_settled_only_by_a_volume_that_reached_windows() {
        let owed = || {
            let mut ledger = Ledger::default();
            claimed(&mut ledger, &[0.3, 0.3]);
            assert!(!ledger.must_write("player"), "nothing is owed yet");
            ledger.forget_ended(&[("player".into(), false)], |_| true);
            ledger
        };
        let done = Restored {
            own: true,
            wrote: true,
            open: true,
        };
        assert!(owed().must_write("player"), "though #1 has its volume");
        assert!(!owed().must_write("music"), "another app");
        for (restored, settled) in [
            (Some(done), true),
            (
                Some(Restored {
                    wrote: false,
                    ..done
                }),
                false,
            ),
            (
                Some(Restored {
                    open: false,
                    ..done
                }),
                false,
            ),
            (Some(Restored { own: false, ..done }), false),
            (None, false),
        ] {
            let mut ledger = owed();
            let ended = ledger.given_back("player", restored);
            assert_eq!(ledger.must_write("player"), !settled, "{restored:?}");
            assert_eq!(ledger.forget_ended(&[ended], |_| false), settled);
            let next_run = Ledger::decode(&ledger.encode());
            assert_eq!(next_run.is_empty(), settled, "in the file: {restored:?}");
        }
    }

    #[test]
    fn a_session_without_a_debt_needs_no_write_of_an_equal_volume() {
        let mut ledger = Ledger::default();
        claimed(&mut ledger, &[0.3]);
        let kept = Restored {
            own: true,
            wrote: false,
            open: true,
        };
        let ended = ledger.given_back("player", Some(kept));
        assert!(ledger.forget_ended(&[ended], |_| false));
        assert!(ledger.is_empty());
    }

    #[test]
    fn a_session_opened_before_the_tap_could_take_it_is_found_when_the_tap_ends() {
        let open = [
            ("player#1", "player", 1),
            ("player#3", "player", 3),
            ("music#1", "music", 5),
            ("player#4", "player", 4),
        ];
        let untapped = |_| false;
        let held = |instance: &str| instance == "player#1";
        let ended = |ids: &[&str]| -> Vec<(String, bool)> {
            ids.iter().map(|id| (id.to_string(), true)).collect()
        };
        let named = |(found, awaited): (Vec<(String, String)>, BTreeSet<String>)| -> Vec<String> {
            assert!(awaited.is_empty(), "no tap takes one");
            found
                .into_iter()
                .map(|(instance, id)| format!("{instance} of {id}"))
                .collect()
        };
        assert_eq!(
            named(never_held(
                open,
                &ended(&["player", "player"]),
                held,
                untapped
            )),
            ["player#3 of player", "player#4 of player"],
            "each once"
        );
        assert_eq!(
            named(never_held(
                open,
                &ended(&["player", "music"]),
                held,
                untapped
            ))
            .len(),
            3
        );
        assert!(named(never_held(open, &ended(&["player"]), |_| true, untapped)).is_empty());
        assert!(
            named(never_held(open, &[], held, untapped)).is_empty(),
            "a meter ended"
        );
    }

    #[test]
    fn a_session_a_live_tap_takes_next_is_left_out_and_named() {
        let open = [
            ("player#1", "player", 1),
            ("player#3", "player", 3),
            ("player#4", "player", 4),
            ("music#1", "music", 5),
        ];
        let ended = [("player".to_string(), true)];
        let held = |instance: &str| instance == "player#1";
        for (tapped, given, waits) in [
            (&[][..], &["player#3", "player#4"][..], false),
            (&[3], &["player#4"], true),
            (&[3, 4], &[], true),
            (&[1], &["player#3", "player#4"], false),
            (&[5], &["player#3", "player#4"], false),
        ] {
            let (give_back, awaited) = never_held(open, &ended, held, |pid| tapped.contains(&pid));
            let instances: Vec<&str> = give_back.iter().map(|(of, _)| of.as_str()).collect();
            assert_eq!(instances, given, "{tapped:?}");
            let expected: &[&str] = if waits { &["player"] } else { &[] };
            assert!(awaited.iter().eq(expected), "{tapped:?}: {awaited:?}");
        }
    }

    #[test]
    fn a_session_the_tap_never_took_gets_its_volume_before_the_entry_goes() {
        for debt in [true, false] {
            for taken in [true, false] {
                let mut ledger = Ledger::default();
                claimed(&mut ledger, &[1.0, 0.3]);
                if debt {
                    ledger.forget_ended(&[("player".into(), false)], |_| true);
                }
                let back = restored(&ledger, true, true);
                let mut ended = vec![ledger.given_back("player", back)];
                let given = ledger.give_back("player", Some(&original(QUIET, &[])));
                assert_eq!(given, Some(original(0.3, &[])));
                let back = restored(&ledger, taken, true);
                ended.push(ledger.given_back("player", back));
                let case = format!("debt: {debt}, taken: {taken}");
                assert_eq!(ledger.forget_ended(&ended, |_| false), taken, "{case}");
                let next_run = Ledger::decode(&ledger.encode());
                assert_eq!(listed(&next_run), (!taken).then_some(0.3), "{case}");
            }
        }
    }

    #[test]
    fn a_debt_paid_later_in_the_same_pass_stays_paid() {
        let (gone_lowered, gone_own) = ((false, false), (true, false));
        let (given, refused) = ((true, true), (false, true));
        for (sessions, done) in [
            (&[gone_lowered, given][..], true),
            (&[gone_lowered, gone_lowered, given], true),
            (&[gone_lowered, gone_own, given], true),
            (&[given, gone_lowered], false),
            (&[gone_lowered, given, gone_lowered], false),
            (&[gone_lowered, gone_own], false),
            (&[gone_own], true),
            (&[refused, given], false),
            (&[gone_lowered, refused, given], false),
        ] {
            let mut ledger = Ledger::default();
            claimed(&mut ledger, &[0.3]);
            after_the_tap(&mut ledger, sessions, 0.3);
            let next_run = Ledger::decode(&ledger.encode());
            assert_eq!(next_run.is_empty(), done, "{sessions:?}");
        }
        let mut ledger = Ledger::default();
        claimed(&mut ledger, &[0.3]);
        ledger.given_back("player", None);
        assert!(ledger.must_write("player"), "one that is not known is gone");
    }

    /// A look at the sessions (`read_sessions`) that finds sessions of "player" closed, each with
    /// its own volume or not, while a tap holds another one or not (`held`), and one no tap took
    /// yet open at `open`; Windows takes its volume or not. Returns the volume that one has then.
    fn looked(
        ledger: &mut Ledger,
        closed: &[bool],
        held: bool,
        open: Option<f32>,
        taken: bool,
    ) -> Option<f32> {
        let open: Vec<(f32, u32)> = open.map(|volume| (volume, 3)).into_iter().collect();
        looked_with_taps(ledger, closed, held, &open, &[], taken)
            .first()
            .copied()
    }

    /// `looked` with several sessions no tap took yet, each `open` at (volume, pid), while live
    /// volume taps play the apps of the pids `tapped`.
    fn looked_with_taps(
        ledger: &mut Ledger,
        closed: &[bool],
        held: bool,
        open: &[(f32, u32)],
        tapped: &[u32],
        taken: bool,
    ) -> Vec<f32> {
        let mut ended: Vec<_> = closed
            .iter()
            .map(|&own| ledger.closed("player", own))
            .collect();
        let last = last_closed(&ended, |_| held);
        let instances: Vec<String> = open.iter().map(|(_, pid)| pid.to_string()).collect();
        let sessions = (instances.iter().zip(open))
            .map(|(instance, &(_, pid))| (instance.as_str(), "player", pid));
        let mut volumes: Vec<f32> = open.iter().map(|&(volume, _)| volume).collect();
        let (give_back, awaited) =
            never_held(sessions, &last, |_| false, |pid| tapped.contains(&pid));
        for (instance, id) in give_back {
            let at = instances.iter().position(|of| *of == instance).unwrap();
            let found = original(volumes[at], &[]);
            let Some(given) = ledger.give_back(&id, Some(&found)) else {
                continue;
            };
            if taken {
                volumes[at] = given.volume;
            }
            let back = restored(ledger, taken, true);
            ended.push(ledger.given_back(&id, back));
        }
        ledger.forget_ended(&ended, |id| held || awaited.contains(id));
        volumes
    }

    #[test]
    fn a_new_session_a_live_tap_takes_next_is_not_raised_before() {
        for (own, opened) in [(true, 1.0), (false, QUIET), (false, 0.0)] {
            let mut ledger = Ledger::default();
            claimed(&mut ledger, &[1.0]);
            let volumes = looked_with_taps(&mut ledger, &[own], false, &[(opened, 7)], &[7], true);
            assert_eq!(volumes, [opened], "nothing is written: {own}");
            assert_eq!(listed(&ledger), Some(1.0), "own: {own}");
            assert_eq!(ledger.must_write("player"), !own);
            assert_eq!(claimed(&mut ledger, &[opened]), [1.0], "own: {own}");
            let back = restored(&ledger, true, true);
            assert_eq!(
                back.unwrap().wrote,
                !own,
                "an equal volume is written if owed"
            );
            assert_eq!(after_the_tap(&mut ledger, &[(true, true)], 1.0), 1.0);
            assert!(ledger.is_empty(), "own: {own}");
        }
    }

    #[test]
    fn a_new_session_no_live_tap_takes_is_raised_at_once() {
        for tapped in [&[8][..], &[]] {
            for own in [true, false] {
                let mut ledger = Ledger::default();
                claimed(&mut ledger, &[1.0]);
                let volumes =
                    looked_with_taps(&mut ledger, &[own], false, &[(QUIET, 7)], tapped, true);
                assert_eq!(volumes, [1.0], "{tapped:?}, own: {own}");
                assert!(ledger.is_empty(), "{tapped:?}, own: {own}");
            }
        }
    }

    #[test]
    fn of_two_new_sessions_only_the_one_no_live_tap_takes_is_raised() {
        for own in [true, false] {
            for open in [[(QUIET, 7), (QUIET, 8)], [(QUIET, 8), (QUIET, 7)]] {
                let mut ledger = Ledger::default();
                claimed(&mut ledger, &[0.3]);
                let volumes = looked_with_taps(&mut ledger, &[own], false, &open, &[7], true);
                let expected = open.map(|(volume, pid)| if pid == 7 { volume } else { 0.3 });
                assert_eq!(volumes, expected, "own: {own}");
                assert_eq!(listed(&ledger), Some(0.3), "the other one needs it");
                assert_eq!(claimed(&mut ledger, &[QUIET]), [0.3], "own: {own}");
            }
        }
    }

    #[test]
    fn a_session_no_tap_took_has_its_volume_before_the_last_held_one_is_forgotten() {
        for own in [true, false] {
            let mut ledger = Ledger::default();
            claimed(&mut ledger, &[0.3]);
            let volume = looked(&mut ledger, &[own], false, Some(QUIET), true);
            assert_eq!(volume, Some(0.3), "own: {own}");
            assert!(ledger.is_empty(), "own: {own}");
            assert_eq!(claimed(&mut ledger, &[0.3]), [0.3]);

            let mut ledger = Ledger::default();
            claimed(&mut ledger, &[0.3]);
            let volume = looked(&mut ledger, &[own], false, Some(QUIET), false);
            assert_eq!(volume, Some(QUIET), "Windows did not take it");
            assert_eq!(claimed(&mut ledger, &[QUIET]), [0.3], "own: {own}");
        }
        for (closed, done) in [
            (&[true][..], true),
            (&[true, true], true),
            (&[false], false),
            (&[true, false], false),
        ] {
            let mut ledger = Ledger::default();
            claimed(&mut ledger, &[0.3]);
            looked(&mut ledger, closed, false, None, true);
            assert_eq!(ledger.is_empty(), done, "{closed:?}");
            assert_eq!(ledger.must_write("player"), !done, "{closed:?}");
        }
    }

    #[test]
    fn a_session_no_tap_took_waits_while_a_sibling_is_held() {
        let mut ledger = Ledger::default();
        claimed(&mut ledger, &[0.3, 0.3]);
        let volume = looked(&mut ledger, &[true], true, Some(QUIET), true);
        assert_eq!(volume, Some(QUIET), "the tap takes it next");
        assert_eq!(claimed(&mut ledger, &[QUIET]), [0.3]);
        let ended = [("player".to_string(), true), ("music".to_string(), false)];
        assert_eq!(last_closed(&ended, |id| id == "player"), ended[1..]);
    }

    #[test]
    fn a_sibling_that_expired_before_the_tap_ends_is_known_when_the_open_one_is_written() {
        for (expired, forced) in [(None, false), (Some(true), false), (Some(false), true)] {
            let mut ledger = Ledger::default();
            claimed(&mut ledger, &[1.0, 0.3]);
            if let Some(own) = expired {
                looked(&mut ledger, &[own], true, None, true);
            }
            assert_eq!(ledger.must_write("player"), forced, "{expired:?}");
            let volume = after_the_tap(&mut ledger, &[(true, true)], 1.0);
            assert_eq!(volume, 1.0, "never the sibling's: {expired:?}");
            assert!(ledger.is_empty(), "{expired:?}");
        }
        let mut ledger = Ledger::default();
        claimed(&mut ledger, &[1.0, 0.3]);
        let volume = after_the_tap(&mut ledger, &[(false, false), (true, true)], 1.0);
        assert_eq!((volume, ledger.is_empty()), (1.0, true));
    }

    /// The volumes a tap takes sessions of "player" with, found at `volumes`.
    fn claimed(ledger: &mut Ledger, volumes: &[f32]) -> Vec<f32> {
        let found = volumes
            .iter()
            .map(|&volume| ("player".to_string(), Some(original(volume, &[]))))
            .collect();
        ledger
            .claim(found)
            .into_iter()
            .map(|original| original.expect("known").volume)
            .collect()
    }

    fn listed(ledger: &Ledger) -> Option<f32> {
        ledger.get("player").map(|original| original.volume)
    }

    #[test]
    fn two_sessions_of_one_app_keep_their_own_volumes_in_either_order() {
        for volumes in [[1.0, 0.3], [0.3, 1.0], [0.5, 0.5], [0.0, 1.0]] {
            let mut ledger = Ledger::default();
            let owns = claimed(&mut ledger, &volumes);
            assert_eq!(owns, volumes);
            for gain in [1.0, 0.25] {
                let now = playing(gain, true, loudest_own(owns.iter().copied()), &rock());
                for own in &owns {
                    let had = original(*own, &[]);
                    let write = session_write(&had, &now, true).unwrap();
                    let heard = loudness(&write, &now);
                    assert!((heard - gain * own).abs() < 1e-5, "{own}: {heard}");
                    let mut left = left_with(&had, &[Some(write)]);
                    assert_eq!(left.is(&had), *own == 0.0);
                    left.wrote(had.volume, None, true);
                    assert!(left.is(&had), "each its own at the end");
                }
            }
        }
    }

    #[test]
    fn a_session_that_opens_later_has_the_listed_volume() {
        let mut ledger = Ledger::default();
        assert_eq!(claimed(&mut ledger, &[0.3]), [0.3]);
        assert_eq!(claimed(&mut ledger, &[QUIET]), [0.3]);
        assert_eq!(claimed(&mut ledger, &[QUIET, 1.0]), [0.3, 0.3]);
        assert_eq!(listed(&ledger), Some(0.3));
        let mut unread = Ledger::default();
        let two = |a, b| vec![("player".to_string(), a), ("player".to_string(), b)];
        let had = original(0.6, &[]);
        assert_eq!(
            unread.claim(two(None, Some(had.clone()))),
            [None, Some(had.clone())],
            "one that cannot be read takes no volume from its sibling"
        );
        assert_eq!(
            unread.claim(two(None, None)),
            [Some(had.clone()), Some(had)]
        );
        assert!(
            Ledger::default()
                .claim(two(None, None))
                .iter()
                .all(Option::is_none)
        );
    }

    #[test]
    fn a_crash_gives_two_sessions_of_one_app_the_quieter_volume() {
        for volumes in [[1.0, 0.3], [0.3, 1.0]] {
            let mut ledger = Ledger::default();
            claimed(&mut ledger, &volumes);
            assert_eq!(listed(&ledger), Some(0.3));
            let mut next_run = Ledger::decode(&ledger.encode());
            assert_eq!(claimed(&mut next_run, &[QUIET, QUIET]), [0.3, 0.3]);
        }
        let quiet = original(0.3, &[0.5]);
        assert_eq!(quietest([&original(1.0, &[1.0]), &quiet]), Some(&quiet));
        assert_eq!(quietest([]), None);
    }

    /// The next start's list after a crash: "player" had `had` and its sessions were `left`.
    fn after_a_crash(had: Original, left: &[Original]) -> Ledger {
        let mut ledger = Ledger::default();
        note(&mut ledger, "player", had);
        assert!(ledger.note("player", left.iter().map(Some)));
        Ledger::decode(&ledger.encode())
    }

    #[test]
    fn after_a_crash_only_a_volume_toolcrab_left_there_is_put_back() {
        let given = |ledger: &Ledger, found: f32| {
            let found = original(found, &[]);
            ledger.give_back("player", Some(&found)).unwrap().volume
        };
        for left in [0.3, 0.25, QUIET] {
            let ledger = after_a_crash(original(0.3, &[]), &[original(left, &[])]);
            assert_eq!(given(&ledger, left), 0.3, "{left}: as Toolcrab left it");
            assert_eq!(given(&ledger, 0.8), 0.8, "{left}: the user's");
            assert_eq!(given(&ledger, 0.05), 0.05, "{left}: the user's, quieter");
        }
        let ledger = after_a_crash(original(0.3, &[]), &[original(0.0, &[])]);
        assert_eq!(given(&ledger, 0.005), 0.3);
        let beside = f32::next_up(0.005);
        assert_eq!(given(&ledger, beside), beside);
        let left = [original(QUIET, &[]), original(0.6, &[])];
        let ledger = after_a_crash(original(0.3, &[]), &left);
        assert_eq!(given(&ledger, QUIET), 0.3);
        assert_eq!(given(&ledger, 0.6), 0.3);
        assert_eq!(given(&ledger, 0.5), 0.5);
        assert_eq!(
            ledger.give_back("player", None),
            Some(original(0.3, &[])),
            "not known"
        );
        assert_eq!(ledger.give_back("other", Some(&original(0.5, &[]))), None);
        assert_eq!(ledger.ids(), ["player"]);
    }

    #[test]
    fn after_a_crash_a_new_volume_stays_and_toolcrabs_balance_goes() {
        let ledger = after_a_crash(original(0.3, &[1.0, 0.8]), &[original(0.25, &[0.0, 0.8])]);
        let given = |volume, channels: &[f32]| {
            ledger
                .give_back("player", Some(&original(volume, channels)))
                .unwrap()
        };
        assert_eq!(given(0.25, &[0.0, 0.8]), original(0.3, &[1.0, 0.8]));
        assert_eq!(given(0.9, &[0.0, 0.8]), original(0.9, &[1.0, 0.8]));
        assert_eq!(given(0.25, &[0.5, 0.8]), original(0.3, &[0.5, 0.8]));
        assert_eq!(given(0.9, &[0.5, 0.5]), original(0.9, &[0.5, 0.5]));
        assert_eq!(given(0.9, &[]).channels, [1.0, 0.8], "not readable");
    }

    #[test]
    fn after_a_crash_a_balance_either_of_two_sessions_was_left_with_goes() {
        let own = original(0.3, &[1.0, 0.8]);
        let left = [original(QUIET, &[1.0, 0.0]), original(0.2, &[0.0, 0.8])];
        let ledger = after_a_crash(own.clone(), &left);
        let given = |volume, channels: &[f32]| {
            ledger
                .give_back("player", Some(&original(volume, channels)))
                .unwrap()
        };
        for session in &left {
            assert_eq!(given(session.volume, &session.channels), own);
        }
        assert_eq!(given(0.2, &[0.005, 0.8]), own);
        let beside = [f32::next_up(0.005), 0.8];
        assert_eq!(given(0.2, &beside), original(0.3, &beside));
        assert_eq!(
            given(0.2, &[0.0, 0.0]),
            original(0.3, &[0.0, 0.0]),
            "one side of each is neither's balance"
        );
    }

    #[test]
    fn a_list_that_does_not_say_what_toolcrab_left_puts_every_volume_back() {
        for wrote in [
            "",
            r#", "wrote": []"#,
            r#", "wrote": 0.25"#,
            r#", "wrote": [{"volume": 2}]"#,
            r#", "wrote": [{"volume": 0.25}, {"channels": [1]}]"#,
        ] {
            let text = format!(
                r#"{{"sessions": [{{"id": "player", "volume": 0.3, "channels": [1]{wrote}}}]}}"#
            );
            let ledger = Ledger::decode(&text);
            let found = original(0.8, &[0.5]);
            let given = ledger.give_back("player", Some(&found));
            assert_eq!(given, Some(original(0.3, &[1.0])), "{text}");
        }
    }

    #[test]
    fn a_crash_while_the_volume_changes_puts_the_old_one_back() {
        let half_way = original(0.17, &[]);
        let own = original(0.3, &[]);
        let mut ledger = Ledger::default();
        note(&mut ledger, "player", own.clone());
        let given = |ledger: &Ledger| {
            let next_run = Ledger::decode(&ledger.encode());
            next_run.give_back("player", Some(&half_way)).unwrap()
        };
        assert_eq!(given(&ledger), own, "nothing noted yet");
        assert!(ledger.note("player", [Some(&own)]));
        assert!(!ledger.note("player", [Some(&own)]), "the same");
        assert_eq!(given(&ledger), half_way);
        assert!(ledger.unnote("player"));
        assert!(!ledger.unnote("player"), "written once for a whole fade");
        assert_eq!(given(&ledger), own);

        ledger.note("player", [Some(&own)]);
        assert!(ledger.note("player", [Some(&own), None]));
        assert_eq!(given(&ledger), own);
        ledger.note("player", [Some(&own)]);
        assert!(ledger.replace("player", [&original(0.4, &[])]));
        assert_eq!(given(&ledger).volume, 0.4);
        assert!(!ledger.note("player", []), "no session to tell");
        assert!(!ledger.note("other", [Some(&own)]), "not listed");
        ledger.note("player", [Some(&own)]);
        ledger.remove("player");
        assert!(ledger.is_empty() && !ledger.unnote("player"));
    }

    #[test]
    fn what_a_closed_session_was_left_at_stays_noted_beside_the_others() {
        let (own, lowered) = (original(0.3, &[]), original(QUIET, &[]));
        let given = |ledger: &Ledger| ledger.give_back("player", Some(&lowered)).unwrap();
        for noted in [true, false] {
            let mut ledger = Ledger::default();
            note(&mut ledger, "player", own.clone());
            if noted {
                ledger.note("player", [Some(&lowered)]);
            }
            ledger.forget_ended(&[("player".into(), false)], |_| true);
            ledger.note("player", [Some(&own)]);
            assert_eq!(given(&ledger), own, "noted before it closed: {noted}");
        }
    }

    #[test]
    fn a_write_of_the_volumes_a_session_has_changes_nothing() {
        let mut left = LeftWith::default();
        assert!(!left.stays(0.3, &[]), "not known");
        assert_eq!(left.volumes(), None);
        left.found(original(0.3, &[1.0, 0.5]));
        assert!(left.stays(0.3, &[]) && left.stays(0.3, &[1.0, 0.5]));
        assert!(!left.stays(0.301, &[]) && !left.stays(0.3, &[1.0, 1.0]));
        assert_eq!(left.volumes(), Some(&original(0.3, &[1.0, 0.5])));
    }

    #[test]
    fn a_mixer_change_of_one_of_two_sessions_lists_the_quieter_of_both() {
        let mut ledger = Ledger::default();
        claimed(&mut ledger, &[1.0, 0.3]);
        let (loud, raised) = (original(1.0, &[]), original(0.6, &[]));
        assert!(ledger.replace("player", [&loud, &raised]));
        assert_eq!(listed(&ledger), Some(0.6));
        assert!(!ledger.replace("player", [&raised, &loud]), "the same");
        assert!(ledger.replace("player", [&original(0.1, &[]), &raised]));
        assert_eq!(listed(&ledger), Some(0.1));
        assert!(!ledger.replace("player", []), "none left to tell");
        assert_eq!(listed(&ledger), Some(0.1));
    }

    #[test]
    fn a_broken_ledger_reads_as_empty_and_bad_entries_are_skipped() {
        for text in ["", "not json", "[]", "{}", r#"{"sessions": 3}"#] {
            assert!(Ledger::decode(text).is_empty(), "{text}");
        }
        let text = r#"{"sessions": [
            {"id": "ok", "volume": 0.5, "channels": [1, 0.25]},
            {"id": "", "volume": 0.5},
            {"id": "loud", "volume": 1.5},
            {"id": "nan", "volume": "x"},
            {"id": "badchannel", "volume": 0.5, "channels": [2]},
            {"volume": 0.5},
            {"id": "nochannels", "volume": 1}
        ]}"#;
        let ledger = Ledger::decode(text);
        assert_eq!(ledger.ids(), ["nochannels", "ok"]);
        assert_eq!(ledger.get("ok"), Some(&original(0.5, &[1.0, 0.25])));
        assert_eq!(ledger.get("nochannels"), Some(&original(1.0, &[])));
    }

    #[test]
    fn the_ledger_keeps_the_first_device_of_a_routed_app() {
        let had = |device: &str| [device.to_string(), device.to_string()];
        let mut ledger = Ledger::default();
        assert!(ledger.note_route(r"C:\Apps\tone.exe", had("")));
        assert!(!ledger.is_empty());
        assert!(
            !ledger.note_route(r"C:\Apps\tone.exe", had("headset")),
            "Toolcrab's own route never replaces what the app had"
        );
        assert!(ledger.note_route(r"C:\Apps\edge.exe", had("speakers")));
        assert!(note(&mut ledger, "a", original(0.5, &[])));
        assert_eq!(Ledger::decode(&ledger.encode()), ledger);
        assert_eq!(ledger.route(r"C:\Apps\tone.exe"), Some(&had("")));
        assert_eq!(
            ledger.route_exes(),
            [r"c:\apps\edge.exe", r"c:\apps\tone.exe"]
        );
        assert!(ledger.remove_route(r"C:\Apps\tone.exe"));
        assert!(!ledger.remove_route(r"C:\Apps\tone.exe"));
        assert!(ledger.remove_route(r"C:\Apps\edge.exe"));
        assert!(!ledger.is_empty(), "the session is still listed");
        assert!(ledger.remove("a"));
        assert!(ledger.is_empty());
    }

    #[test]
    fn a_route_entry_that_does_not_read_is_skipped() {
        let text = r#"{"routes": [
            {"exe": "ok.exe", "console": "", "multimedia": "x"},
            {"exe": "", "console": "", "multimedia": ""},
            {"exe": "half.exe", "console": ""},
            {"exe": "number.exe", "console": 1, "multimedia": ""},
            {"console": "", "multimedia": ""}
        ]}"#;
        let ledger = Ledger::decode(text);
        assert_eq!(ledger.route_exes(), ["ok.exe"]);
        assert_eq!(
            ledger.route("ok.exe"),
            Some(&[String::new(), "x".to_string()])
        );
        assert!(ledger.ids().is_empty());
        assert!(
            Ledger::decode(r#"{"sessions": [], "routes": 3}"#).is_empty(),
            "routes that are no list"
        );
        let old = Ledger::decode(r#"{"sessions": [{"id": "a", "volume": 0.5}]}"#);
        assert_eq!(old.ids(), ["a"], "an old file without routes");
        assert!(old.route_exes().is_empty());
    }

    #[test]
    fn two_spellings_of_one_exe_are_one_routed_app() {
        let had = |device: &str| [device.to_string(), device.to_string()];
        let mut ledger = Ledger::default();
        assert!(ledger.note_route(r"C:\Apps\Tone.exe", had("")));
        assert!(
            !ledger.note_route(r"c:\apps\TONE.EXE", had("headset")),
            "the second spelling would note Toolcrab's own route as what the app had"
        );
        assert_eq!(ledger.route(r"C:\APPS\tone.exe"), Some(&had("")));
        assert_eq!(ledger.route_exes(), [route_key(r"C:\Apps\Tone.exe")]);
        assert_eq!(Ledger::decode(&ledger.encode()), ledger);
        let doubled = Ledger::decode(
            r#"{"routes": [
                {"exe": "C:\\Apps\\Tone.exe", "console": "", "multimedia": ""},
                {"exe": "c:\\apps\\tone.exe", "console": "x", "multimedia": "x"}
            ]}"#,
        );
        assert_eq!(
            doubled.route(r"c:\apps\tone.exe"),
            Some(&had("")),
            "the first stays"
        );
        assert!(ledger.remove_route(r"C:\APPS\TONE.exe"));
        assert!(ledger.is_empty());
        assert_eq!(
            route_key(r"C:\Program Files\Ä.exe"),
            r"c:\program files\ä.exe"
        );
    }

    #[test]
    fn the_apps_that_wait_are_named_by_their_program() {
        let id = |path: &str| format!("{{0.0.0.00000000}}.{{ab}}|{path}%b{{00000000-0000}}");
        let player = id(r"\Device\HarddiskVolume3\Apps 100%best\Player.exe");
        for (id, name) in [
            (player.as_str(), "Player.exe"),
            (&id("#"), "#"),
            (&id(r"\Device\"), &id(r"\Device\")),
            ("a|b.exe", "a|b.exe"),
            ("b.exe%b{x}", "b.exe%b{x}"),
            ("", ""),
        ] {
            assert_eq!(session_program(id), name);
        }

        let mut ledger = Ledger::default();
        let all = |ledger: &Ledger| ledger.waiting(|_| true, |_| true);
        assert!(all(&ledger).is_empty());
        assert!(note(&mut ledger, &player, original(0.8, &[])));
        assert!(note(&mut ledger, "odd", original(0.8, &[])));
        assert!(ledger.note_route(r"C:\Apps\Tone.exe", [String::new(), String::new()]));
        let mut names = all(&Ledger::decode(&ledger.encode()));
        names.sort();
        assert_eq!(names, ["odd", "player.exe", "tone.exe"]);
        assert_eq!(
            ledger.waiting(|id| id != player, |_| false),
            ["odd"],
            "what a tap holds does not wait"
        );
        ledger.remove("odd");
        ledger.remove(&player);
        assert_eq!(all(&ledger), ["tone.exe"]);
    }

    #[test]
    fn a_route_without_a_tap_is_given_back_after_a_grace_unless_nothing_can_take_it() {
        let released = Instant::now();
        assert_eq!(
            route_give_back_at(released, false, true),
            released + ROUTE_GRACE,
            "a rebuilt tap may route it again"
        );
        assert_eq!(
            route_give_back_at(released, true, true),
            released,
            "another tap plays it on the default"
        );
        assert_eq!(
            route_give_back_at(released, false, false),
            released,
            "no tap left: Toolcrab quits"
        );
    }
}
