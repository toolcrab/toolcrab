//! Files and folders that only their owner may read: the app's data holds clipboard history,
//! which can include passwords. On Unix a folder is 0700 and a file 0600. On Windows they are
//! created plainly: the app's folders live under the user profile, private by its inherited ACL.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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
///
/// Decision record: `docs/adr/0003-atomic-owner-only-files.md`.
pub fn create_file(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    return OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path);

    #[cfg(not(unix))]
    return File::create_new(path).map_err(|error| {
        if error.kind() == io::ErrorKind::PermissionDenied && fs::symlink_metadata(path).is_ok() {
            io::Error::new(io::ErrorKind::AlreadyExists, error)
        } else {
            error
        }
    });
}

/// The end of the name of every temp file made here.
///
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
pub const TEMP_SUFFIX: &str = ".toolcrab-tmp";

/// The end that [`write_atomically`] gave its temp file up to release 0.5.0.
pub const OLD_TEMP_SUFFIX: &str = ".tmp";

/// The name of a temp file for the file `name`: `<name>.toolcrab-tmp`, or
/// `<name>.<pid>-<n>.toolcrab-tmp` for the `unique` pair of a process id and a number.
fn temp_name(name: &OsStr, unique: Option<(u32, u64)>) -> OsString {
    let mut temp = name.to_owned();
    if let Some((pid, n)) = unique {
        temp.push(format!(".{pid}-{n}"));
    }
    temp.push(TEMP_SUFFIX);
    temp
}

/// The temp file through which [`write_atomically`] writes `path`.
pub fn temp_path(path: &Path) -> PathBuf {
    temp_name(path.as_os_str(), None).into()
}

/// Whether `temp` is a name that a write here gives its temp file for the file `name`.
pub fn is_temp_of(name: &OsStr, temp: &OsStr) -> bool {
    let number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let rest = temp
        .as_encoded_bytes()
        .strip_prefix(name.as_encoded_bytes());
    match rest.and_then(|rest| rest.strip_suffix(TEMP_SUFFIX.as_bytes())) {
        Some([]) => true,
        Some([b'.', unique @ ..]) => std::str::from_utf8(unique)
            .ok()
            .and_then(|unique| unique.split_once('-'))
            .is_some_and(|(pid, n)| number(pid) && number(n)),
        _ => false,
    }
}

/// The temp files that writes of `path` left beside it, and beside its target when it is a link;
/// sorted in each folder. Also one that a write uses right now. Fails when a folder cannot be
/// listed; a folder that is not there has none.
pub fn left_temps(path: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = temps_beside(path)?;
    match target_of(path) {
        Ok(target) if target != path => found.extend(temps_beside(&target)?),
        Ok(_) => {}
        Err(error) if is_missing(&error) => {}
        Err(error) => return Err(error),
    }
    Ok(found)
}

fn temps_beside(path: &Path) -> io::Result<Vec<PathBuf>> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(Vec::new());
    };
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if is_missing(&error) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        if is_temp_of(name, &entry.file_name()) && !entry.file_type()?.is_dir() {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// The file that a write of `path` replaces: `path`, or its target when it is a link.
fn target_of(path: &Path) -> io::Result<PathBuf> {
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()) {
        fs::canonicalize(path)
    } else {
        Ok(path.to_path_buf())
    }
}

/// Writes `bytes` to `path`, creating the parent directory. The data goes through [`temp_path`],
/// so neither a crash nor a power loss leaves a half-written or empty file at `path`. A temp file
/// that an earlier write left is removed, also `<path>.tmp` of a release up to 0.5.0: `path` must
/// be a file of Toolcrab's own. The file and the folders made are the owner's only.
///
/// Decision record: `docs/adr/0003-atomic-owner-only-files.md`.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    use anyhow::Context;

    let dir = path.parent().context("path has no parent directory")?;
    create_dirs(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let temp = temp_path(path);
    let mut old_temp = path.as_os_str().to_owned();
    old_temp.push(OLD_TEMP_SUFFIX);
    for left in [&temp, Path::new(&old_temp)] {
        if fs::symlink_metadata(left).is_ok_and(|meta| !meta.is_dir()) {
            let _ = fs::remove_file(left);
        }
    }
    let shown = temp.display().to_string();
    Temp::write(temp, bytes)
        .with_context(|| format!("cannot write {shown}"))?
        .rename_over(path)
        .with_context(|| format!("cannot replace {}", path.display()))
}

