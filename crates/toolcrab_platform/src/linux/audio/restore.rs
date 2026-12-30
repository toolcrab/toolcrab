//! What the volume taps changed on the audio server, so it can be given back. A stream keeps a
//! volume set on it (and the server may remember it for the app's next stream), unlike a macOS
//! tap that vanishes with the process. So every changed stream is listed here with what it had
//! before, the list is kept in a small state file while it is not empty, and a list left by a
//! crash is given back at the next start if the server still runs the same session. A stream
//! leaves the list only once it got its volume back or is gone.
//!
//! A stream a relative tap lowered that ends while lowered cannot get its volume back, and the
//! server starts the app's next stream at that lowered volume. So its app (and its media
//! role, [`memory_keys`]) is remembered with the volume before and the one left
//! ([`Remembered`]), also in the file and across server sessions (the server's own memory
//! outlives them), until a later stream of the app shows up at exactly that volume and gets the
//! one before, or at another one (the server did not keep it), or [`REMEMBER_FOR`] passed.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde_json::{Value, json};

use super::server::{Call, Stream, VOLUME_MAX, VOLUME_NORM};
use super::source::checked_name;
use crate::audio::same_volume;

/// Where the list is kept between runs (the real file, or memory in tests).
pub trait StateFile: Send + 'static {
    /// The file's text; `None` when there is none or it cannot be read.
    fn read(&self) -> Option<String>;
    /// Replaces the file (atomically, owner-only).
    fn write(&self, text: &str) -> Result<()>;
    /// Removes the file; a missing file is fine.
    fn remove(&self);
}

/// The owner of a stream no running tap holds (from an earlier run, or whose give-back
/// failed): it waits to be given back.
pub const ORPHAN: u64 = 0;

/// One changed stream and what it had before.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Touched {
    /// The tap that changed it last (taps are numbered upwards), or [`ORPHAN`].
    pub owner: u64,
    pub pid: u32,
    /// Its raw volumes before, one per channel in channel-map order, or one for all.
    pub volumes: Vec<u32>,
    /// The sink it played on before it was moved, when it was.
    pub sink: Option<String>,
    /// Whether `sink` was the default sink when the stream was moved off it. Then the stream goes
    /// back to the sink that is the default at the give-back ([`give_back`]).
    pub home_was_default: bool,
    /// What the server may remember its volume by ([`memory_keys`]).
    pub keys: Vec<String>,
    /// The volumes a relative tap set on it last; empty once an absolute tap set some (those
    /// are the user's). The file gets them once they stop moving ([`Ledger::settle`]).
    pub lowered: Vec<u32>,
    /// The `lowered` before the last write, or what a new stream had, which a read may still show
    /// while the server applies the last one ([`Ledger::set_earlier`]); not in the file.
    pub earlier: Vec<u32>,
    /// The volumes the server last set on it for a tap ([`Ledger::was_set`]); empty when there
    /// are none or they were changed from outside since. Not in the file.
    pub set: Vec<u32>,
}

/// What an app's stream that ended while lowered left on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remembered {
    /// The stream's volumes before the tap.
    pub before: Vec<u32>,
    /// The volumes it ended at, which the server gives the app's next stream.
    pub lowered: Vec<u32>,
    /// When it was remembered, in seconds since the Unix epoch.
    pub at: u64,
}

/// At most this many keys are remembered, the oldest going first: far more than one dictation
/// can leave, few enough that each look through them stays cheap.
const REMEMBER_MOST: usize = 32;
/// How long a key stays remembered: an app or role not heard again within a week most likely
/// got another volume since, and each remembered key costs a stream read per server event.
const REMEMBER_FOR: u64 = 7 * 24 * 60 * 60;
/// How long a new stream may show another volume before the server's own restore (which
/// can come after the stream, as on PipeWire) gives it the remembered one.
pub const RESTORE_WAIT: Duration = Duration::from_secs(1);
/// How often aged keys are looked for on server events ([`Ledger::prune_aged`]).
const PRUNE_EVERY: Duration = Duration::from_secs(60);

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// A stream's volumes now: one per channel when its map is known, else the loudest for all.
pub fn current(stream: &Stream) -> Vec<u32> {
    let volumes = stream.channels.iter().map(|channel| channel.volume);
    if stream.ordered {
        volumes.collect()
    } else {
        volumes.max().into_iter().collect()
    }
}

/// The app a stream belongs to: its first identity ([`Stream::identities`]).
fn app_of(stream: &Stream) -> Option<String> {
    stream.identities().first().map(|app| (*app).to_owned())
}

/// What a stream's volume may be remembered by on the server, for its kind's next stream: its
/// media role ([`ROLE_KEY`] and the role), which the servers' stream restore looks at before the
/// app, then its app ([`app_of`]).
pub fn memory_keys(stream: &Stream) -> Vec<String> {
    let role = stream
        .properties
        .get("media.role")
        .map(|role| role.trim())
        .filter(|role| !role.is_empty())
        .map(|role| format!("{ROLE_KEY}{role}"));
    role.into_iter().chain(app_of(stream)).collect()
}

/// The start of a role's key among the memory keys, which are otherwise app names.
const ROLE_KEY: &str = "media.role=";

/// The app of a changed stream by its [`memory_keys`], else by its process.
fn app_name(touched: &Touched) -> String {
    let app = touched.keys.iter().find(|key| !key.starts_with(ROLE_KEY));
    app.cloned()
        .unwrap_or_else(|| format!("process {}", touched.pid))
}

/// The changed streams by index, shared by every tap of the source.
pub struct Ledger {
    file: Box<dyn StateFile>,
    /// The server session the indexes belong to; without one nothing is written.
    server: Option<String>,
    streams: BTreeMap<u32, Touched>,
    /// The file of an earlier run was read and taken over or dropped; until then it is not
    /// overwritten.
    loaded: bool,
    /// The volumes the server last set on any stream of each process in this run
    /// ([`Ledger::was_set`]), or the silence of a tap that a stream of it ended with since.
    last_set: BTreeMap<u32, Vec<u32>>,
    /// By memory key ([`memory_keys`]).
    remembered: BTreeMap<String, Remembered>,
    /// A [`Touched::lowered`] changed since the file was last written.
    unsaved: bool,
    /// When each free stream of a remembered key was first seen at another volume than the
    /// remembered one ([`Ledger::forget_moved`]).
    unrestored: BTreeMap<u32, Instant>,
    /// When [`Ledger::prune_aged`] last pruned.
    pruned_at: Option<Instant>,
    /// The apps of the streams an earlier run left changed that are gone, where the volume left
    /// is not known, so no later stream can be told by it ([`Ledger::waiting`]).
    lost: BTreeSet<String>,
}

impl Ledger {
    pub fn new(file: Box<dyn StateFile>) -> Self {
        Self {
            file,
            server: None,
            streams: BTreeMap::new(),
            loaded: false,
            last_set: BTreeMap::new(),
            remembered: BTreeMap::new(),
            unsaved: false,
            unrestored: BTreeMap::new(),
            pruned_at: None,
            lost: BTreeSet::new(),
        }
    }

    pub fn set_server(&mut self, server: Option<String>) {
        if self.server != server {
            self.server = server;
            self.save();
        }
    }

    pub fn get(&self, index: u32) -> Option<&Touched> {
        self.streams.get(&index)
    }

    pub fn holds(&self, owner: u64, index: u32) -> bool {
        self.streams.get(&index).is_some_and(|t| t.owner == owner)
    }

    /// Takes stream `index`, with memory keys `keys`, for tap `owner`; false when a newer tap
    /// holds it. A stream already listed keeps what it had before the first tap. A new one
    /// keeps `current`, except when the server gave it a volume a tap set on another stream of
    /// one of its keys: the lowered volume of a listed one or of a remembered one has that
    /// stream's volume before; the `target` the tap is about to set (not silence, unless this
    /// run set silence on the process) has 100 %. A relative tap has no `target` of its own. A
    /// new stream of a remembered key ends the remembering.
    pub fn claim(
        &mut self,
        owner: u64,
        index: u32,
        pid: u32,
        keys: &[String],
        current: &[u32],
        target: Option<&[u32]>,
    ) -> bool {
        if !self.streams.contains_key(&index) {
            let lowered_sibling = self
                .streams
                .values()
                .find(|touched| {
                    touched.keys.iter().any(|key| keys.contains(key))
                        && !touched.lowered.is_empty()
                        && touched.lowered == current
                })
                .map(|touched| touched.volumes.clone());
            let remembered = keys
                .iter()
                .filter_map(|key| self.remembered.remove(key))
                .find(|remembered| remembered.lowered == current)
                .map(|remembered| remembered.before);
            let ours = target == Some(current)
                && (current.iter().any(|v| *v > 0) || self.set_on_process(pid, current));
            let volumes = match lowered_sibling.or(remembered) {
                Some(before) => before,
                None if current.is_empty() || ours => vec![VOLUME_NORM; current.len().max(1)],
                None => current.to_vec(),
            };
            self.streams.insert(
                index,
                Touched {
                    owner,
                    pid,
                    volumes,
                    keys: keys.to_vec(),
                    ..Touched::default()
                },
            );
        }
        let Some(touched) = self.streams.get_mut(&index) else {
            return false;
        };
        if touched.owner > owner {
            return false;
        }
        touched.owner = owner;
        self.save();
        true
    }

