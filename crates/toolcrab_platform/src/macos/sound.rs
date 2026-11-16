//! A system sound through `NSSound`. Named sounds are cached by AppKit, so the sound keeps
//! playing after the call returns.

use objc2::rc::autoreleasepool;
use objc2_app_kit::NSSound;
use objc2_foundation::NSString;

pub(crate) fn play_system_sound(name: &str) -> bool {
    autoreleasepool(|_| {
        NSSound::soundNamed(&NSString::from_str(name)).is_some_and(|sound| sound.play())
    })
}
