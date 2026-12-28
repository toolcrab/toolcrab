//! A feature's saved state as one JSON file `{"version": N, …}`: loading it (a broken or newer file
//! is moved aside, never written over) and saving it through [`write_atomically`].

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::files::{move_aside, write_atomically};

/// Where [`VersionedFile::load`] moved a broken file: `error.downcast_ref::<MovedAside>()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedAside(pub PathBuf);

impl std::fmt::Display for MovedAside {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "moved to {}", self.0.display())
    }
}

/// One kind of versioned file: the version this app writes and the texts of its errors.
#[derive(Debug, Clone, Copy)]
pub struct VersionedFile {
    /// A file with any other `version` is broken (a newer app's format is never guessed at).
    pub version: u32,
    /// Context of a file that is not JSON or has no numeric `version`, e.g. "not a timers file".
    pub not_this_file: &'static str,
    /// Followed by the version found, e.g. "unknown timers version".
    pub unknown_version: &'static str,
    /// Context of a file with the right version whose content does not deserialize.
    pub invalid: &'static str,
}

impl VersionedFile {
    /// Reads `path` as `F` and turns it into `T` with `convert`. A missing file is `Ok(None)`. A
    /// broken file (unreadable, not JSON, another version, `F` or `convert` fails) is moved aside
    /// with [`move_aside`] and the error names the file and where it went, or why it could not be
    /// moved (then the file stays); the caller starts empty. Where it went is also the error's
    /// [`MovedAside`] context.
    pub fn load<F: DeserializeOwned, T>(
        &self,
        path: &Path,
        convert: impl FnOnce(F) -> Result<T>,
    ) -> Result<Option<T>> {
        let loaded = match fs::read(path) {
            Ok(bytes) => self.parse(&bytes).and_then(convert),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => Err(anyhow::Error::from(error).context("cannot read the file")),
        };
        let error = match loaded {
            Ok(value) => return Ok(Some(value)),
            Err(error) => error.context(format!("broken {}", path.display())),
        };
        match move_aside(path) {
            Ok(broken) => Err(error.context(MovedAside(broken))),
            Err(rename_error) => {
                Err(error.context(format!("cannot move it aside: {rename_error}")))
            }
        }
    }

    /// Writes `file` (which carries `version` itself) as pretty JSON, atomically.
    pub fn save(&self, path: &Path, file: &impl Serialize) -> Result<()> {
        write_atomically(path, &serde_json::to_vec_pretty(file)?)
    }

    fn parse<F: DeserializeOwned>(&self, bytes: &[u8]) -> Result<F> {
        #[derive(serde::Deserialize)]
        struct Version {
            version: u32,
        }
        // The version first, so a newer format is reported as such.
        let Version { version } = serde_json::from_slice(bytes).context(self.not_this_file)?;
        if version != self.version {
            bail!("{} {version}", self.unknown_version);
        }
        serde_json::from_slice(bytes).context(self.invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;
    use crate::testing::assert_mode;
    use serde::Deserialize;

    const NOTES: VersionedFile = VersionedFile {
        version: 3,
        not_this_file: "not a notes file",
        unknown_version: "unknown notes version",
        invalid: "invalid notes",
    };

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct NotesFile {
        version: u32,
        notes: Vec<String>,
    }

    fn notes(dir: &Path) -> Result<Option<Vec<String>>> {
        NOTES.load(&dir.join("notes.json"), |file: NotesFile| Ok(file.notes))
    }

    #[test]
    fn a_saved_file_is_pretty_json_for_the_owner_only_and_loads_back() {
        let tmp = test_dir("versioned-round-trip");
        let dir = tmp.join("feature");
        let file = NotesFile {
            version: 3,
            notes: vec!["a ✓".into()],
        };
        NOTES.save(&dir.join("notes.json"), &file).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("notes.json")).unwrap(),
            "{\n  \"version\": 3,\n  \"notes\": [\n    \"a ✓\"\n  ]\n}"
        );
        assert_mode(&dir.join("notes.json"), 0o600);
        assert_mode(&dir, 0o700);
        assert_eq!(notes(&dir).unwrap(), Some(vec!["a ✓".to_string()]));
    }

