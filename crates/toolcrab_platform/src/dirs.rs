//! Where the app keeps its files: the config (`config.toml`), its data (histories, stores) and
//! its runtime files (the IPC socket). On macOS all three are
//! `~/Library/Application Support/toolcrab`; the XDG mapping (`xdg_dirs`) is pure path logic,
//! ready for a Linux backend.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The app's three folders. They may not exist yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirs {
    /// `config.toml`.
    pub config: PathBuf,
    /// Histories and stores (`clipboard/`, `audio/`, `color/`, `timer/`).
    pub data: PathBuf,
    /// Files that live only while the app runs (the IPC socket); owner-only.
    pub runtime: PathBuf,
}

const APP: &str = "toolcrab";

/// macOS: one folder for all three, `$HOME/Library/Application Support/toolcrab`.
pub fn macos_dirs(home: &Path) -> AppDirs {
    let dir = home.join("Library/Application Support").join(APP);
    AppDirs {
        config: dir.clone(),
        data: dir.clone(),
        runtime: dir,
    }
}

/// The XDG Base Directory mapping from the environment `env`: `$XDG_CONFIG_HOME/toolcrab`
/// (default `~/.config`), `$XDG_DATA_HOME/toolcrab` (default `~/.local/share`) and
/// `$XDG_RUNTIME_DIR/toolcrab`. A relative or empty value is ignored, as the spec says. Without
/// a runtime dir the socket goes in the data folder, never in a shared `/tmp`.
pub fn xdg_dirs(env: impl Fn(&str) -> Option<String>) -> Result<AppDirs> {
    let absolute = |name: &str| {
        env(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let home = absolute("HOME").context("HOME is not set to an absolute path")?;
    let config = absolute("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    let data = absolute("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
    let data = data.join(APP);
    let runtime = absolute("XDG_RUNTIME_DIR").map_or_else(|| data.clone(), |dir| dir.join(APP));
    Ok(AppDirs {
        config: config.join(APP),
        data,
        runtime,
    })
}

/// This OS's folders for the app.
pub fn app_dirs() -> Result<AppDirs> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").context("HOME is not set")?;
        Ok(macos_dirs(Path::new(&home)))
    }

    #[cfg(target_os = "linux")]
    return xdg_dirs(|name| std::env::var(name).ok());

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Err(crate::Unsupported("a folder for the app's files").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        }
    }

    #[test]
    fn macos_keeps_one_folder_for_config_data_and_the_socket() {
        let dirs = macos_dirs(Path::new("/Users/someone"));
        let dir = PathBuf::from("/Users/someone/Library/Application Support/toolcrab");
        assert_eq!(dirs.config, dir);
        assert_eq!(dirs.data, dir);
        assert_eq!(dirs.runtime, dir);
    }

    #[test]
    fn xdg_uses_the_set_folders_each_with_its_own_app_folder() {
        let dirs = xdg_dirs(env(&[
            ("HOME", "/home/someone"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("XDG_DATA_HOME", "/data"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ]))
        .unwrap();
        assert_eq!(
            dirs,
            AppDirs {
                config: "/cfg/toolcrab".into(),
                data: "/data/toolcrab".into(),
                runtime: "/run/user/1000/toolcrab".into(),
            }
        );
    }

    #[test]
    fn xdg_falls_back_to_the_home_defaults_and_ignores_relative_or_empty_values() {
        let defaults = AppDirs {
            config: "/home/someone/.config/toolcrab".into(),
            data: "/home/someone/.local/share/toolcrab".into(),
            runtime: "/home/someone/.local/share/toolcrab".into(),
        };
        assert_eq!(
            xdg_dirs(env(&[("HOME", "/home/someone")])).unwrap(),
            defaults,
            "nothing set: no runtime dir, so the socket stays in the owner's data folder"
        );
        assert_eq!(
            xdg_dirs(env(&[
                ("HOME", "/home/someone"),
                ("XDG_CONFIG_HOME", "relative/cfg"),
                ("XDG_DATA_HOME", ""),
                ("XDG_RUNTIME_DIR", "run"),
            ]))
            .unwrap(),
            defaults
        );
    }

    #[test]
    fn xdg_needs_an_absolute_home() {
        assert!(xdg_dirs(env(&[])).is_err());
        assert!(xdg_dirs(env(&[("HOME", "")])).is_err());
        assert!(xdg_dirs(env(&[("HOME", "home")])).is_err());
        assert!(
            xdg_dirs(env(&[("HOME", "home"), ("XDG_CONFIG_HOME", "/cfg")])).is_err(),
            "the data folder still needs it"
        );
    }
}
