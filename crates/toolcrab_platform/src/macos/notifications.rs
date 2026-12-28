//! The permission to post notifications, through `UNUserNotificationCenter` (looked up at run
//! time: gpui links the UserNotifications framework into the app).

use std::sync::{Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{class, msg_send};
use objc2_foundation::NSError;

use crate::{NotificationAnswer, Permission};

/// `UNAuthorizationOptionSound | UNAuthorizationOptionAlert`, what gpui asks for.
const ALERT_AND_SOUND: usize = 2 | 4;

/// Asks for the permission and gives `answer` whether notifications are allowed and the
/// system's error, if any, on any thread: at once once the user has answered, else after the
/// system's prompt. Outside an app bundle, where the center cannot be used, it answers true and
/// asks nothing.
pub(crate) fn request_notifications(answer: NotificationAnswer) {
    let Some(center_class) = AnyClass::get(c"UNUserNotificationCenter") else {
        return answer(true, None);
    };
    if !in_app_bundle() {
        return answer(true, None);
    }
    let answer = Mutex::new(Some(answer));
    let completion = RcBlock::new(move |granted: Bool, error: *mut NSError| {
        // SAFETY: when not null, the center passes a valid error for the duration of the handler.
        let reason =
            unsafe { error.as_ref() }.map(|error| error.localizedDescription().to_string());
        let taken = answer.lock().ok().and_then(|mut answer| answer.take());
        if let Some(answer) = taken {
            answer(granted.as_bool(), reason);
        }
    });
    // SAFETY: class and instance methods of UNUserNotificationCenter, which copies the block.
    unsafe {
        let center: *mut AnyObject = msg_send![center_class, currentNotificationCenter];
        let _: () = msg_send![
            center,
            requestAuthorizationWithOptions: ALERT_AND_SOUND,
            completionHandler: &*completion,
        ];
    }
}

/// No `UNAuthorizationStatus` read yet, or none to read outside an app bundle.
const UNKNOWN: isize = -1;

/// How long a read may go unanswered before another may start, and how long an answer stays
/// fresh for [`notifications_within`].
const STALE: Duration = Duration::from_secs(5);

/// The reads of `UNAuthorizationStatus`: the one in flight that [`Reads::start`] let go, and the
/// answer of the latest-started read that answered.
struct Reads {
    /// When the read in flight started.
    reading: Option<Instant>,
    /// When the read whose answer `status` holds started.
    answered: Option<Instant>,
    /// When `status` was received.
    received: Option<Instant>,
    status: isize,
}

impl Reads {
    /// Whether a read starting `now` may go, marking it in flight: not while another one is,
    /// unless that one went [`STALE`].
    fn start(&mut self, now: Instant) -> bool {
        if self
            .reading
            .is_some_and(|started| now.saturating_duration_since(started) < STALE)
        {
            return false;
        }
        self.reading = Some(now);
        true
    }

    /// The answer `status`, received at `received`, of the read that started at `started`. A
    /// read overtaken by a later one neither frees that one's place nor overwrites a newer answer.
    fn answer(&mut self, started: Instant, status: isize, received: Instant) {
        if self.reading == Some(started) {
            self.reading = None;
        }
        if self.answered.is_none_or(|newest| started >= newest) {
            self.answered = Some(started);
            self.received = Some(received);
            self.status = status;
        }
    }

    /// `status` if it was received less than [`STALE`] before `now`.
    fn fresh(&self, now: Instant) -> Option<isize> {
        self.received
            .is_some_and(|received| now.saturating_duration_since(received) < STALE)
            .then_some(self.status)
    }
}

static READS: Mutex<Reads> = Mutex::new(Reads {
    reading: None,
    answered: None,
    received: None,
    status: UNKNOWN,
});

fn reads() -> MutexGuard<'static, Reads> {
    lock(&READS)
}

fn lock(reads: &Mutex<Reads>) -> MutexGuard<'_, Reads> {
    reads
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `UNAuthorizationStatus` as a permission: not determined can still be asked; denied cannot;
/// authorized, provisional and ephemeral let notifications show.
fn permission(status: isize) -> Permission {
    match status {
        0 => Permission::Missing { can_request: true },
        1 => Permission::Missing { can_request: false },
        2..=4 => Permission::Granted,
        _ => Permission::NotNeeded,
    }
}

