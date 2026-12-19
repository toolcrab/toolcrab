//! Where the app keeps its files. On macOS every kind is `~/Library/Application Support/toolcrab`,
//! as always; the XDG mapping (`xdg_dirs`) and the Windows mapping (`windows_dirs`) are pure
//! path logic, ready for those backends and tested everywhere.
//!
//! | Kind | Holds |
//! | --- | --- |
//! | `config` | `config.toml` and the copy of a config that failed to load |
//! | `data` | what the user would miss: the clipboard history (`clipboard/`), the colour history (`color/`) |
//! | `state` | what the app remembers between runs: app volumes (`audio/`), timers (`timer/`), the paste permission (`paste/`) |
//! | `cache` | what can be made again: the updater's downloads (`updates/`) |
//! | `runtime` | files that live only while the app runs: the IPC socket; `None` where IPC is no file (Windows: a named pipe) |

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The app's folders. They may not exist yet; each is made owner-only before use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirs {
    pub config: PathBuf,
    pub data: PathBuf,
    pub state: PathBuf,
    pub cache: PathBuf,
    pub runtime: Option<PathBuf>,
}

impl AppDirs {
    /// Every folder, each once (on macOS they are one).
    pub fn all(&self) -> Vec<&Path> {
        let mut all: Vec<&Path> = Vec::new();
        let dirs = [&self.config, &self.data, &self.state, &self.cache]
            .into_iter()
            .chain(self.runtime.as_ref());
        for dir in dirs {
            if !all.contains(&dir.as_path()) {
                all.push(dir);
            }
        }
        all
    }
}

const APP: &str = "toolcrab";

/// macOS: one folder for all, `$HOME/Library/Application Support/toolcrab`.
pub fn macos_dirs(home: &Path) -> AppDirs {
    let dir = home.join("Library/Application Support").join(APP);
    AppDirs {
        config: dir.clone(),
        data: dir.clone(),
        state: dir.clone(),
        cache: dir.clone(),
        runtime: Some(dir),
    }
}

