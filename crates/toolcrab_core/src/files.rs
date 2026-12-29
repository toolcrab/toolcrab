//! Writing a file so that readers see either the old or the new content, never a mix, and
//! keeping a copy of a file before it is replaced or moving a broken one aside. Every file
//! made here is the owner's only (0600) and every folder made here too (0700): the app's data
//! holds clipboard history, which can include passwords.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use toolcrab_platform::owner_only::create_file as create_private_file;
pub use toolcrab_platform::owner_only::write_atomically;

use anyhow::{Context, Result};

/// Copies `path` to `<path>.broken`, or `<path>.broken.1`, `.2`, … when that name is taken:
/// an existing copy is never replaced. A taken name that already holds the same bytes is
/// returned instead of making another copy, so the same broken file is kept once.
pub fn keep_copy(path: &Path) -> Result<PathBuf> {
    keep_copy_as(path, "broken")
}

/// [`keep_copy`] with the copy named `<path>.<suffix>` (`.1`, `.2`, … when taken).
pub fn keep_copy_as(path: &Path, suffix: &str) -> Result<PathBuf> {
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    keep_bytes_as(path, suffix, &bytes)
}

/// Keeps `bytes` where [`keep_copy_as`] would keep a copy of `path`, and as it does: never over
/// another copy, and once when a copy with the same bytes is there.
pub fn keep_bytes_as(path: &Path, suffix: &str, bytes: &[u8]) -> Result<PathBuf> {
    for number in 0u32.. {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".{suffix}"));
        if number > 0 {
            name.push(format!(".{number}"));
        }
        let copy = PathBuf::from(name);
        match create_private_file(&copy) {
            Ok(mut file) => {
                let written = file.write_all(bytes).and_then(|()| file.sync_all());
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
/// `<path>.broken.1`, `.2`, … (the names [`keep_copy`] uses): an earlier broken copy is never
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

/// Whether a copy of `path` that [`move_aside`] or [`keep_copy`] made (`<path>.broken`,
/// `<path>.broken.1`, …) is still next to it. A folder that cannot be read counts as having one, so
/// its files are kept.
pub fn has_broken_copy(path: &Path) -> bool {
    match kept_copies(path, "broken") {
        Ok(copies) => !copies.is_empty(),
        Err(error) => error.kind() != ErrorKind::NotFound,
    }
}

/// The copies of `path` named `<path>.<suffix>*` next to it: with `"broken"`, those [`move_aside`]
/// or [`keep_copy`] made. None for a `path` without a folder or a name.
pub fn kept_copies(path: &Path, suffix: &str) -> std::io::Result<Vec<PathBuf>> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(Vec::new());
    };
    let mut prefix = name.to_owned();
    prefix.push(format!(".{suffix}"));
    let prefix = prefix.as_encoded_bytes();
    let mut copies = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().as_encoded_bytes().starts_with(prefix) {
            copies.push(entry.path());
        }
    }
    Ok(copies)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;
    use crate::testing::{assert_mode_no_follow as assert_mode, set_mode};
    use toolcrab_platform::owner_only::temp_path;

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
        assert!(
            !temp_path(&dir.join("file.txt")).exists(),
            "temp file left behind"
        );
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
        assert!(!temp_path(&path).exists());
    }

    #[test]
    fn a_stale_temp_file_is_replaced() {
        let dir = test_dir("atomic-stale-temp");
        let path = dir.join("file.txt");
        fs::write(
            temp_path(&path),
            b"left by a crash, longer than the new one",
        )
        .unwrap();
        write_atomically(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert!(!temp_path(&path).exists());
    }

    #[test]
    fn fails_when_the_temp_file_cannot_be_written_and_keeps_the_target() {
        let dir = test_dir("atomic-temp-blocked");
        let path = dir.join("file.txt");
        fs::write(&path, b"old").unwrap();
        fs::create_dir(temp_path(&path)).unwrap();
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
    fn kept_bytes_take_the_copy_names_once_each_and_are_listed_by_their_suffix() {
        let dir = test_dir("keep-bytes");
        let path = dir.join("history.json");
        fs::write(&path, b"whole").unwrap();
        let first = keep_bytes_as(&path, "unread", b"part").unwrap();
        assert_eq!(first, dir.join("history.json.unread"));
        assert_eq!(
            keep_bytes_as(&path, "unread", b"part").unwrap(),
            first,
            "kept once"
        );
        let other = keep_bytes_as(&path, "unread", b"other").unwrap();
        assert_eq!(other, dir.join("history.json.unread.1"));
        assert_eq!(fs::read(&first).unwrap(), b"part");
        assert_eq!(fs::read(&path).unwrap(), b"whole", "the file stays");
        fs::write(dir.join("history.jsonx"), b"").unwrap();
        let broken = keep_copy(&path).unwrap();
        let mut copies = kept_copies(&path, "unread").unwrap();
        copies.sort();
        assert_eq!(copies, [first, other]);
        assert_eq!(kept_copies(&path, "broken").unwrap(), [broken]);
        assert_eq!(
            kept_copies(&dir.join("none").join("a"), "unread")
                .unwrap_err()
                .kind(),
            ErrorKind::NotFound
        );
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
    fn keep_copy_as_names_the_copy_by_suffix_and_numbers_like_keep_copy() {
        let dir = test_dir("keep-copy-as");
        let path = dir.join("config.toml");
        fs::write(&path, "a").unwrap();
        assert_eq!(
            keep_copy_as(&path, "v0").unwrap(),
            dir.join("config.toml.v0")
        );
        assert_eq!(
            keep_copy_as(&path, "v0").unwrap(),
            dir.join("config.toml.v0"),
            "same bytes reuse the copy"
        );
        fs::write(&path, "b").unwrap();
        assert_eq!(
            keep_copy_as(&path, "v0").unwrap(),
            dir.join("config.toml.v0.1")
        );
        assert_eq!(fs::read_to_string(dir.join("config.toml.v0")).unwrap(), "a");
        assert_eq!(keep_copy(&path).unwrap(), dir.join("config.toml.broken"));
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

    #[cfg(unix)]
    #[test]
    fn move_aside_fills_a_gap_and_counts_folders_and_dangling_links_as_taken() {
        let dir = test_dir("aside-gap");
        let path = dir.join("data.json");
        fs::create_dir(dir.join("data.json.broken")).unwrap();
        crate::testing::symlink(dir.join("nowhere"), dir.join("data.json.broken.1"));
        fs::write(dir.join("data.json.broken.3"), "older").unwrap();
        fs::write(&path, "new").unwrap();
        assert_eq!(move_aside(&path).unwrap(), dir.join("data.json.broken.2"));
        fs::write(&path, "newer").unwrap();
        assert_eq!(move_aside(&path).unwrap(), dir.join("data.json.broken.4"));
        assert_eq!(fs::read(dir.join("data.json.broken.3")).unwrap(), b"older");
        assert!(dir.join("data.json.broken").is_dir());
    }

    #[test]
    fn a_broken_copy_is_found_by_every_name_move_aside_gives_and_only_for_its_file() {
        let dir = test_dir("aside-has-copy");
        let path = dir.join("history.json");
        assert!(!has_broken_copy(&path), "empty folder");
        assert!(!has_broken_copy(&dir.join("nope").join("history.json")));
        fs::write(&path, "ok").unwrap();
        fs::write(dir.join("other.json.broken"), "x").unwrap();
        fs::write(dir.join("history.jsonx.broken"), "x").unwrap();
        assert!(!has_broken_copy(&path), "another file's copy");
        for copy in [
            "history.json.broken",
            "history.json.broken.1",
            "history.json.broken.7",
        ] {
            fs::write(dir.join(copy), "x").unwrap();
            assert!(has_broken_copy(&path), "{copy}");
            fs::remove_file(dir.join(copy)).unwrap();
            assert!(!has_broken_copy(&path), "{copy} removed");
        }
        fs::write(&path, "broken").unwrap();
        move_aside(&path).unwrap();
        assert!(has_broken_copy(&path), "missing file, copy kept");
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

    #[test]
    fn a_written_file_is_the_owners_only_and_so_are_the_folders_it_creates() {
        let dir = test_dir("private-write");
        set_mode(&dir, 0o755);
        let path = dir.join("a").join("b").join("history.json");
        write_atomically(&path, b"secret").unwrap();
        assert_mode(&path, 0o600);
        assert_mode(&dir.join("a"), 0o700);
        assert_mode(&dir.join("a").join("b"), 0o700);
        assert_mode(&dir, 0o755);
    }

    #[test]
    fn writing_over_a_looser_file_or_a_looser_stale_temp_gives_an_owner_only_file() {
        let dir = test_dir("private-replace");
        let path = dir.join("history.json");
        fs::write(&path, b"old").unwrap();
        set_mode(&path, 0o644);
        write_atomically(&path, b"new").unwrap();
        assert_mode(&path, 0o600);
        let temp = temp_path(&path);
        fs::write(&temp, b"left by a crash").unwrap();
        set_mode(&temp, 0o666);
        write_atomically(&path, b"newer").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"newer");
        assert_mode(&path, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_stale_temp_that_is_a_link_is_replaced_and_its_target_is_not_written() {
        let dir = test_dir("private-temp-link");
        let elsewhere = test_dir("private-temp-link-outside");
        let outside = elsewhere.join("target");
        fs::write(&outside, b"untouched").unwrap();
        crate::testing::symlink(&outside, temp_path(&dir.join("history.json")));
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
        assert_mode(&copy, 0o600);
    }
}
