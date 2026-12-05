//! A `CallMode` whose check can stall (a sound server that hangs) asked on a thread of its
//! own, so the dictation's thread never waits for it.

use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;

use super::{CallMode, lock};

type Wake = Box<dyn Fn() + Send>;

/// The last answer and who hears that it changed.
#[derive(Default)]
struct Known {
    /// The input asked about and the answer.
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

/// `inner` asked aside: `on` gives the last answer at once and asks again when no ask waits;
/// an answer that changes what `on` gives calls the `on_change` wake.
pub struct AskedAside {
    asks: Option<SyncSender<Option<String>>>,
    known: Arc<Mutex<Known>>,
}

impl AskedAside {
    pub fn new(inner: impl CallMode + 'static) -> Self {
        let known = Arc::new(Mutex::new(Known::default()));
        let (asks, inbox) = mpsc::sync_channel::<Option<String>>(1);
        let answers = known.clone();
        let spawned = thread::Builder::new()
            .name("toolcrab-dictation-call-mode".into())
            .spawn(move || {
                for input in inbox {
                    let on = inner.on(input.as_deref());
                    let mut known = lock(&answers);
                    let changed = known.on(input.as_deref()) != on;
                    known.answer = Some((input, on));
                    if changed && let Some(wake) = &known.wake {
                        wake();
                    }
                }
            });
        Self {
            asks: spawned.is_ok().then_some(asks),
            known,
        }
    }
}

impl CallMode for AskedAside {
    fn on(&self, input: Option<&str>) -> bool {
        if let Some(asks) = &self.asks {
            let _ = asks.try_send(input.map(str::to_owned));
        }
        lock(&self.known).on(input)
    }

    fn on_change(&mut self, wake: Wake) {
        lock(&self.known).wake = Some(wake);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc::Receiver;
    use std::time::{Duration, Instant};

    use super::*;

    /// A check that answers `on` once the test lets it, one ask per `go`.
    struct Stalled {
        on: Arc<AtomicBool>,
        go: Mutex<Receiver<()>>,
    }

    impl CallMode for Stalled {
        fn on(&self, _input: Option<&str>) -> bool {
            let _ = lock(&self.go).recv();
            self.on.load(Ordering::SeqCst)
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
        let on = Arc::new(AtomicBool::new(true));
        let (go, gate) = mpsc::channel();
        let mut aside = AskedAside::new(Stalled {
            on: on.clone(),
            go: Mutex::new(gate),
        });
        let wakes = Arc::new(AtomicUsize::new(0));
        let woken = wakes.clone();
        aside.on_change(Box::new(move || {
            woken.fetch_add(1, Ordering::SeqCst);
        }));
        for _ in 0..5 {
            assert!(!aside.on(Some("mic")), "unknown: not in call mode");
        }
        go.send(()).unwrap();
        wait_for(|| wakes.load(Ordering::SeqCst) == 1);
        assert!(aside.on(Some("mic")));
        assert!(!aside.on(Some("other mic")), "an answer for another input");
        assert!(!aside.on(None));
        // The asks queued meanwhile (at most one waits) answer the same: no wake.
        go.send(()).unwrap();
        go.send(()).unwrap();
        thread::sleep(Duration::from_millis(20));
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        on.store(false, Ordering::SeqCst);
        let _ = aside.on(Some("mic"));
        go.send(()).unwrap();
        wait_for(|| !aside.on(Some("mic")));
        drop(go);
    }

    #[test]
    fn an_answer_that_gives_the_same_wakes_nobody() {
        let (go, gate) = mpsc::channel();
        let mut aside = AskedAside::new(Stalled {
            on: Arc::new(AtomicBool::new(false)),
            go: Mutex::new(gate),
        });
        let wakes = Arc::new(AtomicUsize::new(0));
        let woken = wakes.clone();
        aside.on_change(Box::new(move || {
            woken.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(!aside.on(Some("mic")));
        go.send(()).unwrap();
        wait_for(|| lock(&aside.known).answer.is_some());
        assert!(!aside.on(Some("mic")));
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        drop(go);
    }
}
