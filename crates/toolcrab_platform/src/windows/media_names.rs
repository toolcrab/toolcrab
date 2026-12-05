//! The plain parts of the media controls on Windows: the app a media session's AppUserModelID
//! names, its playback status, the session call of a key or a command, the media key's virtual
//! key and when a key goes out as a key press. Plain Rust, so it builds and is tested on every
//! OS; `media` asks the system's media sessions (`GlobalSystemMediaTransportControls`).

use std::time::{Duration, Instant};

use super::app_names::strip_exe;
use super::keys::KeyStroke;
use crate::{MediaKey, MediaPlayer, PlaybackStatus, PlayerCommand};

pub const VK_MEDIA_NEXT_TRACK: u16 = 0xB0;
pub const VK_MEDIA_PREV_TRACK: u16 = 0xB1;
pub const VK_MEDIA_PLAY_PAUSE: u16 = 0xB3;

/// The virtual key of `key`.
pub fn virtual_key(key: MediaKey) -> u16 {
    match key {
        MediaKey::PlayPause => VK_MEDIA_PLAY_PAUSE,
        MediaKey::Next => VK_MEDIA_NEXT_TRACK,
        MediaKey::Previous => VK_MEDIA_PREV_TRACK,
    }
}

/// The press and release of `key`, as the keyboard sends them (extended keys).
pub fn key_strokes(key: MediaKey) -> [KeyStroke; 2] {
    [false, true].map(|up| KeyStroke {
        key: virtual_key(key),
        up,
        extended: true,
    })
}

/// A media session's `Try…Async` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCall {
    Play,
    Pause,
    TogglePlayPause,
    SkipNext,
    SkipPrevious,
}

/// The call a media key makes on the current session.
pub fn key_call(key: MediaKey) -> SessionCall {
    match key {
        MediaKey::PlayPause => SessionCall::TogglePlayPause,
        MediaKey::Next => SessionCall::SkipNext,
        MediaKey::Previous => SessionCall::SkipPrevious,
    }
}

/// The call `command_player` makes on one session.
pub fn command_call(command: PlayerCommand) -> SessionCall {
    match command {
        PlayerCommand::Play => SessionCall::Play,
        PlayerCommand::Pause => SessionCall::Pause,
        PlayerCommand::PlayPause => SessionCall::TogglePlayPause,
    }
}

/// The status of a session's `PlaybackStatus` number: 0 Closed and 1 Opened (nothing playing)
/// are stopped, 2 Changing and any number Windows may add are unknown.
pub fn status(number: i32) -> PlaybackStatus {
    match number {
        4 => PlaybackStatus::Playing,
        5 => PlaybackStatus::Paused,
        0 | 1 | 3 => PlaybackStatus::Stopped,
        _ => PlaybackStatus::Unknown,
    }
}

/// What the current session did with a media key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionAnswer {
    /// No app holds a media session.
    NoSession,
    Took,
    /// The session said it cannot do it now.
    Refused,
    /// The session manager failed.
    Unreachable,
    /// The session did not answer by its `call_deadline`, and its call was cancelled.
    Late,
    /// Too little time was left to ask the session (`call_deadline` is `None`): it was not
    /// asked.
    NoTime,
    /// The media thread did not answer within the budget: its call may still arrive.
    NoAnswer,
}

/// Kept free before a media key's answer is due, to send the key after a late session.
pub const KEY_SLACK: Duration = Duration::from_millis(100);

/// The least wait worth starting a session call for: with less left, a call that is cancelled
/// may still act after the key went out, so the key goes out alone.
pub const MIN_CALL_WAIT: Duration = Duration::from_millis(50);

/// When a session call (or the session manager's request) about to start at `now` must have
/// answered, its answer being due at `answer_by`; `None` when less than `MIN_CALL_WAIT` is
/// left, so the call is not started. Decided once, before the start.
pub fn call_deadline(now: Instant, answer_by: Instant) -> Option<Instant> {
    let wait = answer_by
        .saturating_duration_since(now)
        .saturating_sub(KEY_SLACK);
    (wait >= MIN_CALL_WAIT).then(|| now + wait)
}

/// How long a call already running at `now` is still waited for: up to its `deadline`, with no
/// floor (cancelling it at once would leave it to act after the key went out too).
pub fn running_wait(now: Instant, deadline: Instant) -> Duration {
    deadline.saturating_duration_since(now)
}

/// Whether the key goes out as a key press after `answer`: the session did not take it and
/// will not take it later, so the system's own media-key handling (or an app that only listens
/// for the key) gets it.
pub fn posts_key(answer: SessionAnswer) -> bool {
    match answer {
        SessionAnswer::NoSession
        | SessionAnswer::Refused
        | SessionAnswer::Unreachable
        | SessionAnswer::Late
        | SessionAnswer::NoTime => true,
        SessionAnswer::Took | SessionAnswer::NoAnswer => false,
    }
}

