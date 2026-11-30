//! The migration steps of `config.toml` (see `toolcrab_core::migrate`). Steps are append-only:
//! never delete or reorder one, since a file's `config_version` counts the steps applied to it.
//! A rename, a removal, or a narrowed type or range of a released key needs one step. A step
//! must be idempotent: run on a file it already converted, it changes nothing.

pub(crate) const STEPS: &[toolcrab_core::Step] = &[];
