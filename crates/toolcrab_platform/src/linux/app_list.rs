//! The app list and starting an app, from the desktop-entry index: which entries this desktop
//! lists, and the command that starts one. The rules are plain Rust, tested on every OS.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::apps::{DesktopEntry, Index};
use crate::{AppId, AppIdKind, AppListing};

/// Whether a desktop named by `current` (`XDG_CURRENT_DESKTOP`, colon-separated, the most
/// specific name first) lists `entry`: the first name that `OnlyShowIn` or `NotShowIn` holds
/// decides; when none does, only an entry without `OnlyShowIn` is listed.
fn is_listed(entry: &DesktopEntry, current: Option<&str>) -> bool {
    let holds = |list: &[String], desktop: &str| list.iter().any(|name| name == desktop);
    !entry.no_display
        && current
            .unwrap_or_default()
            .split(':')
            .find_map(|desktop| {
                if holds(&entry.only_show_in, desktop) {
                    Some(true)
                } else {
                    holds(&entry.not_show_in, desktop).then_some(false)
                }
            })
            .unwrap_or(entry.only_show_in.is_empty())
}

/// The apps of `index` that a desktop named by `current` (`XDG_CURRENT_DESKTOP`) lists, not yet
/// tidied.
pub fn listings(index: &Index, current: Option<&str>) -> Vec<AppListing> {
    index
        .entries()
        .iter()
        .filter(|entry| is_listed(entry, current))
        .map(|entry| AppListing {
            id: AppId::new(AppIdKind::Desktop, entry.id.clone()),
            name: entry.name.clone(),
            keywords: entry.keywords.clone(),
        })
        .collect()
}

/// The command that starts `app`: `gio launch` of its desktop file, which also handles D-Bus
/// activation and `Terminal`; without `gio` its `Exec`. An error for an app that is not in
/// `index`, and for one that only `gio` could start.
pub fn launch_command(index: &Index, app: &AppId, gio: Option<&Path>) -> Result<Command> {
    let (entry, file) = Some(app)
        .filter(|app| app.kind == AppIdKind::Desktop)
        .and_then(|app| Some((index.get(&app.value)?, index.file(&app.value)?)))
        .with_context(|| format!("{app} is not installed"))?;
    if let Some(gio) = gio {
        let mut command = Command::new(gio);
        command.arg("launch").arg(file);
        return Ok(command);
    }
    if entry.terminal {
        bail!("{app} runs in a terminal, which needs `gio` to start");
    }
    let (program, args) = entry
        .exec
        .split_first()
        .with_context(|| format!("{app} names no program to run"))?;
    let mut command = Command::new(program);
    command.args(args);
    Ok(command)
}

#[cfg(target_os = "linux")]
pub(crate) fn installed_apps() -> Vec<AppListing> {
    let current = std::env::var("XDG_CURRENT_DESKTOP").ok();
    listings(&super::app_system::index(), current.as_deref())
}

