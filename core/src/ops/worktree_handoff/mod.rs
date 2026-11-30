//! # Worktree handoff
//!
//! `core::ops::worktree_handoff` rebuilds a git worktree from a worktree
//! snapshot on another machine. A snapshot holds only what the remote lacks,
//! so materializing clones the remote without blobs, adds the unpushed
//! commits from the snapshot's bundle, checks out `HEAD`, lays the changed
//! files over the checkout, rebuilds the staged state and the stash list, and
//! then checks the result against the `git status` the snapshot recorded.
//!
//! Everything is built under `<target>.sd-partial` and renamed into place only
//! after verification passes, so a failure at any step leaves no worktree
//! behind and a retry starts clean. Materializing reads the store and never
//! commits a head, so it cannot move authority; claiming happens afterwards
//! and elsewhere.
//!
//! Records that a restore cannot reproduce are refused before any git
//! command runs: incomplete records, and records that use LFS, sparse
//! checkout or submodules.
//!
//! ## Example
//! ```rust,no_run
//! # async fn run() -> Result<(), sd_core::ops::worktree_handoff::MaterializeError> {
//! use sd_core::ops::worktree_handoff::{materialize_head, MaterializeOptions};
//! use sd_core::ops::worktree_snapshot::{store::EntryKey, store_mem::MemStore};
//!
//! let store = MemStore::new();
//! let entry = EntryKey(uuid::Uuid::new_v4());
//! let opts = MaterializeOptions::new("/work/app", "/tmp/spool");
//! let report = materialize_head(&store, entry, &opts).await?;
//! assert!(report.mismatches.is_empty());
//! # Ok(())
//! # }
//! ```

pub mod git;
pub mod materialize;
pub mod overlay;
pub mod report;

pub use git::GitCredential;
pub use materialize::{materialize, materialize_head, preflight, MaterializeOptions};
pub use report::{GitFeature, MaterializeError, MaterializeReport, Mismatch, Timings};
