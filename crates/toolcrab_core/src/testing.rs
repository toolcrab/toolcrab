//! Helpers for tests in all crates (feature `test-support`; not part of the app).

use std::collections::HashSet;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;

/// A fresh empty directory under the system temp dir, removed again when dropped. Keep it in
/// a variable for as long as the test uses the directory.
pub struct TempDir(PathBuf);

/// The directories of every [`TempDir`] of this process that is not dropped yet.
fn live() -> MutexGuard<'static, HashSet<PathBuf>> {
    static LIVE: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TempDir {
    /// `<temp>/toolcrab-test-<pid>-<name>`, emptied first if a crashed run left it behind. Panics
    /// while another one with this `name` is alive in this process: each would wipe the other.
    #[track_caller]
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("toolcrab-test-{}-{name}", std::process::id()));
        let is_free = live().insert(dir.clone());
        assert!(is_free, "two tests share the test directory name {name:?}");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("cannot create a test directory");
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
        live().remove(&self.0);
    }
}

const FAKE_TAIL: &str = "Fake0Fake1Fake2Fake3Fake4Fake5Fake6Fake7Fake8Fake9";

/// A made-up provider token: the parts of its `prefix` joined, then `len` ASCII letters and digits.
/// Pass the prefix in parts (`&["gh", "p_"]`), so that no source line holds it whole.
///
/// Decision record: `docs/adr/0069-secret-scanner-safe-fixtures.md`.
pub fn fake_token(prefix: &[&str], len: usize) -> String {
    let tail = FAKE_TAIL.chars().cycle().take(len);
    prefix
        .iter()
        .copied()
        .flat_map(str::chars)
        .chain(tail)
        .collect()
}

/// A made-up PEM private key block, header to footer, without a newline at the end.
///
/// Decision record: `docs/adr/0069-secret-scanner-safe-fixtures.md`.
pub fn fake_private_key() -> String {
    let label = "PRIVATE KEY";
    format!("-----BEGIN {label}-----\n{FAKE_TAIL}\n-----END {label}-----")
}

/// The field names a derived `Deserialize` of the struct `T` reads (its config keys),
/// whether or not they are ever written. Panics when `T` does not deserialize as a struct.
pub fn field_names<T: serde::de::DeserializeOwned>() -> &'static [&'static str] {
    use serde::de::{Error, Visitor, value};

    struct Probe<'a>(&'a mut Option<&'static [&'static str]>);

    impl<'de> serde::Deserializer<'de> for Probe<'_> {
        type Error = value::Error;

        fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, value::Error> {
            Err(value::Error::custom("not a struct"))
        }

        fn deserialize_struct<V: Visitor<'de>>(
            self,
            _: &'static str,
            fields: &'static [&'static str],
            _: V,
        ) -> Result<V::Value, value::Error> {
            *self.0 = Some(fields);
            Err(value::Error::custom("only the field names were wanted"))
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
            byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map enum
            identifier ignored_any
        }
    }

    let mut fields = None;
    let _ = T::deserialize(Probe(&mut fields));
    fields.expect("a struct with named fields")
}

/// Asserts that `path` (its target, when it is a link) has the permission bits `mode`, such as
/// `0o600`. Unix only: elsewhere a no-op, so the rest of a test still runs.
#[track_caller]
pub fn assert_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    check_mode(path, std::fs::metadata(path), mode);
    #[cfg(not(unix))]
    let _ = (path, mode);
}

/// Like [`assert_mode`], but of `path` itself when it is a link.
#[track_caller]
pub fn assert_mode_no_follow(path: &Path, mode: u32) {
    #[cfg(unix)]
    check_mode(path, std::fs::symlink_metadata(path), mode);
    #[cfg(not(unix))]
    let _ = (path, mode);
}

#[cfg(unix)]
#[track_caller]
fn check_mode(path: &Path, meta: std::io::Result<std::fs::Metadata>, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let meta = meta.unwrap_or_else(|error| panic!("cannot stat {}: {error}", path.display()));
    let actual = meta.permissions().mode() & 0o777;
    assert!(
        actual == mode,
        "{} has mode {actual:o}, not {mode:o}",
        path.display()
    );
}

