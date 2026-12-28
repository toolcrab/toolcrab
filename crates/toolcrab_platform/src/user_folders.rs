//! The user's own Desktop, Documents and Downloads folders, where they really are: Linux
//! translates their names and Windows (OneDrive) moves them. The rules are plain Rust, tested on
//! every OS.

use std::path::{Path, PathBuf};

/// The user's folders; `None` for one that is switched off or cannot be told. Before
/// [`UserFolders::existing`] one may be missing or on a disk that is not connected.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserFolders {
    pub desktop: Option<PathBuf>,
    pub documents: Option<PathBuf>,
    pub downloads: Option<PathBuf>,
}

impl UserFolders {
    /// The known folders in the order Desktop, Documents, Downloads, each path once.
    pub fn all(&self) -> Vec<&Path> {
        let mut all: Vec<&Path> = Vec::new();
        for folder in [&self.desktop, &self.documents, &self.downloads]
            .into_iter()
            .flatten()
        {
            if !all.contains(&folder.as_path()) {
                all.push(folder);
            }
        }
        all
    }

    /// Those that are folders now. Asks the disk for the facts of each and lists none, so macOS
    /// asks the user nothing; a disk that does not answer blocks it.
    pub fn existing(self) -> Self {
        let there = |folder: Option<PathBuf>| folder.filter(|path| path.is_dir());
        Self {
            desktop: there(self.desktop),
            documents: there(self.documents),
            downloads: there(self.downloads),
        }
    }
}

/// macOS: under `home`, with the same names in every language.
pub fn macos_user_folders(home: &Path) -> UserFolders {
    UserFolders {
        desktop: Some(home.join("Desktop")),
        documents: Some(home.join("Documents")),
        downloads: Some(home.join("Downloads")),
    }
}

/// Linux: from the text of `user-dirs.dirs` (`None` when it cannot be read). An entry that is
/// `home` or holds it is switched off: that is how xdg-user-dirs disables a folder. A folder
/// without a valid entry is the English one in `home` if `is_folder` says it exists.
pub fn xdg_user_folders(
    home: &Path,
    user_dirs: Option<&str>,
    is_folder: impl Fn(&Path) -> bool,
) -> UserFolders {
    let folder = |key: &str, english: &str| match entry(home, user_dirs.unwrap_or_default(), key) {
        Some(path) => Some(path).filter(|path| !home.starts_with(path)),
        None => Some(home.join(english)).filter(|path| is_folder(path)),
    };
    UserFolders {
        desktop: folder("XDG_DESKTOP_DIR", "Desktop"),
        documents: folder("XDG_DOCUMENTS_DIR", "Documents"),
        downloads: folder("XDG_DOWNLOAD_DIR", "Downloads"),
    }
}

/// The last valid `key="value"` line of a `user-dirs.dirs` text; a value is `$HOME`,
/// `$HOME/…` or an absolute path, with a backslash before a special character.
fn entry(home: &Path, text: &str, key: &str) -> Option<PathBuf> {
    text.lines().rev().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        if name.trim() != key {
            return None;
        }
        let value = unquoted(value.trim())?;
        match value.strip_prefix("$HOME") {
            Some("") => Some(home.to_path_buf()),
            Some(rest) => Some(home.join(rest.strip_prefix('/')?.trim_start_matches('/'))),
            None => value.starts_with('/').then(|| PathBuf::from(value)),
        }
    })
}

/// The text between the double quotes that `value` starts with, its backslashes resolved.
fn unquoted(value: &str) -> Option<String> {
    let mut chars = value.strip_prefix('"')?.chars();
    let mut text = String::new();
    loop {
        match chars.next()? {
            '"' => return Some(text),
            '\\' => text.push(chars.next()?),
            other => text.push(other),
        }
    }
}

