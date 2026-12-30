//! Toolcrab in the user's apps menu: `$XDG_DATA_HOME/applications/<app id>.desktop`
//! (`~/.local/share` without it) from `bundle/linux`'s entry, starting this program, and the
//! icon in the user's hicolor theme under the name the entry uses. A desktop that assigns
//! global shortcuts only to an app it finds there needs it for a binary run from anywhere.
//! Everything but the place of the user's own menu works on a given data home, on every OS.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::login_item::{LoginCommand, is_missing, read_entry, remove_entry};
use crate::os_entry::{EntryProgram, EntryRemoval, remove_own};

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

/// The entry of `app_id` that starts `command`. A desktop hides it when the program is gone.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn render(app_id: &str, command: &LoginCommand) -> Result<String> {
    let exec = super::login_item::exec_line(command)?;
    let program = super::login_item::string_value(command.program_text()?);
    Ok(TEMPLATE.replace("__APP_ID__", app_id).replacen(
        "__EXEC__",
        &format!("{exec}\nTryExec={program}"),
        1,
    ))
}

/// Whether the entry must be written, given the `existing` one (`None`: no file): one that
/// starts `command` already is kept as it is; any other is replaced, since the desktop did
/// not take it.
pub fn needs_writing(existing: Option<&str>, command: &LoginCommand) -> bool {
    existing.is_none_or(|text| super::login_item::parse(text).command != *command)
}

/// The program the entry of `app_id` in `data_home` starts; `None` when there is no entry.
pub fn read_program(data_home: &Path, app_id: &str) -> Result<Option<EntryProgram>> {
    read_entry(&entry_file(data_home, app_id), super::login_item::program)
}

/// Whether the icon of `app_id` is in `data_home`: without an entry, [`remove`] takes it.
pub fn has_icon(data_home: &Path, app_id: &str) -> Result<bool> {
    let icon = icon_file(data_home, app_id);
    match std::fs::symlink_metadata(&icon) {
        Ok(_) => Ok(true),
        Err(error) if is_missing(&error) => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot look at {}", icon.display())),
    }
}

/// Removes the entry of `app_id` from `data_home` and its icon, when it starts `program` or a
/// program that is gone ([`crate::kept_for`]); an icon left without an entry goes too. The entry
/// goes last, so after a failure it is still there to be removed by another try.
pub fn remove(data_home: &Path, app_id: &str, program: &Path) -> EntryRemoval {
    let named = read_program(data_home, app_id);
    if matches!(named, Ok(None)) {
        return remove_lone_icon(&icon_file(data_home, app_id));
    }
    remove_own(named, program, || {
        remove_entry(&icon_file(data_home, app_id))
            .context("the menu entry and its icon are still there")?;
        remove_entry(&entry_file(data_home, app_id))
            .context("the menu entry is still there, without its icon")
    })
}

fn remove_lone_icon(icon: &Path) -> EntryRemoval {
    match std::fs::remove_file(icon) {
        Ok(()) => EntryRemoval::Removed,
        Err(error) if is_missing(&error) => EntryRemoval::NothingThere,
        Err(error) => EntryRemoval::Failed(
            anyhow::Error::new(error).context(format!("cannot remove {}", icon.display())),
        ),
    }
}

/// The data home of the user who runs this program ([`data_home`]).
#[cfg(target_os = "linux")]
pub(crate) fn own_data_home() -> Result<PathBuf> {
    data_home(|name| std::env::var(name).ok())
}

