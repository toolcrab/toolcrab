//! The pure core of the in-app update: version order, the release list and the choice of a
//! release, how this copy was installed and what an update does, the checksum list, the
//! state machine with its check timer, and release notes as lines. No network, threads, files
//! or UI; the OS and architecture are values, so every part is tested on every OS.

pub mod install;
pub mod machine;
pub mod notes;
pub mod release;
pub mod sums;
pub mod version;
