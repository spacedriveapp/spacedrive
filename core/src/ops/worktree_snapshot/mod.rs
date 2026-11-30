//! # Worktree snapshots
//!
//! `core::ops::worktree_snapshot` captures what a git worktree holds that its
//! remote does not: uncommitted edits, new files, unpushed commits, stashes,
//! staged state and any operation in progress. A remote already has the rest,
//! so a clean, fully pushed worktree costs one small record.
//!
//! Capture never writes to the worktree or its git directory. Git runs only
//! through [`git::GitRunner`], which refuses writing subcommands and keeps
//! repository config from starting programs. Snapshots go to a
//! [`store::SnapshotStore`], which encrypts before upload and owns the head,
//! the single pointer that makes a snapshot visible. Capture refuses a store
//! that does not encrypt.
//!
//! This module only captures. Deciding when to capture, restoring a worktree,
//! and a production store live elsewhere. `docs/core/design/worktree-snapshots.md`
//! has the design.
//!
//! ## Example
//! ```rust,no_run
//! # async fn run() -> Result<(), sd_core::ops::worktree_snapshot::capture::CaptureError> {
//! use sd_core::ops::worktree_snapshot::{capture::*, record::Trigger, store_mem::MemStore};
//!
//! let store = MemStore::new();
//! let entry = WorktreeEntry { id: uuid::Uuid::new_v4(), root: "/src/app".into() };
//! let opts = CaptureOptions::new("/tmp/spool");
//! let ctx = CaptureContext {
//! 	seq: 1,
//! 	epoch: 0,
//! 	holder: "this-device".into(),
//! 	trigger: Trigger::Manual,
//! 	actor: None,
//! };
//! let mut prior = PriorState::default();
//! snapshot_once(&entry, &opts, &ctx, &mut prior, &store).await?;
//! # Ok(())
//! # }
//! ```

pub mod capture;
pub mod git;
pub mod record;
pub mod repo;
pub mod select;
pub mod status;
pub mod store;
pub mod store_conformance;
pub mod store_fs;
pub mod store_mem;
