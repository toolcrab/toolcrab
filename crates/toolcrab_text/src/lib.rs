//! The local text model as a shared service: its catalog of files and the holder that keeps one
//! in memory. Not a feature: no UI, no settings; the features that run text actions use it.

pub mod catalog;
pub mod holder;
