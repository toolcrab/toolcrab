//! The dictation service: the record and its changes, its files, and the pure decisions taken
//! at start (recovery, retention) and at the end of each dictation (delivery). No gpui.

pub mod deliver;
pub mod dictation;
pub mod outlet;
pub mod recovery;
pub mod retention;
pub mod store;

pub use deliver::{Delivery, Moment};
pub use dictation::{Audio, Chunk, Dictation, Gap, Refusal, State, Waiting};
pub use outlet::{Outlet, SystemOutlet};
pub use retention::AudioDays;
pub use store::Store;
