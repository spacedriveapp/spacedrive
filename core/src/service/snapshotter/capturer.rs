//! The seam between the scheduler and worktree capture.
//!
//! The scheduler decides when; a [`Capturer`] decides what. Production uses
//! [`GitCapturer`], which runs capture and commit from
//! `ops::worktree_snapshot`. Tests swap in a capturer whose timing they
//! control, so the cadence rules can run on a paused clock.

use std::{
	path::{Path, PathBuf},
	sync::{
		atomic::{AtomicBool, Ordering},
		Arc, Mutex,
	},
};

use async_trait::async_trait;
use tokio::io::AsyncRead;

use super::dirty::HeadSeen;
use crate::ops::worktree_snapshot::{
	capture::{
		capture, commit, read_object, CaptureContext, CaptureError, CaptureOptions, CommitOutcome,
		CommittedHead, PriorState, WorktreeEntry,
	},
	git::GitRunner,
	record::{ObjectId, RepoPath, Skipped, Trigger, Warning, WorktreeSnapshot},
	repo,
	store::{
		EntryKey, HeadExpect, HeadRef, NewHead, ObjectKind, ObjectSource, PutReceipt,
		SnapshotStore, StoreCapabilities, StoreError,
	},
};

/// Where a registered worktree keeps its git state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
	pub root: PathBuf,
	pub git_dir: PathBuf,
	pub common_dir: PathBuf,
}

/// One capture request.
pub struct CaptureJob<'a> {
	pub entry: &'a WorktreeEntry,
	pub options: &'a CaptureOptions,
	pub epoch: u64,
	pub holder: &'a str,
	pub trigger: Trigger,
	pub actor: Option<String>,
}

/// A capture that reached the store, committed or found unchanged.
#[derive(Debug, Clone)]
pub struct Outcome {
	/// The entry's head after the capture.
	pub head: HeadRef,
	/// False when the worktree matched the head and nothing was committed.
	pub committed: bool,
	pub taken_at: String,
	pub complete: bool,
	pub uploaded_bytes: u64,
	pub warnings: Vec<Warning>,
	pub skipped: Vec<Skipped>,
	pub ignored_dirs: Vec<RepoPath>,
}

#[async_trait]
pub trait Capturer: Send + Sync + 'static {
	/// Checks that `root` is a worktree's top level and finds its git
	/// directories.
	async fn locate(&self, root: &Path, options: &CaptureOptions) -> Result<Located, CaptureError>;

	/// The checked-out commit and branch.
	async fn head(
		&self,
		located: &Located,
		options: &CaptureOptions,
	) -> Result<HeadSeen, CaptureError>;

	/// Captures the worktree and commits it against the store's current
	/// head. Durability is the caller's job, through the store's barrier.
	async fn snapshot(
		&self,
		job: CaptureJob<'_>,
		prior: &mut PriorState,
		store: &dyn SnapshotStore,
	) -> Result<Outcome, CaptureError>;
}

/// Captures with real git through the read-only runner.
pub struct GitCapturer;

#[async_trait]
impl Capturer for GitCapturer {
	async fn locate(&self, root: &Path, options: &CaptureOptions) -> Result<Located, CaptureError> {
		let git = GitRunner::new(root, &options.spool_dir, options.limits.git_timeout);
		let layout = repo::resolve(&git, root).await?;
		Ok(Located {
			root: layout.top,
			git_dir: layout.git_dir,
			common_dir: layout.common_dir,
		})
	}

	async fn head(
		&self,
		located: &Located,
		options: &CaptureOptions,
	) -> Result<HeadSeen, CaptureError> {
		let git = GitRunner::new(
			&located.root,
			&options.spool_dir,
			options.limits.git_timeout,
		);
		let line = |out: Vec<u8>| {
			let text = String::from_utf8_lossy(&out).trim().to_string();
			(!text.is_empty()).then_some(text)
		};
		let oid = git
			.run_allow(&os(&["rev-parse", "-q", "--verify", "HEAD"]), &[1, 128])
			.await?;
		let branch = git
			.run_allow(&os(&["symbolic-ref", "-q", "HEAD"]), &[1])
			.await?;
		Ok(HeadSeen {
			oid: (oid.code == Some(0)).then(|| line(oid.stdout)).flatten(),
			branch: (branch.code == Some(0))
				.then(|| line(branch.stdout))
				.flatten(),
		})
	}

	async fn snapshot(
		&self,
		job: CaptureJob<'_>,
		prior: &mut PriorState,
		store: &dyn SnapshotStore,
	) -> Result<Outcome, CaptureError> {
		let current = store.read_head(EntryKey(job.entry.id)).await?;
		let expect = match &current {
			Some(head) => {
				// After a restart the stored head is the truth; read its record
				// so the new one names it as parent.
				if prior.committed.as_ref().map(|c| c.record) != Some(head.record) {
					let bytes = read_object(store, job.entry.id, head.record).await?;
					let record = WorktreeSnapshot::from_json(&bytes)
						.map_err(|e| CaptureError::Io(format!("head record: {e}")))?;
					prior.committed = Some(CommittedHead {
						record: head.record,
						digest: record.digest,
						epoch: head.epoch,
						holder: head.holder.clone(),
					});
				}
				HeadExpect::Version(head.version.clone())
			}
			None => {
				prior.committed = None;
				HeadExpect::Absent
			}
		};
		let ctx = CaptureContext {
			seq: current.as_ref().map_or(1, |head| head.seq + 1),
			epoch: job.epoch,
			holder: job.holder.to_string(),
			trigger: job.trigger,
			actor: job.actor,
		};
		let captured = capture(job.entry, job.options, &ctx, prior, store).await?;
		let (head, committed) = match commit(&captured, expect, &ctx, prior, store).await? {
			CommitOutcome::Committed(head) => (head, true),
			CommitOutcome::Unchanged => (
				current.ok_or_else(|| {
					CaptureError::ConcurrentChange("unchanged against a missing head".into())
				})?,
				false,
			),
		};
		Ok(Outcome {
			head,
			committed,
			taken_at: captured.record.taken_at.clone(),
			complete: captured.record.complete,
			uploaded_bytes: captured.uploaded_bytes,
			warnings: captured.record.warnings.clone(),
			skipped: captured.record.skipped.clone(),
			ignored_dirs: captured.ignored_dirs,
		})
	}
}