/// How long `gio launch` may take to end before the app counts as started.
#[cfg(target_os = "linux")]
const GIO_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Starts `app` detached. An error when `gio launch` failed; without `gio` the app's own
/// program runs, and its later failure is only logged.
#[cfg(target_os = "linux")]
pub(crate) fn launch_app(app: &AppId) -> Result<()> {
    let gio = super::programs::find(&["gio"]);
    let command = launch_command(&super::app_system::index(), app, gio.as_deref())?;
    let command = super::in_session(command);
    match gio {
        Some(_) => crate::spawn_detached_and_check(command, GIO_WAIT),
        None => crate::spawn_detached(command),
    }
    .with_context(|| format!("cannot start {app}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_list::tidy;
    use crate::linux::apps::{DesktopFile, Locale};

    const GNOME: Option<&str> = Some("ubuntu:GNOME");

    /// An index of `(id, the lines after Type)`, in a Russian locale; the program `gone` is not
    /// installed.
    fn index(entries: &[(&str, &str)]) -> Index {
        let files: Vec<DesktopFile> = entries
            .iter()
            .map(|(id, _)| DesktopFile {
                id: id.to_string(),
                path: format!("/data/my apps/{id}.desktop").into(),
            })
            .collect();
        Index::build(
            &files,
            &Locale::parse("ru_RU.UTF-8"),
            |path| {
                let at = files.iter().position(|file| file.path == path)?;
                let text = format!("[Desktop Entry]\nType=Application\n{}", entries[at].1);
                Some(text.into_bytes())
            },
            |program| (program != "gone").then(|| format!("/usr/bin/{program}")),
        )
    }

    fn is_shown(body: &str, current: Option<&str>) -> bool {
        !listings(&index(&[("app", &format!("Name=App\n{body}"))]), current).is_empty()
    }

    fn listing(body: &str) -> AppListing {
        let mut apps = tidy(listings(&index(&[("app", body)]), GNOME));
        assert_eq!(apps.len(), 1, "{body}");
        apps.remove(0)
    }

    #[test]
    fn hidden_and_uninstalled_entries_are_left_out_and_the_rest_keep_their_order_and_ids() {
        let index = index(&[
            ("org.gnome.Nautilus", "Name=Files"),
            ("helper", "Name=Helper\nNoDisplay=true"),
            ("removed", "Name=Removed\nHidden=true"),
            ("missing", "Name=Missing\nTryExec=gone"),
            (
                "firefox_firefox",
                "Name=Firefox\nNoDisplay=false\nTryExec=firefox",
            ),
        ]);
        let ids: Vec<AppId> = listings(&index, GNOME)
            .into_iter()
            .map(|app| app.id)
            .collect();
        assert_eq!(
            ids,
            ["org.gnome.Nautilus", "firefox_firefox"].map(|id| AppId::new(AppIdKind::Desktop, id))
        );
    }

    #[test]
    fn only_show_in_lists_an_entry_on_the_named_desktops_alone() {
        assert!(is_shown("OnlyShowIn=GNOME;Unity;", GNOME));
        assert!(is_shown("OnlyShowIn=ubuntu", GNOME));
        assert!(is_shown("OnlyShowIn=KDE;GNOME", Some("GNOME")));
        assert!(!is_shown("OnlyShowIn=KDE;XFCE;", GNOME));
        assert!(!is_shown("OnlyShowIn=GNOME-Classic;", GNOME), "whole names");
        assert!(!is_shown("OnlyShowIn=GNOME;", None));
        assert!(!is_shown("OnlyShowIn=GNOME;", Some("")));
        assert!(is_shown("OnlyShowIn=", GNOME), "an empty list is no limit");
    }

    #[test]
    fn not_show_in_hides_an_entry_on_the_named_desktops_alone() {
        assert!(!is_shown("NotShowIn=GNOME;", GNOME));
        assert!(!is_shown("NotShowIn=KDE;ubuntu", GNOME));
        assert!(is_shown("NotShowIn=KDE;", GNOME));
        assert!(is_shown("NotShowIn=GNOME;", None));
        assert!(is_shown("NotShowIn=GNOME;", Some("")));
    }

    #[test]
    fn the_first_current_desktop_that_either_list_names_decides() {
        let body = "OnlyShowIn=GNOME;\nNotShowIn=ubuntu;";
        assert!(!is_shown(body, Some("ubuntu:GNOME")));
        assert!(is_shown(body, Some("GNOME:ubuntu")));
        assert!(!is_shown(
            &format!("{body}\nNoDisplay=true"),
            Some("GNOME:ubuntu")
        ));
    }

    #[test]
    fn a_translated_app_is_still_found_by_its_plain_name_and_its_keywords() {
        let app = listing(
            "Name=Files\nName[ru]=Файлы\nGenericName=File Manager\n\
             GenericName[ru]=Файловый менеджер\nKeywords=folder;disk;\nKeywords[ru]=папка;диск;",
        );
        assert_eq!(app.name, "Файлы");
        assert_eq!(
            app.keywords,
            ["Files", "Файловый менеджер", "папка", "диск"]
        );
    }

    #[test]
    fn keywords_that_say_nothing_new_are_dropped() {
        assert_eq!(
            listing("Name=Terminal\nGenericName=Terminal\nKeywords=").keywords,
            Vec::<String>::new()
        );
        assert_eq!(
            listing("Name=Terminal\nGenericName=terminal\nKeywords=shell;Shell;;prompt;").keywords,
            ["shell", "prompt"]
        );
    }

    fn command_line(entry: &str, gio: Option<&str>) -> Result<Vec<String>> {
        let index = index(&[("other", "Name=Other\nExec=other"), ("app", entry)]);
        let app = AppId::new(AppIdKind::Desktop, "app");
        launch_command(&index, &app, gio.map(Path::new)).map(|command| {
            std::iter::once(command.get_program())
                .chain(command.get_args())
                .map(|part| part.to_str().unwrap().to_string())
                .collect()
        })
    }

    #[test]
    fn gio_starts_the_desktop_file_whatever_the_entry_runs() {
        for body in [
            "Exec=app --new %U",
            "Exec=htop\nTerminal=true",
            "DBusActivatable=true",
        ] {
            assert_eq!(
                command_line(&format!("Name=App\n{body}"), Some("/usr/bin/gio")).unwrap(),
                ["/usr/bin/gio", "launch", "/data/my apps/app.desktop"],
                "{body}"
            );
        }
    }

    #[test]
    fn without_gio_the_entry_runs_its_program_with_no_shell_between() {
        assert_eq!(
            command_line(
                "Name=App\nExec=\"/opt/My App/run\" --new %U \"a;b\" $HOME",
                None
            )
            .unwrap(),
            ["/opt/My App/run", "--new", "a;b", "$HOME"]
        );
        assert!(command_line("Name=App\nExec=app\nTerminal=false", None).is_ok());
    }

    #[test]
    fn without_gio_an_entry_for_a_terminal_or_without_a_program_is_an_error() {
        for body in [
            "Exec=htop\nTerminal=true",
            "DBusActivatable=true",
            "Exec=\"open",
        ] {
            assert!(
                command_line(&format!("Name=App\n{body}"), None).is_err(),
                "{body}"
            );
        }
    }

    #[test]
    fn an_app_that_is_not_in_the_index_is_an_error_with_and_without_gio() {
        let index = index(&[
            ("app", "Name=App\nExec=app"),
            ("removed", "Name=Removed\nExec=app\nHidden=true"),
        ]);
        for app in [
            AppId::new(AppIdKind::Desktop, "unknown"),
            AppId::new(AppIdKind::Desktop, "removed"),
            AppId::new(AppIdKind::Desktop, ""),
            AppId::bundle("app"),
        ] {
            for gio in [None, Some(Path::new("/usr/bin/gio"))] {
                assert!(launch_command(&index, &app, gio).is_err(), "{app:?}");
            }
        }
    }
}
