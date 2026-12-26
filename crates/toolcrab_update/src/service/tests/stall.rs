//! Downloads whose network hangs until the test frees it.

use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::*;

/// The request that hangs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hang {
    /// The release list: a check, which no cancel ends.
    List,
    /// The answer to `SHA256SUMS`.
    Sums,
    /// The answer to the file.
    Connect,
    /// The file's bytes from this one on.
    Body(usize),
}

/// A hang, deaf to a cancel.
pub struct Stall {
    pub at: Hang,
    /// Told when the hang starts; gone once the request has ended.
    reached: Sender<()>,
    /// A message lets the request go on, a closed channel breaks it.
    free: Receiver<()>,
}

impl Stall {
    pub fn hang(&self) -> Result<(), String> {
        let _ = self.reached.send(());
        self.free.recv().map_err(|_| "timed out".to_string())
    }
}

/// Longer than any step that does not hang; a hang lasts until the test ends it.
const SOON: Duration = Duration::from_secs(5);
const LEN: usize = 100_000;
const HANGS: [Hang; 4] = [Hang::Sums, Hang::Connect, Hang::Body(0), Hang::Body(30_000)];

/// A service on its own thread whose download (for `Hang::List`: check) hangs.
struct Hung {
    rig: Rig,
    worker: Option<Worker>,
    thread: JoinHandle<()>,
    reached: Receiver<()>,
    free: Option<Sender<()>>,
}

impl Hung {
    /// Returns once the request hangs `at`; `part` bytes of the file are there from before.
    fn new(at: Hang, part: usize) -> Self {
        let rig = Rig::new(windows());
        let file = data(LEN, 5);
        rig.serve("v1.1.0", &file, None);
        let (reached_tx, reached) = mpsc::channel();
        let (free, free_rx) = mpsc::channel();
        let mut core = rig.core_with(Box::new(RealishSystem(FakeSystem(rig.world.clone()))));
        if part > 0 {
            fs::create_dir_all(&rig.world.updates).unwrap();
            fs::write(part_file(&rig), &file[..part]).unwrap();
        }
        core.request(Request::CheckNow);
        assert_eq!(rig.state(), available("1.1.0"));
        *lock(&rig.net.stall) = Some(Stall {
            at,
            reached: reached_tx,
            free: free_rx,
        });
        let (sender, messages) = mpsc::channel();
        let worker = Worker {
            sender,
            cancel: rig.cancel.clone(),
            shared: rig.shared.clone(),
        };
        let thread = thread::spawn(move || run(core, &messages));
        worker.request(match at {
            Hang::List => Request::CheckNow,
            _ => Request::Install,
        });
        reached.recv_timeout(SOON).expect("the request hangs");
        match at {
            Hang::List => assert_eq!(rig.state(), State::Checking { asked: true }),
            _ => assert!(matches!(rig.state(), State::Downloading { .. }), "{at:?}"),
        }
        Self {
            rig,
            worker: Some(worker),
            thread,
            reached,
            free: Some(free),
        }
    }

    fn ask(&self, request: Request) {
        self.worker.as_ref().unwrap().request(request);
    }

