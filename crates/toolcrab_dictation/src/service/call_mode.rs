//! A `CallMode` whose check can stall (a sound server that hangs) asked on a thread of its
//! own, so the dictation's thread never waits for it.

use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;

use super::{CallMode, Wake, lock};

/// The input asked about last, the last answer and who hears that it changed.
#[derive(Default)]
struct Known {
    /// The input of the latest `on`; the only one the worker asks about.
    asked: Option<String>,
    /// The input checked and the answer.
    answer: Option<(Option<String>, bool)>,
    wake: Option<Wake>,
}

impl Known {
    /// What `on(input)` gives: the last answer for that input; not in call mode when unknown.
    fn on(&self, input: Option<&str>) -> bool {
        self.answer
            .as_ref()
            .is_some_and(|(asked, on)| asked.as_deref() == input && *on)
    }
}

/// `inner` asked aside: `on` gives the last answer at once and rings for a check of the input
/// it was asked about; an answer that changes what `on` gives for that input calls the
/// `on_change` wake. An answer for an input asked about no longer is dropped.
pub struct AskedAside {
    /// The doorbell; one ring waits at most, the worker reads the input when it answers it.
    rings: Option<SyncSender<()>>,
    known: Arc<Mutex<Known>>,
}

impl AskedAside {
    pub fn new(inner: impl CallMode + 'static) -> Self {
        let known = Arc::new(Mutex::new(Known::default()));
        let (rings, inbox) = mpsc::sync_channel::<()>(1);
        let answers = known.clone();
        let spawned = thread::Builder::new()
            .name("toolcrab-dictation-call-mode".into())
            .spawn(move || {
                for () in inbox {
                    let input = lock(&answers).asked.clone();
                    let on = inner.on(input.as_deref());
                    let mut known = lock(&answers);
                    // A newer ask came meanwhile; its ring waits, so it is checked next.
                    if known.asked != input {
                        continue;
                    }
                    let changed = known.on(input.as_deref()) != on;
                    known.answer = Some((input, on));
                    if changed && let Some(wake) = &known.wake {
                        wake();
                    }
                }
            });
        Self {
            rings: spawned.is_ok().then_some(rings),
            known,
        }
    }
}

impl CallMode for AskedAside {
    fn on(&self, input: Option<&str>) -> bool {
        let on = {
            let mut known = lock(&self.known);
            if known.asked.as_deref() != input {
                known.asked = input.map(str::to_owned);
            }
            known.on(input)
        };
        if let Some(rings) = &self.rings {
            let _ = rings.try_send(());
        }
        on
    }

    fn on_change(&mut self, wake: Wake) {
        lock(&self.known).wake = Some(wake);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, Sender};
    use std::time::{Duration, Instant};

    use super::*;

    /// A check that tells which input it was asked about and answers `on` once the test lets
    /// it, one ask per `go`.
    struct Stalled {
        on: Arc<AtomicBool>,
        asked: Sender<Option<String>>,
        go: Mutex<Receiver<()>>,
    }

    impl CallMode for Stalled {
        fn on(&self, input: Option<&str>) -> bool {
            let _ = self.asked.send(input.map(str::to_owned));
            let _ = lock(&self.go).recv();
            self.on.load(Ordering::SeqCst)
        }
    }

    struct Rig {
        aside: AskedAside,
        on: Arc<AtomicBool>,
        /// The inputs the check is asked about, as each ask starts.
        asked: Receiver<Option<String>>,
        go: Sender<()>,
        wakes: Arc<AtomicUsize>,
    }

    impl Rig {
        fn new(on: bool) -> Self {
            let on = Arc::new(AtomicBool::new(on));
            let (go, gate) = mpsc::channel();
            let (asks, asked) = mpsc::channel();
            let mut aside = AskedAside::new(Stalled {
                on: on.clone(),
                asked: asks,
                go: Mutex::new(gate),
            });
            let wakes = Arc::new(AtomicUsize::new(0));
            let woken = wakes.clone();
            aside.on_change(Box::new(move || {
                woken.fetch_add(1, Ordering::SeqCst);
            }));
            Self {
                aside,
                on,
                asked,
                go,
                wakes,
            }
        }