/// Windows: the known folders as the system gives them, without one that is the user's
/// `profile` folder itself or holds it.
pub fn windows_user_folders(profile: Option<&str>, known: UserFolders) -> UserFolders {
    let normal = |path: &str| format!("{}\\", path.trim_end_matches('\\').to_lowercase());
    let profile = profile.filter(|path| !path.is_empty()).map(normal);
    let kept = |folder: Option<PathBuf>| {
        folder.filter(|path| {
            let path = path.to_string_lossy();
            !path.is_empty()
                && !profile
                    .as_ref()
                    .is_some_and(|profile| profile.starts_with(&normal(&path)))
        })
    };
    UserFolders {
        desktop: kept(known.desktop),
        documents: kept(known.documents),
        downloads: kept(known.downloads),
    }
}

/// This user's folders. Lists none of them, so macOS asks for no permission.
pub fn user_folders() -> UserFolders {
    #[cfg(target_os = "macos")]
    return crate::dirs::absolute(&|name| std::env::var(name).ok(), "HOME")
        .map(|home| macos_user_folders(&home))
        .unwrap_or_default();

    #[cfg(target_os = "linux")]
    {
        let env = |name: &str| std::env::var(name).ok();
        let Some(home) = crate::dirs::absolute(&env, "HOME") else {
            return UserFolders::default();
        };
        let config =
            crate::dirs::absolute(&env, "XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let user_dirs = std::fs::read_to_string(config.join("user-dirs.dirs")).ok();
        xdg_user_folders(&home, user_dirs.as_deref(), Path::is_dir)
    }

    #[cfg(target_os = "windows")]
    return windows_user_folders(
        std::env::var("USERPROFILE").ok().as_deref(),
        crate::windows::user_folders::known(),
    );

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    UserFolders::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_folders_that_are_there_are_existing() {
        let dir = std::env::temp_dir().join(format!("toolcrab-existing-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Desktop")).unwrap();
        std::fs::write(dir.join("Downloads"), "a file").unwrap();
        let found = macos_user_folders(&dir).existing();
        std::fs::remove_dir_all(&dir).unwrap();
        let desktop = Some(dir.join("Desktop"));
        assert_eq!(
            found,
            UserFolders {
                desktop,
                ..UserFolders::default()
            }
        );
        assert_eq!(UserFolders::default().existing(), UserFolders::default());
    }

    const HOME: &str = "/home/someone";

    fn folders(desktop: &str, documents: &str, downloads: &str) -> UserFolders {
        let folder = |path: &str| (!path.is_empty()).then(|| PathBuf::from(path));
        UserFolders {
            desktop: folder(desktop),
            documents: folder(documents),
            downloads: folder(downloads),
        }
    }

    /// The Documents folder of a file with only this line; no folder exists on the disk.
    fn documents(line: &str) -> Option<PathBuf> {
        xdg_user_folders(Path::new(HOME), Some(line), |_| false).documents
    }

    #[test]
    fn macos_folders_are_in_the_home_folder() {
        assert_eq!(
            macos_user_folders(Path::new("/Users/someone")),
            folders(
                "/Users/someone/Desktop",
                "/Users/someone/Documents",
                "/Users/someone/Downloads"
            )
        );
    }

    #[test]
    fn linux_reads_translated_and_absolute_folders() {
        let text = "# This file is written by xdg-user-dirs-update\n\
                    # XDG_DESKTOP_DIR=\"$HOME/commented\"\n\
                    \n\
                    XDG_DESKTOP_DIR=\"$HOME/Рабочий стол\"\n\
                    XDG_DOWNLOAD_DIR=\"/mnt/data/Загрузки\"\n\
                    XDG_TEMPLATES_DIR=\"$HOME/Шаблоны\"\n\
                    XDG_DOCUMENTS_DIR=\"$HOME/Документы\"\n";
        assert_eq!(
            xdg_user_folders(Path::new(HOME), Some(text), |_| panic!("no need to look")),
            folders(
                "/home/someone/Рабочий стол",
                "/home/someone/Документы",
                "/mnt/data/Загрузки"
            )
        );
    }

    #[test]
    fn a_linux_entry_follows_the_shell_quoting() {
        for (line, path) in [
            (r#"XDG_DOCUMENTS_DIR="$HOME/a b""#, "/home/someone/a b"),
            (r#"  XDG_DOCUMENTS_DIR = "$HOME/a"  "#, "/home/someone/a"),
            (r#"XDG_DOCUMENTS_DIR="$HOME/a/""#, "/home/someone/a"),
            (r#"XDG_DOCUMENTS_DIR="$HOME//a""#, "/home/someone/a"),
            (
                r#"XDG_DOCUMENTS_DIR="$HOME/\"a\" \$b\\c""#,
                r#"/home/someone/"a" $b\c"#,
            ),
            (r#"XDG_DOCUMENTS_DIR="/data/a" # mine"#, "/data/a"),
            (
                "XDG_DOCUMENTS_DIR=\"$HOME/old\"\nXDG_DOCUMENTS_DIR=\"$HOME/new\"",
                "/home/someone/new",
            ),
        ] {
            assert_eq!(documents(line), Some(PathBuf::from(path)), "{line}");
        }
    }

    #[test]
    fn a_linux_entry_that_is_the_home_folder_switches_the_folder_off() {
        for value in [
            "$HOME",
            "$HOME/",
            "$HOME/.",
            "/home/someone",
            "/home/someone/",
            "/home",
            "/",
        ] {
            let text = format!("XDG_DOCUMENTS_DIR=\"{value}\"");
            let found = xdg_user_folders(Path::new(HOME), Some(&text), |_| true);
            assert_eq!(found.documents, None, "{value}");
        }
    }

    #[test]
    fn a_missing_or_broken_linux_entry_gives_the_english_folder_only_if_it_exists() {
        let documents_only = |path: &Path| path == Path::new("/home/someone/Documents");
        let english = folders("", "/home/someone/Documents", "");
        for text in [
            None,
            Some(""),
            Some("XDG_DOCUMENTS_DIR=$HOME/unquoted"),
            Some("XDG_DOCUMENTS_DIR=\"$HOME/open"),
            Some("XDG_DOCUMENTS_DIR=\"relative\""),
            Some("XDG_DOCUMENTS_DIR=\"$HOMER/a\""),
            Some("XDG_DOCUMENTS_DIR=\"\""),
            Some("XDG_DOCUMENTS_DIR"),
        ] {
            let found = xdg_user_folders(Path::new(HOME), text, documents_only);
            assert_eq!(found, english, "{text:?}");
            let none = xdg_user_folders(Path::new(HOME), text, |_| false);
            assert_eq!(none, UserFolders::default(), "{text:?}");
        }
    }

    #[test]
    fn windows_keeps_folders_moved_by_onedrive_or_to_another_disk() {
        let moved = folders(
            r"C:\Users\someone\OneDrive\Desktop",
            r"C:\Users\someone\OneDrive - Firma\Документы",
            r"D:\Downloads",
        );
        for profile in [Some(r"C:\Users\someone"), Some(""), None] {
            assert_eq!(windows_user_folders(profile, moved.clone()), moved);
        }
    }

    #[test]
    fn windows_leaves_out_a_folder_that_is_or_holds_the_profile() {
        let profile = Some(r"C:\Users\someone");
        for path in [
            r"C:\Users\someone",
            r"c:\users\SOMEONE\",
            r"C:\Users",
            r"C:\",
        ] {
            let found = windows_user_folders(profile, folders(path, "", r"C:\Users\some"));
            assert_eq!(found, folders("", "", r"C:\Users\some"), "{path}");
        }
        let empty = UserFolders {
            desktop: Some(PathBuf::new()),
            ..UserFolders::default()
        };
        assert_eq!(windows_user_folders(profile, empty), UserFolders::default());
    }

    #[test]
    fn all_lists_each_known_folder_once_in_order() {
        assert_eq!(
            folders("/a", "/b", "/c").all(),
            [Path::new("/a"), Path::new("/b"), Path::new("/c")]
        );
        assert_eq!(
            folders("/a", "", "/a").all(),
            [Path::new("/a")],
            "one folder for two uses"
        );
        assert_eq!(UserFolders::default().all(), Vec::<&Path>::new());
    }
}
