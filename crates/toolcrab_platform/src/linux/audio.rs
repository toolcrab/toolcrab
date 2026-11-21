//! Audio over the PulseAudio protocol (real PulseAudio or pipewire-pulse) through the `pactl`
//! command: devices, mutes, balance, the default output and the playing processes. Everything
//! but starting `pactl` (`system`) is plain Rust, so it is tested on every OS with a fake.
//! Volume taps and level meters (`tap`) change and record the apps' streams; what they
//! changed is given back when they end (`restore`).

pub mod balance;
pub mod meter;
pub mod pactl;
pub mod restore;
pub mod snapshot;
pub mod source;
#[cfg(target_os = "linux")]
pub(crate) mod system;
pub mod tap;

use crate::Support;

/// Why sound is off where `pactl` is not installed (`Support::Missing`).
pub const SOUND_TOOLS_MISSING: &str = "platform.missing.sound_tools";
/// The limit where `pactl` works but `parec` is not installed: no level meters.
pub const LEVEL_METERS_MISSING: &str = "platform.limited.level_meters";

/// Whether the audio feature can work: `pactl` is on `PATH` and the server answered it; the
/// level meters also need `parec`.
pub fn support(pactl_found: bool, parec_found: bool, server_answers: bool) -> Support {
    match (pactl_found, server_answers, parec_found) {
        (false, _, _) => Support::Missing(SOUND_TOOLS_MISSING),
        (true, false, _) => Support::Absent,
        (true, true, true) => Support::Available,
        (true, true, false) => Support::Limited(LEVEL_METERS_MISSING),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_both_programs_audio_needs_only_an_answering_server() {
        assert_eq!(support(true, true, true), Support::Available);
        assert_eq!(
            support(true, true, false),
            Support::Absent,
            "no server: nothing the user installs fixes it"
        );
    }

    #[test]
    fn without_pactl_audio_is_missing_and_says_which_package() {
        for (parec, answers) in [(true, true), (true, false), (false, true), (false, false)] {
            let got = support(false, parec, answers);
            assert_eq!(got, Support::Missing(SOUND_TOOLS_MISSING));
            assert!(!got.usable(), "parec {parec}, answers {answers}");
        }
    }

    #[test]
    fn without_parec_the_volume_works_and_the_meters_say_why_not() {
        let limited = support(true, false, true);
        assert_eq!(limited, Support::Limited(LEVEL_METERS_MISSING));
        assert!(limited.usable());
        assert_eq!(
            support(true, false, false),
            Support::Absent,
            "the server decides first"
        );
    }
}