        /// The input of the next ask the check starts.
        fn next_ask(&self) -> Option<String> {
            self.asked
                .recv_timeout(Duration::from_secs(5))
                .expect("the check is asked")
        }

        fn wakes(&self) -> usize {
            self.wakes.load(Ordering::SeqCst)
        }
    }

    fn wait_for(what: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !what() {
            assert!(Instant::now() < deadline, "timed out");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_stalled_check_never_holds_the_caller_and_its_answer_comes_later() {
        let rig = Rig::new(true);
        assert!(!rig.aside.on(Some("mic")), "unknown: not in call mode");
        assert_eq!(rig.next_ask().as_deref(), Some("mic"));
        for _ in 0..4 {
            assert!(!rig.aside.on(Some("mic")), "the check still stalls");
        }
        rig.go.send(()).unwrap();
        // The asks made meanwhile wait as one: the check is asked once more.
        assert_eq!(rig.next_ask().as_deref(), Some("mic"));
        assert_eq!(rig.wakes(), 1);
        assert!(rig.aside.on(Some("mic")));
        rig.go.send(()).unwrap();
        assert_eq!(rig.next_ask().as_deref(), Some("mic"));
        assert_eq!(rig.wakes(), 1, "the same answer again wakes nobody");
        rig.on.store(false, Ordering::SeqCst);
        rig.go.send(()).unwrap();
        wait_for(|| rig.wakes() == 2);
        assert!(!rig.aside.on(Some("mic")));
    }

    #[test]
    fn an_answer_for_an_input_no_longer_asked_about_is_dropped() {
        let rig = Rig::new(true);
        assert!(!rig.aside.on(Some("mic")));
        assert_eq!(rig.next_ask().as_deref(), Some("mic"));
        // The ring of the first of these waits; the others find the bell full.
        assert!(!rig.aside.on(Some("mic")));
        assert!(!rig.aside.on(None));
        assert!(!rig.aside.on(Some("other mic")));
        rig.go.send(()).unwrap();
        assert_eq!(
            rig.next_ask().as_deref(),
            Some("other mic"),
            "the latest input is checked, not the asks queued before it"
        );
        assert_eq!(rig.wakes(), 0, "the answer for \"mic\" was dropped");
        assert!(lock(&rig.aside.known).answer.is_none());
        rig.go.send(()).unwrap();
        wait_for(|| rig.wakes() == 1);
        assert!(rig.aside.on(Some("other mic")));
        assert!(!rig.aside.on(Some("mic")), "an answer for another input");
    }

    #[test]
    fn an_input_asked_about_again_while_its_check_runs_keeps_the_answer() {
        let rig = Rig::new(true);
        assert!(!rig.aside.on(Some("mic")));
        assert_eq!(rig.next_ask().as_deref(), Some("mic"));
        assert!(!rig.aside.on(None));
        assert!(!rig.aside.on(Some("mic")));
        rig.go.send(()).unwrap();
        assert_eq!(rig.next_ask().as_deref(), Some("mic"));
        assert_eq!(rig.wakes(), 1);
        assert!(rig.aside.on(Some("mic")));
        assert!(!rig.aside.on(None), "an answer for another input");
    }

    #[test]
    fn an_answer_that_gives_the_same_wakes_nobody() {
        let rig = Rig::new(false);
        assert!(!rig.aside.on(Some("mic")));
        assert_eq!(rig.next_ask().as_deref(), Some("mic"));
        rig.go.send(()).unwrap();
        wait_for(|| lock(&rig.aside.known).answer.is_some());
        assert!(!rig.aside.on(Some("mic")));
        assert_eq!(rig.wakes(), 0);
    }
}