/// An absolute path from `env`; a relative or empty value is ignored, as the XDG spec says.
pub(crate) fn absolute(env: &impl Fn(&str) -> Option<String>, name: &str) -> Option<PathBuf> {
    env(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// The XDG Base Directory mapping from the environment `env`: `$XDG_CONFIG_HOME`,
/// `$XDG_DATA_HOME`, `$XDG_STATE_HOME`, `$XDG_CACHE_HOME` (defaults `~/.config`,
/// `~/.local/share`, `~/.local/state`, `~/.cache`) and `$XDG_RUNTIME_DIR`, each with its own
/// `toolcrab` folder. Without a runtime dir the socket goes in the data folder, never in a
/// shared `/tmp`.
pub fn xdg_dirs(env: impl Fn(&str) -> Option<String>) -> Result<AppDirs> {
    let home = absolute(&env, "HOME").context("HOME is not set to an absolute path")?;
    let pick =
        |name: &str, default: &str| absolute(&env, name).unwrap_or_else(|| home.join(default));
    let data = pick("XDG_DATA_HOME", ".local/share").join(APP);
    Ok(AppDirs {
        config: pick("XDG_CONFIG_HOME", ".config").join(APP),
        state: pick("XDG_STATE_HOME", ".local/state").join(APP),
        cache: pick("XDG_CACHE_HOME", ".cache").join(APP),
        runtime: Some(
            absolute(&env, "XDG_RUNTIME_DIR").map_or_else(|| data.clone(), |dir| dir.join(APP)),
        ),
        data,
    })
}

/// The Windows mapping from the environment `env`: the config roams (`%APPDATA%\toolcrab`),
/// data, state and cache stay on this machine (`%LOCALAPPDATA%\toolcrab`, the last two in
/// `state` and `cache` inside it), and there is no runtime folder: IPC is a named pipe.
pub fn windows_dirs(env: impl Fn(&str) -> Option<String>) -> Result<AppDirs> {
    let folder = |name: &str| {
        env(name)
            .filter(|value| !value.is_empty())
            .map(|value| PathBuf::from(value).join(APP))
            .with_context(|| format!("%{name}% is not set"))
    };
    let local = folder("LOCALAPPDATA")?;
    Ok(AppDirs {
        config: folder("APPDATA")?,
        state: local.join("state"),
        cache: local.join("cache"),
        data: local,
        runtime: None,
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

    #[cfg(target_os = "windows")]
    return windows_dirs(|name| std::env::var(name).ok());

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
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
    fn macos_keeps_one_folder_for_every_kind() {
        let dirs = macos_dirs(Path::new("/Users/someone"));
        let dir = PathBuf::from("/Users/someone/Library/Application Support/toolcrab");
        assert_eq!(
            dirs,
            AppDirs {
                config: dir.clone(),
                data: dir.clone(),
                state: dir.clone(),
                cache: dir.clone(),
                runtime: Some(dir.clone()),
            }
        );
        assert_eq!(dirs.all(), [dir.as_path()], "made owner-only once");
    }

    // XDG and Linux paths are Unix paths: `/…` is absolute and `/`-joined only there.
    #[cfg(unix)]
    #[test]
    fn xdg_uses_the_set_folders_each_with_its_own_app_folder() {
        let dirs = xdg_dirs(env(&[
            ("HOME", "/home/someone"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("XDG_DATA_HOME", "/data"),
            ("XDG_STATE_HOME", "/state"),
            ("XDG_CACHE_HOME", "/cache"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ]))
        .unwrap();
        assert_eq!(
            dirs,
            AppDirs {
                config: "/cfg/toolcrab".into(),
                data: "/data/toolcrab".into(),
                state: "/state/toolcrab".into(),
                cache: "/cache/toolcrab".into(),
                runtime: Some("/run/user/1000/toolcrab".into()),
            }
        );
        assert_eq!(
            dirs.all(),
            [
                Path::new("/cfg/toolcrab"),
                Path::new("/data/toolcrab"),
                Path::new("/state/toolcrab"),
                Path::new("/cache/toolcrab"),
                Path::new("/run/user/1000/toolcrab"),
            ]
        );
    }

    // XDG and Linux paths are Unix paths: `/…` is absolute and `/`-joined only there.
    #[cfg(unix)]
    #[test]
    fn xdg_falls_back_to_the_home_defaults_and_ignores_relative_or_empty_values() {
        let defaults = AppDirs {
            config: "/home/someone/.config/toolcrab".into(),
            data: "/home/someone/.local/share/toolcrab".into(),
            state: "/home/someone/.local/state/toolcrab".into(),
            cache: "/home/someone/.cache/toolcrab".into(),
            runtime: Some("/home/someone/.local/share/toolcrab".into()),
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
                ("XDG_STATE_HOME", "state"),
                ("XDG_CACHE_HOME", ""),
                ("XDG_RUNTIME_DIR", "run"),
            ]))
            .unwrap(),
            defaults
        );
        assert_eq!(
            defaults.all(),
            [
                Path::new("/home/someone/.config/toolcrab"),
                Path::new("/home/someone/.local/share/toolcrab"),
                Path::new("/home/someone/.local/state/toolcrab"),
                Path::new("/home/someone/.cache/toolcrab"),
            ],
            "the socket shares the data folder"
        );
        let shared = xdg_dirs(env(&[
            ("HOME", "/h"),
            ("XDG_CONFIG_HOME", "/x"),
            ("XDG_DATA_HOME", "/x"),
            ("XDG_STATE_HOME", "/x"),
            ("XDG_CACHE_HOME", "/c"),
        ]))
        .unwrap();
        assert_eq!(
            shared.all(),
            [Path::new("/x/toolcrab"), Path::new("/c/toolcrab")],
            "each folder once, in the order of first use"
        );
    }

    #[test]
    fn xdg_needs_an_absolute_home() {
        assert!(xdg_dirs(env(&[])).is_err());
        assert!(xdg_dirs(env(&[("HOME", "")])).is_err());
        assert!(xdg_dirs(env(&[("HOME", "home")])).is_err());
        assert!(
            xdg_dirs(env(&[("HOME", "home"), ("XDG_CONFIG_HOME", "/cfg")])).is_err(),
            "the other folders still need it"
        );
    }

    #[test]
    fn windows_roams_the_config_keeps_the_rest_local_and_has_no_runtime_folder() {
        let dirs = windows_dirs(env(&[
            ("APPDATA", r"C:\Users\someone\AppData\Roaming"),
            ("LOCALAPPDATA", r"C:\Users\someone\AppData\Local"),
        ]))
        .unwrap();
        let local = PathBuf::from(r"C:\Users\someone\AppData\Local").join(APP);
        assert_eq!(
            dirs,
            AppDirs {
                config: PathBuf::from(r"C:\Users\someone\AppData\Roaming").join(APP),
                state: local.join("state"),
                cache: local.join("cache"),
                data: local,
                runtime: None,
            }
        );
        assert!(windows_dirs(env(&[("APPDATA", r"C:\x")])).is_err());
        assert!(windows_dirs(env(&[("APPDATA", ""), ("LOCALAPPDATA", r"C:\y")])).is_err());
    }
}
