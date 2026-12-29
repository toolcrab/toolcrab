//! The entries Toolcrab leaves in the OS that start a program (the login entry, the apps-menu
//! entry): whose an entry is by the program it starts, and what became of it when its removal
//! was asked. Several copies of Toolcrab on one machine share these entries, so a copy that goes
//! away takes only its own.

use std::io;
use std::path::{Path, PathBuf};

use anyhow::Result;

/// The program an entry starts, as its text says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryProgram {
    /// As written there: it may be relative, be a link, or be gone.
    Path(PathBuf),
    /// The entry names none, or in a form that cannot be read for sure.
    NotUnderstood,
}

/// Why an entry stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptFor {
    /// It starts this other program, which exists or cannot be looked at.
    OtherProgram(PathBuf),
    /// Which program it starts cannot be told.
    NotUnderstood,
}

/// What became of an entry whose removal was asked.
#[derive(Debug)]
pub enum EntryRemoval {
    Removed,
    /// There was no entry; a success.
    NothingThere,
    /// The entry is as it was.
    Kept(KeptFor),
    /// The error names what could not be read or removed. Asking again is safe and goes on with
    /// what is left.
    Failed(anyhow::Error),
}

/// Why the entry that starts `named` is not for the copy of Toolcrab at `asking` to remove;
/// `None` when it is: it starts `asking`, also through a link, or a program that is gone.
/// `real_path` gives the absolute path of an existing file with its links resolved, as
/// [`std::fs::canonicalize`] does, and its error kind tells a file that is gone from one that
/// cannot be looked at. A path that is not absolute, or that lost characters when it was read as
/// Unicode, is not understood.
pub fn kept_for(
    named: &EntryProgram,
    asking: &Path,
    real_path: impl Fn(&Path) -> io::Result<PathBuf>,
) -> Option<KeptFor> {
    let EntryProgram::Path(named) = named else {
        return Some(KeptFor::NotUnderstood);
    };
    let whole = !named
        .to_string_lossy()
        .contains(char::REPLACEMENT_CHARACTER);
    if !named.is_absolute() || !whole {
        return Some(KeptFor::NotUnderstood);
    }
    if named == asking {
        return None;
    }
    let ours = match real_path(named) {
        Ok(real) => real_path(asking).is_ok_and(|asking| asking == real),
        Err(error) => matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        ),
    };
    (!ours).then(|| KeptFor::OtherProgram(named.clone()))
}

