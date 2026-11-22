//! Which media player plays each app row's sound, for the row's play / pause button. Pure logic;
//! reading and commanding the players is behind [`Players`].
//!
//! A row gets the player of one of its own processes first, then one of its app (the app that
//! owns the player's process, or the player's app group, is the row's app), then one whose
//! desktop entry, identity or bus name names the row's app. A player goes to one row only; among
//! several for one row a playing one wins, then a paused one, then the first by id.

use toolcrab_platform::{AppId, AppIdKind, AppInfo, MediaPlayer, PlaybackStatus, PlayerCommand};

use super::AppRow;

/// A player and the app its process belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerFacts {
    pub player: MediaPlayer,
    /// The app that owns the player's process (`toolcrab_platform::owning_app`).
    pub owner: Option<AppInfo>,
    /// The app group key of the player's process (`toolcrab_platform::app_group_of`).
    pub group: Option<String>,
}

/// The system's media players (a fake in tests). Called on the players thread only.
pub trait Players: Send + Sync {
    fn list(&self) -> Result<Vec<PlayerFacts>, String>;
    /// Sends `command` to the player `id` only.
    fn command(&self, id: &str, command: PlayerCommand) -> Result<(), String>;
}

/// The players on this system, each with the app of its process.
pub struct SystemPlayers;

impl Players for SystemPlayers {
    fn list(&self) -> Result<Vec<PlayerFacts>, String> {
        let players = toolcrab_platform::media_players().map_err(|error| error.to_string())?;
        Ok(players
            .into_iter()
            .map(|player| PlayerFacts {
                owner: player.pid.and_then(toolcrab_platform::owning_app),
                group: player
                    .pid
                    .and_then(|pid| toolcrab_platform::app_group_of(pid, None))
                    .map(|group| group.key),
                player,
            })
            .collect())
    }

    fn command(&self, id: &str, command: PlayerCommand) -> Result<(), String> {
        toolcrab_platform::command_player(id, command).map_err(|error| error.to_string())
    }
}

/// An app's player as its row shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playback {
    /// The player's id (`MediaPlayer::id`).
    pub player: String,
    pub status: PlaybackStatus,
    /// What the button shows: the player's status, or the row's running stream while the
    /// player did not say.
    pub playing: bool,
}

impl Playback {
    pub fn new(player: &MediaPlayer, row_playing: bool) -> Self {
        Self {
            player: player.id.clone(),
            status: player.status,
            playing: match player.status {
                PlaybackStatus::Playing => true,
                PlaybackStatus::Paused | PlaybackStatus::Stopped => false,
                PlaybackStatus::Unknown => row_playing,
            },
        }
    }

    /// What a click sends: the opposite of a known status, else a toggle.
    pub fn command(&self) -> PlayerCommand {
        match self.status {
            PlaybackStatus::Playing => PlayerCommand::Pause,
            PlaybackStatus::Paused | PlaybackStatus::Stopped => PlayerCommand::Play,
            PlaybackStatus::Unknown => PlayerCommand::PlayPause,
        }
    }
}

