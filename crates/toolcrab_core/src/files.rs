//! Writing a file so that readers see either the old or the new content, never a mix.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

/// Writes `bytes` to `path`, creating the parent directory. The data goes to `<path>.tmp` first
/// and is then renamed over `path`, so a crash never leaves a half-written file.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("path has no parent directory")?;
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    // Same directory as the target: a rename is atomic only within one file system.
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = Path::new(&temp);
    fs::write(temp, bytes).with_context(|| format!("cannot write {}", temp.display()))?;
    if let Err(error) = fs::rename(temp, path) {
        let _ = fs::remove_file(temp);
        return Err(error).with_context(|| format!("cannot replace {}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;

    #[test]
    fn creates_missing_parent_directories() {
        let tmp = test_dir("atomic-parents");
        let path = tmp.join("a").join("b").join("file.txt");
        write_atomically(&path, b"hello").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"hello");
    }

    #[test]
    fn replaces_existing_file_and_leaves_no_temp_file() {
        let dir = test_dir("atomic-replace");
        let path = dir.join("file.txt");
        fs::write(&path, b"old content that is longer").unwrap();
        write_atomically(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["file.txt"]);
    }

    #[test]
    fn fails_when_parent_cannot_be_created() {
        let dir = test_dir("atomic-blocked");
        fs::write(dir.join("not-a-dir"), b"").unwrap();
        let path = dir.join("not-a-dir").join("file.txt");
        let error = write_atomically(&path, b"x").unwrap_err();
        assert!(error.to_string().starts_with("cannot create"), "{error:#}");
    }

    #[test]
    fn fails_when_target_is_a_directory() {
        let dir = test_dir("atomic-target-dir");
        fs::create_dir(dir.join("file.txt")).unwrap();
        let error = write_atomically(&dir.join("file.txt"), b"x").unwrap_err();
        assert!(error.to_string().starts_with("cannot replace"), "{error:#}");
        assert!(!dir.join("file.txt.tmp").exists(), "temp file left behind");
    }
}
