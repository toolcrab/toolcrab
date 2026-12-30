//! Audio over the PulseAudio native protocol (real PulseAudio or pipewire-pulse): devices,
//! mutes, balance, the default output and the playing processes. Everything but the socket
//! ([`system`]) is plain Rust behind the [`server::Server`] seam, so it is tested on every OS
//! with a fake. Volume taps and level meters ([`tap`]) change and record the apps' streams;
//! what they changed is given back when they end ([`restore`]).

pub mod balance;
pub mod meter;
pub mod restore;
pub mod server;
pub mod snapshot;
pub mod source;
#[cfg(target_os = "linux")]
pub(crate) mod system;
pub mod tap;

use crate::Support;

/// Whether the audio feature can work: the sound server finished a handshake in time.
pub fn support(server_answers: bool) -> Support {
    if server_answers {
        Support::Available
    } else {
        Support::Absent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_needs_an_answering_server() {
        assert_eq!(support(true), Support::Available);
        assert_eq!(support(false), Support::Absent);
    }
}
