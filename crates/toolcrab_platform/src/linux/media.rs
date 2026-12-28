//! The media keys and the per-app play button as MPRIS calls
//! (<https://specifications.freedesktop.org/mpris-spec/latest/>): the players on the session bus,
//! which one a key goes to and the budget of the calls are plain Rust, tested on every OS; asking
//! the bus and calling the player is Linux only.
//!
//! The choice: `playerctld` alone when it runs (it forwards to the player used last); else a
//! player that can do the key before one that says it cannot, then a playing one (the first by
//! bus name when several play), then the last active player (the one last seen playing or last
//! sent a command, while it is still there), then a paused one, then the rest, each group by bus
//! name.

use std::time::Duration;

use crate::media::short_name;
#[cfg(any(test, target_os = "linux"))]
use crate::media::{BUDGET, LIST_BUDGET};
use crate::{MediaKey, MediaKeyError};

/// What every MPRIS player's bus name starts with.
pub const PREFIX: &str = "org.mpris.MediaPlayer2.";
/// The bus name of playerctl's daemon, which acts for the player used last.
pub const PLAYERCTLD: &str = "org.mpris.MediaPlayer2.playerctld";
/// The longest a single bus call may take.
pub const CALL_TIMEOUT: Duration = Duration::from_millis(150);

/// A player's `PlaybackStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Playing,
    Paused,
    Stopped,
    /// Not read, or a word the spec does not have.
    Unknown,
}

/// The status a `PlaybackStatus` text names, in any case and spacing.
pub fn status(text: &str) -> Status {
    let text = text.trim();
    [
        ("Playing", Status::Playing),
        ("Paused", Status::Paused),
        ("Stopped", Status::Stopped),
    ]
    .into_iter()
    .find(|(word, _)| word.eq_ignore_ascii_case(text))
    .map_or(Status::Unknown, |(_, status)| status)
}

/// What a player said about itself; a `None` flag was not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Player {
    pub name: String,
    pub status: Status,
    pub can_control: Option<bool>,
    pub can_pause: Option<bool>,
    pub can_go_next: Option<bool>,
    pub can_go_previous: Option<bool>,
}

impl Player {
    /// A player whose properties were not read.
    pub fn unread(name: &str) -> Self {
        Self {
            name: name.to_string(),
            status: Status::Unknown,
            can_control: None,
            can_pause: None,
            can_go_next: None,
            can_go_previous: None,
        }
    }

    /// Whether it says it does `key`: `None` when it did not say.
    pub fn can(&self, key: MediaKey) -> Option<bool> {
        if self.can_control == Some(false) {
            return Some(false);
        }
        match key {
            MediaKey::PlayPause => self.can_pause,
            MediaKey::Next => self.can_go_next,
            MediaKey::Previous => self.can_go_previous,
        }
    }
}

/// Whether `name` is an MPRIS player's bus name (`org.mpris.MediaPlayer2.vlc.instance123`).
pub fn is_player(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('.'))
}

/// The players to ask among the bus's `names`, sorted: `playerctld` alone when it is there.
pub fn players(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let names: Vec<String> = names.into_iter().collect();
    if names.iter().any(|name| name == PLAYERCTLD) {
        return vec![PLAYERCTLD.to_string()];
    }
    own_players(names)
}

/// The real players among the bus's `names` (not `playerctld`, which only forwards), sorted.
pub fn own_players(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut players: Vec<String> = names
        .into_iter()
        .filter(|name| is_player(name) && name != PLAYERCTLD)
        .collect();
    players.sort();
    players.dedup();
    players
}

/// The last active player after reading `players`: `last` while it plays, else the first
/// playing one by name, else `last` while it is still there; `None` when it is gone.
pub fn remembered(last: Option<&str>, players: &[Player]) -> Option<String> {
    let playing = |name: &str| {
        players
            .iter()
            .any(|player| player.name == name && player.status == Status::Playing)
    };
    if let Some(last) = last.filter(|last| playing(last)) {
        return Some(last.to_string());
    }
    players
        .iter()
        .filter(|player| player.status == Status::Playing)
        .map(|player| &player.name)
        .min()
        .or_else(|| {
            players
                .iter()
                .map(|player| &player.name)
                .find(|name| Some(name.as_str()) == last)
        })
        .cloned()
}

