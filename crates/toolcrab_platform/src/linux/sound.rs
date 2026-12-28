//! System sounds: each macOS sound name the app passes is mapped to a freedesktop sound-theme
//! event, played by `canberra-gtk-play` (which follows the desktop's sound theme), else its
//! file in the `freedesktop` theme by `pw-play` or `paplay`. Plain Rust, tested on every OS.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Each macOS system sound, with the freedesktop event that sounds most like it.
pub const EVENTS: [(&str, &str); 14] = [
    ("Basso", "dialog-error"),
    ("Blow", "dialog-warning"),
    ("Bottle", "message"),
    ("Frog", "dialog-information"),
    ("Funk", "dialog-warning"),
    ("Glass", "complete"),
    ("Hero", "complete"),
    ("Morse", "message"),
    ("Ping", "message-new-instant"),
    ("Pop", "message"),
    ("Purr", "dialog-information"),
    ("Sosumi", "bell"),
    ("Submarine", "message-new-instant"),
    ("Tink", "bell"),
];

/// The programs [`play_command`] plays with, preferred first.
pub const PLAYERS: [&str; 3] = ["canberra-gtk-play", "pw-play", "paplay"];

/// The theme every sound theme falls back to, the one whose files are looked for.
const THEME: &str = "freedesktop";

/// The freedesktop event for the macOS sound `name`.
pub fn event_id(name: &str) -> Option<&'static str> {
    EVENTS
        .iter()
        .find(|(sound, _)| *sound == name)
        .map(|(_, event)| *event)
}

/// `sounds/freedesktop/stereo/<id>.oga` in the first of `data_dirs` that has it.
pub fn sound_file(
    data_dirs: &[PathBuf],
    id: &str,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    data_dirs
        .iter()
        .map(|dir| {
            dir.join("sounds")
                .join(THEME)
                .join("stereo")
                .join(format!("{id}.oga"))
        })
        .find(|file| exists(file))
}

/// The command that plays `id`: `canberra-gtk-play -i <id>`, else `pw-play` or `paplay` on its
/// `file`; `None` when there is no player or no file for one. `find` gives a program's path.
pub fn play_command(
    id: &str,
    find: impl Fn(&str) -> Option<PathBuf>,
    file: impl FnOnce() -> Option<PathBuf>,
) -> Option<Command> {
    let [canberra, pipewire, pulse] = PLAYERS;
    let mut command = if let Some(canberra) = find(canberra) {
        let mut command = Command::new(canberra);
        command.arg("-i").arg(id);
        command
    } else {
        let player = find(pipewire).or_else(|| find(pulse))?;
        let mut command = Command::new(player);
        command.arg(file()?);
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Some(command)
}

/// Whether system sounds can play: `find` (as for [`play_command`]) finds one of [`PLAYERS`].
pub fn support(find: impl Fn(&str) -> Option<PathBuf>) -> crate::Support {
    if PLAYERS.iter().any(|player| find(player).is_some()) {
        crate::Support::Available
    } else {
        crate::Support::Absent
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn system_sound_support() -> crate::Support {
    support(|program| super::programs::find(&[program]))
}

#[cfg(target_os = "linux")]
pub(crate) fn play_system_sound(name: &str) -> bool {
    let Some(id) = event_id(name) else {
        return false;
    };
    let file = || {
        let dirs = super::apps::data_dirs(|name| std::env::var(name).ok());
        sound_file(&dirs, id, Path::is_file)
    };
    let find = |program: &str| super::programs::find(&[program]);
    play_command(id, find, file).is_some_and(|command| super::launch(command).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sounds of the freedesktop theme (`sound-theme-freedesktop`).
    const FREEDESKTOP: [&str; 9] = [
        "bell",
        "complete",
        "dialog-error",
        "dialog-information",
        "dialog-warning",
        "message",
        "message-new-instant",
        "alarm-clock-elapsed",
        "window-attention",
    ];

    #[test]
    fn every_macos_sound_maps_to_a_freedesktop_sound_once() {
        for (name, event) in EVENTS {
            assert_eq!(event_id(name), Some(event));
            assert!(FREEDESKTOP.contains(&event), "{name} → {event}");
        }
        let mut names: Vec<&str> = EVENTS.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), EVENTS.len(), "each name once");
    }

    #[test]
    fn an_unknown_name_has_no_sound() {
        assert_eq!(event_id("glass"), None, "names are exact, as on macOS");
        assert_eq!(event_id(""), None);
        assert_eq!(event_id("complete"), None, "an event id is not a name");
    }

    #[test]
    fn the_file_is_taken_from_the_first_data_dir_that_has_it() {
        let dirs = [PathBuf::from("/home-data"), PathBuf::from("/usr/share")];
        let system = Path::new("/usr/share/sounds/freedesktop/stereo/complete.oga");
        assert_eq!(
            sound_file(&dirs, "complete", |file| file == system),
            Some(system.to_path_buf())
        );
        let both = |file: &Path| file.ends_with("sounds/freedesktop/stereo/complete.oga");
        assert_eq!(
            sound_file(&dirs, "complete", both),
            Some(PathBuf::from(
                "/home-data/sounds/freedesktop/stereo/complete.oga"
            ))
        );
        assert_eq!(sound_file(&dirs, "complete", |_| false), None);
        assert_eq!(sound_file(&[], "complete", |_| true), None);
    }

    fn programs<'a>(installed: &'a [&'a str]) -> impl Fn(&str) -> Option<PathBuf> + 'a {
        move |name| {
            installed
                .contains(&name)
                .then(|| PathBuf::from(format!("/usr/bin/{name}")))
        }
    }

    fn argv(command: &Command) -> Vec<String> {
        std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn canberra_plays_the_event_by_its_id_without_a_file() {
        let file = || -> Option<PathBuf> { panic!("no file is looked for") };
        let command = play_command(
            "complete",
            programs(&["canberra-gtk-play", "pw-play", "paplay"]),
            file,
        )
        .unwrap();
        assert_eq!(
            argv(&command),
            ["/usr/bin/canberra-gtk-play", "-i", "complete"]
        );
    }

    #[test]
    fn pipewire_then_pulseaudio_play_the_file() {
        let file = || {
            Some(PathBuf::from(
                "/usr/share/sounds/freedesktop/stereo/bell.oga",
            ))
        };
        let pw = play_command("bell", programs(&["pw-play", "paplay"]), file).unwrap();
        assert_eq!(
            argv(&pw),
            [
                "/usr/bin/pw-play",
                "/usr/share/sounds/freedesktop/stereo/bell.oga"
            ]
        );
        let pa = play_command("bell", programs(&["paplay"]), file).unwrap();
        assert_eq!(argv(&pa)[0], "/usr/bin/paplay");
    }

    #[test]
    fn sounds_are_offered_only_with_a_player() {
        assert_eq!(support(programs(&[])), crate::Support::Absent);
        assert_eq!(
            support(programs(&["aplay", "mpv"])),
            crate::Support::Absent,
            "other players are not used"
        );
        for player in PLAYERS {
            assert_eq!(
                support(programs(&[player])),
                crate::Support::Available,
                "{player}"
            );
        }
        assert_eq!(
            support(programs(&["pw-play", "paplay"])),
            crate::Support::Available
        );
        assert_eq!(support(programs(&PLAYERS)), crate::Support::Available);
    }

    #[test]
    fn no_player_or_no_file_plays_nothing() {
        let file = || Some(PathBuf::from("/x.oga"));
        assert!(play_command("bell", programs(&[]), file).is_none());
        assert!(play_command("bell", programs(&["pw-play"]), || None).is_none());
    }
}
