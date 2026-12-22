//! App launcher: finds an installed app by a few typed letters and puts the most used ones
//! first. `service` holds the logic and must not import gpui.

pub mod service;

pub const ID: &str = "launcher";
