//! What every OS's media players share: the short name the per-app play button matches by and
//! how long a key or a list may take. Plain Rust.

use std::time::Duration;

/// The longest a key or one player's command may take, so a hung player cannot hold up the
/// caller (the UI thread).
pub const BUDGET: Duration = Duration::from_millis(600);

/// The longest reading every player for the per-app play buttons may take.
pub const LIST_BUDGET: Duration = Duration::from_millis(1500);

/// A player id's own part, without the MPRIS prefix or an instance suffix: `vlc` for
/// `org.mpris.MediaPlayer2.vlc.instance123`; any other id up to its first dot.
pub fn short_name(id: &str) -> &str {
    let rest = id.strip_prefix(crate::linux::media::PREFIX).unwrap_or(id);
    rest.split('.').next().unwrap_or(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_short_name_drops_the_prefix_and_the_instance() {
        assert_eq!(short_name("org.mpris.MediaPlayer2.vlc"), "vlc");
        assert_eq!(short_name("org.mpris.MediaPlayer2.vlc.instance123"), "vlc");
        assert_eq!(short_name(crate::linux::media::PLAYERCTLD), "playerctld");
        assert_eq!(short_name("other"), "other");
        assert_eq!(short_name("Spotify.exe"), "Spotify");
        assert_eq!(short_name(""), "");
    }

    #[test]
    fn the_budgets_keep_the_ui_responsive() {
        assert!(BUDGET < Duration::from_secs(1));
        assert!(LIST_BUDGET > BUDGET && LIST_BUDGET < Duration::from_secs(2));
    }
}
