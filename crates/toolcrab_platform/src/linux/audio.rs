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

/// Whether the audio feature can work: `pactl` was found and the server answered it.
pub fn support(pactl_found: bool, server_answers: bool) -> Support {
    if pactl_found && server_answers {
        Support::Available
    } else {
        Support::Absent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_needs_both_pactl_and_an_answering_server() {
        assert_eq!(support(true, true), Support::Available);
        assert_eq!(support(true, false), Support::Absent);
        assert_eq!(support(false, true), Support::Absent);
        assert_eq!(support(false, false), Support::Absent);
    }
}