/// The player `key` goes to, with `last` the last active player (see the module docs):
/// [`MediaKeyError::NoPlayer`] when there is none, [`MediaKeyError::Failed`] when every player
/// says it cannot do it.
pub fn choose<'a>(
    players: &'a [Player],
    key: MediaKey,
    last: Option<&str>,
) -> Result<&'a Player, MediaKeyError> {
    let rank = |player: &Player| match player.status {
        Status::Playing => 0,
        _ if Some(player.name.as_str()) == last => 1,
        Status::Paused => 2,
        Status::Stopped | Status::Unknown => 3,
    };
    let best = players
        .iter()
        .min_by_key(|player| (player.can(key) == Some(false), rank(player), &player.name))
        .ok_or(MediaKeyError::NoPlayer)?;
    if best.can(key) == Some(false) {
        return Err(MediaKeyError::Failed(format!(
            "{} cannot {}",
            short_name(&best.name),
            match key {
                MediaKey::PlayPause => "play or pause",
                MediaKey::Next => "skip to the next track",
                MediaKey::Previous => "go to the previous track",
            }
        )));
    }
    Ok(best)
}

/// The `org.mpris.MediaPlayer2.Player` method of `key`.
pub fn method(key: MediaKey) -> &'static str {
    match key {
        MediaKey::PlayPause => "PlayPause",
        MediaKey::Next => "Next",
        MediaKey::Previous => "Previous",
    }
}

/// The `org.mpris.MediaPlayer2.Player` method of `command`.
pub fn command_method(command: crate::PlayerCommand) -> &'static str {
    match command {
        crate::PlayerCommand::Play => "Play",
        crate::PlayerCommand::Pause => "Pause",
        crate::PlayerCommand::PlayPause => "PlayPause",
    }
}

/// The player `name` as the per-app play button sees it, from what it said (`player`, its
/// root-interface `desktop_entry` and `identity`) and the `pid` the bus gave; `None` when it
/// says it takes no commands.
pub fn media_player(
    player: &Player,
    pid: Option<u32>,
    desktop_entry: Option<&str>,
    identity: Option<&str>,
) -> Option<crate::MediaPlayer> {
    let text = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    (player.can_control != Some(false)).then(|| crate::MediaPlayer {
        id: player.name.clone(),
        pid: pid.filter(|pid| *pid > 0).map(crate::Pid),
        desktop_entry: text(desktop_entry)
            .map(|entry| entry.trim_end_matches(".desktop").to_string()),
        identity: text(identity),
        status: player.status,
    })
}

/// How a call to a player ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallEnd {
    Answered,
    /// Sent, but not answered within [`CALL_TIMEOUT`].
    Unanswered,
    /// Not sent, or answered with an error: why.
    Failed(String),
}

/// Whether a call to `player` that ended as `end` did what it asked. An unanswered one did:
/// players answer once they acted, so a slow answer still follows the command.
pub fn call_result(player: &str, end: CallEnd) -> Result<(), MediaKeyError> {
    match end {
        CallEnd::Answered | CallEnd::Unanswered => Ok(()),
        CallEnd::Failed(why) => Err(MediaKeyError::Failed(format!(
            "{}: {why}",
            short_name(player)
        ))),
    }
}

/// How many more bus calls fit in `budget` after `elapsed`.
pub fn calls_left(budget: Duration, elapsed: Duration) -> u32 {
    let left = budget.saturating_sub(elapsed).as_millis() / CALL_TIMEOUT.as_millis();
    u32::try_from(left).unwrap_or(u32::MAX)
}

