//! The user's names from the password database (`getpwuid_r`): the login name and the full name,
//! the first comma-separated field of the GECOS field. `&` in it is left as written (not
//! expanded to the login name); bytes that are not UTF-8 are replaced (lossy). The parsers are
//! plain Rust, tested on every OS.

/// The largest buffer `getpwuid_r` is given; an entry needing more is not read.
pub const MAX_BUFFER: usize = 1 << 20;
/// The first buffer where the system suggests none.
pub const FIRST_BUFFER: usize = 1024;

/// The full name in a GECOS field: its first field, trimmed; `None` when that is empty.
pub fn full_name(gecos: &[u8]) -> Option<String> {
    let first = gecos.split(|byte| *byte == b',').next().unwrap_or_default();
    non_empty(first)
}

/// The login name, `None` when empty.
pub fn login_name(name: &[u8]) -> Option<String> {
    non_empty(name)
}

fn non_empty(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The buffer to try after `ERANGE` with `len` bytes; `None` past [`MAX_BUFFER`].
pub fn grown(len: usize) -> Option<usize> {
    len.max(1)
        .checked_mul(2)
        .filter(|grown| *grown <= MAX_BUFFER)
}

/// The first buffer for the size `sysconf` suggests (`-1` when it has none).
pub fn first_buffer(suggested: std::ffi::c_long) -> usize {
    usize::try_from(suggested)
        .ok()
        .filter(|len| *len > 0)
        .unwrap_or(FIRST_BUFFER)
        .min(MAX_BUFFER)
}

#[cfg(target_os = "linux")]
mod os {
    use std::ffi::{CStr, c_char};

    /// This user's entry: the login name and the GECOS field, as bytes.
    fn entry() -> Option<(Vec<u8>, Vec<u8>)> {
        let uid = crate::unix::current_uid();
        // SAFETY: a plain query without pointers.
        let suggested = unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) };
        let mut len = super::first_buffer(suggested);
        loop {
            let mut buffer: Vec<c_char> = vec![0; len];
            // SAFETY: an all-zero `passwd` is valid (null pointers and zero ids).
            let mut passwd: libc::passwd = unsafe { std::mem::zeroed() };
            let mut found: *mut libc::passwd = std::ptr::null_mut();
            // SAFETY: every pointer is to live memory of the given size; the strings it sets
            // point into `buffer`, which outlives their copies below.
            let status = unsafe {
                libc::getpwuid_r(
                    uid,
                    &mut passwd,
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    &mut found,
                )
            };
            if status == libc::ERANGE {
                len = super::grown(len)?;
                continue;
            }
            if status != 0 || found.is_null() {
                return None;
            }
            let bytes = |text: *const c_char| {
                if text.is_null() {
                    Vec::new()
                } else {
                    // SAFETY: a NUL-terminated string in `buffer`.
                    unsafe { CStr::from_ptr(text) }.to_bytes().to_vec()
                }
            };
            return Some((bytes(passwd.pw_name), bytes(passwd.pw_gecos)));
        }
    }

    pub(crate) fn user_full_name() -> Option<String> {
        super::full_name(&entry()?.1)
    }

    pub(crate) fn user_name() -> Option<String> {
        super::login_name(&entry()?.0)
    }
}

#[cfg(target_os = "linux")]
pub(crate) use os::{user_full_name, user_name};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_full_name_is_the_first_gecos_field_trimmed() {
        assert_eq!(full_name(b"Ada Example").as_deref(), Some("Ada Example"));
        assert_eq!(
            full_name(b"Ada Example,Room 1,555-0100,555-0101,other").as_deref(),
            Some("Ada Example")
        );
        assert_eq!(
            full_name(b"  Ada Example  ,x").as_deref(),
            Some("Ada Example")
        );
        assert_eq!(full_name(b"A").as_deref(), Some("A"));
    }

    #[test]
    fn an_empty_first_field_is_no_full_name() {
        assert_eq!(full_name(b""), None);
        assert_eq!(full_name(b"   "), None);
        assert_eq!(full_name(b",Room 1,,"), None, "only the other fields");
        assert_eq!(full_name(b",,,"), None);
        assert_eq!(
            full_name(b" ,Ada"),
            None,
            "the name is the first field only"
        );
    }

    #[test]
    fn an_ampersand_stays_and_bad_bytes_are_replaced() {
        assert_eq!(full_name(b"& Example").as_deref(), Some("& Example"));
        assert_eq!(
            full_name(b"Ad\xffa,x").as_deref(),
            Some("Ad\u{fffd}a"),
            "lossy"
        );
        assert_eq!(
            full_name("Олена Приклад".as_bytes()).as_deref(),
            Some("Олена Приклад")
        );
    }

    #[test]
    fn the_login_name_is_empty_or_kept() {
        assert_eq!(login_name(b"user").as_deref(), Some("user"));
        assert_eq!(login_name(b""), None);
        assert_eq!(login_name(b"\xfe").as_deref(), Some("\u{fffd}"));
    }

    #[test]
    fn the_buffer_doubles_up_to_its_limit() {
        assert_eq!(grown(FIRST_BUFFER), Some(2 * FIRST_BUFFER));
        assert_eq!(grown(0), Some(2), "never stuck at zero");
        assert_eq!(grown(MAX_BUFFER / 2), Some(MAX_BUFFER));
        assert_eq!(grown(MAX_BUFFER / 2 + 1), None);
        assert_eq!(grown(MAX_BUFFER), None);
        assert_eq!(grown(usize::MAX), None, "no overflow");
        let mut len = first_buffer(-1);
        let mut steps = 0;
        while let Some(next) = grown(len) {
            assert!(next > len);
            len = next;
            steps += 1;
        }
        assert!(steps > 0 && len <= MAX_BUFFER);
    }

    #[test]
    fn the_first_buffer_takes_a_sane_suggestion() {
        assert_eq!(first_buffer(-1), FIRST_BUFFER, "no suggestion");
        assert_eq!(first_buffer(0), FIRST_BUFFER);
        assert_eq!(first_buffer(16_384), 16_384);
        assert_eq!(first_buffer(1), 1);
        assert_eq!(first_buffer(std::ffi::c_long::MAX), MAX_BUFFER);
    }
}