    #[test]
    fn a_missing_file_or_folder_is_none_and_nothing_is_made() {
        let tmp = test_dir("versioned-missing");
        assert_eq!(notes(&tmp).unwrap(), None);
        assert_eq!(notes(&tmp.join("nope")).unwrap(), None);
        assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0);
    }

    fn broken(content: &[u8]) -> (String, String) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let tmp = test_dir(&format!("versioned-broken-{number}"));
        let path = tmp.join("notes.json");
        fs::write(&path, content).unwrap();
        let error = format!("{:#}", notes(&tmp).unwrap_err());
        assert!(!path.exists(), "moved aside");
        assert_eq!(fs::read(tmp.join("notes.json.broken")).unwrap(), content);
        assert_eq!(notes(&tmp).unwrap(), None, "empty afterwards");
        (error, path.display().to_string())
    }

    #[test]
    fn every_version_but_this_one_is_broken_with_its_number() {
        for version in [0, 2, 4, u32::MAX] {
            let (error, path) = broken(format!(r#"{{"version":{version},"notes":[]}}"#).as_bytes());
            assert_eq!(
                error,
                format!("moved to {path}.broken: broken {path}: unknown notes version {version}")
            );
        }
    }

    #[test]
    fn not_json_or_no_usable_version_is_not_this_file() {
        for content in [
            b"".as_slice(),
            b"\xff\x00",
            b"[]",
            br#"{"notes":[]}"#,
            br#"{"version":"3","notes":[]}"#,
            br#"{"version":-1,"notes":[]}"#,
            br#"{"version":3,"notes":["#,
        ] {
            let (error, path) = broken(content);
            let start = format!("moved to {path}.broken: broken {path}: not a notes file: ");
            assert!(error.starts_with(&start), "{content:?}: {error}");
        }
    }

    #[test]
    fn the_right_version_with_a_bad_body_is_invalid() {
        for content in [
            br#"{"version":3}"#.as_slice(),
            br#"{"version":3,"notes":"a"}"#,
            br#"{"version":3,"notes":[1]}"#,
        ] {
            let (error, path) = broken(content);
            let start = format!("moved to {path}.broken: broken {path}: invalid notes: ");
            assert!(error.starts_with(&start), "{content:?}: {error}");
        }
    }

    #[test]
    fn a_failed_conversion_is_broken_with_its_own_message() {
        let tmp = test_dir("versioned-convert");
        let path = tmp.join("notes.json");
        fs::write(&path, br#"{"version":3,"notes":[""]}"#).unwrap();
        let loaded = NOTES.load(&path, |file: NotesFile| {
            if file.notes.iter().any(String::is_empty) {
                bail!("an empty note");
            }
            Ok(file.notes)
        });
        let path = path.display().to_string();
        assert_eq!(
            format!("{:#}", loaded.unwrap_err()),
            format!("moved to {path}.broken: broken {path}: an empty note")
        );
    }

    #[test]
    fn an_earlier_broken_copy_is_kept_and_the_next_number_is_taken() {
        let tmp = test_dir("versioned-numbered");
        fs::write(tmp.join("notes.json.broken"), b"first").unwrap();
        fs::write(tmp.join("notes.json"), b"second").unwrap();
        let error = notes(&tmp).unwrap_err();
        let moved = tmp.join("notes.json.broken.1");
        assert_eq!(
            error.downcast_ref::<MovedAside>(),
            Some(&MovedAside(moved.clone()))
        );
        let error = format!("{error:#}");
        assert!(error.starts_with(&format!("moved to {}", moved.display())));
        assert_eq!(fs::read(tmp.join("notes.json.broken")).unwrap(), b"first");
        assert_eq!(
            fs::read(tmp.join("notes.json.broken.1")).unwrap(),
            b"second"
        );
    }

    #[test]
    fn an_unreadable_file_is_moved_aside_too() {
        let tmp = test_dir("versioned-unreadable");
        fs::create_dir(tmp.join("notes.json")).unwrap();
        let error = format!("{:#}", notes(&tmp).unwrap_err());
        assert!(error.contains(": cannot read the file: "), "{error}");
        assert!(tmp.join("notes.json.broken").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_moved_stays_and_the_error_says_why() {
        let tmp = test_dir("versioned-stuck");
        let path = tmp.join("notes.json");
        fs::write(&path, b"x").unwrap();
        crate::testing::set_mode(&tmp, 0o500);
        let loaded = notes(&tmp).map_err(|error| {
            assert!(error.downcast_ref::<MovedAside>().is_none());
            format!("{error:#}")
        });
        crate::testing::set_mode(&tmp, 0o700);
        let start = format!(
            "cannot move it aside: Permission denied (os error 13): broken {}: not a notes file: ",
            path.display()
        );
        let error = loaded.unwrap_err();
        assert!(error.starts_with(&start), "{error}");
        assert_eq!(fs::read(&path).unwrap(), b"x");
    }
}