/// Sends `key` to the player [`choose`] picks, within [`BUDGET`]; a call that would end after it
/// is not made, so a key never reaches a player after the caller was told it failed.
#[cfg(target_os = "linux")]
pub(crate) fn send_media_key(key: MediaKey) -> Result<(), MediaKeyError> {
    super::tray::within(BUDGET + Duration::from_millis(100), move || {
        send_on_bus(key, std::time::Instant::now())
    })
    .unwrap_or_else(|| Err(late()))
}

#[cfg(target_os = "linux")]
fn late() -> MediaKeyError {
    MediaKeyError::Failed("the session bus did not answer in time".into())
}

/// The last active player's bus name (see [`remembered`]), for the whole process.
#[cfg(target_os = "linux")]
static LAST: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[cfg(target_os = "linux")]
fn last() -> std::sync::MutexGuard<'static, Option<String>> {
    LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(target_os = "linux")]
const PATH: &str = "/org/mpris/MediaPlayer2";
#[cfg(target_os = "linux")]
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

#[cfg(target_os = "linux")]
type Properties = std::collections::HashMap<String, zbus::zvariant::OwnedValue>;

#[cfg(target_os = "linux")]
fn failed(what: &str, error: zbus::Error) -> MediaKeyError {
    MediaKeyError::Failed(format!("{what}: {error}"))
}

#[cfg(target_os = "linux")]
fn connect() -> Result<zbus::blocking::Connection, MediaKeyError> {
    zbus::blocking::connection::Builder::session()
        .map(|builder| builder.method_timeout(CALL_TIMEOUT))
        .and_then(|builder| builder.build())
        .map_err(|error| failed("the session bus is not reachable", error))
}

#[cfg(target_os = "linux")]
fn bus_names(connection: &zbus::blocking::Connection) -> Result<Vec<String>, MediaKeyError> {
    zbus::blocking::fdo::DBusProxy::new(connection)
        .and_then(|bus| Ok(bus.list_names()?))
        .map(|names| names.into_iter().map(|name| name.to_string()).collect())
        .map_err(|error| failed("the session bus did not list its names", error))
}

#[cfg(target_os = "linux")]
fn properties(
    connection: &zbus::blocking::Connection,
    name: &str,
    interface: &str,
) -> Option<Properties> {
    connection
        .call_method(
            Some(name),
            PATH,
            Some("org.freedesktop.DBus.Properties"),
            "GetAll",
            &(interface,),
        )
        .and_then(|reply| reply.body().deserialize::<Properties>())
        .ok()
}

#[cfg(target_os = "linux")]
fn call(
    connection: &zbus::blocking::Connection,
    name: &str,
    method: &str,
) -> Result<(), MediaKeyError> {
    let end = match connection.call_method(Some(name), PATH, Some(PLAYER), method, &()) {
        Ok(_) => CallEnd::Answered,
        // zbus times out only after the call was sent.
        Err(zbus::Error::InputOutput(error)) if error.kind() == std::io::ErrorKind::TimedOut => {
            CallEnd::Unanswered
        }
        Err(error) => CallEnd::Failed(error.to_string()),
    };
    call_result(name, end)
}

#[cfg(target_os = "linux")]
fn send_on_bus(key: MediaKey, started: std::time::Instant) -> Result<(), MediaKeyError> {
    let connection = connect()?;
    let names = players(bus_names(&connection)?);
    let read: Vec<Player> = names
        .iter()
        .map(|name| {
            if calls_left(BUDGET, started.elapsed()) < 2 {
                return Player::unread(name);
            }
            properties(&connection, name, PLAYER)
                .map_or_else(|| Player::unread(name), |found| player_from(name, &found))
        })
        .collect();
    let remembered = remembered(last().as_deref(), &read);
    let target = choose(&read, key, remembered.as_deref())?;
    if calls_left(BUDGET, started.elapsed()) < 1 {
        return Err(MediaKeyError::Failed(
            "the players did not answer in time".into(),
        ));
    }
    call(&connection, &target.name, method(key))?;
    if target.name != PLAYERCTLD {
        *last() = Some(target.name.clone());
    }
    Ok(())
}