    /// Whether a tap set `volumes` on a listed stream of process `pid`, which still has them, or
    /// they are the last ones of the process.
    fn set_on_process(&self, pid: u32, volumes: &[u32]) -> bool {
        let mut listed = self.streams.values().filter(|touched| touched.pid == pid);
        self.last_set.get(&pid).map(Vec::as_slice) == Some(volumes)
            || listed.any(|touched| touched.set == volumes)
    }

    /// Notes that the server set `volumes` on stream `index` of process `pid`: a new stream of
    /// it that starts silent is silent by a tap when these are silence ([`Ledger::claim`]).
    pub fn was_set(&mut self, index: u32, pid: u32, volumes: &[u32]) {
        self.may_be_set(pid, volumes);
        if let Some(touched) = self.streams.get_mut(&index) {
            touched.set = volumes.to_vec();
        }
    }

    /// [`Ledger::was_set`] for a read that may show an older volume: noted for the process, not
    /// for the stream.
    pub fn may_be_set(&mut self, pid: u32, volumes: &[u32]) {
        self.last_set.insert(pid, volumes.to_vec());
    }

    /// Notes that the volumes of stream `index` are no longer the ones a tap set.
    pub fn changed_outside(&mut self, index: u32) {
        if let Some(touched) = self.streams.get_mut(&index) {
            touched.set.clear();
        }
    }

    /// Lists `volumes` as the ones a tap, `relative` or not, gives stream `index`. Whether the
    /// server set them is for [`Ledger::was_set`].
    pub fn set_on(&mut self, index: u32, volumes: &[u32], relative: bool) {
        if let Some(touched) = self.streams.get_mut(&index) {
            let lowered = if relative {
                volumes.to_vec()
            } else {
                Vec::new()
            };
            self.unsaved |= touched.lowered != lowered;
            touched.earlier = std::mem::replace(&mut touched.lowered, lowered);
        }
    }

    /// Lists `volumes` as [`Touched::earlier`] of stream `index`; none once its last write has
    /// settled.
    pub fn set_earlier(&mut self, index: u32, volumes: Vec<u32>) {
        if let Some(touched) = self.streams.get_mut(&index) {
            touched.earlier = volumes;
        }
    }

    /// Writes the file when a [`Touched::lowered`] changed since: the taps' volumes stopped
    /// moving. Not on each step of a ramp, so a crash mid-ramp leaves the lowered volumes of
    /// before it.
    pub fn settle(&mut self) {
        if self.unsaved {
            self.save();
        }
    }

    /// Takes `observed` on stream `index` as changed from outside when it is not what a
    /// relative tap set on it last ([`Touched::lowered`]) or the time before
    /// ([`Touched::earlier`]): each channel's volume before becomes [`crate::rebased_before`],
    /// `factors` being what the tap scaled each with, `observed` becomes [`Touched::lowered`],
    /// and [`Touched::set`] ends. True for such a change, also when the volumes before stay the
    /// same; a channel within half a percent has none, unless it was silent and no longer is.
    pub fn rebase(&mut self, index: u32, observed: &[u32], factors: &[f64]) -> bool {
        let Some(touched) = self.streams.get_mut(&index) else {
            return false;
        };
        let fits = touched.lowered.len() == observed.len() && factors.len() == observed.len();
        if !fits || touched.lowered == observed || touched.earlier == observed {
            return false;
        }
        touched.set.clear();
        let changed = touched.lowered.iter().zip(observed).any(|(&had, &has)| {
            (had == 0 && has > 0) || !same_volume(has.into(), had.into(), VOLUME_NORM.into())
        });
        if !changed {
            return false;
        }
        let loudest = touched.volumes.iter().copied().max().unwrap_or(VOLUME_NORM);
        let befores: Vec<u32> = if touched.volumes.len() == observed.len() {
            touched.volumes.clone()
        } else {
            vec![loudest; observed.len()]
        };
        let rebased: Vec<u32> = (0..observed.len())
            .map(|channel| {
                let volume = crate::rebased_before(
                    befores[channel].into(),
                    touched.lowered[channel].into(),
                    observed[channel].into(),
                    factors[channel],
                    VOLUME_NORM.into(),
                );
                volume.round().min(VOLUME_MAX.into()) as u32
            })
            .collect();
        touched.volumes = rebased;
        touched.lowered = observed.to_vec();
        self.save();
        true
    }

    /// Notes that stream `index` moves from `from` to `to` while `default` is the default sink:
    /// the first sink it left is where it goes back, and once it is back there it has nothing to
    /// go back to, unless that sink was the default one and no longer is.
    pub fn moved(&mut self, index: u32, from: Option<&str>, to: &str, default: Option<&str>) {
        let Some(touched) = self.streams.get_mut(&index) else {
            return;
        };
        let stays_home = !touched.home_was_default || default == Some(to);
        match touched.sink.as_deref() {
            Some(home) if home == to && stays_home => {
                touched.sink = None;
                touched.home_was_default = false;
            }
            Some(_) => return,
            None => {
                touched.sink = from.map(str::to_owned);
                touched.home_was_default = from.is_some() && from == default;
            }
        }
        self.save();
    }

    /// Removes stream `index` if tap `owner` holds it: its give-back is done.
    pub fn release(&mut self, owner: u64, index: u32) {
        if self.holds(owner, index) {
            self.streams.remove(&index);
            self.save();
        }
    }

    /// Removes stream `index` if tap `owner` holds it, as it is gone; its keys are remembered
    /// when a relative tap left it lowered.
    pub fn ended(&mut self, owner: u64, index: u32) {
        if !self.holds(owner, index) {
            return;
        }
        if let Some(touched) = self.streams.remove(&index) {
            if !touched.set.is_empty() && touched.set.iter().all(|volume| *volume == 0) {
                self.last_set.insert(touched.pid, touched.set.clone());
            }
            self.lose(&touched);
            self.remember(touched);
        }
        self.save();
    }

    /// Notes the app of a stream of an earlier run that is gone and cannot be remembered.
    fn lose(&mut self, touched: &Touched) {
        if touched.owner == ORPHAN && touched.lowered.is_empty() {
            self.lost.insert(app_name(touched));
        }
    }

    /// The names of the apps that an earlier run left changed and that did not get their volume
    /// back: a stream of theirs still waits for it, or is gone.
    pub fn waiting(&self) -> Vec<String> {
        let orphans = self.streams.values();
        let orphans = orphans.filter(|touched| touched.owner == ORPHAN);
        let has_app = |of: &Remembered| {
            let mut all = self.remembered.iter();
            all.any(|(key, one)| !key.starts_with(ROLE_KEY) && one == of)
        };
        let remembered =
            self.remembered
                .iter()
                .filter_map(|(key, of)| match key.strip_prefix(ROLE_KEY) {
                    Some(role) => (!has_app(of)).then(|| format!("an app that plays {role}")),
                    None => Some(key.clone()),
                });
        let gone = self.lost.iter().cloned();
        remembered
            .chain(orphans.map(app_name))
            .chain(gone)
            .collect()
    }

    /// Remembers the keys of a stream that is gone when a relative tap left it lowered.
    fn remember(&mut self, touched: Touched) {
        if touched.lowered.is_empty() || touched.lowered == touched.volumes {
            return;
        }
        let at = unix_now();
        for key in touched.keys {
            let before = touched.volumes.clone();
            let lowered = touched.lowered.clone();
            self.remembered.insert(
                key,
                Remembered {
                    before,
                    lowered,
                    at,
                },
            );
        }
        self.prune(at);
    }