/// Replaces the file at `path` (its target, when a link; the link stays) by `bytes` like
/// [`write_atomically`], giving the new file the old one's permissions. Just before the rename the
/// file must still hold `expected` (`None`: no file); `Ok(false)` when it does not, and nothing
/// changed. A read-only file is refused.
///
/// Decision record: `docs/adr/0003-atomic-owner-only-files.md`.
pub fn replace_if_unchanged(
    path: &Path,
    bytes: &[u8],
    expected: Option<&[u8]>,
) -> io::Result<bool> {
    let target = target_of(path)?;
    let old = match fs::metadata(&target) {
        Ok(meta) => Some(meta.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if old.as_ref().is_some_and(fs::Permissions::readonly) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the file is read-only",
        ));
    }
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(io::Error::other("the path names no file"));
    };
    let mut temp = unique_temp(dir, name, bytes)?;
    if let Some(old) = old {
        fs::set_permissions(&temp.0, old)?;
    }
    let now = match fs::read(&target) {
        Ok(now) => Some(now),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if now.as_deref() != expected {
        return Ok(false);
    }
    temp.rename_over(&target)?;
    Ok(true)
}

/// Names tried for a unique temp before giving up; a taken name is a leftover of a crashed run
/// whose process id was this one's.
const TEMP_TRIES: usize = 8;
/// Unique to this process and call: two writers never share a temp file.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A new temp `<name>.<pid>-<n>.toolcrab-tmp` in `dir` holding `bytes`, taking the next `n` while
/// a name is taken.
fn unique_temp(dir: &Path, name: &OsStr, bytes: &[u8]) -> io::Result<Temp> {
    let mut tries = 1;
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = temp_name(name, Some((std::process::id(), n)));
        match Temp::write(dir.join(temp), bytes) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && tries < TEMP_TRIES => {
                tries += 1;
            }
            result => return result,
        }
    }
}

/// A new owner-only temp file beside its target (a rename is atomic only within one file
/// system), removed when dropped unless it was renamed: by then its name may be another writer's.
struct Temp(PathBuf);

impl Temp {
    /// Creates the new file `path` (create-new: an existing file or link there is never written
    /// through) holding `bytes`, flushed to the disk.
    ///
    /// Decision record: `docs/adr/0003-atomic-owner-only-files.md`.
    fn write(path: PathBuf, bytes: &[u8]) -> io::Result<Temp> {
        let mut file = create_file(&path)?;
        let temp = Temp(path);
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(temp)
    }

