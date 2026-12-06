//! The permission to post notifications, through `UNUserNotificationCenter` (looked up at run
//! time: gpui links the UserNotifications framework into the app).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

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

/// The last `UNAuthorizationStatus` read.
static STATUS: AtomicIsize = AtomicIsize::new(UNKNOWN);
static READING: AtomicBool = AtomicBool::new(false);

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
    if !READING.swap(true, Ordering::Relaxed) {
        read_status(Box::new(|status| {
            STATUS.store(status, Ordering::Relaxed);
            READING.store(false, Ordering::Relaxed);
        }));
    }
    permission(STATUS.load(Ordering::Relaxed))
}

/// `notifications`, waiting up to `timeout` for the first answer when none came yet.
pub(crate) fn notifications_within(timeout: Duration) -> Permission {
    if STATUS.load(Ordering::Relaxed) != UNKNOWN {
        return notifications();
    }
    let (sender, answer) = mpsc::channel();
    read_status(Box::new(move |status| {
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
