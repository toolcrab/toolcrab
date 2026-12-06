//! The permission to post notifications, through `UNUserNotificationCenter` (looked up at run
//! time: gpui links the UserNotifications framework into the app).

use std::sync::Mutex;

use block2::RcBlock;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{class, msg_send};
use objc2_foundation::NSError;

use crate::NotificationAnswer;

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
}
