//! Keeping the computer awake: one power request that requires the display and the system, as
//! `caffeinate -di` on macOS. Windows drops it with Toolcrab's process, also after a crash.

use ::windows::Win32::Foundation::{CloseHandle, HANDLE};
use ::windows::Win32::System::Power::{
    POWER_REQUEST_TYPE, PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired,
    PowerRequestSystemRequired, PowerSetRequest,
};
use ::windows::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
use ::windows::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};
use ::windows::core::PWSTR;
use anyhow::Result;

use crate::{AwakeGuard, Support, Unsupported};

/// Shown by `powercfg /requests`.
const REASON: &str = "Toolcrab keeps the computer awake";
const REQUIRED: [POWER_REQUEST_TYPE; 2] = [PowerRequestDisplayRequired, PowerRequestSystemRequired];

/// Always there, but never in a test build (this crate's tests or feature `test-support`), so
/// no test keeps the user's computer awake.
pub(crate) fn support() -> Support {
    if cfg!(any(test, feature = "test-support")) {
        Support::Absent
    } else {
        Support::Available
    }
}

pub(crate) fn keep_awake() -> Result<Box<dyn AwakeGuard>> {
    if !crate::capabilities().keep_awake.usable() {
        return Err(Unsupported("keeping the machine awake").into());
    }
    let mut reason: Vec<u16> = REASON.encode_utf16().chain([0]).collect();
    let context = REASON_CONTEXT {
        Version: POWER_REQUEST_CONTEXT_VERSION,
        Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
        Reason: REASON_CONTEXT_0 {
            SimpleReasonString: PWSTR(reason.as_mut_ptr()),
        },
    };
    // SAFETY: `context` and the NUL-terminated `reason` it points to outlive the call, which
    // copies the string.
    let request = PowerRequest(unsafe { PowerCreateRequest(&context) }?);
    for kind in REQUIRED {
        // SAFETY: `request.0` is the open power request created above.
        unsafe { PowerSetRequest(request.0, kind) }?;
    }
    Ok(Box::new(PowerGuard(Some(request))))
}

/// An open power request; dropping it clears what it required and closes it.
struct PowerRequest(HANDLE);

// SAFETY: a power request is a kernel object; its handle is not tied to the thread that made it.
unsafe impl Send for PowerRequest {}

impl Drop for PowerRequest {
    fn drop(&mut self) {
        for kind in REQUIRED {
            // SAFETY: `self.0` is open until the `CloseHandle` below; clearing a type that was
            // never set only fails.
            let _ = unsafe { PowerClearRequest(self.0, kind) };
        }
        // SAFETY: `self.0` is open and closed only here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Held until [`AwakeGuard::end`]: nothing else drops a power request while the process lives.
struct PowerGuard(Option<PowerRequest>);

impl AwakeGuard for PowerGuard {
    fn has_ended(&mut self) -> bool {
        self.0.is_none()
    }

    fn end(&mut self) {
        self.0 = None;
    }
}