/// Unix only: elsewhere a no-op.
#[track_caller]
pub fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

#[cfg(unix)]
#[track_caller]
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// Each line with the thread that logged it.
static LOGGED: Mutex<Vec<(ThreadId, String)>> = Mutex::new(Vec::new());

struct Capture;

impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        let line = record.args().to_string();
        LOGGED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((std::thread::current().id(), line));
    }

    fn flush(&self) {}
}

/// Keeps every log line of this test binary, of every level, from now on for [`logged`]. The
/// first call sets the binary's logger; a later one, or one after another logger was set, does
/// nothing.
pub fn capture_logs() {
    static CAPTURE: Capture = Capture;
    if log::set_logger(&CAPTURE).is_ok() {
        log::set_max_level(log::LevelFilter::Trace);
    }
}

/// The messages logged since [`capture_logs`] first ran, in order, from every thread and test
/// of this binary.
pub fn logged() -> Vec<String> {
    lines(|_| true)
}

/// The messages the calling thread logged since [`capture_logs`] first ran, in order: a
/// test's own lines, without those of tests running at the same time.
pub fn logged_here() -> Vec<String> {
    let here = std::thread::current().id();
    lines(|thread| *thread == here)
}

fn lines(by: impl Fn(&ThreadId) -> bool) -> Vec<String> {
    LOGGED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(thread, _)| by(thread))
        .map(|(_, line)| line.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    #[expect(
        dead_code,
        reason = "only the names of the fields are read, through `Deserialize`"
    )]
    struct Probed {
        one: bool,
        #[serde(rename = "renamed")]
        two: u8,
    }

    #[test]
    fn field_names_are_the_config_keys_of_a_struct() {
        assert_eq!(field_names::<Probed>(), ["one", "renamed"]);
    }

    #[test]
    fn a_fake_token_is_its_prefix_and_a_tail_of_the_asked_length() {
        assert_eq!(fake_token(&["ab", "c_"], 0), "abc_");
        assert_eq!(fake_token(&["ab", "c_"], 7), "abc_Fake0Fa");
        assert_eq!(fake_token(&[], 5), "Fake0");
        let long = fake_token(&["x"], FAKE_TAIL.len() + 5);
        assert_eq!(long, format!("x{FAKE_TAIL}Fake0"), "the tail repeats");
    }

    #[test]
    fn directory_exists_while_held_and_is_gone_after_drop() {
        let dir = TempDir::new("testing-guard");
        let path = dir.path().to_path_buf();
        std::fs::write(dir.join("file"), b"x").unwrap();
        assert!(path.join("file").exists());
        drop(dir);
        assert!(!path.exists());
    }

    #[test]
    fn a_thread_sees_its_own_lines_here_and_every_thread_s_in_all() {
        capture_logs();
        log::info!("logged-here: mine");
        std::thread::spawn(|| log::info!("logged-here: theirs"))
            .join()
            .unwrap();
        let ours = |lines: Vec<String>| -> Vec<String> {
            lines
                .into_iter()
                .filter(|line| line.starts_with("logged-here: "))
                .collect()
        };
        assert_eq!(ours(logged_here()), ["logged-here: mine"]);
        assert_eq!(ours(logged()), ["logged-here: mine", "logged-here: theirs"]);
    }

    #[test]
    fn leftovers_of_an_earlier_run_are_emptied() {
        let name = format!("toolcrab-test-{}-testing-reuse", std::process::id());
        let left = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&left).unwrap();
        std::fs::write(left.join("old"), b"x").unwrap();
        let dir = TempDir::new("testing-reuse");
        assert_eq!(dir.path(), left);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_name_is_free_again_only_after_the_drop() {
        let first = TempDir::new("testing-twice");
        std::fs::write(first.join("file"), b"x").unwrap();
        assert!(std::panic::catch_unwind(|| TempDir::new("testing-twice")).is_err());
        assert!(first.join("file").exists(), "the first one keeps its files");
        drop(first);
        TempDir::new("testing-twice");
    }
}
