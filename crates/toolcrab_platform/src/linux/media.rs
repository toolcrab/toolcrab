//! The media keys as MPRIS calls (<https://specifications.freedesktop.org/mpris-spec/latest/>):
//! the players on the session bus, which one a key goes to and the budget of the calls are plain
//! Rust, tested on every OS; asking the bus and calling the player is Linux only.
//!
//! The choice: `playerctld` alone when it runs (it forwards to the player used last); else a
//! player that can do the key before one that says it cannot, then a playing one, then a paused
//! one, then the rest, each group by bus name.

use std::time::Duration;

use crate::{MediaKey, MediaKeyError};

/// What every MPRIS player's bus name starts with.
pub const PREFIX: &str = "org.mpris.MediaPlayer2.";
/// The bus name of playerctl's daemon, which acts for the player used last.
pub const PLAYERCTLD: &str = "org.mpris.MediaPlayer2.playerctld";
/// The longest a single bus call may take.
pub const CALL_TIMEOUT: Duration = Duration::from_millis(150);
/// The longest a key may take from connecting to the last call, so a hung player cannot hold
/// up the caller (the UI thread).
pub const BUDGET: Duration = Duration::from_millis(600);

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
    let mut players: Vec<String> = names.into_iter().filter(|name| is_player(name)).collect();
    if players.iter().any(|name| name == PLAYERCTLD) {
        return vec![PLAYERCTLD.to_string()];
    }
    players.sort();
    players.dedup();
    players
}

/// The player `key` goes to: `NoPlayer` when there is none, `Failed` when every player says it
/// cannot do it.
pub fn choose(players: &[Player], key: MediaKey) -> Result<&Player, MediaKeyError> {
    let rank = |status: Status| match status {
        Status::Playing => 0,
        Status::Paused => 1,
        Status::Stopped | Status::Unknown => 2,
    };
    let best = players
        .iter()
        .min_by_key(|player| {
            (
                player.can(key) == Some(false),
                rank(player.status),
                &player.name,
            )
        })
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

/// The player's own part of its bus name, without an instance suffix: `vlc`.
pub fn short_name(name: &str) -> &str {
    let rest = name.strip_prefix(PREFIX).unwrap_or(name);
    rest.split('.').next().unwrap_or(rest)
}

/// The `org.mpris.MediaPlayer2.Player` method of `key`.
pub fn method(key: MediaKey) -> &'static str {
    match key {
        MediaKey::PlayPause => "PlayPause",
        MediaKey::Next => "Next",
        MediaKey::Previous => "Previous",
    }
}

/// How many more bus calls fit in `BUDGET` after `elapsed`.
pub fn calls_left(elapsed: Duration) -> u32 {
    let left = BUDGET.saturating_sub(elapsed).as_millis() / CALL_TIMEOUT.as_millis();
    u32::try_from(left).unwrap_or(u32::MAX)
}

/// Sends `key` to the player `choose` picks, within `BUDGET`; a call that would end after it is
/// not made, so a key never reaches a player after the caller was told it failed.
#[cfg(target_os = "linux")]
pub(crate) fn send_media_key(key: MediaKey) -> Result<(), MediaKeyError> {
    let late = || MediaKeyError::Failed("the session bus did not answer in time".into());
    super::tray::within(BUDGET + Duration::from_millis(100), move || {
        send_on_bus(key, std::time::Instant::now())
    })
    .unwrap_or_else(|| Err(late()))
}

