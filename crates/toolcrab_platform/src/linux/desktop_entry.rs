//! Toolcrab in the user's apps menu: `$XDG_DATA_HOME/applications/<app id>.desktop`
//! (`~/.local/share` without it) from `bundle/linux`'s entry, starting this program, and the
//! icon in the user's hicolor theme under the name the entry uses. A desktop that assigns
//! global shortcuts only to an app it finds there needs it for a binary run from anywhere.
//! The paths, the entry's text and whether it must be written are plain Rust; only `install`
//! touches the files.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::login_item::LoginCommand;

const TEMPLATE: &str = include_str!("../../../../bundle/linux/org.toolcrab.Toolcrab.desktop");

/// The data home in the environment `env`: `$XDG_DATA_HOME` when absolute, else
/// `~/.local/share`.
pub fn data_home(env: impl Fn(&str) -> Option<String>) -> Result<PathBuf> {
    let dirs = crate::xdg_dirs(env)?;
    dirs.data
        .parent()
        .map(Path::to_path_buf)
        .context("the data folder has no parent")
}

/// The entry of `app_id` in `data_home`.
pub fn entry_file(data_home: &Path, app_id: &str) -> PathBuf {
    data_home
        .join("applications")
        .join(format!("{app_id}.desktop"))
}

/// The icon the entry of `app_id` names (`Icon=<app id>`), in `data_home`.
pub fn icon_file(data_home: &Path, app_id: &str) -> PathBuf {
    data_home
        .join("icons/hicolor/256x256/apps")
        .join(format!("{app_id}.png"))
}

/// The entry of `app_id` that starts `command`.
pub fn render(app_id: &str, command: &LoginCommand) -> Result<String> {
    Ok(TEMPLATE.replace("__APP_ID__", app_id).replacen(
        "__EXEC__",
        &super::login_item::exec_line(command)?,
        1,
    ))
}

/// Whether the entry must be written, given the `existing` one (`None`: no file): one that
/// starts `command` already is kept as it is; any other is replaced, since the desktop did
/// not take it.
pub fn needs_writing(existing: Option<&str>, command: &LoginCommand) -> bool {
    existing.is_none_or(|text| super::login_item::parse(text).command != *command)
}

