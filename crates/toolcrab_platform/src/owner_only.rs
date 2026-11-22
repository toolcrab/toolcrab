//! Files and folders that only their owner may read: the app's data holds clipboard history,
//! which can include passwords. On Unix a folder is 0700 and a file 0600. On Windows they are
//! created plainly: the app's folders live under the user profile, private by its inherited ACL.

use std::fs::{self, File};
use std::io;
use std::path::Path;

#[cfg(unix)]
use std::fs::{DirBuilder, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

/// Mode bits for the group and others; the app's files and folders have none of them.
#[cfg(unix)]
const NOT_OWNER: u32 = 0o077;

/// Creates `dir` and its missing parents, each the owner's only.
pub fn create_dirs(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return DirBuilder::new().recursive(true).mode(0o700).create(dir);

    #[cfg(not(unix))]
    return fs::create_dir_all(dir);
}

/// Creates the new file `path` (it must not exist), the owner's only, for writing.
pub fn create_file(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    return OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path);

    // Windows refuses a new file where a folder is as access denied.
    #[cfg(not(unix))]
    return File::create_new(path).map_err(|error| {
        if error.kind() == io::ErrorKind::PermissionDenied && fs::symlink_metadata(path).is_ok() {
            io::Error::new(io::ErrorKind::AlreadyExists, error)
        } else {
            error
        }
    });
}

/// Writes `bytes` to `path`, creating the parent directory. The data goes to `<path>.tmp` first,
/// is flushed to the disk and is then renamed over `path`, so neither a crash nor a power loss
/// leaves a half-written or empty file. The file and the folders made are the owner's only.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    use anyhow::Context;
    use std::io::Write;

    let dir = path.parent().context("path has no parent directory")?;
    create_dirs(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    // Same directory as the target: a rename is atomic only within one file system.
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = Path::new(&temp);
    // A stale temp may be looser or a link; a new file never writes through one.
    if fs::symlink_metadata(temp).is_ok_and(|meta| !meta.is_dir()) {
        let _ = fs::remove_file(temp);
    }
    // On macOS `sync_all` is F_FULLFSYNC, which also flushes the drive's cache.
    let written = create_file(temp).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    if let Err(error) = written {
        let _ = fs::remove_file(temp);
        return Err(error).with_context(|| format!("cannot write {}", temp.display()));
    }
    if let Err(error) = fs::rename(temp, path) {
        let _ = fs::remove_file(temp);
        return Err(error).with_context(|| format!("cannot replace {}", path.display()));
    }
    // Makes the rename itself durable; the new content is already in place, so a file system
    // that cannot sync a directory is not an error.
    let _ = File::open(dir).and_then(|dir| dir.sync_all());
    Ok(())
}

/// Makes `dir` the owner's only: creates it (0700) when missing, then takes the group's and
/// others' bits off it and off every folder and file inside. Links are neither changed nor
/// followed, so nothing outside `dir` is touched; a `dir` that is itself a link is left alone.
/// Entries that cannot be read or changed are skipped. Returns how many were tightened.
#[cfg(unix)]
pub fn make_owner_only(dir: &Path) -> io::Result<usize> {
    create_dirs(dir)?;
    let mut tightened = 0;
    let mut pending = vec![dir.to_path_buf()];
    while let Some(path) = pending.pop() {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_symlink() {
            continue;
        }
        let mode = meta.permissions().mode() & 0o7777;
        if mode & NOT_OWNER != 0
            && fs::set_permissions(&path, fs::Permissions::from_mode(mode & !NOT_OWNER)).is_ok()
        {
            tightened += 1;
        }
        if meta.is_dir()
            && let Ok(entries) = fs::read_dir(&path)
        {
            pending.extend(entries.filter_map(|entry| entry.ok().map(|entry| entry.path())));
        }
    }
    Ok(tightened)
}

/// Creates `dir` when missing; the inherited ACL already keeps it the owner's. Returns 0.
#[cfg(not(unix))]
pub fn make_owner_only(dir: &Path) -> io::Result<usize> {
    create_dirs(dir).map(|()| 0)
}

/// Helpers for the tests of the crate's files.
#[cfg(test)]
pub(crate) mod testing {
    use std::fs;
    use std::path::{Path, PathBuf};

    /// A fresh temporary folder, removed with everything in it when dropped.
    pub(crate) struct TestDir(PathBuf);

