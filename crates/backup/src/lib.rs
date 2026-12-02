//! # Spacedrive backup engine
//!
//! `sd-backup` drives encrypted backups of a drive into a store. The byte
//! format lives in `sd-backup-format`; this crate decides where those bytes
//! go and how concurrent writers stay out of each other's way. It does not
//! depend on `sd-core`, so the engine can be tested against an in-memory
//! bucket and reused by any host that can supply an object API.

pub use sd_backup_format as format;

pub mod commit;
pub mod devices;
pub mod drive;
pub mod error;
pub mod gc;
pub mod hash_index;
pub mod keys;
pub mod lease;
pub mod restore;
pub mod store;
pub mod upload;

pub use error::BackupError;

#[cfg(any(test, feature = "test-support"))]
pub mod testing;