/// The app part of an AppUserModelID, for matching a session to an app by name: a packaged
/// app's own id after `!` (without a generic `App`; else the package's last name part), an
/// exe path's file name, any other id less `.exe`. `None` when nothing names an app (empty, or
/// a 16-digit hash such as Firefox's).
pub fn player_name(aumid: &str) -> Option<&str> {
    let aumid = aumid.trim();
    let name = if let Some((package, app)) = aumid.split_once('!') {
        let app = strip_exe(app.trim());
        let app = if app.eq_ignore_ascii_case("App") {
            ""
        } else {
            strip_suffix_ignoring_case(app, ".App").unwrap_or(app)
        };
        if app.is_empty() {
            let family = package.split('_').next().unwrap_or(package);
            family.rsplit('.').next().unwrap_or(family)
        } else {
            app
        }
    } else {
        strip_exe(aumid.rsplit(['\\', '/']).next().unwrap_or(aumid))
    };
    let hash = name.len() == 16 && name.chars().all(|c| c.is_ascii_hexdigit());
    (!name.is_empty() && !hash).then_some(name)
}

fn strip_suffix_ignoring_case<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let at = text.len().checked_sub(suffix.len())?;
    text.get(at..)
        .filter(|tail| tail.eq_ignore_ascii_case(suffix))
        .and_then(|_| text.get(..at))
}

