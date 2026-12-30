//! A memory limit shared by several [`Holder`](crate::Holder)s, each holding one model: before
//! one loads, idle models of the others are unloaded, least recently used first, until the new
//! one fits.
//!
//! The rule. A load fits when the other holders' models plus the new one take at most the limit,
//! when the others take no bytes (a model larger than the limit still loads alone), or when the
//! new one takes none. When it does not fit, the load first asks whether it would fit once every
//! idle model of the others were gone; if not, it fails at once with [`NoRoom`] and unloads
//! nothing. Otherwise it goes through the idle models, least recently used first, unloads the
//! first it can and looks again, until it fits. A model in use (a use runs or waits, its load
//! included, or a [`Hold`](crate::Hold) is on) is never unloaded for another. An idle holder whose
//! turn is taken for a moment (its own idle unload, [`configure`](crate::Holder::configure),
//! [`without`](crate::Holder::without), another load unloading it, its drop) is passed over for the
//! next idle one; only when none is left to unload now does the load wait for such a hold to end.
//! The waits of one load add up to at most 10 s ([`WAIT`]); time spent unloading does not count.
//! After that the load fails.
//!
//! [`NoRoom::busy`] reports the models in use; for a load that failed at the end of its wait, it
//! also reports the idle ones whose turn stayed taken all along.
//!
//! A holder stays in use until its work in [`Holder::run`](crate::Holder::run) returns, so a result
//! is handed on after the work, not from inside it: a load of another holder started from the work
//! is refused.
//!
//! Lock order: a holder's turn first, then its own state or the budget's ledger, each taken last
//! and alone. The ledger is never held while another lock is taken or another holder is called,
//! and another holder's turn is only tried. The one wait is a load waiting on the ledger for a
//! short hold to end; it cannot deadlock, as a short hold has no use, so it never waits for a
//! load, and gives its turn back without the waiting holder. With a shared budget,
//! [`Holder::on_change`](crate::Holder::on_change) may run on another holder's loading thread while
//! both turns are held: it must not start a use of any holder in the budget.

use std::fmt;
use std::sync::{Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use crate::hold::lock;

/// The longest a load waits in all for short holds of other holders to end before it fails; a
/// real model can take a second or more to drop.
const WAIT: Duration = Duration::from_secs(10);

/// The memory limit, in bytes, and what the holders that share it have loaded.
pub struct Budget {
    limit: u64,
    wait: Duration,
    ledger: Mutex<Ledger>,
    /// Notified with each [`Ledger::version`].
    changed: Condvar,
    /// The waits of loads on `changed`.
    #[cfg(test)]
    waits: std::sync::atomic::AtomicUsize,
}

#[derive(Default)]
struct Ledger {
    members: Vec<Member>,
    next_id: u64,
    /// Goes up with each load and use of a member, so [`Member::used`] orders them.
    tick: u64,
    /// Counts the releases, leaves and turns given back, which a waiting load looks for.
    version: u64,
}

struct Member {
    id: u64,
    /// What its loaded model takes, or is about to take while it loads; 0 when none.
    bytes: u64,
    /// [`Ledger::tick`] at its last load or use.
    used: u64,
    holder: Weak<dyn Evict>,
}

/// What [`Evict::evict`] did.
pub(crate) enum Evicted {
    Unloaded,
    /// A use runs or waits, or a [`Hold`](crate::Hold) is on.
    InUse,
    /// The turn is taken for a moment with no use.
    Held,
}

/// A holder the budget can ask to unload its model.
pub(crate) trait Evict: Send + Sync {
    /// A use runs or waits, or a [`Hold`](crate::Hold) is on.
    fn in_use(&self) -> bool;
    /// Unloads the model when it is not [`in_use`](Self::in_use) and the holder's turn is free now.
    fn evict(&self) -> Evicted;
}

/// Why a load was refused: the model needs `needs` bytes, and the models of the other holders
/// that could not be unloaded take `busy` (see the module doc).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoRoom {
    pub needs: u64,
    pub busy: u64,
}

impl NoRoom {
    /// `needs` in whole megabytes (10^6 bytes), rounded up.
    pub fn needs_mb(&self) -> u64 {
        self.needs.div_ceil(1_000_000)
    }

    /// `busy` in whole megabytes (10^6 bytes), rounded up.
    pub fn busy_mb(&self) -> u64 {
        self.busy.div_ceil(1_000_000)
    }
}

impl fmt::Display for NoRoom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "not enough memory: needs {} MB, {} MB in use by busy models",
            self.needs_mb(),
            self.busy_mb()
        )
    }
}

impl std::error::Error for NoRoom {}