    /// Forgets the keys remembered [`REMEMBER_FOR`] before `now`, then the oldest beyond
    /// [`REMEMBER_MOST`].
    fn prune(&mut self, now: u64) {
        self.remembered
            .retain(|_, remembered| remembered.at.saturating_add(REMEMBER_FOR) > now);
        while self.remembered.len() > REMEMBER_MOST {
            let oldest = self
                .remembered
                .iter()
                .min_by_key(|(_, remembered)| remembered.at)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.remembered.remove(&oldest);
            }
        }
    }

    /// [`Ledger::prune`] for keys that age while nothing new is remembered, at most once a
    /// [`PRUNE_EVERY`] (`now`).
    pub fn prune_aged(&mut self, now: Instant) {
        if self
            .pruned_at
            .is_some_and(|at| now.saturating_duration_since(at) < PRUNE_EVERY)
        {
            return;
        }
        self.pruned_at = Some(now);
        let before = self.remembered.len();
        self.prune(unix_now());
        if self.remembered.len() != before {
            self.save();
        }
    }

    /// Whether a key is remembered (see [`Ledger::give_back_remembered`]).
    pub fn remembers(&self) -> bool {
        !self.remembered.is_empty()
    }

    /// The calls that give the remembered volume before back to each stream of `streams` that
    /// no tap holds, of a remembered key, at exactly its lowered volume, unless its pid is in
    /// `covered` (a running tap takes it, see [`Ledger::claim`]); each with the stream's keys, to
    /// [`Ledger::forget`] once the call went through.
    pub fn give_back_remembered(
        &self,
        streams: &[Stream],
        covered: &[u32],
    ) -> Vec<(Vec<String>, Call)> {
        streams
            .iter()
            .filter_map(|stream| {
                let index = stream.index?;
                let keys = memory_keys(stream);
                let now = current(stream);
                let remembered = keys
                    .iter()
                    .filter_map(|key| self.remembered.get(key))
                    .find(|remembered| remembered.lowered == now)?;
                let free = !self.streams.contains_key(&index)
                    && !stream.pid().is_some_and(|pid| covered.contains(&pid));
                free.then(|| {
                    let volumes = remembered.before.clone();
                    (keys, Call::StreamVolume { index, volumes })
                })
            })
            .collect()
    }

    /// Forgets each remembered key that a stream of `streams` no tap holds (or covers, see
    /// [`Ledger::give_back_remembered`]) still shows at another volume than its lowered one
    /// [`RESTORE_WAIT`] after it was first seen so (at `now`): the server did not give it the
    /// lowered volume, so it no longer would.
    pub fn forget_moved(&mut self, streams: &[Stream], covered: &[u32], now: Instant) {
        let mut moved = Vec::new();
        let mut seen = BTreeMap::new();
        for stream in streams {
            let Some(index) = stream.index else {
                continue;
            };
            let free = !self.streams.contains_key(&index)
                && !stream.pid().is_some_and(|pid| covered.contains(&pid));
            if !free {
                continue;
            }
            let volumes = current(stream);
            let keys: Vec<String> = memory_keys(stream)
                .into_iter()
                .filter(|key| {
                    self.remembered
                        .get(key)
                        .is_some_and(|remembered| remembered.lowered != volumes)
                })
                .collect();
            if keys.is_empty() {
                continue;
            }
            let since = self.unrestored.get(&index).copied().unwrap_or(now);
            seen.insert(index, since);
            if now.saturating_duration_since(since) >= RESTORE_WAIT {
                moved.extend(keys);
            }
        }
        self.unrestored = seen;
        self.forget(&moved);
    }

    /// Forgets the remembered `keys`: their stream got its volume back.
    pub fn forget(&mut self, keys: &[String]) {
        let before = self.remembered.len();
        self.remembered.retain(|key, _| !keys.contains(key));
        if self.remembered.len() != before {
            self.save();
        }
    }

    /// Hands stream `index` of tap `owner` to the next recovery: its give-back failed.
    pub fn orphan(&mut self, owner: u64, index: u32) {
        if let Some(touched) = self.streams.get_mut(&index)
            && touched.owner == owner
        {
            touched.owner = ORPHAN;
        }
    }

    pub fn held(&self, owner: u64) -> Vec<(u32, Touched)> {
        self.streams
            .iter()
            .filter(|(_, touched)| touched.owner == owner)
            .map(|(index, touched)| (*index, touched.clone()))
            .collect()
    }

    fn save(&mut self) {
        self.unsaved = false;
        let Some(server) = self.server.as_ref().filter(|_| self.loaded) else {
            return;
        };
        if self.streams.is_empty() && self.remembered.is_empty() {
            self.file.remove();
            return;
        }
        if let Err(error) = self
            .file
            .write(&encode(server, &self.streams, &self.remembered))
        {
            log::error!("cannot keep the changed app volumes: {error:#}");
        }
    }

    /// The list an earlier run left, until [`Ledger::adopt`] handled it; a corrupt file is removed.
    pub fn left_over(&mut self) -> Option<LeftOver> {
        if self.loaded {
            return None;
        }
        let text = self.file.read();
        let left = text.as_deref().and_then(decode);
        if left.is_none() {
            if text.is_some() {
                self.file.remove();
            }
            self.loaded = true;
        }
        left
    }

    /// Takes the streams of `left` as orphans when the server is still its session `server`,
    /// else drops them (their indexes name other streams there), remembering the apps of
    /// those left lowered; its remembered apps are taken either way.
    pub fn adopt(&mut self, left: LeftOver, server: Option<String>) {
        self.loaded = true;
        for (app, remembered) in left.remembered {
            self.remembered.entry(app).or_insert(remembered);
        }
        if server.as_deref() == Some(left.server.as_str()) {
            for (index, mut touched) in left.streams {
                touched.owner = ORPHAN;
                self.streams.entry(index).or_insert(touched);
            }
        } else {
            for touched in left.streams.into_values() {
                self.lose(&touched);
                self.remember(touched);
            }
            self.file.remove();
        }
        self.prune(unix_now());
        self.server = server;
        self.save();
    }
}

/// The list an earlier run left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOver {
    pub server: String,
    pub streams: BTreeMap<u32, Touched>,
    pub remembered: BTreeMap<String, Remembered>,
}

fn encode(
    server: &str,
    streams: &BTreeMap<u32, Touched>,
    remembered: &BTreeMap<String, Remembered>,
) -> String {
    let streams: Vec<Value> = streams
        .iter()
        .map(|(index, touched)| {
            json!({
                "index": index,
                "pid": touched.pid,
                "volumes": touched.volumes,
                "sink": touched.sink,
                "home_was_default": touched.home_was_default,
                "keys": touched.keys,
                "lowered": touched.lowered,
            })
        })
        .collect();
    let remembered: Vec<Value> = remembered
        .iter()
        .map(|(app, remembered)| {
            json!({
                "app": app,
                "before": remembered.before,
                "lowered": remembered.lowered,
                "at": remembered.at,
            })
        })
        .collect();
    json!({ "server": server, "streams": streams, "remembered": remembered }).to_string()
}

/// Raw volumes as a file holds them: a non-empty list of numbers up to [`VOLUME_MAX`].
fn read_volumes(value: Option<&Value>) -> Option<Vec<u32>> {
    let volumes: Option<Vec<u32>> = value?
        .as_array()?
        .iter()
        .map(|volume| {
            u32::try_from(volume.as_u64()?)
                .ok()
                .filter(|v| *v <= VOLUME_MAX)
        })
        .collect();
    volumes.filter(|volumes| !volumes.is_empty())
}

/// The list in `text`; `None` when it is not one. Entries that do not read are left out; a
/// list without remembered apps, or streams without keys or lowered volumes (an older file),
/// remembers none. A stream that does not say whether its home was the default sink goes back to
/// its noted sink.
pub fn decode(text: &str) -> Option<LeftOver> {
    let value: Value = serde_json::from_str(text).ok()?;
    let server = value.get("server")?.as_str()?.to_owned();
    let number =
        |entry: &Value, key: &str| -> Option<u32> { u32::try_from(entry.get(key)?.as_u64()?).ok() };
    let streams = value
        .get("streams")?
        .as_array()?
        .iter()
        .filter_map(|entry| {
            let volumes = read_volumes(entry.get("volumes"))?;
            let sink = match entry.get("sink") {
                Some(Value::String(sink)) => Some(checked_name(sink).ok()?.to_owned()),
                _ => None,
            };
            let keys = entry.get("keys").and_then(Value::as_array);
            let keys = keys.into_iter().flatten().filter_map(Value::as_str);
            let touched = Touched {
                owner: 0,
                pid: number(entry, "pid").filter(|pid| *pid > 0)?,
                volumes,
                sink,
                home_was_default: entry.get("home_was_default") == Some(&Value::Bool(true)),
                keys: keys
                    .map(str::trim)
                    .filter(|key| !key.is_empty())
                    .map(str::to_owned)
                    .collect(),
                lowered: read_volumes(entry.get("lowered")).unwrap_or_default(),
                ..Touched::default()
            };
            Some((number(entry, "index")?, touched))
        })
        .collect();
    let remembered = value
        .get("remembered")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let app = entry.get("app")?.as_str()?.trim();
            let remembered = Remembered {
                before: read_volumes(entry.get("before"))?,
                lowered: read_volumes(entry.get("lowered"))?,
                at: entry
                    .get("at")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(unix_now),
            };
            let fits = remembered.before.len() == remembered.lowered.len();
            (!app.is_empty() && fits).then(|| (app.to_owned(), remembered))
        })
        .collect();
    Some(LeftOver {
        server,
        streams,
        remembered,
    })
}

