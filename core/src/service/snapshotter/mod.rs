//! # Worktree snapshot scheduler
//!
//! `core::service::snapshotter` decides when a registered git worktree is
//! captured into its snapshot store, and answers `flush`, which returns only
//! once every change made before the call is durable.
//!
//! An entry is captured 5 seconds after its last change, and never more than
//! 30 seconds after its first, so a steady stream of edits cannot starve it
//! and a machine that dies without warning loses about 30 seconds of work.
//! A new commit or branch switch is captured at once, and so is everything
//! before the machine sleeps. At most two captures run at a time across all
//! entries, so many busy worktrees do not run `git status` together.
//!
//! When the store refuses a head because the authority epoch moved on, the
//! entry stops until [`SnapshotScheduler::resume`]. A retry cannot win back
//! authority, so there is no retry loop. An unreachable store is retried
//! with backoff, and the entry stays dirty until a capture is durable.
//!
//! The scheduler keeps no journal. After a restart every entry is captured
//! again, which costs one capture and never correctness, because the store's
//! head is the record of what is durable.
//!
//! Binding entries backed by a backup drive are registered by
//! `crate::ops::backup::bindings`. `docs/core/design/snapshot-scheduler.md`
//! has the design.
//!
//! ## Example
//! ```rust,no_run
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! use std::sync::Arc;
//! use sd_core::ops::worktree_snapshot::{capture::CaptureOptions, store_mem::MemStore};
//! use sd_core::service::snapshotter::*;
//!
//! let scheduler = SnapshotScheduler::new(SchedulerConfig::default());
//! let id = uuid::Uuid::new_v4();
//! scheduler
//! 	.register(EntrySpec {
//! 		id,
//! 		root: "/src/app".into(),
//! 		options: CaptureOptions::new("/tmp/spool"),
//! 		cadence: Cadence::default(),
//! 		holder: "this-device".into(),
//! 		actor: None,
//! 		epoch: Arc::new(FixedEpoch(0)),
//! 		store: Arc::new(MemStore::new()),
//! 	})
//! 	.await?;
//! let receipt = scheduler.flush(id, FlushOptions::default()).await?;
//! tracing::info!(seq = receipt.seq, "worktree durable");
//! # Ok(())
//! # }
//! ```

use std::{path::PathBuf, sync::Arc, time::Duration};

use uuid::Uuid;

use crate::ops::worktree_snapshot::{capture::CaptureOptions, store::SnapshotStore};

pub mod capturer;
pub mod dirty;
mod entry;
pub mod epoch;
pub mod power;
mod scheduler;
pub mod status;
pub mod timer;

pub use capturer::{CaptureJob, Capturer, GitCapturer, Located, Outcome};
pub use epoch::{EpochSource, FixedEpoch, SpaceEpoch};
pub use scheduler::SnapshotScheduler;
pub use status::{
	EntryState, EntryStatus, FlushError, FlushOptions, FlushReceipt, LastSnapshot, RegisterError,
	SnapshotEvent,
};
pub use timer::Cadence;

/// One worktree to schedule.
pub struct EntrySpec {
	/// Also the store's entry key.
	pub id: Uuid,
	/// The worktree's top level.
	pub root: PathBuf,
	pub options: CaptureOptions,
	pub cadence: Cadence,
	/// This device's identity in the store's head.
	pub holder: String,
	/// Opaque attribution copied into every record.
	pub actor: Option<String>,
	pub epoch: Arc<dyn EpochSource>,
	/// Must encrypt before upload.
	pub store: Arc<dyn SnapshotStore>,
}

#[derive(Debug, Clone)]
pub struct SchedulerConfig {
	/// Captures allowed at once across every entry.
	pub max_concurrent: usize,
	/// Upper bound of a random delay added to captures the cadence starts,
	/// so entries that went dirty together do not capture together.
	pub jitter: Duration,
	pub backoff_base: Duration,
	pub backoff_cap: Duration,
	/// Watch worktrees for changes. Without it entries are captured only
	/// when told to. An entry whose watch fails is captured every maximum
	/// interval instead.
	pub watch: bool,
	/// A bounded flush of every entry when the scheduler shuts down. Off
	/// unless set.
	pub shutdown_flush: Option<FlushOptions>,
}

impl Default for SchedulerConfig {
	fn default() -> Self {
		Self {
			max_concurrent: 2,
			jitter: Duration::from_millis(500),
			backoff_base: Duration::from_secs(1),
			backoff_cap: Duration::from_secs(60),
			watch: true,
			shutdown_flush: None,
		}
	}
}
