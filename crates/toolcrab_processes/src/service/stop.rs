//! Stopping a process safely: which processes may be stopped, which process a port names, and
//! the row's Stop → (3 s) → Force stop flow. Pure: the clock and the signals come from outside.

use std::time::{Duration, Instant};

use toolcrab_core::fault::Fault;

use super::list::Port;

/// After SIGTERM, the row offers Force stop when the process still runs this long after.
pub const FORCE_AFTER: Duration = Duration::from_secs(3);
/// "Stopped" stays on the row this long before the row goes.
pub const STOPPED_SHOWN: Duration = Duration::from_millis(1500);

/// The process a stop would end, as read just before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub pid: i32,
    pub started_us: i64,
    pub uid: u32,
    pub name: String,
}

/// This app: its pid, its user and the chain of processes that started it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Me {
    pub pid: i32,
    pub uid: u32,
    /// The pid and the start time of each; `None` while they cannot be read.
    pub ancestors: Option<Vec<(i32, i64)>>,
    /// The names the session needs, never stopped
    /// ([`toolcrab_platform::OsWords::session_critical`]).
    pub protected: &'static [&'static str],
}

/// Why a stop was refused or did not happen. Its `Display` is the English text for agents and the
/// CLI, with the raw detail; the screen has its own texts.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// pid 0 or 1 (the kernel and launchd), or a negative pid (a process group).
    System(i32),
    Ourselves,
    /// A process in the chain that started Toolcrab (stopping it may end Toolcrab).
    OurParent,
    NotYours,
    Protected(String),
    /// No process has the pid any more, or another one has it now.
    Ended,
    /// The system refused, though the process still runs.
    Failed(Fault),
    /// [`Me::ancestors`] cannot be read, so the process may be one of them.
    ParentsUnknown,
    /// The polite stop could not be sent ([`toolcrab_platform::ForceNeeded`]); only Force ends it.
    ForceNeeded,
    /// Still running after a SIGKILL.
    SurvivedForce,
}

impl std::fmt::Display for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Reason::System(pid) => {
                write!(f, "pid {pid} belongs to the system and is never stopped")
            }
            Reason::Ourselves => f.write_str("that is Toolcrab itself; quit it from its menu"),
            Reason::OurParent => {
                f.write_str("that process started Toolcrab and is not stopped from here")
            }
            Reason::NotYours => f.write_str("that process belongs to another user"),
            Reason::Protected(name) => {
                write!(
                    f,
                    "{} needs {name}; it is never stopped from here",
                    toolcrab_platform::os_words().name
                )
            }
            Reason::Ended => f.write_str("this process has ended"),
            Reason::Failed(fault) => write!(f, "the process was not stopped: {}", fault.reason),
            Reason::ParentsUnknown => f.write_str(
                "the process was not stopped: the system did not tell whether it started \
                 Toolcrab; try again in a moment",
            ),
            Reason::ForceNeeded => write!(
                f,
                "the process was not stopped: {}",
                toolcrab_platform::ForceNeeded
            ),
            Reason::SurvivedForce => f.write_str("it is still running after a force stop"),
        }
    }
}

impl std::error::Error for Reason {}

/// Whether `target` may be stopped by `me`. Does not judge unknown (`None`) `ancestors`: the
/// caller refuses then.
pub fn may_stop(target: &Target, me: &Me) -> Result<(), Reason> {
    if target.pid <= 1 {
        return Err(Reason::System(target.pid));
    }
    if target.pid == me.pid {
        return Err(Reason::Ourselves);
    }
    let run = (target.pid, target.started_us);
    if (me.ancestors.iter().flatten()).any(|ancestor| *ancestor == run) {
        return Err(Reason::OurParent);
    }
    if target.uid != me.uid {
        return Err(Reason::NotYours);
    }
    if me.protected.contains(&target.name.as_str()) {
        return Err(Reason::Protected(target.name.clone()));
    }
    Ok(())
}