#[cfg(target_os = "linux")]
fn send_on_bus(key: MediaKey, started: std::time::Instant) -> Result<(), MediaKeyError> {
    const PATH: &str = "/org/mpris/MediaPlayer2";
    const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
    let failed = |what: &str, error: zbus::Error| MediaKeyError::Failed(format!("{what}: {error}"));
    let connection = zbus::blocking::connection::Builder::session()
        .map(|builder| builder.method_timeout(CALL_TIMEOUT))
        .and_then(|builder| builder.build())
        .map_err(|error| failed("the session bus is not reachable", error))?;
    let names = zbus::blocking::fdo::DBusProxy::new(&connection)
        .and_then(|bus| Ok(bus.list_names()?))
        .map_err(|error| failed("the session bus did not list its names", error))?;
    let names = players(names.into_iter().map(|name| name.to_string()));
    let read: Vec<Player> = names
        .iter()
        .map(|name| {
            if calls_left(started.elapsed()) < 2 {
                return Player::unread(name);
            }
            connection
                .call_method(
                    Some(name.as_str()),
                    PATH,
                    Some("org.freedesktop.DBus.Properties"),
                    "GetAll",
                    &(PLAYER,),
                )
                .and_then(|reply| {
                    reply.body().deserialize::<std::collections::HashMap<
                        String,
                        zbus::zvariant::OwnedValue,
                    >>()
                })
                .map_or_else(
                    |_| Player::unread(name),
                    |properties| player_from(name, &properties),
                )
        })
        .collect();
    let target = choose(&read, key)?;
    if calls_left(started.elapsed()) < 1 {
        return Err(MediaKeyError::Failed(
            "the players did not answer in time".into(),
        ));
    }
    connection
        .call_method(
            Some(target.name.as_str()),
            PATH,
            Some(PLAYER),
            method(key),
            &(),
        )
        .map(drop)
        .map_err(|error| failed(short_name(&target.name), error))
}

#[cfg(target_os = "linux")]
fn player_from(
    name: &str,
    properties: &std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
) -> Player {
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
        short_name(&choose(players, key).unwrap().name).to_string()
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
            assert_eq!(choose(&[], key), Err(MediaKeyError::NoPlayer));
        }
        let radio = Player {
            can_go_next: Some(false),
            ..player("radio.instance7", Status::Playing)
        };
        assert_eq!(
            choose(std::slice::from_ref(&radio), MediaKey::Next),
            Err(MediaKeyError::Failed(
                "radio cannot skip to the next track".into()
            ))
        );
        let frozen = Player {
            can_control: Some(false),
            ..player("frozen", Status::Paused)
        };
        assert_eq!(
            choose(&[frozen], MediaKey::PlayPause),
            Err(MediaKeyError::Failed("frozen cannot play or pause".into()))
        );
        let no_previous = Player {
            can_go_previous: Some(false),
            ..player("p", Status::Stopped)
        };
        assert_eq!(
            choose(&[no_previous], MediaKey::Previous)
                .unwrap_err()
                .to_string(),
            "the media key was not sent: p cannot go to the previous track"
        );
        assert_ne!(
            MediaKeyError::NoPlayer.to_string(),
            MediaKeyError::NeedsAccessibility.to_string()
        );
    }

    #[test]
    fn each_key_is_its_own_mpris_method() {
        assert_eq!(KEYS.map(method), ["PlayPause", "Next", "Previous"]);
    }

    #[test]
    fn the_short_name_drops_the_prefix_and_the_instance() {
        assert_eq!(short_name("org.mpris.MediaPlayer2.vlc"), "vlc");
        assert_eq!(short_name("org.mpris.MediaPlayer2.vlc.instance123"), "vlc");
        assert_eq!(short_name(PLAYERCTLD), "playerctld");
        assert_eq!(short_name("other"), "other");
    }

    #[test]
    fn the_calls_stop_where_the_budget_ends() {
        let per = CALL_TIMEOUT;
        assert_eq!(calls_left(Duration::ZERO), 4);
        assert_eq!(calls_left(BUDGET - per * 2), 2);
        assert_eq!(calls_left(BUDGET - per * 2 + Duration::from_millis(1)), 1);
        assert_eq!(calls_left(BUDGET - per), 1);
        assert_eq!(calls_left(BUDGET - per + Duration::from_millis(1)), 0);
        assert_eq!(calls_left(BUDGET), 0);
        assert_eq!(calls_left(BUDGET * 10), 0, "long past");
        assert!(
            BUDGET < Duration::from_secs(1),
            "short enough not to freeze the UI for long"
        );
    }
}
