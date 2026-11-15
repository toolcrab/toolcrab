//! Helpers for tests in all crates (feature `test-support`; not part of the app).

use std::ops::Deref;
use std::path::{Path, PathBuf};

/// A fresh empty directory under the system temp dir, removed again when dropped. Keep it in
/// a variable for as long as the test uses the directory.
pub struct TempDir(PathBuf);

impl TempDir {
    /// `<temp>/toolcrab-test-<pid>-<name>`, emptied first if a crashed run left it behind.
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("toolcrab-test-{}-{name}", std::process::id()));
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn leftovers_of_an_earlier_run_are_emptied() {
        let first = TempDir::new("testing-reuse");
        std::fs::write(first.join("old"), b"x").unwrap();
        std::mem::forget(first);
        let second = TempDir::new("testing-reuse");
        assert_eq!(std::fs::read_dir(second.path()).unwrap().count(), 0);
    }
}
