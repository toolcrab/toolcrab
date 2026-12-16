//! The local text model as a shared service: its catalog of files, the holder that keeps one in
//! memory, the `service` that owns the files, their downloads, the model in memory and one
//! status of them, the text actions with their shipped prompts, the filling of a prompt, the
//! `job` that runs the model on a thread of its own, and the words the text model's commands
//! share. Not a feature: no UI, no settings; the features
//! that run text actions use it.

pub mod actions;
pub mod catalog;
pub mod commands;
pub mod holder;
pub mod job;
pub mod prompt;
pub mod service;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

/// The id of the module that owns the service ("Text"); also the id of its settings page.
pub const MODULE_ID: &str = "text";