/// The permission as last read, starting a fresh read for a later call: the center answers
/// asynchronously. [`Permission::NotNeeded`] until the first answer.
pub(crate) fn notifications() -> Permission {
    let now = Instant::now();
    // Started with the lock released: outside an app bundle the answer comes at once.
    let (start, status) = {
        let mut reads = reads();
        (reads.start(now), reads.status)
    };
    if start {
        read_status(Box::new(move |status| {
            reads().answer(now, status, Instant::now())
        }));
    }
    permission(status)
}

/// The permission now: an answer received within [`STALE`] returns at once, else a fresh read is
/// waited for up to `timeout`, falling back to the last answer, [`Permission::NotNeeded`] when
/// none came yet.
pub(crate) fn notifications_within(timeout: Duration) -> Permission {
    permission(status_within(&READS, timeout, read_status))
}

/// The status in `reads` while fresh, else the answer of a new `read` within `timeout`, else
/// the status in `reads`. The lock is not held across `read` or the wait.
fn status_within(
    reads: &'static Mutex<Reads>,
    timeout: Duration,
    read: impl FnOnce(Box<dyn FnOnce(isize) + Send>),
) -> isize {
    let started = Instant::now();
    if let Some(status) = lock(reads).fresh(started) {
        return status;
    }
    let (sender, answer) = mpsc::channel();
    read(Box::new(move |status| {
        lock(reads).answer(started, status, Instant::now());
        let _ = sender.send(status);
    }));
    answer
        .recv_timeout(timeout)
        .unwrap_or_else(|_| lock(reads).status)
}

/// Reads the `UNAuthorizationStatus` and gives it to `done` on any thread; [`UNKNOWN`] at once
/// outside an app bundle.
fn read_status(done: Box<dyn FnOnce(isize) + Send>) {
    let Some(center_class) = AnyClass::get(c"UNUserNotificationCenter") else {
        return done(UNKNOWN);
    };
    if !in_app_bundle() {
        return done(UNKNOWN);
    }
    let done = Mutex::new(Some(done));
    let completion = RcBlock::new(move |settings: *mut AnyObject| {
        // SAFETY: when not null, the center passes valid UNNotificationSettings for the duration
        // of the handler.
        let status = unsafe { settings.as_ref() }.map_or(UNKNOWN, |settings| unsafe {
            msg_send![settings, authorizationStatus]
        });
        let taken = done.lock().ok().and_then(|mut done| done.take());
        if let Some(done) = taken {
            done(status);
        }
    });
    // SAFETY: class and instance methods of UNUserNotificationCenter, which copies the block.
    unsafe {
        let center: *mut AnyObject = msg_send![center_class, currentNotificationCenter];
        let _: () = msg_send![
            center,
            getNotificationSettingsWithCompletionHandler: &*completion,
        ];
    }
}