/// The process to stop for "the listener on `port`": the one process listening there, or
/// `pid` when several do and it is one of them; with the start time `ports` has for it.
pub fn listener_on(ports: &[Port], port: u16, pid: Option<i32>) -> Result<(i32, i64), String> {
    let mut listeners: Vec<(i32, i64)> = ports
        .iter()
        .filter(|listening| listening.port == port)
        .map(|listening| (listening.pid, listening.started_us))
        .collect();
    listeners.sort_unstable();
    listeners.dedup();
    let named = pid.and_then(|pid| listeners.iter().find(|(listener, _)| *listener == pid));
    match (listeners.as_slice(), pid) {
        ([], _) => Err(format!("none of your processes listens on port {port}")),
        (_, Some(pid)) => named
            .copied()
            .ok_or_else(|| format!("pid {pid} does not listen on port {port}")),
        ([only], None) => Ok(*only),
        (several, None) => Err(format!(
            "several processes listen on port {port} (pids {}); name one with its pid",
            several
                .iter()
                .map(|(pid, _)| pid.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Sends the signal and checks for the process: the real system, or a fake in tests.
pub trait Stopper {
    /// Stops `pid` if it is still the run that started at `started_us` (`None`: whatever runs with
    /// that pid now) and [`may_stop`] allows it; the process's name on success.
    fn stop(&self, pid: i32, started_us: Option<i64>, force: bool) -> Result<String, Reason>;
    /// Whether the run of `pid` that started at `started_us` still exists.
    fn alive(&self, pid: i32, started_us: i64) -> bool;
}

/// Where a row's stop stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    /// The inline "Stop node (pid 123)?" question; `force` after SIGTERM did not end it.
    Confirm {
        force: bool,
    },
    /// The signal went at `since`.
    Waiting {
        force: bool,
        since: Instant,
    },
    /// SIGTERM did not end it within [`FORCE_AFTER`] (`None`), or could not be sent (`Some`, the
    /// reason): Force stop is offered.
    StillRunning(Option<Reason>),
    /// Ended at `at`; the row goes after [`STOPPED_SHOWN`].
    Stopped {
        at: Instant,
    },
    Failed(Reason),
}

/// One row's stop.
#[derive(Debug, Clone, PartialEq)]
pub struct StopFlow {
    pub pid: i32,
    pub started_us: i64,
    pub name: String,
    pub phase: Phase,
}

impl StopFlow {
    /// The confirm for a SIGTERM.
    pub fn ask(pid: i32, started_us: i64, name: impl Into<String>) -> Self {
        Self {
            pid,
            started_us,
            name: name.into(),
            phase: Phase::Confirm { force: false },
        }
    }

    /// The confirm was answered yes: sends the signal.
    pub fn confirm(&mut self, now: Instant, stopper: &dyn Stopper) {
        let Phase::Confirm { force } = self.phase else {
            return;
        };
        self.phase = match stopper.stop(self.pid, Some(self.started_us), force) {
            Ok(_) => Phase::Waiting { force, since: now },
            Err(Reason::ForceNeeded) if !force => Phase::StillRunning(Some(Reason::ForceNeeded)),
            Err(reason) => Phase::Failed(reason),
        };
    }

    /// Force stop was clicked on a process SIGTERM did not end: asks again.
    pub fn offer_force(&mut self) {
        if matches!(self.phase, Phase::StillRunning(_)) {
            self.phase = Phase::Confirm { force: true };
        }
    }

    /// Looks at the process again.
    pub fn tick(&mut self, now: Instant, stopper: &dyn Stopper) {
        let waiting = match self.phase {
            Phase::Waiting { force, since } => Some((force, since)),
            Phase::StillRunning(_) => None,
            _ => return,
        };
        if !stopper.alive(self.pid, self.started_us) {
            self.phase = Phase::Stopped { at: now };
            return;
        }
        if let Some((force, since)) = waiting
            && now.saturating_duration_since(since) >= FORCE_AFTER
        {
            self.phase = if force {
                log::warn!("process {}: {}", self.pid, Reason::SurvivedForce);
                Phase::Failed(Reason::SurvivedForce)
            } else {
                Phase::StillRunning(None)
            };
        }
    }

    /// The row's stop is over and the row may go (or come back without the flow).
    pub fn finished(&self, now: Instant) -> bool {
        matches!(self.phase, Phase::Stopped { at } if now.saturating_duration_since(at) >= STOPPED_SHOWN)
    }

    /// True while the flow needs a look every moment.
    pub fn watching(&self) -> bool {
        matches!(
            self.phase,
            Phase::Waiting { .. } | Phase::StillRunning(_) | Phase::Stopped { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn me() -> Me {
        Me {
            pid: 500,
            uid: 501,
            ancestors: Some(vec![(400, 1_400), (300, 1_300)]),
            protected: toolcrab_platform::os_words::MACOS.session_critical,
        }
    }

    fn target(pid: i32, uid: u32, name: &str) -> Target {
        Target {
            pid,
            started_us: 1_000 + i64::from(pid),
            uid,
            name: name.into(),
        }
    }

    #[test]
    fn system_pids_ourselves_and_our_parents_are_refused() {
        assert_eq!(
            may_stop(&target(0, 501, "x"), &me()),
            Err(Reason::System(0))
        );
        assert_eq!(
            may_stop(&target(1, 501, "x"), &me()),
            Err(Reason::System(1))
        );
        assert_eq!(
            may_stop(&target(-5, 501, "x"), &me()),
            Err(Reason::System(-5)),
            "a group"
        );
        assert_eq!(
            may_stop(&target(i32::MIN, 501, "x"), &me()),
            Err(Reason::System(i32::MIN))
        );
        assert_eq!(
            may_stop(&target(500, 501, "toolcrab"), &me()),
            Err(Reason::Ourselves)
        );
        assert_eq!(
            may_stop(&target(400, 501, "zsh"), &me()),
            Err(Reason::OurParent)
        );
        assert_eq!(
            may_stop(&target(300, 501, "Terminal"), &me()),
            Err(Reason::OurParent)
        );
        assert_eq!(
            may_stop(&target(2, 501, "x"), &me()),
            Ok(()),
            "the first ordinary pid"
        );
        assert_eq!(
            may_stop(&target(501, 501, "x"), &me()),
            Ok(()),
            "next to our pid"
        );
        for pid in [299, 301, 399, 401, 499, i32::MAX] {
            assert_eq!(may_stop(&target(pid, 501, "x"), &me()), Ok(()), "{pid}");
        }
    }

    #[test]
    fn a_parent_is_known_by_its_pid_and_its_start_time() {
        for (pid, started_us, expected) in [
            (400, 1_400, Err(Reason::OurParent)),
            (400, 1_399, Ok(())),
            (400, 1_401, Ok(())),
            (400, 1_300, Ok(())),
            (300, 1_300, Err(Reason::OurParent)),
            (401, 1_400, Ok(())),
        ] {
            let run = Target {
                started_us,
                ..target(pid, 501, "zsh")
            };
            assert_eq!(may_stop(&run, &me()), expected, "{pid} at {started_us}");
        }
    }

    #[test]
    fn another_users_process_is_refused() {
        for uid in [0, 500, 502, u32::MAX] {
            assert_eq!(
                may_stop(&target(77, uid, "node"), &me()),
                Err(Reason::NotYours),
                "{uid}"
            );
        }
        assert_eq!(may_stop(&target(77, 501, "node"), &me()), Ok(()));
    }

    #[test]
    fn protected_names_are_refused_by_exact_name() {
        for &name in toolcrab_platform::os_words::MACOS.session_critical {
            assert_eq!(
                may_stop(&target(77, 501, name), &me()),
                Err(Reason::Protected(name.into()))
            );
        }
        assert_eq!(
            may_stop(&target(77, 501, "finder"), &me()),
            Ok(()),
            "case matters"
        );
        assert_eq!(may_stop(&target(77, 501, "Finder Helper"), &me()), Ok(()));
        assert!(
            Reason::Protected("Dock".into())
                .to_string()
                .contains("Dock")
        );
    }

    #[test]
    fn the_names_a_linux_session_needs_are_refused_where_the_backend_lists_them() {
        let linux = Me {
            protected: toolcrab_platform::os_words::LINUX.session_critical,
            ..me()
        };
        for name in [
            "gnome-shell",
            "kwin_wayland",
            "plasmashell",
            "Xwayland",
            "pipewire",
        ] {
            assert_eq!(
                may_stop(&target(77, 501, name), &linux),
                Err(Reason::Protected(name.into())),
                "{name}"
            );
        }
        assert_eq!(may_stop(&target(77, 501, "Finder"), &linux), Ok(()));
        assert_eq!(may_stop(&target(77, 501, "node"), &linux), Ok(()));
        assert_eq!(
            may_stop(&target(77, 501, "gnome-shell"), &me()),
            Ok(()),
            "each OS its own names"
        );
    }

    #[test]
    fn the_first_refusal_in_order_wins() {
        let root_launchd = target(1, 0, "launchd");
        assert_eq!(may_stop(&root_launchd, &me()), Err(Reason::System(1)));
        let other_parent = target(400, 0, "login");
        assert_eq!(may_stop(&other_parent, &me()), Err(Reason::OurParent));
    }

    fn listening(port: u16, pid: i32) -> Port {
        Port {
            port,
            addresses: vec!["*".into()],
            pid,
            name: "node".into(),
            started_us: 1_000 + i64::from(pid),
            cwd: None,
        }
    }

    #[test]
    fn a_port_names_its_only_listener() {
        let ports = [
            listening(3000, 11),
            listening(3000, 11),
            listening(4000, 12),
        ];
        assert_eq!(
            listener_on(&ports, 3000, None),
            Ok((11, 1_011)),
            "IPv4 and IPv6 of one process"
        );
        assert_eq!(listener_on(&ports, 3000, Some(11)), Ok((11, 1_011)));
        assert!(
            listener_on(&ports, 3000, Some(12))
                .unwrap_err()
                .contains("pid 12")
        );
    }

    #[test]
    fn a_port_without_listeners_or_with_several_needs_more() {
        let ports = [listening(8080, 21), listening(8080, 20)];
        assert!(
            listener_on(&ports, 9999, None)
                .unwrap_err()
                .contains("port 9999")
        );
        assert!(listener_on(&[], 0, None).is_err());
        let several = listener_on(&ports, 8080, None).unwrap_err();
        assert!(several.contains("pids 20, 21"), "{several}");
        assert_eq!(listener_on(&ports, 8080, Some(21)), Ok((21, 1_021)));
    }

    /// Records signals; SIGKILL ends the process, SIGTERM only when `ends_on_term`.
    #[derive(Default)]
    struct FakeStopper {
        signals: RefCell<Vec<(i32, bool)>>,
        alive: Cell<bool>,
        ends_on_term: bool,
        refuse: Option<Reason>,
        /// SIGTERM cannot be sent: `Reason::ForceNeeded`, nothing recorded.
        polite_impossible: bool,
    }

    impl Stopper for FakeStopper {
        fn stop(&self, pid: i32, _: Option<i64>, force: bool) -> Result<String, Reason> {
            if let Some(reason) = &self.refuse {
                return Err(reason.clone());
            }
            if self.polite_impossible && !force {
                return Err(Reason::ForceNeeded);
            }
            self.signals.borrow_mut().push((pid, force));
            if force || self.ends_on_term {
                self.alive.set(false);
            }
            Ok("node".into())
        }

        fn alive(&self, _: i32, _: i64) -> bool {
            self.alive.get()
        }
    }

    fn stopper(ends_on_term: bool) -> FakeStopper {
        FakeStopper {
            alive: Cell::new(true),
            ends_on_term,
            ..FakeStopper::default()
        }
    }

    #[test]
    fn a_process_that_ends_on_sigterm_shows_stopped_then_goes() {
        let start = Instant::now();
        let fake = stopper(true);
        let mut flow = StopFlow::ask(123, 9, "node");
        assert_eq!(flow.phase, Phase::Confirm { force: false });
        assert!(!flow.watching());
        flow.confirm(start, &fake);
        assert_eq!(*fake.signals.borrow(), [(123, false)]);
        assert!(flow.watching());
        flow.tick(start + Duration::from_millis(250), &fake);
        let at = start + Duration::from_millis(250);
        assert_eq!(flow.phase, Phase::Stopped { at });
        assert!(!flow.finished(at + STOPPED_SHOWN - Duration::from_millis(1)));
        assert!(flow.finished(at + STOPPED_SHOWN));
    }

    #[test]
    fn force_is_offered_exactly_at_three_seconds_and_asks_again() {
        let start = Instant::now();
        let fake = stopper(false);
        let mut flow = StopFlow::ask(123, 9, "node");
        flow.confirm(start, &fake);
        flow.tick(start + FORCE_AFTER - Duration::from_millis(1), &fake);
        assert!(matches!(flow.phase, Phase::Waiting { force: false, .. }));
        flow.tick(start + FORCE_AFTER, &fake);
        assert_eq!(flow.phase, Phase::StillRunning(None));
        flow.offer_force();
        assert_eq!(flow.phase, Phase::Confirm { force: true });
        let later = start + Duration::from_secs(5);
        flow.confirm(later, &fake);
        assert_eq!(*fake.signals.borrow(), [(123, false), (123, true)]);
        flow.tick(later, &fake);
        assert_eq!(flow.phase, Phase::Stopped { at: later });
    }

    #[test]
    fn a_process_that_ends_while_force_is_offered_shows_stopped() {
        let start = Instant::now();
        let fake = stopper(false);
        let mut flow = StopFlow::ask(1234, 9, "node");
        flow.confirm(start, &fake);
        flow.tick(start + FORCE_AFTER, &fake);
        fake.alive.set(false);
        flow.tick(start + Duration::from_secs(4), &fake);
        assert!(matches!(flow.phase, Phase::Stopped { .. }));
        assert_eq!(fake.signals.borrow().len(), 1, "no SIGKILL");
    }

    #[test]
    fn a_refusal_or_a_survivor_of_sigkill_ends_in_an_error() {
        let start = Instant::now();
        let refused = FakeStopper {
            refuse: Some(Reason::Ended),
            ..stopper(false)
        };
        let mut flow = StopFlow::ask(5, 9, "node");
        flow.confirm(start, &refused);
        assert_eq!(flow.phase, Phase::Failed(Reason::Ended));
        assert!(refused.signals.borrow().is_empty());

        let stubborn = FakeStopper {
            alive: Cell::new(true),
            ..FakeStopper::default()
        };
        let mut flow = StopFlow {
            phase: Phase::Confirm { force: true },
            ..StopFlow::ask(5, 9, "node")
        };
        flow.confirm(start, &stubborn);
        stubborn.alive.set(true);
        flow.tick(start + FORCE_AFTER, &stubborn);
        assert_eq!(flow.phase, Phase::Failed(Reason::SurvivedForce));
    }

    #[test]
    fn a_polite_stop_that_cannot_be_sent_offers_force_at_once_and_waits_for_the_click() {
        let start = Instant::now();
        let fake = FakeStopper {
            polite_impossible: true,
            ..stopper(false)
        };
        let mut flow = StopFlow::ask(123, 9, "node");
        flow.confirm(start, &fake);
        assert_eq!(flow.phase, Phase::StillRunning(Some(Reason::ForceNeeded)));
        assert!(fake.signals.borrow().is_empty());
        flow.tick(start + Duration::from_secs(60), &fake);
        assert_eq!(
            flow.phase,
            Phase::StillRunning(Some(Reason::ForceNeeded)),
            "never forced by itself"
        );
        assert!(fake.signals.borrow().is_empty());
        flow.offer_force();
        assert_eq!(flow.phase, Phase::Confirm { force: true });
        assert!(
            fake.signals.borrow().is_empty(),
            "the force has its own confirm"
        );
        flow.confirm(start, &fake);
        assert_eq!(*fake.signals.borrow(), [(123, true)]);
        flow.tick(start, &fake);
        assert_eq!(flow.phase, Phase::Stopped { at: start });
    }

    #[test]
    fn a_process_that_ends_while_force_is_offered_for_lack_of_a_polite_stop_shows_stopped() {
        let start = Instant::now();
        let fake = FakeStopper {
            polite_impossible: true,
            ..stopper(false)
        };
        let mut flow = StopFlow::ask(123, 9, "node");
        flow.confirm(start, &fake);
        assert!(flow.watching());
        fake.alive.set(false);
        flow.tick(start + Duration::from_millis(1), &fake);
        assert!(matches!(flow.phase, Phase::Stopped { .. }));
        assert!(fake.signals.borrow().is_empty());
    }

    #[test]
    fn a_polite_stop_that_was_sent_and_ended_it_never_offers_force() {
        let start = Instant::now();
        let fake = stopper(true);
        let mut flow = StopFlow::ask(123, 9, "node");
        flow.confirm(start, &fake);
        flow.tick(start + FORCE_AFTER, &fake);
        assert_eq!(
            flow.phase,
            Phase::Stopped {
                at: start + FORCE_AFTER
            }
        );
        flow.offer_force();
        assert_eq!(
            flow.phase,
            Phase::Stopped {
                at: start + FORCE_AFTER
            }
        );
    }

    #[test]
    fn a_polite_stop_that_failed_for_another_reason_ends_in_an_error_without_force() {
        let failed = Reason::Failed(Fault::other("Access is denied."));
        let fake = FakeStopper {
            refuse: Some(failed.clone()),
            ..stopper(false)
        };
        let mut flow = StopFlow::ask(123, 9, "node");
        flow.confirm(Instant::now(), &fake);
        assert_eq!(flow.phase, Phase::Failed(failed.clone()));
        flow.offer_force();
        assert_eq!(flow.phase, Phase::Failed(failed));
        assert!(fake.signals.borrow().is_empty());
    }

    #[test]
    fn a_force_stop_that_reports_force_needed_fails_instead_of_asking_again() {
        let fake = FakeStopper {
            refuse: Some(Reason::ForceNeeded),
            ..stopper(false)
        };
        let mut flow = StopFlow {
            phase: Phase::Confirm { force: true },
            ..StopFlow::ask(123, 9, "node")
        };
        flow.confirm(Instant::now(), &fake);
        assert_eq!(flow.phase, Phase::Failed(Reason::ForceNeeded));
    }

    #[test]
    fn confirming_twice_or_ticking_a_question_does_nothing() {
        let start = Instant::now();
        let fake = stopper(false);
        let mut flow = StopFlow::ask(5, 9, "node");
        flow.tick(start + Duration::from_secs(10), &fake);
        assert_eq!(flow.phase, Phase::Confirm { force: false });
        flow.offer_force();
        assert_eq!(
            flow.phase,
            Phase::Confirm { force: false },
            "no force before SIGTERM"
        );
        flow.confirm(start, &fake);
        flow.confirm(start, &fake);
        assert_eq!(fake.signals.borrow().len(), 1);
    }

    #[test]
    fn running_as_root_lifts_no_other_protection() {
        let root = Me { uid: 0, ..me() };
        assert_eq!(may_stop(&target(77, 0, "node"), &root), Ok(()));
        assert_eq!(
            may_stop(&target(77, 501, "node"), &root),
            Err(Reason::NotYours)
        );
        assert_eq!(
            may_stop(&target(1, 0, "launchd"), &root),
            Err(Reason::System(1))
        );
        assert_eq!(
            may_stop(&target(77, 0, "WindowServer"), &root),
            Err(Reason::Protected("WindowServer".into()))
        );
    }

    /// Runs forever and records which run each call named.
    #[derive(Default)]
    struct RunRecorder {
        stopped: RefCell<Vec<(i32, Option<i64>, bool)>>,
        looked_at: RefCell<Vec<(i32, i64)>>,
    }

    impl Stopper for RunRecorder {
        fn stop(&self, pid: i32, started_us: Option<i64>, force: bool) -> Result<String, Reason> {
            self.stopped.borrow_mut().push((pid, started_us, force));
            Ok("node".into())
        }

        fn alive(&self, pid: i32, started_us: i64) -> bool {
            self.looked_at.borrow_mut().push((pid, started_us));
            true
        }
    }

    #[test]
    fn both_signals_and_every_look_name_the_run_that_was_asked_about() {
        let start = Instant::now();
        let fake = RunRecorder::default();
        let mut flow = StopFlow::ask(123, 9, "node");
        flow.confirm(start, &fake);
        flow.tick(start + FORCE_AFTER, &fake);
        flow.tick(start + FORCE_AFTER, &fake);
        flow.offer_force();
        flow.confirm(start + FORCE_AFTER, &fake);
        assert_eq!(
            *fake.stopped.borrow(),
            [(123, Some(9), false), (123, Some(9), true)],
            "a new process with the same pid is not stopped"
        );
        assert_eq!(*fake.looked_at.borrow(), [(123, 9), (123, 9)]);
    }

    #[test]
    fn the_wait_after_a_force_stop_starts_at_the_force_stop() {
        let start = Instant::now();
        let fake = RunRecorder::default();
        let mut flow = StopFlow::ask(123, 9, "node");
        flow.confirm(start, &fake);
        flow.tick(start + FORCE_AFTER, &fake);
        flow.offer_force();
        let forced = start + Duration::from_secs(10);
        flow.confirm(forced, &fake);
        let waiting = Phase::Waiting {
            force: true,
            since: forced,
        };
        assert_eq!(flow.phase, waiting);
        flow.tick(start, &fake);
        assert_eq!(flow.phase, waiting, "a clock reading from before");
        flow.tick(forced + FORCE_AFTER - Duration::from_millis(1), &fake);
        assert_eq!(flow.phase, waiting);
        flow.tick(forced + FORCE_AFTER, &fake);
        assert_eq!(flow.phase, Phase::Failed(Reason::SurvivedForce));
        assert!(!flow.watching(), "nothing more to look at");
    }

    #[test]
    fn only_a_stopped_row_goes_and_later_looks_do_not_keep_it() {
        let start = Instant::now();
        let much_later = start + Duration::from_secs(3600);
        for phase in [
            Phase::Confirm { force: false },
            Phase::Confirm { force: true },
            Phase::Waiting {
                force: true,
                since: start,
            },
            Phase::StillRunning(None),
            Phase::Failed(Reason::Ended),
        ] {
            let flow = StopFlow {
                phase,
                ..StopFlow::ask(5, 9, "node")
            };
            assert!(!flow.finished(much_later), "{:?}", flow.phase);
        }
        let mut stopped = StopFlow {
            phase: Phase::Stopped { at: start },
            ..StopFlow::ask(5, 9, "node")
        };
        let ended = FakeStopper::default();
        stopped.tick(start + STOPPED_SHOWN, &ended);
        assert_eq!(stopped.phase, Phase::Stopped { at: start });
        assert!(stopped.finished(start + STOPPED_SHOWN));
    }

    #[test]
    fn a_process_is_not_named_for_a_neighbouring_port() {
        let ports = [
            listening(2999, 10),
            listening(3000, 11),
            listening(3001, 12),
        ];
        assert_eq!(listener_on(&ports, 3000, None), Ok((11, 1_011)));
        assert!(listener_on(&ports, 3000, Some(10)).is_err());
        assert!(listener_on(&ports, 3002, Some(12)).is_err());
    }
}