    /// Decision record: `docs/adr/0003-atomic-owner-only-files.md`.
    fn rename_over(&mut self, target: &Path) -> io::Result<()> {
        fs::rename(&self.0, target)?;
        self.0 = PathBuf::new();
        if let Some(dir) = target.parent() {
            let _ = File::open(dir).and_then(|dir| dir.sync_all());
        }
        Ok(())
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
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
    fn replace_uses_its_own_temp_and_leaves_other_files_alone() {
        let dir = test_dir("replace-own-temp");
        let path = dir.join("config.json");
        fs::write(&path, b"old").unwrap();
        fs::write(dir.join("config.json.tmp"), b"another writer's").unwrap();
        assert!(replace_if_unchanged(&path, b"one", Some(b"old")).unwrap());
        assert!(!replace_if_unchanged(&path, b"two", Some(b"old")).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"one");
        let mut names: Vec<_> = fs::read_dir(&*dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["config.json", "config.json.tmp"]);
        assert_eq!(
            fs::read(dir.join("config.json.tmp")).unwrap(),
            b"another writer's"
        );
    }

    #[test]
    fn a_temp_name_tells_toolcrab_and_the_file_it_is_for() {
        for name in [
            "config.json",
            ".claude.json",
            "a.b.c",
            "plain",
            "x.toolcrab-tmp",
        ] {
            let of = |unique| temp_name(name.as_ref(), unique);
            assert_eq!(of(None), format!("{name}.toolcrab-tmp").as_str());
            assert_eq!(
                of(Some((7, 0))),
                format!("{name}.7-0.toolcrab-tmp").as_str()
            );
            assert_eq!(
                temp_path(&Path::new("/a.b").join(name)),
                Path::new("/a.b").join(of(None))
            );
            for unique in [None, Some((7, 0)), Some((u32::MAX, u64::MAX))] {
                assert!(is_temp_of(name.as_ref(), &of(unique)), "{name} {unique:?}");
                assert!(!is_temp_of("other".as_ref(), &of(unique)));
                assert!(!is_temp_of("conf".as_ref(), &of(unique)));
            }
            assert!(!is_temp_of(name.as_ref(), name.as_ref()), "{name}");
        }
        for other in [
            "config.json.tmp",
            "config.json.7-0.tmp",
            "config.json.toolcrab-backup",
            "config.json.toolcrab-backup.toolcrab-tmp",
            "config.json.7.toolcrab-tmp",
            "config.json.7-.toolcrab-tmp",
            "config.json.-0.toolcrab-tmp",
            "config.json.7-0-1.toolcrab-tmp",
            "config.json.+7-0.toolcrab-tmp",
            "config.json7-0.toolcrab-tmp",
            "config.json..toolcrab-tmp",
            "config.json.toolcrab-tmp.1",
            "my-config.json.toolcrab-tmp",
        ] {
            assert!(
                !is_temp_of("config.json".as_ref(), other.as_ref()),
                "{other}"
            );
        }
        assert!(!is_temp_of(
            "x".as_ref(),
            &temp_name("x.toolcrab-tmp".as_ref(), None)
        ));
    }

    #[test]
    fn the_temps_left_are_the_ones_both_writers_make() {
        let dir = test_dir("left-temps");
        let path = dir.join("config.json");
        assert_eq!(left_temps(&path).unwrap(), Vec::<PathBuf>::new());
        let unique = unique_temp(&dir, "config.json".as_ref(), b"x").unwrap();
        let fixed = Temp::write(temp_path(&path), b"x").unwrap();
        for other in ["config.json", "config.json.tmp", "other.json.toolcrab-tmp"] {
            fs::write(dir.join(other), b"x").unwrap();
        }
        fs::create_dir(dir.join("config.json.1-1.toolcrab-tmp")).unwrap();
        let mut expected = vec![unique.0.clone(), fixed.0.clone()];
        expected.sort();
        assert_eq!(left_temps(&path).unwrap(), expected);
        assert_eq!(
            left_temps(&dir.join("gone").join("config.json")).unwrap(),
            Vec::<PathBuf>::new(),
            "no folder"
        );
        assert_eq!(
            left_temps(&path.join("config.json")).unwrap(),
            Vec::<PathBuf>::new(),
            "a file where the folder should be"
        );
    }

    #[test]
    fn the_temps_beside_the_target_of_a_link_are_found_too() {
        let dir = test_dir("left-temps-link");
        let kept = fs::canonicalize(&*dir).unwrap().join("dotfiles");
        fs::create_dir(&kept).unwrap();
        fs::write(kept.join("real.json"), b"x").unwrap();
        let link = dir.join("config.json");
        symlink(kept.join("real.json"), &link).unwrap();
        let temps = [
            temp_path(&link),
            kept.join(temp_name("real.json".as_ref(), Some((1, 2)))),
        ];
        for temp in &temps {
            fs::write(temp, b"x").unwrap();
        }
        fs::write(kept.join("config.json.toolcrab-tmp"), b"x").unwrap();
        assert_eq!(left_temps(&link).unwrap(), temps);
        fs::remove_file(kept.join("real.json")).unwrap();
        assert_eq!(left_temps(&link).unwrap(), temps[..1], "a dangling link");
    }

    #[test]
    fn a_folder_that_cannot_be_listed_is_an_error() {
        let dir = test_dir("left-temps-locked");
        let locked = dir.join("locked");
        fs::create_dir(&locked).unwrap();
        set_mode(&locked, 0o300);
        let left = left_temps(&locked.join("config.json"));
        set_mode(&locked, 0o700);
        assert_eq!(left.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn a_write_removes_the_temp_that_a_crash_left_under_the_new_and_the_old_name() {
        let dir = test_dir("write-old-temp");
        let path = dir.join("history.json");
        let old = dir.join("history.json.tmp");
        fs::write(&old, b"left").unwrap();
        fs::write(temp_path(&path), b"left").unwrap();
        fs::write(dir.join("other.tmp"), b"x").unwrap();
        write_atomically(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert!(!old.exists() && !temp_path(&path).exists());
        assert!(dir.join("other.tmp").exists());
        fs::create_dir(&old).unwrap();
        write_atomically(&path, b"newer").unwrap();
        assert!(old.is_dir(), "a folder is no leftover");
    }

    #[test]
    fn a_renamed_temp_leaves_the_next_writers_temp_at_its_name_alone() {
        let dir = test_dir("renamed-temp");
        let name = temp_path(&dir.join("config.toml"));
        let mut temp = Temp::write(name.clone(), b"one").unwrap();
        temp.rename_over(&dir.join("config.toml")).unwrap();
        fs::write(&name, b"the next writer's").unwrap();
        drop(temp);
        assert_eq!(fs::read(&name).unwrap(), b"the next writer's");
        let unused = temp_path(&dir.join("unused"));
        drop(Temp::write(unused.clone(), b"x").unwrap());
        assert!(!unused.exists(), "a temp never renamed goes");
    }

    #[test]
    fn replace_takes_the_next_temp_name_past_a_crashed_run_leftover() {
        let dir = test_dir("replace-leftover");
        let path = dir.join("config.json");
        let next = NEXT.load(Ordering::Relaxed);
        for n in next..next + 3 {
            let taken = temp_name("config.json".as_ref(), Some((std::process::id(), n)));
            fs::write(dir.join(taken), b"left").unwrap();
        }
        assert!(replace_if_unchanged(&path, b"new", None).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"new");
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
