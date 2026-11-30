//! The in-app update. A pure core: version order, the release list and the choice of a
//! release, how this copy was installed and what an update does, the checksum list, the
//! state machine with its check timer, and release notes as lines, the macOS bundle's checks and swap; the OS and architecture
//! are values, so every part is tested on every OS. And `service`: the worker thread that
//! carries it out over HTTP and the file system. No UI.

pub mod bundle;
pub mod install;
pub mod machine;
pub mod notes;
pub mod release;
pub mod service;
pub mod sums;
pub mod version;