/// The status a player has right after `command` worked, until it is read again.
pub fn status_after(command: PlayerCommand, before: PlaybackStatus) -> PlaybackStatus {
    match (command, before) {
        (PlayerCommand::Play, _) => PlaybackStatus::Playing,
        (PlayerCommand::Pause, _) => PlaybackStatus::Paused,
        (PlayerCommand::PlayPause, PlaybackStatus::Playing) => PlaybackStatus::Paused,
        (PlayerCommand::PlayPause, PlaybackStatus::Paused | PlaybackStatus::Stopped) => {
            PlaybackStatus::Playing
        }
        (PlayerCommand::PlayPause, PlaybackStatus::Unknown) => PlaybackStatus::Unknown,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier {
    Process,
    App,
    Name,
}

/// The words an id or a name is known by: lower case, without `.desktop`, and for a reverse-DNS
/// id also its last part (`org.mozilla.firefox` is also `firefox`).
fn words(text: &str) -> Vec<String> {
    let text = text.trim().to_lowercase();
    let text = text.trim_end_matches(".desktop");
    let mut words = vec![text.to_string()];
    if let Some((_, last)) = text.rsplit_once('.') {
        words.push(last.to_string());
    }
    words.retain(|word| !word.is_empty());
    words
}

fn app_words(app_id: Option<&AppId>, name: &str) -> Vec<String> {
    let mut found = words(name);
    if let Some(app_id) = app_id {
        match app_id.kind {
            AppIdKind::Exe => found.extend(app_id.exe_name().map(words).unwrap_or_default()),
            _ => found.extend(words(&app_id.value)),
        }
    }
    found
}

fn player_words(player: &MediaPlayer) -> Vec<String> {
    let own = toolcrab_platform::media::short_name(&player.id);
    [
        player.desktop_entry.as_deref(),
        player.identity.as_deref(),
        Some(own),
    ]
    .into_iter()
    .flatten()
    .flat_map(words)
    .collect()
}

fn same_app_id(a: Option<&AppId>, b: Option<&AppId>) -> bool {
    a.is_some() && a == b
}

fn matches(tier: Tier, row: &AppRow, facts: &PlayerFacts) -> bool {
    match tier {
        Tier::Process => facts
            .player
            .pid
            .is_some_and(|pid| pid == row.pid || row.pids.contains(&pid)),
        Tier::App => {
            let owner = facts.owner.as_ref();
            owner.is_some_and(|owner| {
                owner.pid == row.pid || same_app_id(owner.app_id.as_ref(), row.app_id.as_ref())
            }) || facts.group.as_deref().is_some_and(|group| {
                row.app_id.as_ref().is_some_and(|id| {
                    id.kind == AppIdKind::Desktop
                        && words(group).first() == words(&id.value).first()
                })
            })
        }
        Tier::Name => {
            let row_words = app_words(row.app_id.as_ref(), &row.name);
            player_words(&facts.player)
                .iter()
                .any(|word| row_words.contains(word))
        }
    }
}

/// The player of each row (an index into `players`), in the order of `rows`.
pub fn assign(rows: &[AppRow], players: &[PlayerFacts]) -> Vec<Option<usize>> {
    let rank = |status: PlaybackStatus| match status {
        PlaybackStatus::Playing => 0,
        PlaybackStatus::Paused => 1,
        PlaybackStatus::Stopped | PlaybackStatus::Unknown => 2,
    };
    let mut assigned = vec![None; rows.len()];
    let mut taken = vec![false; players.len()];
    for tier in [Tier::Process, Tier::App, Tier::Name] {
        for (slot, row) in assigned.iter_mut().zip(rows) {
            if slot.is_some() {
                continue;
            }
            let best = players
                .iter()
                .enumerate()
                .filter(|(index, facts)| !taken[*index] && matches(tier, row, facts))
                .min_by_key(|(_, facts)| (rank(facts.player.status), &facts.player.id))
                .map(|(index, _)| index);
            if let Some(index) = best {
                taken[index] = true;
                *slot = Some(index);
            }
        }
    }
    assigned
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_platform::Pid;

    const PREFIX: &str = "org.mpris.MediaPlayer2.";

    fn row(pid: u32, pids: &[u32], app_id: Option<&str>, name: &str) -> AppRow {
        AppRow {
            name: name.into(),
            app_id: app_id.map(|id| AppId::new(AppIdKind::Desktop, id)),
            pid: Pid(pid),
            playing: true,
            pids: pids.iter().copied().map(Pid).collect(),
            has_owner: true,
        }
    }

    fn player(bus: &str, pid: Option<u32>, status: PlaybackStatus) -> PlayerFacts {
        PlayerFacts {
            player: MediaPlayer {
                id: format!("{PREFIX}{bus}"),
                pid: pid.map(Pid),
                desktop_entry: None,
                identity: None,
                status,
            },
            owner: None,
            group: None,
        }
    }

    fn owned_by(mut facts: PlayerFacts, pid: u32, app_id: Option<&str>) -> PlayerFacts {
        facts.owner = Some(AppInfo {
            pid: Pid(pid),
            app_id: app_id.map(|id| AppId::new(AppIdKind::Desktop, id)),
            name: "owner".into(),
        });
        facts
    }

    fn ids(rows: &[AppRow], players: &[PlayerFacts]) -> Vec<Option<String>> {
        assign(rows, players)
            .into_iter()
            .map(|index| index.map(|index| players[index].player.id.replace(PREFIX, "")))
            .collect()
    }

    use PlaybackStatus::{Paused, Playing, Stopped, Unknown};

    #[test]
    fn a_row_standing_for_an_app_id_without_a_process_gets_that_apps_player() {
        let id = "io.github.celluloid_player.Celluloid";
        let stand_in = 1 << 31 | 5;
        let rows = [row(stand_in, &[stand_in], Some(id), "Celluloid")];
        let by_owner = [owned_by(
            player("celluloid", Some(4000), Playing),
            4000,
            Some(id),
        )];
        assert_eq!(
            ids(&rows, &by_owner),
            [Some("celluloid".into())],
            "by its app"
        );
        let mut by_entry = player("x.instance42", Some(4000), Paused);
        by_entry.player.desktop_entry = Some(format!("{id}.desktop"));
        assert_eq!(
            ids(&rows, &[by_entry]),
            [Some("x.instance42".into())],
            "by name"
        );
        let other = owned_by(
            player("vlc", Some(4100), Playing),
            4100,
            Some("org.videolan.VLC"),
        );
        assert_eq!(ids(&rows, &[other]), [None], "another app's player");
    }

    #[test]
    fn a_player_in_one_of_the_rows_processes_is_that_rows() {
        let rows = [
            row(100, &[100], Some("org.videolan.VLC"), "VLC"),
            row(200, &[201, 202], Some("org.example.Music"), "Music"),
        ];
        let players = [
            player("music", Some(202), Paused),
            player("vlc", Some(100), Playing),
        ];
        assert_eq!(
            ids(&rows, &players),
            [Some("vlc".into()), Some("music".into())]
        );
    }

    #[test]
    fn a_child_process_stream_finds_the_player_of_its_app() {
        // The stream comes from a helper (301); the player runs in the main process (300),
        // which the row stands for.
        let rows = [row(300, &[301], Some("firefox"), "Firefox")];
        assert_eq!(
            ids(&rows, &[player("firefox.instance_1_42", Some(300), Paused)]),
            [Some("firefox.instance_1_42".into())]
        );
        // The player's process is another helper of the same app.
        let helper = owned_by(player("chromium.instance7", Some(305), Playing), 300, None);
        assert_eq!(ids(&rows, &[helper]), [Some("chromium.instance7".into())]);
    }

    #[test]
    fn a_sandboxed_player_is_found_by_its_app_id_or_group() {
        let rows = [row(400, &[401], Some("org.mozilla.firefox"), "Firefox")];
        // The bus sees a proxy process; its owner is the same Flatpak app.
        let proxied = owned_by(
            player("firefox.instance_1_9", Some(999), Playing),
            998,
            Some("org.mozilla.firefox"),
        );
        assert_eq!(
            ids(&rows, &[proxied]),
            [Some("firefox.instance_1_9".into())]
        );
        let mut grouped = player("firefox.instance_1_9", Some(999), Playing);
        grouped.group = Some("org.mozilla.firefox.desktop".into());
        assert_eq!(
            ids(&rows, &[grouped]),
            [Some("firefox.instance_1_9".into())]
        );
        let mut other = player("spotify", Some(999), Playing);
        other.group = Some("com.spotify.Client".into());
        assert_eq!(ids(&rows, &[other]), [None], "another app's group");
    }

    #[test]
    fn the_name_is_the_last_resort() {
        let rows = [
            row(500, &[500], Some("org.mozilla.firefox"), "Firefox"),
            row(600, &[600], None, "mpv"),
        ];
        let mut entry = player("plasma-browser-integration", None, Paused);
        entry.player.desktop_entry = Some("firefox".into());
        let bus_only = player("mpv", None, Unknown);
        assert_eq!(
            ids(&rows, &[entry, bus_only]),
            [
                Some("plasma-browser-integration".into()),
                Some("mpv".into())
            ]
        );
        let mut identity = player("x", None, Paused);
        identity.player.identity = Some("Firefox".into());
        assert_eq!(ids(&rows[..1], &[identity]), [Some("x".into())]);
    }

    #[test]
    fn two_firefox_windows_are_one_player_and_one_row() {
        let rows = [row(700, &[700, 701, 702], Some("firefox"), "Firefox")];
        let players = [player("firefox.instance_1_42", Some(700), Playing)];
        assert_eq!(ids(&rows, &players), [Some("firefox.instance_1_42".into())]);
    }

    #[test]
    fn an_app_without_a_player_gets_none() {
        let rows = [
            row(800, &[800], Some("org.gnome.Settings"), "Settings"),
            row(900, &[900], Some("vlc"), "VLC"),
        ];
        let players = [player("vlc", Some(900), Paused)];
        assert_eq!(ids(&rows, &players), [None, Some("vlc".into())]);
        assert_eq!(ids(&rows, &[]), [None, None]);
        assert!(assign(&[], &players).is_empty());
    }

    #[test]
    fn of_two_players_of_one_app_the_playing_one_wins_then_the_first_by_id() {
        let rows = [row(300, &[300], Some("chromium"), "Chromium")];
        let quiet = player("chromium.instance1", Some(300), Paused);
        let loud = player("chromium.instance2", Some(300), Playing);
        assert_eq!(
            ids(&rows, &[quiet.clone(), loud]),
            [Some("chromium.instance2".into())]
        );
        let also_quiet = player("chromium.instance0", Some(300), Paused);
        assert_eq!(
            ids(&rows, &[quiet, also_quiet]),
            [Some("chromium.instance0".into())]
        );
    }

    #[test]
    fn a_player_goes_to_one_row_and_a_process_match_beats_a_name_match() {
        // Two VLC processes: each its own row, each its own player, whatever the order.
        let rows = [
            row(10, &[10], Some("vlc"), "VLC"),
            row(20, &[20], Some("vlc"), "VLC"),
        ];
        let players = [
            player("vlc.instance20", Some(20), Playing),
            player("vlc.instance10", Some(10), Paused),
        ];
        assert_eq!(
            ids(&rows, &players),
            [Some("vlc.instance10".into()), Some("vlc.instance20".into())]
        );
        // One player, named like both rows, but running in the second.
        assert_eq!(
            ids(&rows, &players[..1]),
            [None, Some("vlc.instance20".into())]
        );
    }

    #[test]
    fn the_button_follows_the_players_status_and_sends_its_opposite() {
        let mut facts = player("vlc", Some(1), Playing).player;
        let shown = Playback::new(&facts, false);
        assert!(shown.playing, "the player's word beats a corked stream");
        assert_eq!(shown.command(), PlayerCommand::Pause);
        for status in [Paused, Stopped] {
            facts.status = status;
            let shown = Playback::new(&facts, true);
            assert!(!shown.playing);
            assert_eq!(shown.command(), PlayerCommand::Play);
        }
        facts.status = Unknown;
        assert!(Playback::new(&facts, true).playing, "the stream decides");
        assert!(!Playback::new(&facts, false).playing);
        assert_eq!(
            Playback::new(&facts, true).command(),
            PlayerCommand::PlayPause
        );
    }

    #[test]
    fn a_sent_command_shows_at_once() {
        use PlayerCommand::*;
        assert_eq!(status_after(Pause, Playing), Paused);
        assert_eq!(status_after(Play, Stopped), Playing);
        assert_eq!(status_after(PlayPause, Playing), Paused);
        assert_eq!(status_after(PlayPause, Paused), Playing);
        assert_eq!(status_after(PlayPause, Unknown), Unknown);
    }

    #[test]
    fn words_ignore_case_the_desktop_suffix_and_empty_parts() {
        assert_eq!(
            words(" Org.Mozilla.Firefox.desktop "),
            ["org.mozilla.firefox", "firefox"]
        );
        assert_eq!(words("vlc"), ["vlc"]);
        assert!(words("  ").is_empty());
        assert_eq!(words("trailing."), ["trailing."]);
        let exe = AppId::new(AppIdKind::Exe, "/usr/bin/mpv");
        assert!(app_words(Some(&exe), "Media").contains(&"mpv".to_string()));
        let windows = AppId::new(AppIdKind::Exe, r"c:\program files\app\msedge.exe");
        assert_eq!(
            app_words(Some(&windows), "Microsoft Edge"),
            ["microsoft edge", "msedge"],
            "the exe's own name, never a bare `exe` that every exe row would share"
        );
    }

    #[test]
    fn a_windows_session_finds_its_row_by_the_exe_or_the_display_name() {
        let exe_row = |path: &str, name: &str| AppRow {
            app_id: Some(AppId::new(AppIdKind::Exe, path)),
            ..row(1, &[1], None, name)
        };
        let rows = [
            exe_row(
                r"c:\program files\google\chrome\application\chrome.exe",
                "Google Chrome",
            ),
            exe_row(
                r"c:\program files\windowsapps\x\media player.exe",
                "Media Player",
            ),
            exe_row(r"c:\program files\mozilla firefox\firefox.exe", "Firefox"),
        ];
        let session = |aumid: &str, entry: Option<&str>, identity: Option<&str>| PlayerFacts {
            player: MediaPlayer {
                id: aumid.into(),
                pid: None,
                desktop_entry: entry.map(Into::into),
                identity: identity.map(Into::into),
                status: Playing,
            },
            owner: None,
            group: None,
        };
        let players = [
            session("Chrome", Some("Chrome"), None),
            session(
                "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
                Some("Microsoft.ZuneMusic"),
                Some("Media Player"),
            ),
            session("308046B0AF4A39CB", None, None),
        ];
        let found: Vec<Option<&str>> = assign(&rows, &players)
            .into_iter()
            .map(|index| index.map(|index| players[index].player.id.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                Some("Chrome"),
                Some("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"),
                None
            ],
            "Firefox's hashed id names no app"
        );
    }
}