    #[track_caller]
    fn until(&self, state: &State) {
        let deadline = Instant::now() + SOON;
        while self.rig.state() != *state {
            assert!(
                Instant::now() < deadline,
                "{:?} instead of {state:?}",
                self.rig.state()
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// The state shows before the part is removed.
    #[track_caller]
    fn until_part_gone(&self) {
        let deadline = Instant::now() + SOON;
        while part_file(&self.rig).exists() {
            assert!(Instant::now() < deadline, "the part is still there");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Returns once every request asked so far is handled and v1.1.0 is only offered.
    #[track_caller]
    fn until_offered_again(&self) {
        let checks = self.rig.net.list_requests();
        self.ask(Request::CheckNow);
        let deadline = Instant::now() + SOON;
        while self.rig.net.list_requests() == checks {
            assert!(Instant::now() < deadline, "{:?}", self.rig.state());
            thread::sleep(Duration::from_millis(2));
        }
        self.until(&available("1.1.0"));
    }

    fn go_on(&self) {
        // Refused when the request has been given up already.
        let _ = self.free.as_ref().unwrap().send(());
    }

    fn break_off(&mut self) {
        self.free = None;
    }

    #[track_caller]
    fn until_request_ended(&self) {
        assert_eq!(
            self.reached.recv_timeout(SOON),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    fn ever(&self, state: &State) -> bool {
        lock(&self.rig.history).contains(state)
    }
}

fn part_file(rig: &Rig) -> PathBuf {
    rig.world
        .updates
        .join("Toolcrab-1.1.0-windows-x64-setup.exe.part")
}

fn failed() -> State {
    State::DownloadFailed {
        version: v("1.1.0"),
    }
}

#[test]
fn a_cancel_while_the_network_hangs_ends_the_download_at_once() {
    for at in HANGS {
        let mut hung = Hung::new(at, 0);
        hung.ask(Request::Cancel);
        hung.until(&available("1.1.0"));
        hung.until_part_gone();

        hung.break_off();
        hung.until_request_ended();
        hung.ask(Request::Install);
        hung.until(&ready("1.1.0"));
        assert!(!hung.ever(&failed()), "{at:?}: the late error is not shown");
        assert_eq!(hung.rig.status().error, None);
        assert_eq!(
            hung.rig.net.gets().last(),
            Some(&(hung.rig.asset_url("v1.1.0"), None)),
            "{at:?}: from the start"
        );
    }
}

#[test]
fn a_cancel_drops_the_part_of_an_earlier_download_wherever_it_hangs() {
    for at in [Hang::Sums, Hang::Connect, Hang::Body(50_000)] {
        let hung = Hung::new(at, 40_000);
        assert!(part_file(&hung.rig).exists(), "{at:?}");
        hung.ask(Request::Cancel);
        hung.until(&available("1.1.0"));
        hung.until_part_gone();
    }
}

#[test]
fn a_cancel_just_before_the_network_goes_on_is_still_a_cancel() {
    // With the whole file on disk the server has no more bytes: nothing is read after it.
    for (at, part) in [
        (Hang::Sums, 0),
        (Hang::Connect, 0),
        (Hang::Connect, LEN),
        (Hang::Body(30_000), 0),
        (Hang::Body(LEN - 1), 0),
    ] {
        let hung = Hung::new(at, part);
        hung.ask(Request::Cancel);
        hung.go_on();
        hung.until(&available("1.1.0"));
        hung.until_request_ended();
        assert!(!hung.ever(&ready("1.1.0")), "{at:?} {part}");
        assert!(!hung.ever(&failed()), "{at:?} {part}");
    }
}

#[test]
fn a_cancel_just_before_the_network_gives_up_is_no_failure() {
    for at in HANGS {
        let mut hung = Hung::new(at, 0);
        hung.ask(Request::Cancel);
        hung.break_off();
        hung.until(&available("1.1.0"));
        hung.until_request_ended();
        assert!(!hung.ever(&failed()), "{at:?}");
        assert_eq!(hung.rig.status().error, None, "{at:?}");
        hung.until_part_gone();
    }
}

#[test]
fn without_a_cancel_a_hang_lasts_until_the_network_gives_up() {
    for at in HANGS {
        let mut hung = Hung::new(at, 0);
        thread::sleep(Duration::from_millis(200));
        assert!(
            matches!(hung.rig.state(), State::Downloading { .. }),
            "{at:?}: no time limit of its own"
        );
        hung.break_off();
        hung.until(&failed());
        assert_eq!(hung.rig.status().error, Some(Failure::Offline), "{at:?}");
        if let Hang::Body(kept) = at {
            let part = fs::metadata(part_file(&hung.rig)).unwrap().len();
            assert_eq!(part, kept as u64, "kept for a resume");
        }
    }
}

#[test]
fn without_a_cancel_a_hang_that_ends_well_is_a_download() {
    for at in HANGS {
        let hung = Hung::new(at, 0);
        thread::sleep(Duration::from_millis(100));
        hung.go_on();
        hung.until(&ready("1.1.0"));
        assert!(!hung.ever(&failed()), "{at:?}");
    }
}

#[test]
fn a_second_cancel_changes_nothing_and_does_not_stop_the_next_download() {
    let hung = Hung::new(Hang::Body(30_000), 0);
    hung.ask(Request::Cancel);
    hung.ask(Request::Cancel);
    hung.until(&available("1.1.0"));
    hung.ask(Request::Cancel);
    hung.ask(Request::Install);
    hung.until(&ready("1.1.0"));
    assert!(!hung.ever(&failed()));
    let url = hung.rig.asset_url("v1.1.0");
    assert_eq!(hung.rig.net.gets(), [(url.clone(), None), (url, None)]);
}

#[test]
fn the_thread_ends_soon_after_the_worker_is_gone_while_the_network_hangs() {
    for at in HANGS {
        let mut hung = Hung::new(at, 0);
        hung.worker = None;
        let deadline = Instant::now() + SOON;
        while !hung.thread.is_finished() {
            assert!(Instant::now() < deadline, "{at:?}");
            thread::sleep(Duration::from_millis(2));
        }
        assert!(!hung.ever(&failed()), "{at:?}");
    }
}

#[test]
fn the_last_of_the_requests_queued_during_a_check_wins() {
    use Request::{Cancel, Install};
    for (requests, installs) in [
        (&[Cancel, Install, Cancel][..], false),
        (&[Install, Cancel], false),
        (&[Cancel, Cancel, Install, Cancel], false),
        (&[Cancel, Install, Cancel, Install, Cancel], false),
        (&[Install], true),
        (&[Cancel, Install], true),
        (&[Install, Cancel, Install], true),
        (&[Cancel, Install, Cancel, Install], true),
    ] {
        let hung = Hung::new(Hang::List, 0);
        for &request in requests {
            hung.ask(request);
        }
        hung.go_on();
        if !installs {
            hung.until_offered_again();
            assert!(!hung.ever(&ready("1.1.0")), "{requests:?}");
            assert!(
                !hung.rig.cancel.load(Ordering::SeqCst),
                "{requests:?}: an automatic download would be cancelled"
            );
            hung.ask(Install);
        }
        hung.until(&ready("1.1.0"));
        assert!(!hung.ever(&failed()), "{requests:?}");
    }
}

#[test]
fn the_last_of_the_requests_made_during_a_download_wins() {
    use Request::{Cancel, Install};
    for at in HANGS {
        let hung = Hung::new(at, 0);
        for request in [Cancel, Install, Cancel] {
            hung.ask(request);
        }
        hung.until_offered_again();
        assert!(!hung.ever(&ready("1.1.0")), "{at:?}");

        let hung = Hung::new(at, 0);
        for request in [Cancel, Install] {
            hung.ask(request);
        }
        hung.go_on();
        hung.until(&ready("1.1.0"));
        assert!(!hung.ever(&failed()), "{at:?}");
    }
}

#[test]
fn a_cancel_and_an_install_still_queued_start_nothing_once_the_worker_is_gone() {
    let mut hung = Hung::new(Hang::List, 0);
    hung.ask(Request::Cancel);
    hung.ask(Request::Install);
    hung.worker = None;
    hung.go_on();
    let deadline = Instant::now() + SOON;
    while !hung.thread.is_finished() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    assert!(!hung.ever(&ready("1.1.0")));
    assert!(!hung.ever(&failed()));
}