/// Every player but `playerctld` with its pid, desktop entry, identity and status, within
/// [`LIST_BUDGET`]; a player not read in time is listed with what was read.
#[cfg(target_os = "linux")]
pub(crate) fn media_players() -> Result<Vec<crate::MediaPlayer>, MediaKeyError> {
    super::tray::within(LIST_BUDGET + Duration::from_millis(100), || {
        let started = std::time::Instant::now();
        let connection = connect()?;
        let bus = zbus::blocking::fdo::DBusProxy::new(&connection)
            .map_err(|error| failed("the session bus did not answer", error))?;
        let mut read = Vec::new();
        let mut listed = Vec::new();
        for name in own_players(bus_names(&connection)?) {
            let left = || calls_left(LIST_BUDGET, started.elapsed());
            let player = (left() >= 1)
                .then(|| properties(&connection, &name, PLAYER))
                .flatten()
                .map_or_else(|| Player::unread(&name), |found| player_from(&name, &found));
            let root = (left() >= 1)
                .then(|| properties(&connection, &name, "org.mpris.MediaPlayer2"))
                .flatten()
                .unwrap_or_default();
            let pid = (left() >= 1)
                .then(|| {
                    zbus::names::BusName::try_from(name.as_str())
                        .ok()
                        .and_then(|bus_name| bus.get_connection_unix_process_id(bus_name).ok())
                })
                .flatten();
            let text = |key: &str| root.get(key).and_then(|value| <&str>::try_from(value).ok());
            listed.extend(media_player(
                &player,
                pid,
                text("DesktopEntry"),
                text("Identity"),
            ));
            read.push(player);
        }
        let mut last = last();
        *last = remembered(last.as_deref(), &read);
        Ok(listed)
    })
    .unwrap_or_else(|| Err(late()))
}

/// Sends `command` to the player `name` only, and remembers it as the last active player.
#[cfg(target_os = "linux")]
pub(crate) fn command_player(
    name: &str,
    command: crate::PlayerCommand,
) -> Result<(), MediaKeyError> {
    if !is_player(name) || name == PLAYERCTLD {
        return Err(MediaKeyError::NoPlayer);
    }
    let name = name.to_string();
    super::tray::within(BUDGET + Duration::from_millis(100), move || {
        call(&connect()?, &name, command_method(command))?;
        *last() = Some(name);
        Ok(())
    })
    .unwrap_or_else(|| Err(late()))
}