    impl std::ops::Deref for TestDir {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn test_dir(name: &str) -> TestDir {
        let dir =
            std::env::temp_dir().join(format!("toolcrab-platform-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        TestDir(dir)
    }

    /// Asserts that `path` has the permission bits `mode`, such as `0o600`. Unix only:
    /// elsewhere a no-op, so the rest of a test still runs.
    #[track_caller]
    pub(crate) fn assert_mode(path: &Path, mode: u32) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let actual = fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(actual, mode, "{}", path.display());
        }
        #[cfg(not(unix))]
        let _ = (path, mode);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::testing::test_dir;
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_test_dir_is_removed_with_its_content() {
        let dir = test_dir("removed");
        let path = dir.to_path_buf();
        fs::create_dir(path.join("inner")).unwrap();
        fs::write(path.join("inner").join("file"), b"x").unwrap();
        set_mode(&path.join("inner").join("file"), 0o400);
        drop(dir);
        assert!(!path.exists());
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn restrict_tightens_looser_folders_and_files_at_every_depth() {
        let root = test_dir("private-sweep");
        let dir = root.join("toolcrab");
        fs::create_dir_all(dir.join("clipboard").join("rich")).unwrap();
        for (path, loose) in [
            (dir.clone(), 0o755),
            (dir.join("clipboard"), 0o775),
            (dir.join("clipboard").join("rich"), 0o777),
        ] {
            set_mode(&path, loose);
        }
        let files = [
            (dir.join("config.toml"), 0o644, 0o600),
            (dir.join("clipboard").join("history.json"), 0o666, 0o600),
            (
                dir.join("clipboard").join("rich").join("a.html"),
                0o604,
                0o600,
            ),
            (
                dir.join("clipboard").join("history.json.broken"),
                0o640,
                0o600,
            ),
            (dir.join("tight"), 0o600, 0o600),
            (dir.join("read-only"), 0o444, 0o400),
        ];
        for (path, loose, _) in &files {
            fs::write(path, b"x").unwrap();
            set_mode(path, *loose);
        }
        set_mode(&root, 0o755);
        fs::write(root.join("sibling"), b"x").unwrap();
        set_mode(&root.join("sibling"), 0o644);

        assert_eq!(make_owner_only(&dir).unwrap(), 8);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("clipboard")), 0o700);
        assert_eq!(mode(&dir.join("clipboard").join("rich")), 0o700);
        for (path, _, tight) in &files {
            assert_eq!(mode(path), *tight, "{}", path.display());
        }
        assert_eq!(mode(&root), 0o755, "the parent is not the app's");
        assert_eq!(mode(&root.join("sibling")), 0o644, "outside the folder");
        assert_eq!(make_owner_only(&dir).unwrap(), 0, "nothing left to do");
    }

    #[test]
    fn restrict_never_follows_a_link_out_of_the_folder() {
        let root = test_dir("private-links");
        let outside = root.join("outside");
        fs::create_dir_all(outside.join("inner")).unwrap();
        fs::write(outside.join("file"), b"x").unwrap();
        for (path, loose) in [
            (outside.clone(), 0o755),
            (outside.join("inner"), 0o755),
            (outside.join("file"), 0o644),
        ] {
            set_mode(&path, loose);
        }
        let dir = root.join("toolcrab");
        fs::create_dir(&dir).unwrap();
        symlink(&outside, dir.join("linked-folder")).unwrap();
        symlink(outside.join("file"), dir.join("linked-file")).unwrap();
        symlink(root.join("nowhere"), dir.join("dangling")).unwrap();
        make_owner_only(&dir).unwrap();
        assert_eq!(mode(&outside), 0o755);
        assert_eq!(mode(&outside.join("inner")), 0o755);
        assert_eq!(mode(&outside.join("file")), 0o644);

        let linked_root = root.join("linked-root");
        symlink(&outside, &linked_root).unwrap();
        assert_eq!(make_owner_only(&linked_root).unwrap(), 0);
        assert_eq!(
            mode(&outside),
            0o755,
            "a linked data folder is not followed either"
        );
        assert_eq!(mode(&outside.join("file")), 0o644);
    }

    #[test]
    fn restrict_creates_a_missing_folder_for_the_owner_only() {
        let root = test_dir("private-missing");
        let dir = root.join("toolcrab");
        assert_eq!(make_owner_only(&dir).unwrap(), 0);
        assert_eq!(mode(&dir), 0o700);
        fs::write(root.join("file"), b"x").unwrap();
        assert!(make_owner_only(&root.join("file").join("toolcrab")).is_err());
    }
}