/// Adds this program as `app_id` to the user's apps menu, with its icon; what is already
/// right is left alone.
#[cfg(target_os = "linux")]
pub(crate) fn install(app_id: &str) -> Result<()> {
    const ICON: &[u8] = include_bytes!("../../../../bundle/linux/toolcrab-256.png");
    let data_home = data_home(|name| std::env::var(name).ok())?;
    let command = LoginCommand::this_program(&[])?;
    command.check_program(Path::is_file)?;
    let entry = entry_file(&data_home, app_id);
    let existing = match std::fs::read_to_string(&entry) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", entry.display()));
        }
    };
    let icon = icon_file(&data_home, app_id);
    if !icon.is_file() {
        crate::owner_only::write_atomically(&icon, ICON)?;
    }
    if needs_writing(existing.as_deref(), &command) {
        crate::owner_only::write_atomically(&entry, render(app_id, &command)?.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, value)| value.to_string())
        }
    }

    fn command(program: &str) -> LoginCommand {
        LoginCommand {
            program: program.into(),
            args: Vec::new(),
        }
    }

    // XDG and Linux paths are Unix paths: `/…` is absolute and `/`-joined only there.
    #[cfg(unix)]
    #[test]
    fn the_data_home_is_xdg_data_home_only_when_it_is_an_absolute_path() {
        let home = [("HOME", "/home/ann")];
        assert_eq!(
            data_home(env(&home)).unwrap(),
            Path::new("/home/ann/.local/share")
        );
        for unusable in ["", "relative/share"] {
            assert_eq!(
                data_home(env(&[("HOME", "/home/ann"), ("XDG_DATA_HOME", unusable)])).unwrap(),
                Path::new("/home/ann/.local/share"),
                "{unusable:?}"
            );
        }
        assert_eq!(
            data_home(env(&[("HOME", "/home/ann"), ("XDG_DATA_HOME", "/data")])).unwrap(),
            Path::new("/data")
        );
        assert!(data_home(env(&[])).is_err(), "no HOME");
    }

    #[test]
    fn the_entry_and_the_icon_are_named_after_the_app_id_of_the_build() {
        let home = Path::new("/home/ann/.local/share");
        for app_id in ["org.toolcrab.Toolcrab", "org.toolcrab.Toolcrab.dev"] {
            assert_eq!(
                entry_file(home, app_id),
                home.join(format!("applications/{app_id}.desktop"))
            );
            assert_eq!(
                icon_file(home, app_id),
                home.join(format!("icons/hicolor/256x256/apps/{app_id}.png"))
            );
            let text = render(app_id, &command("/usr/bin/toolcrab")).unwrap();
            assert!(text.starts_with("[Desktop Entry]\n"));
            assert!(text.contains(&format!("\nIcon={app_id}\n")), "{text}");
            assert!(
                text.contains(&format!("\nStartupWMClass={app_id}\n")),
                "{text}"
            );
            assert!(text.contains("\nExec=/usr/bin/toolcrab\n"), "{text}");
            assert!(!text.contains("__"), "every placeholder filled: {text}");
        }
    }

    #[test]
    fn a_path_with_spaces_or_percent_is_quoted_and_reads_back_the_same() {
        for program in [
            "/opt/My Tools/toolcrab",
            "/opt/100%/toolcrab",
            "/home/ann/__EXEC__ and __APP_ID__/toolcrab",
        ] {
            let text = render("org.toolcrab.Toolcrab", &command(program)).unwrap();
            assert_eq!(
                super::super::login_item::parse(&text).command,
                command(program),
                "{text}"
            );
            assert!(!needs_writing(Some(&text), &command(program)));
        }
        let text = render("org.toolcrab.Toolcrab", &command("/opt/My Tools/100%/x")).unwrap();
        assert!(
            text.contains("\nExec=\"/opt/My Tools/100%%/x\"\n"),
            "{text}"
        );
        assert!(
            render("org.toolcrab.Toolcrab", &command("/x\0y")).is_err(),
            "a NUL cannot be written"
        );
    }

    #[test]
    fn only_a_missing_entry_or_one_starting_another_program_is_written() {
        let here = command("/home/ann/bin/toolcrab");
        assert!(needs_writing(None, &here), "no file");
        let same = render("org.toolcrab.Toolcrab", &here).unwrap();
        assert!(!needs_writing(Some(&same), &here), "the same Exec stays");
        let elsewhere = render("org.toolcrab.Toolcrab", &command("/opt/old/toolcrab")).unwrap();
        assert!(needs_writing(Some(&elsewhere), &here), "another Exec");
        assert!(
            needs_writing(Some(&same), &command("/home/ann/bin/toolcrab2")),
            "a longer path is another program"
        );
        let with_args = "[Desktop Entry]\nExec=/home/ann/bin/toolcrab --background\n";
        assert!(needs_writing(Some(with_args), &here), "other arguments");
        assert!(needs_writing(Some(""), &here), "an empty file");
        assert!(
            needs_writing(Some("[Other]\nExec=/home/ann/bin/toolcrab\n"), &here),
            "an Exec outside the entry's group"
        );
    }

    #[test]
    fn an_entry_left_by_an_appimage_mount_is_rewritten_to_the_appimage() {
        let appimage = command("/home/ann/Apps/Toolcrab-x86_64.AppImage");
        let mount = command("/tmp/.mount_ToolcrAbC123/usr/bin/toolcrab");
        let earlier = render("org.toolcrab.Toolcrab", &mount).unwrap();
        assert!(needs_writing(Some(&earlier), &appimage));
        let text = render("org.toolcrab.Toolcrab", &appimage).unwrap();
        assert!(
            text.contains("\nExec=/home/ann/Apps/Toolcrab-x86_64.AppImage\n"),
            "{text}"
        );
        assert!(!needs_writing(Some(&text), &appimage));
    }
}
