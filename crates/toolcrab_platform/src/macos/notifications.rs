//! The permission to post notifications, through `UNUserNotificationCenter` (looked up at run
//! time: gpui links the UserNotifications framework into the app).

use std::sync::Mutex;
use std::sync::mpsc;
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

/// How long a read may go unanswered before another may start.
const STALE: Duration = Duration::from_secs(5);

/// The reads of `UNAuthorizationStatus`: at most one in flight unless it went `STALE`, and the
/// answer of the latest-started read that answered.
struct Reads {
    /// When the read in flight started.
    reading: Option<Instant>,
    /// When the read whose answer `status` holds started.
    answered: Option<Instant>,
    status: isize,
}

impl Reads {
    /// Whether a read starting `now` may go, marking it in flight.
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

    /// The answer `status` of the read that started at `started`. A read overtaken by a later
    /// one neither frees that one's place nor overwrites a newer answer.
    fn answer(&mut self, started: Instant, status: isize) {
        if self.reading == Some(started) {
            self.reading = None;
        }
        if self.answered.is_none_or(|newest| started >= newest) {
            self.answered = Some(started);
            self.status = status;
        }
    }
}

static READS: Mutex<Reads> = Mutex::new(Reads {
    reading: None,
    answered: None,
    status: UNKNOWN,
});

fn reads() -> std::sync::MutexGuard<'static, Reads> {
    READS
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
/// asynchronously. `NotNeeded` until the first answer.
pub(crate) fn notifications() -> Permission {
    let now = Instant::now();
    // Started with the lock released: outside an app bundle the answer comes at once.
    let (start, status) = {
        let mut reads = reads();
        (reads.start(now), reads.status)
    };
    if start {
        read_status(Box::new(move |status| reads().answer(now, status)));
    }
    permission(status)
}

/// `notifications`, waiting up to `timeout` for the first answer when none came yet; a known
/// answer returns at once.
pub(crate) fn notifications_within(timeout: Duration) -> Permission {
    if reads().status != UNKNOWN {
        return notifications();
    }
    let (sender, answer) = mpsc::channel();
    let started = Instant::now();
    read_status(Box::new(move |status| {
        reads().answer(started, status);
        let _ = sender.send(status);
    }));
    permission(answer.recv_timeout(timeout).unwrap_or(UNKNOWN))
}

/// Reads the `UNAuthorizationStatus` and gives it to `done` on any thread; `UNKNOWN` at once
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

        reads.answer(t0, 1);
        assert_eq!(reads.status, 1, "a late answer is still an answer");
        assert!(
            !reads.start(t1 + ms(2)),
            "the old read's answer does not free the new one's place"
        );
        reads.answer(t1, 2);
        assert_eq!(reads.status, 2);
        assert!(reads.start(t1 + ms(3)), "answered: the next goes at once");

        let t2 = t1 + ms(3);
        reads.answer(t2, 0);
        reads.answer(t0, 1);
        assert_eq!(
            reads.status, 0,
            "an older answer does not overwrite a newer one"
        );
        assert!(reads.start(t2), "the clock may read the same instant again");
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