/// Adds this program as `app_id` to the user's apps menu, with its icon; what is already
/// right is left alone.
#[cfg(target_os = "linux")]
pub(crate) fn install(app_id: &str) -> Result<()> {
    const ICON: &[u8] = include_bytes!("../../../../bundle/linux/toolcrab-256.png");
    let data_home = own_data_home()?;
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
    use crate::os_entry::KeptFor;
    use crate::owner_only::testing::test_dir;
    use std::fs;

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

    /// Decision record: `docs/adr/0019-unix-only-path-tests.md`.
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
            assert!(
                text.contains("\nExec=/usr/bin/toolcrab\nTryExec=/usr/bin/toolcrab\nIcon="),
                "{text}"
            );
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
            text.contains("\nExec=\"/opt/My Tools/100%%/x\"\nTryExec=/opt/My Tools/100%/x\n"),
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

    const APP_ID: &str = "org.toolcrab.Toolcrab";

    /// A data home in `dir` whose menu entry has the text `entry`, with its icon.
    fn menu_with(dir: &Path, entry: &str) -> PathBuf {
        let home = dir.join("share");
        for (path, text) in [
            (entry_file(&home, APP_ID), entry),
            (icon_file(&home, APP_ID), "icon"),
        ] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        home
    }

    fn there(home: &Path) -> (bool, bool) {
        (
            entry_file(home, APP_ID).exists(),
            icon_file(home, APP_ID).exists(),
        )
    }

    fn starting(program: &Path) -> String {
        render(
            APP_ID,
            &LoginCommand {
                program: program.into(),
                args: Vec::new(),
            },
        )
        .unwrap()
    }

    #[test]
    fn the_entry_and_icon_of_this_program_or_of_a_gone_one_go_together_and_only_once() {
        let dir = test_dir("menu-own");
        let here = dir.join("toolcrab");
        fs::write(&here, "").unwrap();
        for starts in [here.clone(), dir.join("My Tools").join("gone")] {
            let home = menu_with(&dir, &starting(&starts));
            let (other_entry, other_icon) = (
                entry_file(&home, "org.other"),
                icon_file(&home, "org.other"),
            );
            fs::write(&other_entry, "x").unwrap();
            fs::write(&other_icon, "x").unwrap();
            assert_eq!(
                read_program(&home, APP_ID).unwrap(),
                Some(EntryProgram::Path(starts))
            );
            assert!(matches!(
                remove(&home, APP_ID, &here),
                EntryRemoval::Removed
            ));
            assert_eq!(there(&home), (false, false));
            assert!(other_entry.exists() && other_icon.exists(), "other apps");
            assert!(matches!(
                remove(&home, APP_ID, &here),
                EntryRemoval::NothingThere
            ));
        }
    }

    #[test]
    fn an_entry_without_its_icon_goes_too() {
        let dir = test_dir("menu-no-icon");
        let here = dir.join("toolcrab");
        let home = menu_with(&dir, &starting(&here));
        fs::remove_file(icon_file(&home, APP_ID)).unwrap();
        assert!(matches!(
            remove(&home, APP_ID, &here),
            EntryRemoval::Removed
        ));
        assert_eq!(there(&home), (false, false));
    }

    #[test]
    fn the_entry_of_another_copy_or_not_understood_keeps_its_icon() {
        let dir = test_dir("menu-kept");
        let (here, other) = (dir.join("toolcrab"), dir.join("other copy"));
        fs::write(&other, "").unwrap();
        let cases = [
            (starting(&other), KeptFor::OtherProgram(other.clone())),
            ("[Desktop Entry]\n".into(), KeptFor::NotUnderstood),
            (
                "[Desktop Entry]\nExec=toolcrab\n".into(),
                KeptFor::NotUnderstood,
            ),
        ];
        for (entry, reason) in cases {
            let home = menu_with(&dir, &entry);
            match remove(&home, APP_ID, &here) {
                EntryRemoval::Kept(kept) => assert_eq!(kept, reason),
                outcome => panic!("{outcome:?}"),
            }
            assert_eq!(there(&home), (true, true));
            assert_eq!(
                fs::read_to_string(entry_file(&home, APP_ID)).unwrap(),
                entry
            );
        }
    }

    /// A data home in `dir` with the icon and no menu entry.
    fn lone_icon(dir: &Path) -> PathBuf {
        let home = menu_with(dir, "");
        fs::remove_file(entry_file(&home, APP_ID)).unwrap();
        home
    }

    #[test]
    fn an_icon_without_an_entry_goes_once_and_other_icons_stay() {
        let dir = test_dir("menu-icon-only");
        let here = dir.join("toolcrab");
        let home = lone_icon(&dir);
        let others = ["org.other", "org.toolcrab.Toolcrab.dev"].map(|id| icon_file(&home, id));
        for other in &others {
            fs::write(other, "x").unwrap();
        }
        assert!(matches!(
            remove(&home, APP_ID, &here),
            EntryRemoval::Removed
        ));
        assert_eq!(there(&home), (false, false));
        assert!(others.iter().all(|other| other.exists()));
        assert!(matches!(
            remove(&home, APP_ID, &here),
            EntryRemoval::NothingThere
        ));
    }

    #[test]
    fn what_the_reads_tell_is_what_the_removal_finds() {
        let dir = test_dir("menu-reads");
        let here = dir.join("toolcrab");
        for (entry, icon) in [(true, true), (true, false), (false, true), (false, false)] {
            let home = menu_with(&dir, &starting(&here));
            for (stays, file) in [
                (entry, entry_file(&home, APP_ID)),
                (icon, icon_file(&home, APP_ID)),
            ] {
                if !stays {
                    fs::remove_file(file).unwrap();
                }
            }
            fs::write(icon_file(&home, "org.other"), "x").unwrap();
            assert_eq!(read_program(&home, APP_ID).unwrap().is_some(), entry);
            assert_eq!(has_icon(&home, APP_ID).unwrap(), icon);
            let removed = matches!(remove(&home, APP_ID, &here), EntryRemoval::Removed);
            assert_eq!(removed, entry || icon, "entry {entry}, icon {icon}");
            assert!(!has_icon(&home, APP_ID).unwrap());
        }
        assert!(!has_icon(&dir.join("none"), APP_ID).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn an_icon_that_cannot_be_looked_at_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("menu-icon-unseen");
        let icons = dir.join("icons");
        fs::create_dir(&icons).unwrap();
        let lock = |mode| fs::set_permissions(&icons, fs::Permissions::from_mode(mode)).unwrap();
        lock(0o000);
        let seen = has_icon(&dir, APP_ID);
        let removed = remove(&dir, APP_ID, &dir.join("toolcrab"));
        lock(0o700);
        let error = format!("{:#}", seen.unwrap_err());
        let icon = icon_file(&dir, APP_ID).display().to_string();
        assert!(error.contains(&icon), "{error}");
        assert!(matches!(removed, EntryRemoval::Failed(_)), "{removed:?}");
    }

    #[test]
    fn no_icon_is_seen_under_a_plain_file() {
        let dir = test_dir("menu-icon-under-file");
        fs::write(dir.join("icons"), "a file").unwrap();
        assert!(!has_icon(&dir, APP_ID).unwrap());
    }

    #[test]
    fn under_plain_files_there_is_no_menu_entry_and_no_icon_to_remove() {
        let dir = test_dir("menu-under-files");
        for folder in ["applications", "icons"] {
            fs::write(dir.join(folder), "a file").unwrap();
        }
        assert_eq!(read_program(&dir, APP_ID).unwrap(), None);
        let removed = remove(&dir, APP_ID, &dir.join("toolcrab"));
        assert!(matches!(removed, EntryRemoval::NothingThere), "{removed:?}");
        for folder in ["applications", "icons"] {
            assert_eq!(fs::read_to_string(dir.join(folder)).unwrap(), "a file");
        }
    }

    #[test]
    fn without_an_entry_and_an_icon_there_is_nothing_to_remove() {
        let dir = test_dir("menu-neither");
        let here = dir.join("toolcrab");
        assert!(matches!(
            remove(&dir.join("none"), APP_ID, &here),
            EntryRemoval::NothingThere
        ));
        let home = lone_icon(&dir);
        fs::remove_file(icon_file(&home, APP_ID)).unwrap();
        assert!(matches!(
            remove(&home, APP_ID, &here),
            EntryRemoval::NothingThere
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_lone_icon_in_a_read_only_folder_is_a_reported_failure_that_can_be_repeated() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("menu-icon-read-only");
        let here = dir.join("toolcrab");
        let home = lone_icon(&dir);
        let icon = icon_file(&home, APP_ID);
        let folder = icon.parent().unwrap();
        let lock = |mode| fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        lock(0o500);
        let outcome = remove(&home, APP_ID, &here);
        lock(0o700);
        match outcome {
            EntryRemoval::Failed(error) => {
                let error = format!("{error:#}");
                assert!(error.contains(&icon.display().to_string()), "{error}");
            }
            outcome => panic!("{outcome:?}"),
        }
        assert_eq!(there(&home), (false, true));
        assert!(matches!(
            remove(&home, APP_ID, &here),
            EntryRemoval::Removed
        ));
    }

    #[test]
    fn an_icon_that_cannot_be_removed_leaves_the_entry_for_another_try() {
        let dir = test_dir("menu-stuck-icon");
        let here = dir.join("toolcrab");
        let home = menu_with(&dir, &starting(&here));
        let icon = icon_file(&home, APP_ID);
        fs::remove_file(&icon).unwrap();
        fs::create_dir(&icon).unwrap();
        match remove(&home, APP_ID, &here) {
            EntryRemoval::Failed(error) => {
                let error = format!("{error:#}");
                assert!(error.contains(&icon.display().to_string()), "{error}");
            }
            outcome => panic!("{outcome:?}"),
        }
        assert_eq!(there(&home), (true, true));
        fs::remove_dir(&icon).unwrap();
        assert!(matches!(
            remove(&home, APP_ID, &here),
            EntryRemoval::Removed
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_applications_folder_is_a_reported_failure_that_can_be_repeated() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("menu-read-only");
        let here = dir.join("toolcrab");
        let home = menu_with(&dir, &starting(&here));
        let entry = entry_file(&home, APP_ID);
        let folder = entry.parent().unwrap();
        let lock = |mode| fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        lock(0o500);
        let outcome = remove(&home, APP_ID, &here);
        lock(0o700);
        match outcome {
            EntryRemoval::Failed(error) => {
                let error = format!("{error:#}");
                assert!(error.contains("without its icon"), "{error}");
                assert!(error.contains(&entry.display().to_string()), "{error}");
            }
            outcome => panic!("{outcome:?}"),
        }
        assert_eq!(there(&home), (true, false));
        assert!(matches!(
            remove(&home, APP_ID, &here),
            EntryRemoval::Removed
        ));
        assert_eq!(there(&home), (false, false));
    }
}
