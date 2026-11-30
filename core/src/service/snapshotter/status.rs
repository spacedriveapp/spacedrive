//! What the scheduler reports: per-entry status, flush results and events.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::ops::worktree_snapshot::record::{ObjectId, Skipped, Trigger, Warning};

/// Where an entry is in its cycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum EntryState {
	Idle,
	/// Changes are waiting for a capture. `since` is RFC 3339.
	Dirty {
		since: String,
	},
	Capturing,
	Uploading,
	/// The store was unreachable; the next attempt is at `retry_at` (RFC 3339).
	Backoff {
		retry_at: String,
	},
	/// The store refused a head because authority moved on. Nothing is
	/// captured until the entry is resumed.
	Fenced {
		current_epoch: u64,
	},
	Error {
		message: String,
	},
}

/// The last durable snapshot of an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LastSnapshot {
	/// When the capture started, RFC 3339.
	pub at: String,
	pub seq: u64,
	/// The store's head token.
	pub head_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct EntryStatus {
	pub state: EntryState,
	/// Changes exist that no durable snapshot holds yet.
	pub dirty: bool,
	pub last_snapshot: Option<LastSnapshot>,
	/// Bytes handed to the store that are not durable yet.
	pub pending_bytes: u64,
	pub backend_reachable: bool,
	/// Whether the last snapshot holds everything a restore needs.
	pub complete: bool,
}

impl EntryStatus {
	pub(crate) fn new() -> Self {
		Self {
			state: EntryState::Idle,
			dirty: false,
			last_snapshot: None,
			pending_bytes: 0,
			backend_reachable: true,
			complete: false,
		}
	}
}

#[derive(Debug, Clone)]
pub struct FlushOptions {
	/// How long the caller waits for a durable snapshot.
	pub deadline: Duration,
	/// Refuse a snapshot that leaves something out, as a handoff must.
	pub require_complete: bool,
	pub trigger: Trigger,
}

impl Default for FlushOptions {
	fn default() -> Self {
		Self {
			deadline: Duration::from_secs(60),
			require_complete: false,
			trigger: Trigger::Flush,
		}
	}
}

/// Proof that every change made before a flush call is durable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlushReceipt {
	pub seq: u64,
	pub epoch: u64,
	pub head_version: String,
	pub record_id: ObjectId,
	/// When the covering capture started, RFC 3339.
	pub taken_at: String,
	/// When the store confirmed durability, RFC 3339.
	pub durable_at: String,
	pub complete: bool,
	/// The worktree matched the previous snapshot, so no head was committed.
	pub unchanged: bool,
	pub uploaded_bytes: u64,
	pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FlushError {
	#[error("no durable snapshot before the deadline; {pending_bytes} bytes pending")]
	Timeout { pending_bytes: u64 },
	#[error("store unreachable: {0}")]
	Unreachable(String),
	#[error("authority moved to epoch {current_epoch}")]
	Fenced { current_epoch: u64 },
	#[error("the snapshot is incomplete: {} paths left out", skipped.len())]
	Incomplete { skipped: Vec<Skipped> },
	#[error("key unavailable: {0}")]
	KeyUnavailable(String),
	#[error("no such entry")]
	NotRegistered,
	#[error("the scheduler is shutting down")]
	ShuttingDown,
	#[error("git unavailable: {0}")]
	GitUnavailable(String),
	#[error("capture failed: {0}")]
	Capture(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegisterError {
	#[error("the store does not encrypt before upload")]
	StoreNotEncrypted,
	#[error("the entry is already registered")]
	AlreadyRegistered,
	#[error("not a git worktree")]
	NotAGitWorktree,
	#[error("the root is not the worktree's top level")]
	RootNotToplevel,
	#[error("the scheduler is shutting down")]
	ShuttingDown,
	#[error("{0}")]
	Invalid(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotEvent {
	/// An idle entry has changes.
	Changed {
		id: Uuid,
	},
	/// A new head was committed and is durable.
	Snapshotted {
		id: Uuid,
		seq: u64,
	},
	/// Fired once when a failure starts, not on every retry.
	Error {
		id: Uuid,
		message: String,
	},
	Fenced {
		id: Uuid,
		current_epoch: u64,
	},
}