/// Runs `remove` when the entry that reads as `named` (`None`: there is none) is for the copy of
/// Toolcrab at `asking` to remove ([`kept_for`]).
pub fn remove_own(
    named: Result<Option<EntryProgram>>,
    asking: &Path,
    remove: impl FnOnce() -> Result<()>,
) -> EntryRemoval {
    let named = match named {
        Ok(Some(named)) => named,
        Ok(None) => return EntryRemoval::NothingThere,
        Err(error) => return EntryRemoval::Failed(error),
    };
    if let Some(reason) = kept_for(&named, asking, |path| std::fs::canonicalize(path)) {
        return EntryRemoval::Kept(reason);
    }
    match remove() {
        Ok(()) => EntryRemoval::Removed,
        Err(error) => EntryRemoval::Failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::login_item::{program, render};
    use crate::login_item::{LoginCommand, read_entry, remove_entry};
    use crate::owner_only::testing::test_dir;
    use std::fs;

    fn absolute(name: &str) -> PathBuf {
        let root = if cfg!(windows) { r"C:\" } else { "/" };
        Path::new(root).join(name)
    }

    fn named(path: impl Into<PathBuf>) -> EntryProgram {
        EntryProgram::Path(path.into())
    }

    fn fails(kind: io::ErrorKind) -> impl Fn(&Path) -> io::Result<PathBuf> {
        move |_| Err(kind.into())
    }

    fn itself(path: &Path) -> io::Result<PathBuf> {
        Ok(path.to_path_buf())
    }

    #[test]
    fn an_entry_of_this_program_or_of_a_gone_one_is_taken() {
        let asking = absolute("toolcrab");
        assert_eq!(kept_for(&named(&asking), &asking, itself), None);
        for kind in [io::ErrorKind::NotFound, io::ErrorKind::NotADirectory] {
            assert_eq!(
                kept_for(&named(absolute("old")), &asking, fails(kind)),
                None,
                "{kind:?}"
            );
        }
        assert_eq!(
            kept_for(
                &named(&asking),
                &asking,
                fails(io::ErrorKind::PermissionDenied)
            ),
            None,
            "the same path needs no look at the disk"
        );
    }

    #[test]
    fn an_entry_of_another_program_that_exists_or_cannot_be_looked_at_is_kept() {
        let asking = absolute("toolcrab");
        for other in ["toolcrab2", "tool", "toolcrab/toolcrab"] {
            let other = absolute(other);
            assert_eq!(
                kept_for(&named(&other), &asking, itself),
                Some(KeptFor::OtherProgram(other))
            );
        }
        let other = absolute("other");
        assert_eq!(
            kept_for(
                &named(&other),
                &asking,
                fails(io::ErrorKind::PermissionDenied)
            ),
            Some(KeptFor::OtherProgram(other.clone())),
            "not proved gone"
        );
        let asking_is_gone = |path: &Path| {
            if path == asking {
                Err(io::ErrorKind::NotFound.into())
            } else {
                itself(path)
            }
        };
        assert_eq!(
            kept_for(&named(&other), &asking, asking_is_gone),
            Some(KeptFor::OtherProgram(other.clone()))
        );
    }

    #[test]
    fn two_paths_that_lead_to_one_file_are_one_program() {
        let asking = absolute("link/toolcrab");
        let real = |_: &Path| Ok(absolute("real/toolcrab"));
        assert_eq!(
            kept_for(&named(absolute("bin/toolcrab")), &asking, real),
            None
        );
    }

    #[test]
    fn a_program_that_cannot_be_told_is_never_taken() {
        let asking = absolute("toolcrab");
        let gone = fails(io::ErrorKind::NotFound);
        let unclear = [
            EntryProgram::NotUnderstood,
            named(""),
            named("toolcrab"),
            named("./toolcrab"),
            named("env"),
            named("%LOCALAPPDATA%\\Toolcrab\\toolcrab.exe"),
            named(absolute("caf\u{fffd}/toolcrab")),
        ];
        for entry in unclear {
            assert_eq!(
                kept_for(&entry, &asking, &gone),
                Some(KeptFor::NotUnderstood),
                "{entry:?}"
            );
        }
    }

    fn entry_for(program: &Path) -> String {
        let command = LoginCommand {
            program: program.into(),
            args: vec!["--background".into()],
        };
        render(&command, "Toolcrab", "org.toolcrab.Toolcrab").unwrap()
    }

    fn remove_file(entry: &Path, asking: &Path) -> EntryRemoval {
        remove_own(read_entry(entry, program), asking, || remove_entry(entry))
    }

    #[test]
    fn the_file_of_this_program_goes_once_and_a_second_run_finds_nothing() {
        let dir = test_dir("own-entry");
        let asking = dir.join("My Apps 100%").join("toolcrab");
        fs::create_dir(asking.parent().unwrap()).unwrap();
        fs::write(&asking, "").unwrap();
        let entry = dir.join("entry");
        for starts in [asking.clone(), dir.join("gone")] {
            fs::write(&entry, entry_for(&starts)).unwrap();
            assert!(matches!(
                remove_file(&entry, &asking),
                EntryRemoval::Removed
            ));
            assert!(!entry.exists());
            assert!(matches!(
                remove_file(&entry, &asking),
                EntryRemoval::NothingThere
            ));
        }
        assert!(asking.is_file(), "the program itself is not touched");
    }

    #[test]
    fn the_file_of_another_copy_or_not_understood_stays_byte_for_byte() {
        let dir = test_dir("kept-entry");
        let (asking, other) = (dir.join("toolcrab"), dir.join("other"));
        fs::write(&asking, "").unwrap();
        fs::write(&other, "").unwrap();
        let entry = dir.join("entry");
        let cases = [
            (
                entry_for(&other).into_bytes(),
                KeptFor::OtherProgram(other.clone()),
            ),
            (Vec::new(), KeptFor::NotUnderstood),
            (
                b"[Desktop Entry]\nExec=/opt/caf\xe9/toolcrab\n".to_vec(),
                KeptFor::NotUnderstood,
            ),
        ];
        for (bytes, reason) in cases {
            fs::write(&entry, &bytes).unwrap();
            for _ in 0..2 {
                match remove_file(&entry, &asking) {
                    EntryRemoval::Kept(kept) => assert_eq!(kept, reason),
                    outcome => panic!("{outcome:?}"),
                }
            }
            assert_eq!(fs::read(&entry).unwrap(), bytes);
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_entry_that_starts_this_program_through_a_link_goes() {
        let dir = test_dir("linked-entry");
        let (asking, link) = (dir.join("toolcrab"), dir.join("link"));
        fs::write(&asking, "").unwrap();
        std::os::unix::fs::symlink(&asking, &link).unwrap();
        let entry = dir.join("entry");
        fs::write(&entry, entry_for(&link)).unwrap();
        assert!(matches!(
            remove_file(&entry, &asking),
            EntryRemoval::Removed
        ));
        assert!(link.exists(), "only the entry goes");
    }

    #[test]
    fn a_failed_read_or_removal_is_reported_with_its_error() {
        let asking = absolute("toolcrab");
        let unread = remove_own(Err(anyhow::anyhow!("no read")), &asking, || {
            panic!("nothing may be removed unread")
        });
        assert!(matches!(unread, EntryRemoval::Failed(error) if error.to_string() == "no read"));
        let stuck = remove_own(Ok(Some(named(&asking))), &asking, || {
            Err(anyhow::anyhow!("no removal"))
        });
        assert!(matches!(stuck, EntryRemoval::Failed(error) if error.to_string() == "no removal"));
    }
}