#[cfg(target_os = "linux")]
fn player_from(name: &str, properties: &Properties) -> Player {
    let flag = |key: &str| {
        properties
            .get(key)
            .and_then(|value| bool::try_from(value).ok())
    };
    Player {
        name: name.to_string(),
        status: properties
            .get("PlaybackStatus")
            .and_then(|value| <&str>::try_from(value).ok())
            .map_or(Status::Unknown, status),
        can_control: flag("CanControl"),
        can_pause: flag("CanPause"),
        can_go_next: flag("CanGoNext"),
        can_go_previous: flag("CanGoPrevious"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYS: [MediaKey; 3] = [MediaKey::PlayPause, MediaKey::Next, MediaKey::Previous];

    fn player(name: &str, status: Status) -> Player {
        Player {
            name: format!("{PREFIX}{name}"),
            status,
            can_control: Some(true),
            can_pause: Some(true),
            can_go_next: Some(true),
            can_go_previous: Some(true),
        }
    }

    fn chosen(players: &[Player], key: MediaKey) -> String {
        short_name(&choose(players, key, None).unwrap().name).to_string()
    }

    #[test]
    fn only_mpris_names_are_players() {
        for name in [
            "org.mpris.MediaPlayer2.vlc",
            "org.mpris.MediaPlayer2.vlc.instance123",
            "org.mpris.MediaPlayer2.firefox.instance_1_42",
            "org.mpris.MediaPlayer2.x",
            PLAYERCTLD,
        ] {
            assert!(is_player(name), "{name}");
        }
        for name in [
            "",
            ":1.42",
            "org.mpris.MediaPlayer2",
            "org.mpris.MediaPlayer2.",
            "org.mpris.MediaPlayer2..vlc",
            "org.mpris.MediaPlayer2vlc",
            "org.mpris.MediaPlayer3.vlc",
            "org.mpris.mediaplayer2.vlc",
            "org.mpris.MediaPlayer",
            "org.freedesktop.DBus",
            "xorg.mpris.MediaPlayer2.vlc",
            " org.mpris.MediaPlayer2.vlc",
        ] {
            assert!(!is_player(name), "{name:?}");
        }
    }

    #[test]
    fn the_players_are_sorted_once_and_playerctld_stands_alone() {
        let names = |list: &[&str]| list.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        assert_eq!(
            players(names(&[
                "org.mpris.MediaPlayer2.vlc",
                ":1.7",
                "org.mpris.MediaPlayer2.audacious",
                "org.freedesktop.Notifications",
                "org.mpris.MediaPlayer2.vlc",
            ])),
            names(&[
                "org.mpris.MediaPlayer2.audacious",
                "org.mpris.MediaPlayer2.vlc"
            ])
        );
        assert_eq!(
            players(names(&[
                "org.mpris.MediaPlayer2.vlc",
                PLAYERCTLD,
                "org.mpris.MediaPlayer2.audacious",
            ])),
            names(&[PLAYERCTLD])
        );
        assert_eq!(
            players(names(&["org.mpris.MediaPlayer2.playerctld2"])),
            names(&["org.mpris.MediaPlayer2.playerctld2"]),
            "only the exact name is the daemon"
        );
        assert!(players(names(&[":1.1", "org.mpris.MediaPlayer2"])).is_empty());
        assert!(players(Vec::new()).is_empty());
    }

    #[test]
    fn the_status_is_read_in_any_case_and_an_odd_word_is_unknown() {
        assert_eq!(status("Playing"), Status::Playing);
        assert_eq!(status("playing"), Status::Playing);
        assert_eq!(status(" PAUSED\n"), Status::Paused);
        assert_eq!(status("Stopped"), Status::Stopped);
        for odd in ["", "Play", "Playing!", "Buffering", "Paused Playing"] {
            assert_eq!(status(odd), Status::Unknown, "{odd:?}");
        }
    }

    #[test]
    fn a_playing_player_wins_then_a_paused_one_then_the_first_by_name() {
        let stopped = player("a_stopped", Status::Stopped);
        let unknown = player("b_unknown", Status::Unknown);
        let paused = player("c_paused", Status::Paused);
        let playing = player("d_playing", Status::Playing);
        for key in KEYS {
            let all = [
                stopped.clone(),
                unknown.clone(),
                paused.clone(),
                playing.clone(),
            ];
            assert_eq!(chosen(&all, key), "d_playing");
            assert_eq!(chosen(&all[..3], key), "c_paused");
            assert_eq!(
                chosen(&[unknown.clone(), stopped.clone()], key),
                "a_stopped",
                "stopped and unknown rank alike: by name"
            );
            assert_eq!(chosen(std::slice::from_ref(&playing), key), "d_playing");
        }
    }

    #[test]
    fn ties_go_to_the_first_by_name_whatever_the_order_read() {
        let a = player("alpha", Status::Playing);
        let b = player("beta", Status::Playing);
        assert_eq!(
            chosen(&[b.clone(), a.clone()], MediaKey::PlayPause),
            "alpha"
        );
        assert_eq!(chosen(&[a.clone(), b.clone()], MediaKey::Next), "alpha");
        let paused = [player("zed", Status::Paused), player("mid", Status::Paused)];
        assert_eq!(chosen(&paused, MediaKey::Previous), "mid");
    }

    #[test]
    fn a_player_that_can_do_the_key_comes_before_one_that_cannot() {
        let radio = Player {
            can_go_next: Some(false),
            can_go_previous: Some(false),
            ..player("radio", Status::Playing)
        };
        let music = player("music", Status::Paused);
        let both = [radio.clone(), music.clone()];
        assert_eq!(chosen(&both, MediaKey::Next), "music");
        assert_eq!(chosen(&both, MediaKey::Previous), "music");
        assert_eq!(
            chosen(&both, MediaKey::PlayPause),
            "radio",
            "it still pauses"
        );
        let unsaid = Player {
            can_go_next: None,
            ..player("unsaid", Status::Stopped)
        };
        assert_eq!(
            chosen(&[radio.clone(), unsaid], MediaKey::Next),
            "unsaid",
            "not saying is not refusing"
        );
        let uncontrolled = Player {
            can_control: Some(false),
            ..player("display_only", Status::Playing)
        };
        for key in KEYS {
            assert_eq!(chosen(&[uncontrolled.clone(), music.clone()], key), "music");
        }
    }

    #[test]
    fn a_player_that_said_nothing_is_still_a_candidate() {
        let unread = Player::unread("org.mpris.MediaPlayer2.mpv");
        for key in KEYS {
            assert_eq!(unread.can(key), None);
            assert_eq!(chosen(std::slice::from_ref(&unread), key), "mpv");
        }
        assert_eq!(
            chosen(
                &[unread.clone(), player("zz", Status::Paused)],
                MediaKey::Next
            ),
            "zz",
            "a paused player ranks before an unknown one"
        );
    }

    #[test]
    fn no_player_and_no_capable_player_are_told_apart() {
        for key in KEYS {
            assert_eq!(choose(&[], key, None), Err(MediaKeyError::NoPlayer));
        }
        let radio = Player {
            can_go_next: Some(false),
            ..player("radio.instance7", Status::Playing)
        };
        assert_eq!(
            choose(std::slice::from_ref(&radio), MediaKey::Next, None),
            Err(MediaKeyError::Failed(
                "radio cannot skip to the next track".into()
            ))
        );
        let frozen = Player {
            can_control: Some(false),
            ..player("frozen", Status::Paused)
        };
        assert_eq!(
            choose(&[frozen], MediaKey::PlayPause, None),
            Err(MediaKeyError::Failed("frozen cannot play or pause".into()))
        );
        let no_previous = Player {
            can_go_previous: Some(false),
            ..player("p", Status::Stopped)
        };
        assert_eq!(
            choose(&[no_previous], MediaKey::Previous, None)
                .unwrap_err()
                .to_string(),
            "the media key was not sent: p cannot go to the previous track"
        );
        assert_ne!(
            MediaKeyError::NoPlayer.to_string(),
            MediaKeyError::NeedsAccessibility.to_string()
        );
    }

    /// Pressing play / pause as the app does: read, remember, choose, then remember the target.
    fn press(players: &[Player], last: &mut Option<String>) -> String {
        let remembered = remembered(last.as_deref(), players);
        let target = choose(players, MediaKey::PlayPause, remembered.as_deref())
            .unwrap()
            .name
            .clone();
        *last = Some(target.clone());
        short_name(&target).to_string()
    }

    #[test]
    fn play_resumes_the_player_that_was_paused_not_another_paused_one() {
        let firefox = "firefox.instance_1_42";
        let mut last = None;
        let before = [
            player(firefox, Status::Paused),
            player("vlc", Status::Playing),
        ];
        assert_eq!(press(&before, &mut last), "vlc", "the playing one pauses");
        let after = [
            player(firefox, Status::Paused),
            player("vlc", Status::Paused),
        ];
        assert_eq!(
            press(&after, &mut last),
            "vlc",
            "the one just paused resumes, though firefox sorts first"
        );
        for key in [MediaKey::Next, MediaKey::Previous] {
            assert_eq!(
                short_name(&choose(&after, key, last.as_deref()).unwrap().name),
                "vlc"
            );
        }
        assert_eq!(
            chosen(&after, MediaKey::PlayPause),
            "firefox",
            "with nothing remembered, the first paused one by name, as before"
        );
    }

    #[test]
    fn a_player_seen_playing_becomes_the_last_active_one() {
        let paused = |name| player(name, Status::Paused);
        let vlc = format!("{PREFIX}vlc");
        let seen = [
            paused("firefox.instance_1_42"),
            player("vlc", Status::Playing),
        ];
        assert_eq!(remembered(None, &seen), Some(vlc.clone()));
        let fox = format!("{PREFIX}firefox.instance_1_42");
        let fox_plays = [
            player("firefox.instance_1_42", Status::Playing),
            paused("vlc"),
        ];
        assert_eq!(
            remembered(Some(&vlc), &fox_plays),
            Some(fox.clone()),
            "started from its own window"
        );
        let both_paused = [paused("firefox.instance_1_42"), paused("vlc")];
        assert_eq!(
            remembered(Some(&fox), &both_paused),
            Some(fox.clone()),
            "kept"
        );
        assert_eq!(remembered(None, &both_paused), None, "nothing to learn");
    }

    #[test]
    fn a_remembered_player_that_quit_is_forgotten_and_the_old_rule_applies() {
        let mut last = Some(format!("{PREFIX}vlc"));
        let left = [
            player("firefox.instance_1_42", Status::Paused),
            player("audacious", Status::Paused),
        ];
        assert_eq!(remembered(last.as_deref(), &left), None);
        assert_eq!(press(&left, &mut last), "audacious", "first paused by name");
        assert_eq!(
            chosen(&[player("zz", Status::Stopped)], MediaKey::PlayPause),
            "zz"
        );
    }

    #[test]
    fn a_new_instance_of_the_same_app_is_another_player() {
        let last = Some(format!("{PREFIX}firefox.instance_1_42"));
        let later = [
            player("firefox.instance_1_99", Status::Paused),
            player("vlc", Status::Stopped),
        ];
        assert_eq!(
            remembered(last.as_deref(), &later),
            None,
            "the instance suffix names one run"
        );
        let target = choose(&later, MediaKey::PlayPause, last.as_deref()).unwrap();
        assert_eq!(target.name, format!("{PREFIX}firefox.instance_1_99"));
    }

    #[test]
    fn a_player_that_appears_later_does_not_steal_the_remembered_one() {
        let mut last = Some(format!("{PREFIX}vlc"));
        let later = [
            player("audacious", Status::Paused),
            player("vlc", Status::Paused),
        ];
        assert_eq!(press(&later, &mut last), "vlc");
        let it_plays = [
            player("audacious", Status::Playing),
            player("vlc", Status::Paused),
        ];
        assert_eq!(
            press(&it_plays, &mut last),
            "audacious",
            "a playing one wins"
        );
    }

    #[test]
    fn with_several_playing_the_first_by_name_wins_whoever_was_last() {
        let both = [
            player("vlc", Status::Playing),
            player("audacious", Status::Playing),
        ];
        let vlc = format!("{PREFIX}vlc");
        for key in KEYS {
            assert_eq!(
                short_name(&choose(&both, key, Some(&vlc)).unwrap().name),
                "audacious"
            );
        }
        assert_eq!(
            remembered(Some(&vlc), &both),
            Some(vlc.clone()),
            "still playing"
        );
        assert_eq!(remembered(None, &both), Some(format!("{PREFIX}audacious")));
    }

    #[test]
    fn a_remembered_player_that_cannot_do_the_key_is_passed_over() {
        let radio = Player {
            can_go_next: Some(false),
            ..player("radio", Status::Paused)
        };
        let music = player("music", Status::Stopped);
        let last = format!("{PREFIX}radio");
        let both = [radio, music];
        assert_eq!(
            short_name(&choose(&both, MediaKey::Next, Some(&last)).unwrap().name),
            "music"
        );
        assert_eq!(
            short_name(
                &choose(&both, MediaKey::PlayPause, Some(&last))
                    .unwrap()
                    .name
            ),
            "radio"
        );
    }

    #[test]
    fn playerctld_is_not_listed_for_the_per_app_buttons() {
        let names = [
            "org.mpris.MediaPlayer2.vlc",
            PLAYERCTLD,
            ":1.4",
            "org.mpris.MediaPlayer2.firefox.instance_1_42",
            "org.mpris.MediaPlayer2.vlc",
        ]
        .map(String::from);
        assert_eq!(
            own_players(names),
            [
                "org.mpris.MediaPlayer2.firefox.instance_1_42",
                "org.mpris.MediaPlayer2.vlc"
            ]
        );
    }

    #[test]
    fn a_media_player_keeps_what_it_said_and_drops_empty_words() {
        let vlc = player("vlc", Status::Paused);
        let listed = media_player(
            &vlc,
            Some(4242),
            Some("vlc.desktop"),
            Some(" VLC media player "),
        )
        .unwrap();
        assert_eq!(listed.id, format!("{PREFIX}vlc"));
        assert_eq!(listed.pid, Some(crate::Pid(4242)));
        assert_eq!(listed.desktop_entry.as_deref(), Some("vlc"));
        assert_eq!(listed.identity.as_deref(), Some("VLC media player"));
        assert_eq!(listed.status, Status::Paused);
        let bare = media_player(
            &Player::unread("org.mpris.MediaPlayer2.mpv"),
            Some(0),
            Some(" "),
            None,
        )
        .unwrap();
        assert_eq!(
            (bare.pid, bare.desktop_entry, bare.identity),
            (None, None, None)
        );
        assert_eq!(bare.status, Status::Unknown);
        let display_only = Player {
            can_control: Some(false),
            ..vlc
        };
        assert_eq!(media_player(&display_only, Some(1), None, None), None);
    }

    #[test]
    fn each_command_is_its_own_mpris_method() {
        use crate::PlayerCommand::*;
        assert_eq!(
            [Play, Pause, PlayPause].map(command_method),
            ["Play", "Pause", "PlayPause"]
        );
        assert!(LIST_BUDGET >= CALL_TIMEOUT * 3, "one player fits");
        assert!(LIST_BUDGET < Duration::from_secs(2));
    }

    #[test]
    fn a_command_answered_late_counts_as_done_and_only_an_error_fails() {
        let name = "org.mpris.MediaPlayer2.spotify";
        assert_eq!(call_result(name, CallEnd::Answered), Ok(()));
        assert_eq!(
            call_result(name, CallEnd::Unanswered),
            Ok(()),
            "sent, answered after the timeout"
        );
        assert_eq!(
            call_result(name, CallEnd::Failed("NotSupported".into())),
            Err(MediaKeyError::Failed("spotify: NotSupported".into()))
        );
    }

    #[test]
    fn each_key_is_its_own_mpris_method() {
        assert_eq!(KEYS.map(method), ["PlayPause", "Next", "Previous"]);
    }

    #[test]
    fn the_calls_stop_where_the_budget_ends() {
        let per = CALL_TIMEOUT;
        assert_eq!(calls_left(BUDGET, Duration::ZERO), 4);
        assert_eq!(calls_left(BUDGET, BUDGET - per * 2), 2);
        assert_eq!(
            calls_left(BUDGET, BUDGET - per * 2 + Duration::from_millis(1)),
            1
        );
        assert_eq!(calls_left(BUDGET, BUDGET - per), 1);
        assert_eq!(
            calls_left(BUDGET, BUDGET - per + Duration::from_millis(1)),
            0
        );
        assert_eq!(calls_left(BUDGET, BUDGET), 0);
        assert_eq!(calls_left(BUDGET, BUDGET * 10), 0, "long past");
        assert!(
            BUDGET < Duration::from_secs(1),
            "short enough not to freeze the UI for long"
        );
    }
}