/// Whether the process runs from an app bundle: `UNUserNotificationCenter` aborts the process
/// otherwise (gpui's own guard).
fn in_app_bundle() -> bool {
    // SAFETY: class and instance methods of NSBundle, returning an object or nil.
    unsafe {
        let bundle: *mut AnyObject = msg_send![class!(NSBundle), mainBundle];
        let id: *mut AnyObject = msg_send![bundle, bundleIdentifier];
        !id.is_null()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn outside_an_app_bundle_it_answers_allowed_at_once_and_asks_nothing() {
        assert!(!super::in_app_bundle(), "a test runs outside a bundle");
        let (sender, answers) = std::sync::mpsc::channel();
        super::request_notifications(Box::new(move |allowed, error| {
            sender.send((allowed, error)).unwrap()
        }));
        assert_eq!(answers.try_recv(), Ok((true, None)));
    }

    #[test]
    fn outside_an_app_bundle_the_permission_reads_as_not_needed_without_waiting() {
        use crate::Permission;
        let start = std::time::Instant::now();
        assert_eq!(
            super::notifications_within(std::time::Duration::from_secs(5)),
            Permission::NotNeeded
        );
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(super::notifications(), Permission::NotNeeded);
    }

    fn fresh() -> super::Reads {
        super::Reads {
            reading: None,
            answered: None,
            received: None,
            status: super::UNKNOWN,
        }
    }

    #[test]
    fn a_read_that_never_answers_holds_the_next_only_until_it_goes_stale() {
        use super::STALE;
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut reads = fresh();
        assert!(reads.start(t0), "the first read");
        assert!(!reads.start(t0), "one at a time");
        assert!(!reads.start(t0 + STALE - ms(1)), "just under: still waits");
        assert!(reads.start(t0 + STALE), "stale: another goes");
        let t1 = t0 + STALE;
        assert!(!reads.start(t1 + ms(1)), "the new one is in flight");

        reads.answer(t0, 1, t1);
        assert_eq!(reads.status, 1, "a late answer is still an answer");
        assert!(
            !reads.start(t1 + ms(2)),
            "the old read's answer does not free the new one's place"
        );
        reads.answer(t1, 2, t1 + ms(2));
        assert_eq!(reads.status, 2);
        assert!(reads.start(t1 + ms(3)), "answered: the next goes at once");

        let t2 = t1 + ms(3);
        reads.answer(t2, 0, t2);
        reads.answer(t0, 1, t2 + ms(1));
        assert_eq!(
            reads.status, 0,
            "an older answer does not overwrite a newer one"
        );
        assert_eq!(reads.received, Some(t2), "nor its receipt time");
        assert!(reads.start(t2), "the clock may read the same instant again");
    }

    #[test]
    fn an_answer_stays_fresh_only_until_it_goes_stale() {
        use super::STALE;
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut reads = fresh();
        assert_eq!(reads.fresh(t0), None, "no answer yet");
        reads.answer(t0, 2, t0 + ms(10));
        let received = t0 + ms(10);
        assert_eq!(reads.fresh(received), Some(2), "just received");
        assert_eq!(reads.fresh(received + STALE - ms(1)), Some(2), "just under");
        assert_eq!(reads.fresh(received + STALE), None, "stale");
        assert_eq!(reads.fresh(t0), Some(2), "a clock behind the receipt");
        reads.answer(t0 + STALE, 1, received + STALE);
        assert_eq!(reads.fresh(received + STALE), Some(1), "a new answer");
    }

    type Done = Box<dyn FnOnce(isize) + Send>;

    /// Reads holding `status`, received `age` ago, or no answer when `age` is `None`.
    fn cached(
        status: isize,
        age: Option<std::time::Duration>,
    ) -> &'static std::sync::Mutex<super::Reads> {
        let mut reads = fresh();
        if let Some(age) = age {
            let received = std::time::Instant::now().checked_sub(age).unwrap();
            reads.answer(received, status, received);
        }
        Box::leak(Box::new(std::sync::Mutex::new(reads)))
    }

    #[test]
    fn a_fresh_answer_returns_at_once_without_a_read() {
        use std::time::Duration;
        let reads = cached(2, Some(Duration::ZERO));
        let status = super::status_within(reads, Duration::from_secs(5), |_: Done| {
            panic!("no read while the answer is fresh")
        });
        assert_eq!(status, 2);
    }

    #[test]
    fn a_stale_answer_waits_for_the_new_one() {
        use std::time::{Duration, Instant};
        let reads = cached(2, Some(super::STALE));
        let start = Instant::now();
        let status = super::status_within(reads, Duration::from_secs(5), |done: Done| {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                done(1);
            });
        });
        assert_eq!(status, 1, "the user switched them off");
        assert!(start.elapsed() >= Duration::from_millis(50), "it waited");
        assert_eq!(
            reads.lock().unwrap().fresh(Instant::now()),
            Some(1),
            "and cached it"
        );
    }

    #[test]
    fn a_stale_answer_stands_when_no_new_one_comes_in_time() {
        use std::time::{Duration, Instant};
        let reads = cached(2, Some(super::STALE * 100));
        let start = Instant::now();
        let status =
            super::status_within(reads, Duration::from_millis(50), std::mem::forget::<Done>);
        assert_eq!(status, 2);
        assert!(
            start.elapsed() >= Duration::from_millis(50),
            "bounded by the timeout"
        );
    }

    #[test]
    fn no_answer_at_all_reads_as_unknown_after_the_timeout() {
        use std::time::{Duration, Instant};
        let reads = cached(2, None);
        let start = Instant::now();
        let status =
            super::status_within(reads, Duration::from_millis(50), std::mem::forget::<Done>);
        assert_eq!(status, super::UNKNOWN);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn each_authorization_status_maps_to_a_permission() {
        use crate::Permission;
        for (status, want) in [
            (-1, Permission::NotNeeded),
            (0, Permission::Missing { can_request: true }),
            (1, Permission::Missing { can_request: false }),
            (2, Permission::Granted),
            (3, Permission::Granted),
            (4, Permission::Granted),
            (5, Permission::NotNeeded),
        ] {
            assert_eq!(super::permission(status), want, "{status}");
        }
    }
}