impl Budget {
    /// A budget of `limit` bytes, fixed by the caller.
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            wait: WAIT,
            ledger: Mutex::default(),
            changed: Condvar::new(),
            #[cfg(test)]
            waits: Default::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn waits(&self) -> usize {
        self.waits.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn with_wait(limit: u64, wait: Duration) -> Self {
        Self {
            wait,
            ..Self::new(limit)
        }
    }

    /// The bytes the loaded models take now, the ones loading included.
    pub fn in_use(&self) -> u64 {
        lock(&self.ledger)
            .members
            .iter()
            .fold(0, |sum, member| sum.saturating_add(member.bytes))
    }

    pub(crate) fn join(&self, holder: Weak<dyn Evict>) -> u64 {
        let mut ledger = lock(&self.ledger);
        let id = ledger.next_id;
        ledger.next_id += 1;
        ledger.members.push(Member {
            id,
            bytes: 0,
            used: 0,
            holder,
        });
        id
    }

    pub(crate) fn leave(&self, id: u64) {
        let mut ledger = lock(&self.ledger);
        ledger.members.retain(|member| member.id != id);
        self.bump(&mut ledger);
    }

    fn fits(&self, needs: u64, others: u64) -> bool {
        needs == 0 || others == 0 || others.saturating_add(needs) <= self.limit
    }

    /// Books `needs` bytes for the model member `id` is about to load, after unloading idle
    /// models of the others as the module doc says.
    ///
    /// Decision record: `docs/adr/0089-model-holder-turns.md`.
    pub(crate) fn admit(&self, id: u64, needs: u64) -> Result<(), NoRoom> {
        let mut waited = Duration::ZERO;
        loop {
            let (others, seen) = {
                let mut ledger = lock(&self.ledger);
                let others: Vec<_> = ledger
                    .members
                    .iter()
                    .filter(|m| m.id != id && m.bytes > 0)
                    .map(|m| (m.bytes, m.used, m.holder.clone()))
                    .collect();
                let total = others.iter().fold(0, |sum: u64, m| sum.saturating_add(m.0));
                if self.fits(needs, total) {
                    ledger.set(id, |member, tick| {
                        member.bytes = needs;
                        member.used = tick;
                    });
                    return Ok(());
                }
                (others, ledger.version)
            };
            let (mut busy, mut held) = (0u64, 0u64);
            let mut idle = Vec::new();
            for (bytes, used, holder) in others {
                match holder.upgrade() {
                    Some(holder) if holder.in_use() => busy = busy.saturating_add(bytes),
                    Some(holder) => idle.push((used, bytes, holder)),
                    None => held = held.saturating_add(bytes),
                }
            }
            if !self.fits(needs, busy) {
                return Err(NoRoom { needs, busy });
            }
            idle.sort_by_key(|(used, ..)| *used);
            let mut unloaded = false;
            for (_, bytes, holder) in &idle {
                match holder.evict() {
                    Evicted::Unloaded => {
                        unloaded = true;
                        break;
                    }
                    Evicted::InUse => busy = busy.saturating_add(*bytes),
                    Evicted::Held => held = held.saturating_add(*bytes),
                }
            }
            drop(idle);
            if unloaded {
                continue;
            }
            let left = self.wait.saturating_sub(waited);
            if held == 0 || left.is_zero() {
                return Err(NoRoom {
                    needs,
                    busy: busy.saturating_add(held),
                });
            }
            let ledger = lock(&self.ledger);
            #[cfg(test)]
            self.waits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let started = Instant::now();
            drop(
                self.changed
                    .wait_timeout_while(ledger, left, |l| l.version == seen),
            );
            waited += started.elapsed();
        }
    }

    /// Member `id` has no model in memory now.
    pub(crate) fn release(&self, id: u64) {
        let mut ledger = lock(&self.ledger);
        ledger.set(id, |member, _| member.bytes = 0);
        self.bump(&mut ledger);
    }

    /// A member gave its turn back.
    pub(crate) fn given_back(&self) {
        self.bump(&mut lock(&self.ledger));
    }

    /// Member `id` was just used.
    pub(crate) fn touch(&self, id: u64) {
        lock(&self.ledger).set(id, |member, tick| member.used = tick);
    }

    fn bump(&self, ledger: &mut Ledger) {
        ledger.version = ledger.version.wrapping_add(1);
        self.changed.notify_all();
    }
}

impl Ledger {
    /// Changes member `id` with the next tick.
    fn set(&mut self, id: u64, change: impl FnOnce(&mut Member, u64)) {
        self.tick += 1;
        if let Some(member) = self.members.iter_mut().find(|m| m.id == id) {
            change(member, self.tick);
        }
    }
}