fn os(args: &[&str]) -> Vec<std::ffi::OsString> {
	args.iter().map(std::ffi::OsString::from).collect()
}

/// Upload accounting for one entry.
#[derive(Default)]
pub struct Progress {
	bytes: Mutex<PendingBytes>,
	uploading: AtomicBool,
}

#[derive(Default)]
struct PendingBytes {
	in_flight: u64,
	/// Accepted by a write-behind store, waiting for a barrier.
	unconfirmed: u64,
}

impl Progress {
	pub fn pending_bytes(&self) -> u64 {
		let bytes = self.bytes.lock().expect("progress lock");
		bytes.in_flight + bytes.unconfirmed
	}

	pub fn uploading(&self) -> bool {
		self.uploading.load(Ordering::Relaxed)
	}

	pub(crate) fn set_uploading(&self, on: bool) {
		self.uploading.store(on, Ordering::Relaxed);
	}
}

/// Lets an entry be stopped without leaving a head commit running behind it.
///
/// Dropping a future does not cancel work a store already handed to the OS
/// or the network, so each commit runs in its own task holding `lock`.
/// Stopping sets `stopped` so no new commit begins, then waits on `lock`
/// for the one in flight.
#[derive(Default)]
pub struct CommitGate {
	stopped: AtomicBool,
	lock: Arc<tokio::sync::Mutex<()>>,
}

impl CommitGate {
	/// Refuses later commits and returns once none is in flight.
	pub async fn close(&self) {
		self.stopped.store(true, Ordering::SeqCst);
		let _drained = self.lock.lock().await;
	}
}

/// Wraps an entry's store to count bytes that are not durable yet and to
/// keep head commits to one stoppable section.
pub struct TrackingStore {
	inner: Arc<dyn SnapshotStore>,
	progress: Arc<Progress>,
	gate: Arc<CommitGate>,
}

impl TrackingStore {
	pub fn new(
		inner: Arc<dyn SnapshotStore>,
		progress: Arc<Progress>,
		gate: Arc<CommitGate>,
	) -> Self {
		Self {
			inner,
			progress,
			gate,
		}
	}
}

#[async_trait]
impl SnapshotStore for TrackingStore {
	fn capabilities(&self) -> StoreCapabilities {
		self.inner.capabilities()
	}

	async fn missing(
		&self,
		entry: EntryKey,
		ids: &[ObjectId],
	) -> Result<Vec<ObjectId>, StoreError> {
		self.inner.missing(entry, ids).await
	}

	async fn put(
		&self,
		entry: EntryKey,
		id: ObjectId,
		kind: ObjectKind,
		source: &dyn ObjectSource,
	) -> Result<PutReceipt, StoreError> {
		let size = source.size();
		self.progress.set_uploading(true);
		self.progress.bytes.lock().expect("progress lock").in_flight += size;
		let result = self.inner.put(entry, id, kind, source).await;
		let mut bytes = self.progress.bytes.lock().expect("progress lock");
		bytes.in_flight = bytes.in_flight.saturating_sub(size);
		if let Ok(receipt) = &result {
			if receipt.stored && !receipt.durable {
				bytes.unconfirmed += size;
			}
		}
		result
	}

	async fn get(
		&self,
		entry: EntryKey,
		id: ObjectId,
	) -> Result<Box<dyn AsyncRead + Send + Unpin>, StoreError> {
		self.inner.get(entry, id).await
	}

	async fn read_head(&self, entry: EntryKey) -> Result<Option<HeadRef>, StoreError> {
		self.inner.read_head(entry).await
	}

	async fn commit_head(
		&self,
		entry: EntryKey,
		expect: HeadExpect,
		new: NewHead,
	) -> Result<HeadRef, StoreError> {
		let guard = self.gate.lock.clone().lock_owned().await;
		if self.gate.stopped.load(Ordering::SeqCst) {
			return Err(StoreError::Unsupported("the entry was unregistered".into()));
		}
		let inner = self.inner.clone();
		let commit = tokio::spawn(async move {
			let result = inner.commit_head(entry, expect, new).await;
			drop(guard);
			result
		});
		commit
			.await
			.unwrap_or_else(|e| Err(StoreError::Io(format!("head commit task: {e}"))))
	}

	async fn barrier(&self) -> Result<(), StoreError> {
		let before = self
			.progress
			.bytes
			.lock()
			.expect("progress lock")
			.unconfirmed;
		self.inner.barrier().await?;
		let mut bytes = self.progress.bytes.lock().expect("progress lock");
		bytes.unconfirmed = bytes.unconfirmed.saturating_sub(before);
		Ok(())
	}
}
