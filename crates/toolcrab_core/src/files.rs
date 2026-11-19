//! Writing a file so that readers see either the old or the new content, never a mix, and
//! keeping a copy of a file before it is replaced or moving a broken one aside. Every file
//! made here is the owner's only (0600) and every folder made here too (0700): the app's data
//! holds clipboard history, which can include passwords.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Mode bits for the group and others; the app's files and folders have none of them.
const NOT_OWNER: u32 = 0o077;

fn create_private_dirs(dir: &Path) -> std::io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

fn create_private_file(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Writes `bytes` to `path`, creating the parent directory. The data goes to `<path>.tmp` first,
/// is flushed to the disk and is then renamed over `path`, so neither a crash nor a power loss
/// leaves a half-written or empty file.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("path has no parent directory")?;
    create_private_dirs(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    // Same directory as the target: a rename is atomic only within one file system.
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = Path::new(&temp);
    // A stale temp may be looser or a link; a new file never writes through one.
    if fs::symlink_metadata(temp).is_ok_and(|meta| !meta.is_dir()) {
        let _ = fs::remove_file(temp);
    }
    // On macOS `sync_all` is F_FULLFSYNC, which also flushes the drive's cache.
    let written = create_private_file(temp).and_then(|mut file| {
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

/// Copies `path` to `<path>.broken`, or `<path>.broken.1`, `.2`, … when that name is taken:
/// an existing copy is never replaced. A taken name that already holds the same bytes is
/// returned instead of making another copy, so the same broken file is kept once.
pub fn keep_copy(path: &Path) -> Result<PathBuf> {
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    for number in 0u32.. {
        let mut name = path.as_os_str().to_owned();
        name.push(".broken");
        if number > 0 {
            name.push(format!(".{number}"));
        }
        let copy = PathBuf::from(name);
        match create_private_file(&copy) {
            Ok(mut file) => {
                let written = file.write_all(&bytes).and_then(|()| file.sync_all());
                if let Err(error) = written {
                    let _ = fs::remove_file(&copy);
                    return Err(error).with_context(|| format!("cannot write {}", copy.display()));
                }
                return Ok(copy);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                if fs::read(&copy).is_ok_and(|kept| kept == bytes) {
                    return Ok(copy);
                }
            }
            Err(error) => {
                return Err(error).with_context(|| format!("cannot create {}", copy.display()));
            }
        }
    }
    unreachable!("every copy name is taken")
}

/// Renames `path` (a file or a directory) to the first free name of `<path>.broken`,
/// `<path>.broken.1`, `.2`, … (the names `keep_copy` uses): an earlier broken copy is never
/// replaced. Returns the new path.
pub fn move_aside(path: &Path) -> std::io::Result<PathBuf> {
    for number in 0u32.. {
        let mut name = path.as_os_str().to_owned();
        name.push(".broken");
        if number > 0 {
            name.push(format!(".{number}"));
        }
        let aside = PathBuf::from(name);
        match fs::symlink_metadata(&aside) {
            Ok(_) => continue,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return fs::rename(path, &aside).map(|()| aside);
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!("every broken name is taken")
}

/// Makes `dir` the owner's only: creates it (0700) when missing, then takes the group's and
/// others' bits off it and off every folder and file inside. Links are neither changed nor
/// followed, so nothing outside `dir` is touched; a `dir` that is itself a link is left alone.
/// Entries that cannot be read or changed are skipped. Returns how many were tightened.
pub fn restrict_to_owner(dir: &Path) -> std::io::Result<usize> {
    create_private_dirs(dir)?;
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

    #[test]
    fn writes_empty_and_large_content_exactly() {
        let dir = test_dir("atomic-sizes");
        let path = dir.join("file.bin");
        write_atomically(&path, b"").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"");
        let large: Vec<u8> = (0..1_000_000u32).map(|i| (i % 251) as u8).collect();
        write_atomically(&path, &large).unwrap();
        assert_eq!(fs::read(&path).unwrap(), large);
        assert!(!dir.join("file.bin.tmp").exists());
    }

    #[test]
    fn a_stale_temp_file_is_replaced() {
        let dir = test_dir("atomic-stale-temp");
        let path = dir.join("file.txt");
        fs::write(
            dir.join("file.txt.tmp"),
            b"left by a crash, longer than the new one",
        )
        .unwrap();
        write_atomically(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert!(!dir.join("file.txt.tmp").exists());
    }

    #[test]
    fn fails_when_the_temp_file_cannot_be_written_and_keeps_the_target() {
        let dir = test_dir("atomic-temp-blocked");
        let path = dir.join("file.txt");
        fs::write(&path, b"old").unwrap();
        fs::create_dir(dir.join("file.txt.tmp")).unwrap();
        let error = write_atomically(&path, b"new").unwrap_err();
        assert!(error.to_string().starts_with("cannot write"), "{error:#}");
        assert_eq!(fs::read(&path).unwrap(), b"old");
    }

    #[test]
    fn fails_when_the_path_has_no_parent() {
        let error = write_atomically(Path::new("/"), b"x").unwrap_err();
        assert_eq!(error.to_string(), "path has no parent directory");
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn keep_copy_uses_the_plain_name_first_and_leaves_the_original() {
        let dir = test_dir("keep-first");
        let path = dir.join("config.toml");
        fs::write(&path, b"theme = \"da").unwrap();
        let copy = keep_copy(&path).unwrap();
        assert_eq!(copy, dir.join("config.toml.broken"));
        assert_eq!(fs::read(&copy).unwrap(), b"theme = \"da");
        assert_eq!(
            fs::read(&path).unwrap(),
            b"theme = \"da",
            "original untouched"
        );
    }

    #[test]
    fn keep_copy_never_replaces_an_existing_copy_and_numbers_the_next() {
        let dir = test_dir("keep-numbered");
        let path = dir.join("config.toml");
        for (number, content) in ["first", "second", "third"].into_iter().enumerate() {
            fs::write(&path, content).unwrap();
            let copy = keep_copy(&path).unwrap();
            let expected = match number {
                0 => "config.toml.broken".to_string(),
                n => format!("config.toml.broken.{n}"),
            };
            assert_eq!(copy, dir.join(&expected), "{content}");
        }
        assert_eq!(fs::read(dir.join("config.toml.broken")).unwrap(), b"first");
        assert_eq!(
            fs::read(dir.join("config.toml.broken.1")).unwrap(),
            b"second"
        );
        assert_eq!(
            fs::read(dir.join("config.toml.broken.2")).unwrap(),
            b"third"
        );
    }

    #[test]
    fn keep_copy_of_the_same_content_reuses_the_copy_that_holds_it() {
        let dir = test_dir("keep-same");
        let path = dir.join("config.toml");
        fs::write(&path, "a").unwrap();
        keep_copy(&path).unwrap();
        fs::write(&path, "b").unwrap();
        keep_copy(&path).unwrap();
        assert_eq!(keep_copy(&path).unwrap(), dir.join("config.toml.broken.1"));
        fs::write(&path, "a").unwrap();
        assert_eq!(keep_copy(&path).unwrap(), dir.join("config.toml.broken"));
        assert_eq!(
            names(&dir),
            ["config.toml", "config.toml.broken", "config.toml.broken.1"],
            "no new copy"
        );
    }

    #[test]
    fn keep_copy_fills_the_first_free_number_past_unreadable_and_other_copies() {
        let dir = test_dir("keep-gap");
        let path = dir.join("config.toml");
        fs::write(&path, "x").unwrap();
        fs::create_dir(dir.join("config.toml.broken")).unwrap();
        fs::write(dir.join("config.toml.broken.2"), "other").unwrap();
        assert_eq!(
            keep_copy(&path).unwrap(),
            dir.join("config.toml.broken.1"),
            "the gap"
        );
        fs::write(&path, "y").unwrap();
        assert_eq!(keep_copy(&path).unwrap(), dir.join("config.toml.broken.3"));
    }

    #[test]
    fn keep_copy_of_an_empty_file_is_an_empty_copy() {
        let dir = test_dir("keep-empty");
        let path = dir.join("config.toml");
        fs::write(&path, "").unwrap();
        let copy = keep_copy(&path).unwrap();
        assert_eq!(fs::read(copy).unwrap(), b"");
    }

    #[test]
    fn keep_copy_of_a_missing_or_unreadable_file_is_an_error_and_makes_nothing() {
        let dir = test_dir("keep-missing");
        let error = keep_copy(&dir.join("config.toml")).unwrap_err();
        assert!(error.to_string().starts_with("cannot read "), "{error:#}");
        fs::create_dir(dir.join("folder")).unwrap();
        assert!(keep_copy(&dir.join("folder")).is_err());
        assert_eq!(names(&dir), ["folder"]);
    }

    #[test]
    fn move_aside_takes_the_first_free_name_and_never_replaces_a_copy() {
        let dir = test_dir("aside-numbered");
        let path = dir.join("data.json");
        for (content, expected) in [
            ("one", "data.json.broken"),
            ("two", "data.json.broken.1"),
            ("two", "data.json.broken.2"),
        ] {
            fs::write(&path, content).unwrap();
            assert_eq!(move_aside(&path).unwrap(), dir.join(expected));
            assert!(!path.exists());
        }
        assert_eq!(fs::read(dir.join("data.json.broken")).unwrap(), b"one");
        assert_eq!(fs::read(dir.join("data.json.broken.1")).unwrap(), b"two");
        assert_eq!(fs::read(dir.join("data.json.broken.2")).unwrap(), b"two");
    }

    #[test]
    fn move_aside_fills_a_gap_and_counts_folders_and_dangling_links_as_taken() {
        let dir = test_dir("aside-gap");
        let path = dir.join("data.json");
        fs::create_dir(dir.join("data.json.broken")).unwrap();
        std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("data.json.broken.1")).unwrap();
        fs::write(dir.join("data.json.broken.3"), "older").unwrap();
        fs::write(&path, "new").unwrap();
        assert_eq!(move_aside(&path).unwrap(), dir.join("data.json.broken.2"));
        fs::write(&path, "newer").unwrap();
        assert_eq!(move_aside(&path).unwrap(), dir.join("data.json.broken.4"));
        assert_eq!(fs::read(dir.join("data.json.broken.3")).unwrap(), b"older");
        assert!(dir.join("data.json.broken").is_dir());
    }

    #[test]
    fn move_aside_moves_a_folder_and_fails_on_a_missing_path_without_a_trace() {
        let dir = test_dir("aside-folder");
        fs::create_dir_all(dir.join("data.json").join("inner")).unwrap();
        let aside = move_aside(&dir.join("data.json")).unwrap();
        assert!(aside.join("inner").is_dir());
        assert!(move_aside(&dir.join("data.json")).is_err());
        assert_eq!(names(&dir), ["data.json.broken"]);
    }

    use std::os::unix::fs::{PermissionsExt, symlink};

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_written_file_is_the_owners_only_and_so_are_the_folders_it_creates() {
        let dir = test_dir("private-write");
        set_mode(&dir, 0o755);
        let path = dir.join("a").join("b").join("history.json");
        write_atomically(&path, b"secret").unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&dir.join("a")), 0o700);
        assert_eq!(mode(&dir.join("a").join("b")), 0o700);
        assert_eq!(mode(&dir), 0o755, "a folder that was there is left alone");
    }

    #[test]
    fn writing_over_a_looser_file_or_a_looser_stale_temp_gives_an_owner_only_file() {
        let dir = test_dir("private-replace");
        let path = dir.join("history.json");
        fs::write(&path, b"old").unwrap();
        set_mode(&path, 0o644);
        write_atomically(&path, b"new").unwrap();
        assert_eq!(mode(&path), 0o600);
        let temp = dir.join("history.json.tmp");
        fs::write(&temp, b"left by a crash").unwrap();
        set_mode(&temp, 0o666);
        write_atomically(&path, b"newer").unwrap();
        assert_eq!(
            (fs::read(&path).unwrap(), mode(&path)),
            (b"newer".to_vec(), 0o600)
        );
    }

    #[test]
    fn a_stale_temp_that_is_a_link_is_replaced_and_its_target_is_not_written() {
        let dir = test_dir("private-temp-link");
        let elsewhere = test_dir("private-temp-link-outside");
        let outside = elsewhere.join("target");
        fs::write(&outside, b"untouched").unwrap();
        symlink(&outside, dir.join("history.json.tmp")).unwrap();
        write_atomically(&dir.join("history.json"), b"new").unwrap();
        assert_eq!(fs::read(&outside).unwrap(), b"untouched");
        assert_eq!(fs::read(dir.join("history.json")).unwrap(), b"new");
    }

    #[test]
    fn a_kept_copy_is_the_owners_only_even_of_a_looser_file() {
        let dir = test_dir("private-keep");
        let path = dir.join("config.toml");
        fs::write(&path, b"theme = 1").unwrap();
        set_mode(&path, 0o644);
        let copy = keep_copy(&path).unwrap();
        assert_eq!(mode(&copy), 0o600);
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

        assert_eq!(restrict_to_owner(&dir).unwrap(), 8);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("clipboard")), 0o700);
        assert_eq!(mode(&dir.join("clipboard").join("rich")), 0o700);
        for (path, _, tight) in &files {
            assert_eq!(mode(path), *tight, "{}", path.display());
        }
        assert_eq!(mode(&root), 0o755, "the parent is not the app's");
        assert_eq!(mode(&root.join("sibling")), 0o644, "outside the folder");
        assert_eq!(restrict_to_owner(&dir).unwrap(), 0, "nothing left to do");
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
        restrict_to_owner(&dir).unwrap();
        assert_eq!(mode(&outside), 0o755);
        assert_eq!(mode(&outside.join("inner")), 0o755);
        assert_eq!(mode(&outside.join("file")), 0o644);

        let linked_root = root.join("linked-root");
        symlink(&outside, &linked_root).unwrap();
        assert_eq!(restrict_to_owner(&linked_root).unwrap(), 0);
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
        assert_eq!(restrict_to_owner(&dir).unwrap(), 0);
        assert_eq!(mode(&dir), 0o700);
        fs::write(root.join("file"), b"x").unwrap();
        assert!(restrict_to_owner(&root.join("file").join("toolcrab")).is_err());
    }
}
