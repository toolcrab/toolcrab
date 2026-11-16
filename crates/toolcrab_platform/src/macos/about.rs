//! Facts about this Mac and its user for the main window's Home: the macOS version, model,
//! chip, memory size and boot time from sysctl, the user's names from Foundation.

use std::ffi::CStr;
use std::time::{Duration, SystemTime};

use objc2::rc::autoreleasepool;
use objc2_foundation::{NSFullUserName, NSUserName};

use super::monitor::sysctl_value;
use crate::MachineFacts;

pub(crate) fn machine_facts() -> MachineFacts {
    MachineFacts {
        os_version: sysctl_string(c"kern.osproductversion"),
        model: sysctl_string(c"hw.model"),
        chip: sysctl_string(c"machdep.cpu.brand_string"),
        memory: sysctl_value::<u64>(c"hw.memsize").filter(|bytes| *bytes > 0),
        boot_time: sysctl_value::<libc::timeval>(c"kern.boottime")
            .filter(|boot| boot.tv_sec > 0)
            .map(|boot| {
                SystemTime::UNIX_EPOCH
                    + Duration::from_secs(boot.tv_sec as u64)
                    + Duration::from_micros(boot.tv_usec.max(0) as u64)
            }),
    }
}

pub(crate) fn user_full_name() -> Option<String> {
    autoreleasepool(|_| non_empty(NSFullUserName().to_string()))
}

pub(crate) fn user_name() -> Option<String> {
    autoreleasepool(|_| non_empty(NSUserName().to_string()))
}

fn non_empty(text: String) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// A string sysctl, without its trailing NUL; `None` when it is missing or empty.
fn sysctl_string(name: &CStr) -> Option<String> {
    let mut size = 0usize;
    // SAFETY: a null buffer asks only for the size.
    let status = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 || size == 0 {
        return None;
    }
    let mut buffer = vec![0u8; size];
    // SAFETY: `buffer` is writable for `size` bytes; no new value is set.
    let status = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return None;
    }
    buffer.truncate(size);
    let text = String::from_utf8_lossy(&buffer);
    non_empty(text.trim_end_matches('\0').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_machine_facts_are_plausible() {
        let facts = machine_facts();
        assert!(facts.memory.is_some_and(|bytes| bytes >= 1 << 30));
        let boot = facts.boot_time.expect("a boot time");
        assert!(boot < SystemTime::now(), "booted in the past");
        let version = facts.os_version.expect("a macOS version");
        assert!(version.chars().next().is_some_and(|c| c.is_ascii_digit()));
        assert!(facts.model.is_some() && facts.chip.is_some());
    }

    #[test]
    fn a_missing_string_sysctl_is_none() {
        assert_eq!(sysctl_string(c"toolcrab.no.such.name"), None);
        assert_eq!(non_empty("  ".into()), None);
        assert_eq!(non_empty(" a b ".into()), Some("a b".into()));
    }
}
