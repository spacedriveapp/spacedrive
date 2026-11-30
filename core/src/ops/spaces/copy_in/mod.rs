//! # Copy-in
//!
//! `spaces.copy_in` copies one file from outside every space into a space
//! and records where it came from. The copy is an ordinary file in the space:
//! it shows in the space's changes as a copy-in, versioning and backup see it
//! like any other file, and `files.undo` removes it. The outside file is only
//! read.
//!
//! The bytes are copied and hashed before the write path's lock is taken,
//! into a hidden file beside the space root, so a large file holds every
//! other write back only for a rename. The source is checked again on its
//! open descriptor after the copy; a file that changed while it was read is
//! copied once more and then refused, so a copy never claims bytes the source
//! did not hold.
//!
//! Each copy leaves a row in the space's provenance (`spaces.provenance`),
//! written in the same write turn as the copy's event. The row follows the
//! file through moves inside the space, is marked when the file is deleted or
//! the copy undone, and is pruned with the space's change log after the
//! space's `retention_days`. It holds the outside file's absolute path, which
//! is shown to the owner and never logged.

mod action;
pub(crate) mod provenance;
mod query;
mod stage;

pub use action::*;
pub use query::*;

pub(crate) use provenance::{follow, prune, undone};
