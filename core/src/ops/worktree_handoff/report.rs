//! What materialization reports, and how it fails.

use std::path::PathBuf;

use serde::Serialize;

use crate::ops::worktree_snapshot::{
	record::{ObjectId, OperationKind, RepoPath, Warning},
	store::StoreError,
};

/// A git feature a restore cannot reproduce, so a record that uses it is
/// refused before anything runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GitFeature {
	Lfs,
	Submodule,
	SparseCheckout,
}

impl std::fmt::Display for GitFeature {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::Lfs => "lfs",
			Self::Submodule => "submodule",
			Self::SparseCheckout => "sparse_checkout",
		})
	}
}

/// One way the materialized worktree differs from what the snapshot says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Mismatch {
	Head {
		expected: Option<String>,
		actual: Option<String>,
	},
	Branch {
		expected: Option<String>,
		actual: Option<String>,
	},
	/// A `git status` record the snapshot has and the result lacks, or the
	/// other way round.
	Status {
		missing: Vec<String>,
		unexpected: Vec<String>,
	},
	Stashes {
		expected: Vec<String>,
		actual: Vec<String>,
	},
	File {
		path: RepoPath,
		reason: String,
	},
}

/// Milliseconds spent in each phase, for setup-time measurements.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Timings {
	pub clone_ms: u64,
	pub history_ms: u64,
	pub checkout_ms: u64,
	pub overlay_ms: u64,
	pub index_ms: u64,
	pub verify_ms: u64,
	pub total_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MaterializeReport {
	pub target: PathBuf,
	pub record: ObjectId,
	pub head: Option<String>,
	/// The full ref name, or `None` when `HEAD` is detached.
	pub branch: Option<String>,
	pub files_applied: u32,
	pub deletions: u32,
	pub index_entries: u32,
	pub stashes: u32,
	pub operation: Option<OperationKind>,
	/// Differences that do not fail the setup, such as an upstream that moved
	/// since capture.
	pub notes: Vec<String>,
	/// Empty on success. A materialization with mismatches is never put in
	/// place.
	pub mismatches: Vec<Mismatch>,
	pub timings: Timings,
}

#[derive(Debug, thiserror::Error)]
pub enum MaterializeError {
	#[error("unsupported_git_feature: {0}")]
	UnsupportedGitFeature(GitFeature),
	/// The record says a restore would not reproduce the worktree.
	#[error("incomplete snapshot: {skipped} paths skipped, warnings {warnings:?}")]
	Incomplete {
		skipped: usize,
		warnings: Vec<Warning>,
	},
	#[error("unsupported snapshot record format {0}")]
	UnsupportedFormat(u32),
	#[error("no snapshot has been committed for this entry")]
	NoHead,
	#[error("snapshot record is corrupt: {0}")]
	CorruptRecord(String),
	#[error("target already exists: {0}")]
	TargetExists(PathBuf),
	#[error("bad target: {0}")]
	BadTarget(String),
	#[error("remote url refused: {0}")]
	RemoteRefused(String),
	/// The base or head commit is gone from the remote.
	#[error("base_missing: {0}")]
	BaseMissing(String),
	#[error("credential: {0}")]
	Credential(String),
	#[error("unsafe path in snapshot: {0:?}")]
	UnsafePath(RepoPath),
	#[error("object {0} does not match its id")]
	ObjectMismatch(ObjectId),
	#[error("git object for {path:?} is {actual}, the snapshot says {expected}")]
	GitObjectMismatch {
		path: RepoPath,
		expected: String,
		actual: String,
	},
	#[error("the materialized worktree differs from the snapshot")]
	Verification(Box<MaterializeReport>),
	#[error("git unavailable: {0}")]
	GitUnavailable(String),
	#[error("{cmd} exited with {code:?}: {stderr_tail}")]
	GitFailed {
		cmd: String,
		code: Option<i32>,
		stderr_tail: String,
	},
	#[error("{0} timed out")]
	Timeout(String),
	#[error("store: {0}")]
	Store(#[from] StoreError),
	#[error("io: {0}")]
	Io(String),
}

impl From<std::io::Error> for MaterializeError {
	fn from(e: std::io::Error) -> Self {
		Self::Io(e.to_string())
	}
}