/// The session of `aumid` as the per-app play button sees it, with its `PlaybackStatus`
/// number and the app's display name; `None` without an id to command it by.
pub fn media_player(
    aumid: &str,
    status_number: i32,
    display_name: Option<&str>,
) -> Option<MediaPlayer> {
    let text = |value: &str| {
        let value = value.trim();
        (!value.is_empty()).then(|| value.to_string())
    };
    text(aumid)?;
    Some(MediaPlayer {
        id: aumid.to_string(),
        pid: None,
        desktop_entry: player_name(aumid).map(str::to_string),
        identity: display_name.and_then(text),
        status: status(status_number),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPOTIFY_STORE: &str = "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify";
    const MEDIA_PLAYER: &str = "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic";

    #[test]
    fn a_packaged_app_is_named_by_its_own_id() {
        assert_eq!(player_name(SPOTIFY_STORE), Some("Spotify"));
        assert_eq!(player_name(MEDIA_PLAYER), Some("Microsoft.ZuneMusic"));
        assert_eq!(
            player_name("Microsoft.WindowsCamera_8wekyb3d8bbwe!App"),
            Some("WindowsCamera"),
            "a generic `App` falls back to the package"
        );
        assert_eq!(
            player_name("4DF9E0F8.Netflix_mcm4njqhnhss8!Netflix.app"),
            Some("Netflix")
        );
        assert_eq!(player_name("Vendor.Tool_abc!Player.exe"), Some("Player"));
        assert_eq!(player_name("Family_hash!"), Some("Family"), "no app part");
        assert_eq!(player_name("!Spotify"), Some("Spotify"), "no package");
        assert_eq!(
            player_name("Myapp"),
            Some("Myapp"),
            "an id ending in `app` keeps it"
        );
    }

    #[test]
    fn an_exe_id_or_path_is_named_by_its_file() {
        assert_eq!(player_name("Spotify.exe"), Some("Spotify"));
        assert_eq!(player_name("SPOTIFY.EXE"), Some("SPOTIFY"));
        assert_eq!(player_name(r"C:\Program Files\App\app.exe"), Some("app"));
        assert_eq!(player_name("C:/Tools/vlc.exe"), Some("vlc"));
        assert_eq!(player_name("  MSEdge "), Some("MSEdge"));
        assert_eq!(player_name("Chrome"), Some("Chrome"));
        assert_eq!(
            player_name("com.squirrel.Discord.Discord"),
            Some("com.squirrel.Discord.Discord")
        );
    }

    #[test]
    fn nothing_names_no_app() {
        for empty in ["", "   ", "!", " ! ", "_!", "!App", ".exe", r"C:\Dir\"] {
            assert_eq!(player_name(empty), None, "{empty:?}");
        }
        assert_eq!(player_name("308046B0AF4A39CB"), None, "Firefox's hash");
        assert_eq!(player_name("308046b0af4a39cb"), None, "in any case");
        assert_eq!(
            player_name("308046B0AF4A39C"),
            Some("308046B0AF4A39C"),
            "15 digits are a name"
        );
        assert_eq!(player_name("308046B0AF4A39CBX"), Some("308046B0AF4A39CBX"));
        assert_eq!(player_name("308046B0AF4A39CG"), Some("308046B0AF4A39CG"));
    }

    #[test]
    fn every_status_number_has_a_status() {
        use PlaybackStatus::*;
        let read: Vec<PlaybackStatus> = (-1..=7).map(status).collect();
        assert_eq!(
            read,
            [
                Unknown, Stopped, Stopped, Unknown, Stopped, Playing, Paused, Unknown, Unknown
            ]
        );
        assert_eq!(status(i32::MIN), Unknown);
        assert_eq!(status(i32::MAX), Unknown);
    }

    #[test]
    fn a_session_is_listed_with_its_names_and_status() {
        let player = media_player(SPOTIFY_STORE, 4, Some(" Spotify ")).unwrap();
        assert_eq!(player.id, SPOTIFY_STORE);
        assert_eq!(player.pid, None);
        assert_eq!(player.desktop_entry.as_deref(), Some("Spotify"));
        assert_eq!(player.identity.as_deref(), Some("Spotify"));
        assert_eq!(player.status, PlaybackStatus::Playing);
        let firefox = media_player("308046B0AF4A39CB", 5, Some("  ")).unwrap();
        assert_eq!(firefox.id, "308046B0AF4A39CB", "still commanded by its id");
        assert_eq!((firefox.desktop_entry, firefox.identity), (None, None));
        assert_eq!(firefox.status, PlaybackStatus::Paused);
        assert_eq!(media_player("", 4, Some("App")), None);
        assert_eq!(media_player("  ", 4, None), None);
    }

    #[test]
    fn each_key_and_command_is_its_own_session_call() {
        use SessionCall::*;
        assert_eq!(
            [MediaKey::PlayPause, MediaKey::Next, MediaKey::Previous].map(key_call),
            [TogglePlayPause, SkipNext, SkipPrevious]
        );
        assert_eq!(
            [
                PlayerCommand::Play,
                PlayerCommand::Pause,
                PlayerCommand::PlayPause
            ]
            .map(command_call),
            [Play, Pause, TogglePlayPause]
        );
    }

    #[test]
    fn a_media_key_is_one_extended_press_and_release() {
        assert_eq!(
            [MediaKey::PlayPause, MediaKey::Next, MediaKey::Previous].map(virtual_key),
            [0xB3, 0xB0, 0xB1]
        );
        for key in [MediaKey::PlayPause, MediaKey::Next, MediaKey::Previous] {
            let [down, up] = key_strokes(key);
            assert_eq!((down.key, up.key), (virtual_key(key), virtual_key(key)));
            assert_eq!((down.up, up.up), (false, true));
            assert!(down.extended && up.extended);
        }
    }

    #[test]
    fn the_key_goes_out_as_a_press_only_when_no_session_will_take_it() {
        use SessionAnswer::*;
        assert!(posts_key(NoSession), "nothing holds a session");
        assert!(posts_key(Refused), "the session cannot now");
        assert!(posts_key(Unreachable), "the manager failed");
        assert!(posts_key(Late), "a frozen player's call was cancelled");
        assert!(posts_key(NoTime), "the session was not asked");
        assert!(!posts_key(Took), "sent once, not twice");
        assert!(
            !posts_key(NoAnswer),
            "the call may still arrive: no second press"
        );
    }

    #[test]
    fn a_session_call_ends_in_time_to_send_the_key() {
        let now = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(call_deadline(now, now + ms(600)), Some(now + ms(500)));
        assert_eq!(
            call_deadline(now, now + KEY_SLACK + MIN_CALL_WAIT + ms(1)),
            Some(now + MIN_CALL_WAIT + ms(1))
        );
        assert_eq!(
            call_deadline(now, now + KEY_SLACK + MIN_CALL_WAIT),
            Some(now + MIN_CALL_WAIT),
            "the floor itself is enough"
        );
        assert!(KEY_SLACK + MIN_CALL_WAIT < crate::media::BUDGET);
    }

    #[test]
    fn too_little_time_starts_no_session_call() {
        let now = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(
            call_deadline(now, now + KEY_SLACK + MIN_CALL_WAIT - ms(1)),
            None,
            "a millisecond under the floor"
        );
        assert_eq!(call_deadline(now, now + KEY_SLACK), None, "a zero wait");
        assert_eq!(call_deadline(now, now + ms(50)), None, "inside the slack");
        assert_eq!(call_deadline(now, now), None, "due now");
        assert_eq!(
            call_deadline(now + ms(700), now + ms(600)),
            None,
            "already past due"
        );
    }

    #[test]
    fn a_started_call_is_waited_for_to_its_deadline_with_no_floor() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let answer_by = start + KEY_SLACK + MIN_CALL_WAIT;
        let deadline = call_deadline(start, answer_by).expect("just enough to start");
        assert_eq!(running_wait(start, deadline), MIN_CALL_WAIT);
        // Starting took longer than the floor's margin: the call is still waited for.
        let started = start + ms(30);
        assert_eq!(call_deadline(started, answer_by), None, "the floor is gone");
        assert_eq!(running_wait(started, deadline), MIN_CALL_WAIT - ms(30));
        assert_eq!(running_wait(deadline - ms(1), deadline), ms(1));
        assert_eq!(running_wait(deadline, deadline), Duration::ZERO, "due now");
        assert_eq!(
            running_wait(deadline + ms(5), deadline),
            Duration::ZERO,
            "past it: only what already came"
        );
        assert!(deadline + KEY_SLACK == answer_by, "the key keeps its slack");
    }
}