/// The calls that give `touched` back to stream `index`: the sink first (when it was moved), then
/// the volumes. A stream whose home was the default sink goes to `default`, the default sink now;
/// any other one, or when `default` is not usable, to its home. A sink is usable when it is in
/// `sinks` and its name is a device name; without a usable one there is no move.
///
/// Decision record: `docs/adr/0008-linux-audio-streams.md`.
pub fn give_back(
    index: u32,
    touched: &Touched,
    sinks: &[String],
    default: Option<&str>,
) -> Vec<Call> {
    let mut calls = Vec::new();
    let there = |sink: &&str| sinks.iter().any(|name| name == sink) && checked_name(sink).is_ok();
    let home = touched.sink.as_deref();
    let default = default.filter(|_| home.is_some() && touched.home_was_default);
    if let Some(sink) = default.filter(there).or(home.filter(there)) {
        calls.push(Call::MoveStream {
            index,
            sink: sink.to_owned(),
        });
    }
    calls.push(Call::StreamVolume {
        index,
        volumes: touched.volumes.clone(),
    });
    calls
}

/// Whether stream `index` of `streams` is still the one `touched` lists: the same pid and a
/// channel count its volumes fit.
pub fn still_there(index: u32, touched: &Touched, streams: &[Stream]) -> bool {
    streams.iter().any(|stream| {
        stream.index == Some(index)
            && stream.pid() == Some(touched.pid)
            && (touched.volumes.len() == 1 || touched.volumes.len() == stream.channels.len())
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A state file in memory; `fail` makes writes fail.
    #[derive(Clone, Default)]
    pub(crate) struct MemoryFile {
        pub text: Arc<Mutex<Option<String>>>,
        pub fail: Arc<Mutex<bool>>,
    }

    impl StateFile for MemoryFile {
        fn read(&self) -> Option<String> {
            self.text.lock().unwrap().clone()
        }
        fn write(&self, text: &str) -> Result<()> {
            if *self.fail.lock().unwrap() {
                anyhow::bail!("disk full");
            }
            *self.text.lock().unwrap() = Some(text.into());
            Ok(())
        }
        fn remove(&self) {
            *self.text.lock().unwrap() = None;
        }
    }

    /// The memory keys of a stream of `app` without a role.
    fn keys(app: Option<&str>) -> Vec<String> {
        app.map(str::to_owned).into_iter().collect()
    }

    fn ledger() -> (Ledger, MemoryFile) {
        let file = MemoryFile::default();
        let mut ledger = Ledger::new(Box::new(file.clone()));
        assert_eq!(ledger.left_over(), None);
        ledger.set_server(Some("pw|1:2".into()));
        (ledger, file)
    }

    fn stream(index: u32, pid: u32, channels: usize) -> Stream {
        Stream {
            index: Some(index),
            channels: (0..channels)
                .map(|_| super::super::server::Channel {
                    position: "front-left".into(),
                    volume: VOLUME_NORM,
                })
                .collect(),
            properties: [("application.process.id".into(), pid.to_string())].into(),
            ..Stream::default()
        }
    }

    /// A stream of `app` (none: no identity) of process `pid` at `volumes`, one per channel.
    fn of_app(index: u32, pid: u32, app: Option<&str>, volumes: &[u32]) -> Stream {
        let mut stream = stream(index, pid, volumes.len());
        stream.ordered = true;
        for (channel, volume) in stream.channels.iter_mut().zip(volumes) {
            channel.volume = *volume;
        }
        if let Some(app) = app {
            stream
                .properties
                .insert("application.name".into(), app.into());
        }
        stream
    }

    /// A ledger where stream 80 of `app` (pid 42) had `before` and a tap last set `set` on it,
    /// relative or not, before it ended.
    fn ended_at(
        app: Option<&str>,
        before: &[u32],
        set: &[u32],
        relative: bool,
    ) -> (Ledger, MemoryFile) {
        let (mut ledger, file) = ledger();
        assert!(ledger.claim(1, 80, 42, &keys(app), before, None));
        ledger.set_on(80, set, relative);
        ledger.ended(1, 80);
        assert_eq!(ledger.get(80), None);
        (ledger, file)
    }

    #[test]
    fn a_stream_that_ends_lowered_by_a_relative_tap_leaves_its_app_remembered() {
        let (mut ledger, file) = ended_at(Some("Player"), &[19661, 19661], &[5000, 5000], true);
        assert!(ledger.remembers());
        let left = decode(&file.read().unwrap()).unwrap();
        assert!(left.streams.is_empty());
        let kept = &left.remembered["Player"];
        assert_eq!(
            (&kept.before[..], &kept.lowered[..]),
            (&[19661, 19661][..], &[5000, 5000][..]),
            "kept in the file"
        );
        assert!(kept.at.abs_diff(unix_now()) < 60, "with when");
        let next = of_app(81, 43, Some("Player"), &[5000, 5000]);
        let back = Call::StreamVolume {
            index: 81,
            volumes: vec![19661, 19661],
        };
        assert_eq!(
            ledger.give_back_remembered(std::slice::from_ref(&next), &[]),
            [(keys(Some("Player")), back)],
            "another process of the app gets it back too"
        );
        ledger.forget(&keys(Some("Player")));
        assert!(!ledger.remembers());
        assert_eq!(file.read(), None, "nothing left: no file");
        assert!(ledger.give_back_remembered(&[next], &[]).is_empty());
    }

    #[test]
    fn only_a_relative_tap_that_left_a_known_app_below_its_volume_leaves_it_remembered() {
        for (app, before, set, relative, why) in [
            (
                Some("Player"),
                &[19661][..],
                &[19661][..],
                true,
                "ended at its volume",
            ),
            (
                Some("Player"),
                &[0, 0],
                &[0, 0],
                true,
                "silent before and after",
            ),
            (
                Some("Player"),
                &[19661],
                &[5000],
                false,
                "an absolute tap: the user's volume",
            ),
            (None, &[19661], &[5000], true, "no app to know it by"),
        ] {
            let (ledger, file) = ended_at(app, before, set, relative);
            assert!(!ledger.remembers(), "{why}");
            assert_eq!(file.read(), None, "{why}");
        }
        let (above, _) = ended_at(Some("Player"), &[98304], &[49152], true);
        assert!(above.remembers(), "above 100 % before");
        let (mut ledger, _) = ledger();
        ledger.claim(2, 80, 42, &keys(Some("Player")), &[19661], None);
        ledger.set_on(80, &[5000], true);
        ledger.ended(1, 80);
        assert!(
            ledger.get(80).is_some(),
            "another tap's stream stays listed"
        );
        assert!(!ledger.remembers());
        ledger.set_on(80, &[6000], true);
        ledger.set_on(80, &[19661], false);
        ledger.ended(2, 80);
        assert!(!ledger.remembers(), "the last set was absolute");
    }

    fn with_role(role: &str, mut stream: Stream) -> Stream {
        stream.properties.insert("media.role".into(), role.into());
        stream
    }

    #[test]
    fn a_stream_is_remembered_by_its_media_role_first_then_its_app() {
        let chime = with_role(" event ", of_app(80, 42, Some("Chat"), &[5000]));
        assert_eq!(memory_keys(&chime), ["media.role=event", "Chat"]);
        assert_eq!(
            memory_keys(&of_app(80, 42, Some("Chat"), &[5000])),
            ["Chat"]
        );
        assert_eq!(
            memory_keys(&with_role("", of_app(80, 42, None, &[5000]))),
            Vec::<String>::new(),
            "an empty role, no app"
        );
        let (mut ledger, file) = ledger();
        ledger.claim(1, 80, 42, &memory_keys(&chime), &[19661], None);
        ledger.set_on(80, &[5000], true);
        ledger.ended(1, 80);
        let left = decode(&file.read().unwrap()).unwrap();
        let remembered: Vec<&String> = left.remembered.keys().collect();
        assert_eq!(remembered, ["Chat", "media.role=event"]);
        let other = with_role("event", of_app(81, 43, Some("Mail"), &[5000]));
        let back = ledger.give_back_remembered(std::slice::from_ref(&other), &[]);
        assert_eq!(
            back,
            [(
                memory_keys(&other),
                Call::StreamVolume {
                    index: 81,
                    volumes: vec![19661]
                }
            )],
            "another app of the role starts where the server kept it"
        );
        ledger.forget(&back[0].0);
        assert!(ledger.remembers(), "Chat itself is still remembered");
        let chat = of_app(82, 44, Some("Chat"), &[5000]);
        assert!(ledger.claim(2, 82, 44, &memory_keys(&chat), &[5000], None));
        assert_eq!(ledger.get(82).unwrap().volumes, [19661]);
        assert!(!ledger.remembers());
    }

    #[test]
    fn a_free_stream_of_a_remembered_key_at_another_volume_ends_the_remembering() {
        let (mut ledger, file) = ended_at(Some("Player"), &[19661], &[5000], true);
        ledger.claim(3, 70, 50, &keys(None), &[9000], None);
        let streams = [
            of_app(70, 50, Some("Player"), &[9000]),
            of_app(71, 51, Some("Player"), &[9000]),
            of_app(72, 52, Some("Other"), &[9000]),
            of_app(73, 52, Some("Player"), &[5000]),
        ];
        let start = Instant::now();
        let later = start + RESTORE_WAIT;
        ledger.forget_moved(&streams, &[51], start);
        ledger.forget_moved(&streams, &[51], later);
        assert!(
            ledger.remembers(),
            "held, covered, another app, at the lowered volume"
        );
        let other_layout = [of_app(74, 53, Some("Player"), &[5000, 5000])];
        ledger.forget_moved(&other_layout, &[], start);
        assert!(
            ledger.remembers(),
            "first seen: the server may restore it yet"
        );
        ledger.forget_moved(&other_layout, &[], later - Duration::from_millis(1));
        assert!(ledger.remembers(), "not yet");
        ledger.forget_moved(&other_layout, &[], later);
        assert!(!ledger.remembers(), "another layout is another volume");
        assert!(decode(&file.read().unwrap()).unwrap().remembered.is_empty());
    }

    #[test]
    fn a_new_stream_the_server_restores_late_keeps_the_remembering() {
        let (mut ledger, _) = ended_at(Some("Player"), &[19661], &[5000], true);
        let start = Instant::now();
        ledger.forget_moved(&[of_app(74, 53, Some("Player"), &[65536])], &[], start);
        let restored = [of_app(74, 53, Some("Player"), &[5000])];
        ledger.forget_moved(&restored, &[], start + Duration::from_millis(300));
        assert_eq!(
            ledger.give_back_remembered(&restored, &[]).len(),
            1,
            "lowered by the server a moment later: given back"
        );
        let next = [of_app(75, 54, Some("Player"), &[65536])];
        ledger.forget_moved(&next, &[], start + RESTORE_WAIT * 2);
        ledger.forget_moved(
            &next,
            &[],
            start + RESTORE_WAIT * 3 - Duration::from_millis(1),
        );
        assert!(
            ledger.remembers(),
            "a stream seen again counts from its own first sight"
        );
        ledger.forget_moved(&[], &[], start + RESTORE_WAIT * 3);
        ledger.forget_moved(&next, &[], start + RESTORE_WAIT * 4);
        assert!(ledger.remembers(), "a gap without it starts the wait again");
        ledger.forget_moved(&next, &[], start + RESTORE_WAIT * 5);
        assert!(!ledger.remembers());
    }

    #[test]
    fn remembered_keys_go_after_a_week_and_beyond_the_most() {
        let (mut ledger, file) = ledger();
        let remembered = |at| Remembered {
            before: vec![19661],
            lowered: vec![5000],
            at,
        };
        let now = unix_now();
        ledger
            .remembered
            .insert("old".into(), remembered(now - REMEMBER_FOR));
        ledger
            .remembered
            .insert("new".into(), remembered(now - REMEMBER_FOR + 1));
        ledger
            .remembered
            .insert("ahead".into(), remembered(now + 3600));
        ledger.prune(now);
        let kept: Vec<&String> = ledger.remembered.keys().collect();
        assert_eq!(kept, ["ahead", "new"], "a clock set back keeps it");
        for index in 0..REMEMBER_MOST as u32 + 1 {
            let app = format!("app {index}");
            ledger.claim(1, index, 42, &keys(Some(&app)), &[19661], None);
            ledger.set_on(index, &[5000], true);
            ledger.ended(1, index);
        }
        assert_eq!(ledger.remembered.len(), REMEMBER_MOST);
        assert!(
            !ledger.remembered.contains_key("new"),
            "the oldest went first"
        );
        let left = decode(&file.read().unwrap()).unwrap();
        assert_eq!(left.remembered.len(), REMEMBER_MOST);
        let old = format!(
            r#"{{"server":"s","streams":[],"remembered":[
                {{"app":"gone","before":[1],"lowered":[0],"at":{}}},
                {{"app":"older file","before":[1],"lowered":[0]}}]}}"#,
            now - REMEMBER_FOR - 1
        );
        let file = MemoryFile::default();
        *file.text.lock().unwrap() = Some(old);
        let mut ledger = Ledger::new(Box::new(file));
        let left = ledger.left_over().unwrap();
        ledger.adopt(left, Some("s".into()));
        let kept: Vec<&String> = ledger.remembered.keys().collect();
        assert_eq!(kept, ["older file"], "an older file's keys count from now");
    }

    #[test]
    fn aged_keys_go_on_server_events_at_most_once_a_minute() {
        let (mut ledger, file) = ended_at(Some("Player"), &[19661], &[5000], true);
        let aged = |ledger: &mut Ledger, key: &str| {
            let remembered = Remembered {
                before: vec![19661],
                lowered: vec![5000],
                at: unix_now() - REMEMBER_FOR,
            };
            ledger.remembered.insert(key.into(), remembered);
            ledger.save();
        };
        aged(&mut ledger, "old");
        let start = Instant::now();
        ledger.prune_aged(start);
        let kept: Vec<&String> = ledger.remembered.keys().collect();
        assert_eq!(kept, ["Player"]);
        assert_eq!(
            decode(&file.read().unwrap()).unwrap().remembered.len(),
            1,
            "the file too"
        );
        aged(&mut ledger, "older");
        ledger.prune_aged(start + PRUNE_EVERY - Duration::from_millis(1));
        assert!(ledger.remembered.contains_key("older"), "not yet again");
        ledger.prune_aged(start + PRUNE_EVERY);
        assert!(!ledger.remembered.contains_key("older"));
        assert!(ledger.remembers());
    }

    #[test]
    fn a_remembered_volume_goes_back_only_to_a_free_stream_of_its_app_at_exactly_that_volume() {
        let (mut ledger, _) = ended_at(Some("Player"), &[19661, 19661], &[5000, 5000], true);
        ledger.claim(3, 70, 50, &keys(None), &[5000, 5000], Some(&[1, 1]));
        let mut no_index = of_app(81, 43, Some("Player"), &[5000, 5000]);
        no_index.index = None;
        let streams = [
            of_app(70, 50, Some("Player"), &[5000, 5000]),
            of_app(82, 43, Some("Player"), &[5001, 5000]),
            of_app(83, 43, Some("Other"), &[5000, 5000]),
            of_app(84, 44, Some("Player"), &[5000, 5000]),
            of_app(85, 43, None, &[5000, 5000]),
            no_index,
        ];
        assert!(
            ledger.give_back_remembered(&streams, &[44]).is_empty(),
            "held, another volume, another app, a tapped process, no app, no index"
        );
        assert!(ledger.remembers(), "still waiting");
        let free = ledger.give_back_remembered(&streams, &[]);
        assert_eq!(free.len(), 1);
        assert_eq!(
            free[0].1,
            Call::StreamVolume {
                index: 84,
                volumes: vec![19661, 19661]
            }
        );
    }

    #[test]
    fn a_tap_that_takes_a_new_stream_of_a_lowered_app_finds_the_volume_before() {
        let (mut ledger, _) = ended_at(Some("Player"), &[19661], &[5000], true);
        assert!(ledger.claim(2, 81, 43, &keys(Some("Player")), &[5000], None));
        assert_eq!(
            ledger.get(81).unwrap().volumes,
            [19661],
            "the server's copy of ours"
        );
        assert!(!ledger.remembers(), "a new stream ends the remembering");
        let (mut ledger, _) = ended_at(Some("Player"), &[19661], &[5000], true);
        ledger.claim(2, 81, 43, &keys(Some("Player")), &[30000], None);
        assert_eq!(
            ledger.get(81).unwrap().volumes,
            [30000],
            "not ours: its own"
        );
        assert!(!ledger.remembers());
        ledger.set_on(81, &[8000], true);
        ledger.claim(2, 82, 44, &keys(Some("Player")), &[8000], None);
        assert_eq!(
            ledger.get(82).unwrap().volumes,
            [30000],
            "a stream of the app still lowered gives its volume before"
        );
        ledger.claim(2, 83, 44, &keys(Some("Other")), &[8000], None);
        assert_eq!(ledger.get(83).unwrap().volumes, [8000], "another app");
        ledger.claim(2, 84, 44, &keys(None), &[8000], None);
        assert_eq!(ledger.get(84).unwrap().volumes, [8000], "no app");
    }

    #[test]
    fn only_a_change_from_what_a_relative_tap_set_rebases_the_volume_before() {
        let (mut ledger, file) = ledger();
        ledger.claim(1, 80, 42, &keys(None), &[60000, 30000], None);
        assert!(
            !ledger.rebase(80, &[1000, 1000], &[0.5; 2]),
            "nothing relative set"
        );
        ledger.set_on(80, &[36000, 18000], true);
        ledger.set_on(80, &[30000, 15000], true);
        assert!(!ledger.rebase(80, &[30000, 15000], &[0.5; 2]), "as set");
        assert!(
            !ledger.rebase(80, &[36000, 18000], &[0.5; 2]),
            "the write before, not applied yet"
        );
        assert!(!ledger.rebase(80, &[30200, 15000], &[0.5; 2]), "rounding");
        assert!(!ledger.rebase(80, &[20000], &[0.5]), "another layout");
        assert!(
            !ledger.rebase(80, &[20000, 15000], &[0.5]),
            "no factor each"
        );
        assert!(!ledger.rebase(81, &[20000, 15000], &[0.5; 2]), "unlisted");
        assert!(ledger.rebase(80, &[20000, 15000], &[0.5; 2]));
        assert_eq!(ledger.get(80).unwrap().volumes, [40000, 30000]);
        assert_eq!(ledger.get(80).unwrap().lowered, [20000, 15000]);
        assert_eq!(
            decode(&file.read().unwrap()).unwrap().streams[&80].volumes,
            [40000, 30000]
        );
        ledger.set_on(80, &[10000], true);
        assert!(ledger.rebase(80, &[5000], &[0.25]), "a layout that changed");
        assert_eq!(ledger.get(80).unwrap().volumes, [20000], "from the loudest");
        ledger.set_on(80, &[9000], false);
        assert!(
            !ledger.rebase(80, &[5000], &[0.25]),
            "the user's own tap set it"
        );
    }

    #[test]
    fn a_change_back_to_the_volume_before_counts_once_the_earlier_one_ended() {
        let (mut ledger, _file) = ledger();
        ledger.claim(1, 80, 42, &keys(None), &[60000, 60000], None);
        ledger.set_on(80, &[60000, 60000], true);
        ledger.set_on(80, &[0, 0], true);
        assert!(!ledger.rebase(80, &[60000, 60000], &[0.0; 2]), "earlier");
        ledger.set_earlier(80, Vec::new());
        assert!(ledger.rebase(80, &[60000, 60000], &[0.0; 2]));
        assert_eq!(ledger.get(80).unwrap().volumes, [60000, 60000]);
        assert_eq!(ledger.get(80).unwrap().lowered, [60000, 60000]);
        for (lowered, observed, change) in [
            ([0, 0], [0, 1], true),
            ([1, 1], [0, 0], false),
            ([1000, 1000], [1000, 1327], false),
            ([1000, 1000], [1000, 1328], true),
        ] {
            ledger.set_on(80, &lowered, true);
            ledger.set_earlier(80, Vec::new());
            let case = format!("{lowered:?} to {observed:?}");
            assert_eq!(ledger.rebase(80, &observed, &[0.5; 2]), change, "{case}");
        }
    }

    #[test]
    fn the_lowered_volumes_reach_the_file_once_they_stop_moving() {
        let (mut ledger, file) = ledger();
        ledger.claim(1, 80, 42, &keys(Some("Player")), &[60000], None);
        let listed =
            |file: &MemoryFile| decode(&file.read().unwrap()).unwrap().streams[&80].clone();
        assert_eq!(listed(&file).keys, ["Player"]);
        assert!(listed(&file).lowered.is_empty());
        ledger.set_on(80, &[40000], true);
        ledger.set_on(80, &[30000], true);
        assert!(listed(&file).lowered.is_empty(), "not on each step");
        ledger.settle();
        assert_eq!(listed(&file).lowered, [30000]);
        *file.text.lock().unwrap() = Some("untouched".into());
        ledger.set_on(80, &[30000], true);
        ledger.settle();
        assert_eq!(file.read().as_deref(), Some("untouched"), "nothing new");
        ledger.set_on(80, &[60000], false);
        ledger.settle();
        assert!(listed(&file).lowered.is_empty(), "the user's own");
    }

    /// A file a crash left: stream 80 of Player lowered from 60000 to 30000, 81 without keys
    /// lowered, 82 of Other set by a user tap.
    fn crashed_mid_duck(server: &str) -> MemoryFile {
        let file = MemoryFile::default();
        *file.text.lock().unwrap() = Some(format!(
            r#"{{"server":"{server}","streams":[
                {{"index":80,"pid":42,"volumes":[60000],"keys":["Player"],"lowered":[30000]}},
                {{"index":81,"pid":42,"volumes":[60000],"keys":[],"lowered":[30000]}},
                {{"index":82,"pid":43,"volumes":[60000],"keys":["Other"],"lowered":[]}}]}}"#
        ));
        file
    }

    #[test]
    fn a_stream_left_lowered_by_a_crash_that_ended_leaves_its_app_remembered() {
        let file = crashed_mid_duck("pw|1:2");
        let mut ledger = Ledger::new(Box::new(file.clone()));
        let left = ledger.left_over().unwrap();
        assert_eq!(left.streams[&80].keys, ["Player"]);
        assert_eq!(left.streams[&80].lowered, [30000]);
        assert!(left.streams[&81].keys.is_empty());
        ledger.adopt(left, Some("pw|1:2".into()));
        assert!(
            !ledger.remembers(),
            "still listed: given back if still there"
        );
        for index in [80, 81, 82] {
            ledger.ended(ORPHAN, index);
        }
        let left = decode(&file.read().unwrap()).unwrap();
        let apps: Vec<&String> = left.remembered.keys().collect();
        assert_eq!(apps, ["Player"]);
        assert_eq!(left.remembered["Player"].before, [60000]);
        let file = crashed_mid_duck("pw|1:2");
        let mut ledger = Ledger::new(Box::new(file.clone()));
        let left = ledger.left_over().unwrap();
        ledger.adopt(left, Some("pw|9:9".into()));
        assert_eq!(ledger.held(ORPHAN), [], "indexes of another session");
        let left = decode(&file.read().unwrap()).unwrap();
        assert!(left.streams.is_empty());
        let kept = &left.remembered["Player"];
        assert_eq!(
            (&kept.before[..], &kept.lowered[..]),
            (&[60000][..], &[30000][..]),
            "its app is remembered all the same"
        );
        assert_eq!(left.remembered.len(), 1);
    }

    #[test]
    fn remembered_apps_outlive_a_crash_and_another_server_session() {
        let (ledger, file) = ended_at(Some("Player"), &[19661], &[5000], true);
        drop(ledger);
        for server in ["pw|1:2", "pw|9:9"] {
            let file = MemoryFile {
                text: Arc::new(Mutex::new(file.read())),
                ..MemoryFile::default()
            };
            let mut ledger = Ledger::new(Box::new(file.clone()));
            let left = ledger.left_over().unwrap();
            ledger.adopt(left, Some(server.into()));
            assert!(ledger.remembers(), "{server}");
            let left = decode(&file.read().unwrap()).unwrap();
            assert_eq!(left.server, server, "written for the session now");
            assert_eq!(left.remembered["Player"].before, [19661]);
        }
    }

    #[test]
    fn remembered_entries_that_do_not_read_are_left_out() {
        let left = decode(
            r#"{"server":"s","streams":[],"remembered":[
                {"app":"a","before":[1,2],"lowered":[0,1]},
                {"app":"","before":[1],"lowered":[0]},
                {"app":"b","before":[1,2],"lowered":[0]},
                {"app":"c","before":[],"lowered":[]},
                {"app":"d","before":[4294967295],"lowered":[0]},
                {"before":[1],"lowered":[0]},
                {"app":"e","before":[1]},
                "junk"]}"#,
        )
        .unwrap();
        let apps: Vec<&str> = left.remembered.keys().map(String::as_str).collect();
        assert_eq!(apps, ["a"]);
        assert!(
            decode(r#"{"server":"s","streams":[]}"#)
                .unwrap()
                .remembered
                .is_empty(),
            "an older file"
        );
        assert!(
            decode(r#"{"server":"s","streams":[],"remembered":5}"#)
                .unwrap()
                .remembered
                .is_empty()
        );
    }

    #[test]
    fn the_file_lists_the_changed_streams_and_goes_when_none_is_left() {
        let (mut ledger, file) = ledger();
        assert_eq!(file.read(), None);
        assert!(ledger.claim(
            1,
            80,
            42,
            &keys(None),
            &[60000, 50000],
            Some(&[40000, 40000])
        ));
        assert!(ledger.claim(1, 81, 42, &keys(None), &[65536], Some(&[40000])));
        ledger.moved(81, Some("speakers"), "desk", Some("speakers"));
        ledger.moved(81, Some("desk"), "hdmi", Some("desk"));
        let left = decode(&file.read().unwrap()).unwrap();
        assert!(left.streams[&81].home_was_default);
        assert!(!left.streams[&80].home_was_default, "never moved");
        assert_eq!(left.server, "pw|1:2");
        assert_eq!(left.streams[&80].volumes, [60000, 50000]);
        assert_eq!(left.streams[&81].sink.as_deref(), Some("speakers"));
        ledger.release(1, 80);
        assert!(file.read().is_some());
        ledger.release(2, 81);
        assert!(file.read().is_some(), "another tap cannot let it go");
        ledger.release(1, 81);
        assert_eq!(file.read(), None, "nothing changed any more: no file");
    }

    #[test]
    fn a_stream_moved_back_home_has_no_sink_to_go_back_to() {
        let (mut ledger, _) = ledger();
        ledger.claim(1, 80, 42, &keys(None), &[60000], Some(&[30000]));
        ledger.moved(80, None, "desk", None);
        assert_eq!(
            ledger.get(80).unwrap().sink,
            None,
            "an unknown sink is no home"
        );
        assert!(!ledger.get(80).unwrap().home_was_default);
        for default in ["speakers", "desk"] {
            ledger.moved(80, Some("speakers"), "desk", Some(default));
            ledger.moved(80, Some("desk"), "speakers", Some(default));
            assert_eq!(ledger.get(80).unwrap().sink, None, "{default}");
            assert!(!ledger.get(80).unwrap().home_was_default, "{default}");
        }
        ledger.moved(81, Some("speakers"), "desk", None);
        assert_eq!(ledger.get(81), None, "an unlisted stream is not noted");
    }

    #[test]
    fn a_stream_moved_to_its_home_that_is_no_longer_the_default_keeps_the_note() {
        for default in [Some("desk"), None] {
            let (mut ledger, _) = ledger();
            ledger.claim(1, 80, 42, &keys(None), &[60000], Some(&[30000]));
            ledger.moved(80, Some("speakers"), "desk", Some("speakers"));
            ledger.moved(80, Some("desk"), "speakers", default);
            let touched = ledger.get(80).unwrap();
            assert_eq!(touched.sink.as_deref(), Some("speakers"), "{default:?}");
            assert!(touched.home_was_default, "{default:?}");
        }
    }

    #[test]
    fn a_stream_already_at_the_target_had_full_volume_before() {
        let (mut ledger, _) = ledger();
        ledger.claim(
            1,
            80,
            42,
            &keys(None),
            &[40000, 40000],
            Some(&[40000, 40000]),
        );
        assert_eq!(ledger.get(80).unwrap().volumes, [VOLUME_NORM, VOLUME_NORM]);
        ledger.claim(1, 81, 42, &keys(None), &[], Some(&[40000]));
        assert_eq!(ledger.get(81).unwrap().volumes, [VOLUME_NORM]);
        ledger.claim(1, 82, 42, &keys(None), &[0, 40000], Some(&[0, 40000]));
        assert_eq!(
            ledger.get(82).unwrap().volumes,
            [VOLUME_NORM; 2],
            "one side heard"
        );
        ledger.claim(1, 83, 42, &keys(None), &[40000, 40000], None);
        assert_eq!(
            ledger.get(83).unwrap().volumes,
            [40000, 40000],
            "a relative tap keeps what it finds"
        );
    }

    #[test]
    fn silence_is_the_original_unless_this_run_set_silence_on_the_process() {
        let (mut ledger, _) = ledger();
        ledger.claim(1, 80, 42, &keys(None), &[0, 0], Some(&[0, 0]));
        assert_eq!(
            ledger.get(80).unwrap().volumes,
            [0, 0],
            "muted in the mixer"
        );
        ledger.set_on(80, &[0, 0], false);
        ledger.claim(1, 81, 42, &keys(None), &[0, 0], Some(&[0, 0]));
        assert_eq!(
            ledger.get(81).unwrap().volumes,
            [0, 0],
            "silence listed for a stream, not set by the server"
        );
        ledger.was_set(70, 7, &[0, 0]);
        ledger.claim(1, 90, 7, &keys(None), &[0, 0], Some(&[0, 0]));
        assert_eq!(ledger.get(90).unwrap().volumes, [VOLUME_NORM; 2]);
        ledger.was_set(71, 8, &[0]);
        ledger.claim(1, 91, 8, &keys(None), &[0, 0], Some(&[0, 0]));
        assert_eq!(ledger.get(91).unwrap().volumes, [0, 0], "another layout");
        ledger.claim(1, 92, 9, &keys(None), &[0], Some(&[100]));
        assert_eq!(ledger.get(92).unwrap().volumes, [0]);
    }

    #[test]
    fn silence_a_tap_set_counts_for_the_streams_of_its_process_only() {
        let before = |ended: bool, changed: bool, pid: u32| {
            let (mut ledger, _) = ledger();
            for index in [80, 81] {
                ledger.claim(1, index, 42, &keys(None), &[60000; 2], Some(&[0, 0]));
                ledger.was_set(index, 42, &[0, 0]);
            }
            ledger.was_set(81, 42, &[30000; 2]);
            if changed {
                ledger.changed_outside(80);
            }
            if ended {
                ledger.ended(1, 80);
            }
            ledger.claim(1, 82, pid, &keys(None), &[0, 0], Some(&[0, 0]));
            ledger.get(82).unwrap().volumes.clone()
        };
        for ended in [false, true] {
            assert_eq!(before(ended, false, 42), [VOLUME_NORM; 2], "{ended}");
            assert_eq!(before(ended, true, 42), [0; 2], "changed, {ended}");
            assert_eq!(before(ended, false, 43), [0; 2], "another app, {ended}");
        }
    }

    #[test]
    fn the_volume_set_on_a_stream_is_not_in_the_file() {
        let text = |noted: bool| {
            let (mut ledger, file) = ledger();
            ledger.claim(1, 80, 42, &keys(Some("Player")), &[60000], None);
            if noted {
                ledger.was_set(80, 42, &[30000]);
                assert_eq!(ledger.get(80).unwrap().set, [30000]);
            }
            ledger.set_on(80, &[30000], true);
            ledger.settle();
            file.read().unwrap()
        };
        assert_eq!(text(true), text(false));
        let value: Value = serde_json::from_str(&text(true)).unwrap();
        let entry = json!({
            "index": 80,
            "pid": 42,
            "volumes": [60000],
            "sink": null,
            "home_was_default": false,
            "keys": ["Player"],
            "lowered": [30000],
        });
        assert_eq!(value["streams"], json!([entry]));
        assert!(decode(&text(true)).unwrap().streams[&80].set.is_empty());
    }

    #[test]
    fn a_newer_tap_takes_a_stream_over_and_an_older_one_cannot_take_it_back() {
        let (mut ledger, _) = ledger();
        assert!(ledger.claim(1, 80, 42, &keys(None), &[60000], Some(&[30000])));
        assert!(ledger.claim(2, 80, 42, &keys(None), &[30000], Some(&[20000])));
        assert!(!ledger.claim(1, 80, 42, &keys(None), &[20000], Some(&[30000])));
        assert!(!ledger.holds(1, 80));
        ledger.release(1, 80);
        ledger.orphan(1, 80);
        assert_eq!(ledger.held(1), []);
        let held = ledger.held(2);
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].1.volumes, [60000], "the first volume is kept");
        ledger.orphan(2, 80);
        assert_eq!(ledger.held(ORPHAN).len(), 1, "a failed give-back waits");
        assert!(
            ledger.claim(3, 80, 42, &keys(None), &[20000], Some(&[1])),
            "a new tap takes an orphan"
        );
        assert_eq!(ledger.get(80).unwrap().volumes, [60000]);
    }

    #[test]
    fn without_a_server_identity_nothing_is_written() {
        let file = MemoryFile::default();
        let mut ledger = Ledger::new(Box::new(file.clone()));
        ledger.left_over();
        ledger.claim(1, 80, 42, &keys(None), &[60000], Some(&[30000]));
        assert_eq!(file.read(), None);
        assert!(
            ledger.get(80).is_some(),
            "it is still given back in this run"
        );
    }

    #[test]
    fn a_failed_write_keeps_the_list_in_memory() {
        let (mut ledger, file) = ledger();
        *file.fail.lock().unwrap() = true;
        ledger.claim(1, 80, 42, &keys(None), &[60000], Some(&[30000]));
        assert_eq!(file.read(), None);
        assert_eq!(ledger.held(1)[0].1.volumes, [60000]);
    }

    #[test]
    fn giving_back_moves_first_then_sets_each_channel() {
        let mut touched = Touched {
            owner: 1,
            pid: 42,
            volumes: vec![60000, 50000],
            sink: Some("speakers".into()),
            ..Touched::default()
        };
        let volume = Call::StreamVolume {
            index: 80,
            volumes: vec![60000, 50000],
        };
        assert_eq!(
            give_back(80, &touched, &["speakers".into()], Some("speakers")),
            [
                Call::MoveStream {
                    index: 80,
                    sink: "speakers".into()
                },
                volume.clone(),
            ]
        );
        assert_eq!(
            give_back(80, &touched, &[], Some("speakers")),
            std::slice::from_ref(&volume),
            "a sink that is gone is not moved to"
        );
        for odd_name in ["", "-h", "a\nb"] {
            touched.sink = Some(odd_name.into());
            assert_eq!(
                give_back(80, &touched, &[odd_name.into()], None),
                std::slice::from_ref(&volume),
                "{odd_name:?} is no device name"
            );
        }
    }

    #[test]
    fn only_a_moved_stream_whose_home_was_the_default_goes_to_the_default_of_now() {
        for (home, home_was_default, default, sinks, back) in [
            (Some("old"), true, Some("new"), &["old", "new"][..], "new"),
            (Some("old"), true, Some("new"), &["new"], "new"),
            (Some("old"), true, Some("new"), &["old"], "old"),
            (Some("old"), true, Some("-h"), &["old", "-h"], "old"),
            (Some("old"), true, None, &["old", "new"], "old"),
            (Some("old"), false, Some("new"), &["old", "new"], "old"),
            (Some("old"), false, Some("new"), &["new"], ""),
            (None, true, Some("new"), &["new"], ""),
        ] {
            let touched = Touched {
                volumes: vec![60000],
                sink: home.map(str::to_owned),
                home_was_default,
                ..Touched::default()
            };
            let names: Vec<String> = sinks.iter().map(|name| (*name).to_owned()).collect();
            let calls = give_back(80, &touched, &names, default);
            let to = match &calls[0] {
                Call::MoveStream { sink, .. } => sink.as_str(),
                _ => "",
            };
            let case = format!("{home:?} {home_was_default} {default:?} {sinks:?}");
            assert_eq!(to, back, "{case}");
        }
    }

    fn crash_file(server: &str) -> MemoryFile {
        let file = MemoryFile::default();
        *file.text.lock().unwrap() = Some(format!(
            r#"{{"server":"{server}","streams":[
                {{"index":80,"pid":42,"volumes":[60000,50000],"sink":"speakers"}},
                {{"index":81,"pid":42,"volumes":[30000]}}]}}"#
        ));
        file
    }

    #[test]
    fn a_crash_list_of_the_same_server_run_waits_as_orphans_until_given_back() {
        let file = crash_file("pw|1:2");
        let mut ledger = Ledger::new(Box::new(file.clone()));
        ledger.set_server(Some("pw|1:2".into()));
        assert!(file.read().is_some(), "not overwritten before it is read");
        let left = ledger.left_over().unwrap();
        assert!(ledger.left_over().is_some(), "still there until adopted");
        ledger.adopt(left, Some("pw|1:2".into()));
        assert_eq!(ledger.left_over(), None);
        let orphans = ledger.held(ORPHAN);
        assert_eq!(orphans.len(), 2);
        assert_eq!(orphans[0].1.sink.as_deref(), Some("speakers"));
        assert!(file.read().is_some());
        ledger.release(ORPHAN, 80);
        ledger.release(ORPHAN, 81);
        assert_eq!(file.read(), None);
    }

    #[test]
    fn a_crash_list_of_another_server_run_is_dropped() {
        for server in [Some("pw|9:9".to_owned()), None] {
            let file = crash_file("pw|1:2");
            let mut ledger = Ledger::new(Box::new(file.clone()));
            let left = ledger.left_over().unwrap();
            ledger.adopt(left, server);
            assert_eq!(ledger.held(ORPHAN), []);
            assert_eq!(file.read(), None);
        }
    }

    #[test]
    fn a_listed_stream_is_still_there_with_the_same_pid_and_a_fitting_layout() {
        let touched = |volumes: Vec<u32>| Touched {
            owner: ORPHAN,
            pid: 42,
            volumes,
            ..Touched::default()
        };
        let now = [stream(80, 42, 2), stream(81, 43, 1)];
        assert!(still_there(80, &touched(vec![1, 2]), &now));
        assert!(still_there(80, &touched(vec![1]), &now), "one for all fits");
        assert!(!still_there(80, &touched(vec![1, 2, 3]), &now));
        assert!(!still_there(81, &touched(vec![1]), &now), "another pid");
        assert!(!still_there(82, &touched(vec![1]), &now), "gone");
    }

    #[test]
    fn a_corrupt_state_file_is_no_list() {
        for text in [
            "",
            "{",
            "[]",
            r#"{"streams":[]}"#,
            r#"{"server":5,"streams":[]}"#,
            r#"{"server":"s","streams":{}}"#,
        ] {
            assert_eq!(decode(text), None, "{text:?}");
        }
        let left = decode(
            r#"{"server":"s","streams":[
                {"index":1,"pid":2,"volumes":[3]},
                {"index":-1,"pid":2,"volumes":[3]},
                {"index":2,"pid":0,"volumes":[3]},
                {"index":3,"pid":2,"volumes":[]},
                {"index":4,"pid":2,"volumes":[4294967295]},
                {"index":5,"pid":2,"volumes":["x"]},
                {"index":6,"pid":2,"volumes":[1],"sink":7},
                {"index":7,"pid":2,"volumes":[1],"sink":"--server=evil"},
                {"index":8,"pid":2,"volumes":[1],"sink":"desk"},
                {"index":9,"pid":2,"volumes":[1],"keys":" ","lowered":["x"]},
                {"index":10,"pid":2,"volumes":[1],"keys":[5," "],"lowered":[4294967295]},
                "junk"]}"#,
        )
        .unwrap();
        let indexes: Vec<u32> = left.streams.keys().copied().collect();
        assert_eq!(indexes, [1, 6, 8, 9, 10], "an unsafe sink drops its entry");
        assert_eq!(left.streams[&6].sink, None);
        for index in [1, 9, 10] {
            assert!(left.streams[&index].keys.is_empty(), "{index}");
            assert!(left.streams[&index].lowered.is_empty(), "{index}");
        }
        let file = MemoryFile::default();
        *file.text.lock().unwrap() = Some("garbage".into());
        let mut ledger = Ledger::new(Box::new(file.clone()));
        assert_eq!(ledger.left_over(), None);
        assert_eq!(file.read(), None, "a corrupt file is removed");
    }
}
