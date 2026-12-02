//! # Backup
//!
//! The daemon side of `sd-backup`. The engine itself lives in that crate and
//! knows nothing about volumes or spaces; this module adapts the daemon's
//! storage and spaces to the interfaces the engine asks for, and registers
//! the backup ops. Each op is its own module, and later ops add sibling
//! modules here.
//!
//! - `backup.create` sets up a space's drive in a bucket.
//! - `backup.run` backs a space up now.
//! - `backup.status` reports a space's drive and progress.
//! - `backup.devices.*` attaches, revokes and repairs the drive's devices.
//! - `backup.gc` deletes what no retained root reaches on a plain bucket,
//!   once `backup.gc.configure` turns it on for the drive.
//! - `backup.restore` restores from a space's drive into a new directory.
//! - `backup.read.list` and `backup.read.stat` read a drive at a root.
//! - `backup.cloud.*` signs in to Spacedrive Cloud and manages its drives
//!   and drive keys, behind its own `backup.cloud_enabled` switch.
//!
//! The whole surface is off unless `backup.drives_enabled` is set in the
//! daemon config, and it needs a key provider installed with
//! [`drives::set_key_provider`].

pub mod bindings;
pub mod bucket;
pub mod cloud;
pub mod create;
pub mod devices;
pub mod drives;
pub mod gc;
pub mod restore;
pub mod run;
pub mod snapshot;
pub mod source;
pub mod status;
