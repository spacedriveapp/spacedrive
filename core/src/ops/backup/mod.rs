//! # Backup
//!
//! The daemon side of `sd-backup`. The engine itself lives in that crate and
//! knows nothing about volumes; this module adapts the daemon's storage to the
//! interfaces the engine asks for.

pub mod bucket;
