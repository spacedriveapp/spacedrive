//! Worktree snapshot scheduler: cadence, forced triggers, flush barriers,
//! backoff, fencing, power notices and status.
//!
//! Most tests run on a paused tokio clock with a capturer and store whose
//! timing they control, so a 30 second rule takes no real time. The last
//! group runs real git capture against the in-memory store.

use std::{
	collections::VecDeque,
	path::{Path, PathBuf},
	sync::{
		atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
		Arc, Mutex,
	},
	time::Duration,
};

#[path = "worktree_snapshot_support/mod.rs"]
mod support;

use async_trait::async_trait;
use sd_core::{
	ops::worktree_snapshot::{
		capture::{CaptureError, CaptureOptions, PriorState},
		record::{ObjectId, RepoPath, SkipReason, Skipped, Trigger, Warning},
		store::{
			BytesSource, EntryKey, HeadExpect, HeadRef, NewHead, ObjectKind, ObjectSource,
			PutReceipt, SnapshotStore, StoreCapabilities, StoreError,
		},
		store_mem::MemStore,
	},
	service::snapshotter::{
		dirty::HeadSeen,
		power::{PowerEvent, PowerEvents, SleepNotice},
		Cadence, CaptureJob, Capturer, EntrySpec, EntryState, FixedEpoch, FlushError, FlushOptions,
		Located, Outcome, RegisterError, SchedulerConfig, SnapshotEvent, SnapshotScheduler,
	},
};
use tokio::{
	io::AsyncRead,
	sync::{mpsc, Semaphore},
	time::{sleep, Instant},
};
use uuid::Uuid;

fn secs(n: u64) -> Duration {
	Duration::from_secs(n)
}

/// A store around `MemStore` that can go down, hold its barrier, or refuse
/// a commit.
struct TestStore {
	inner: MemStore,
	down: AtomicBool,
	barrier_gate: Option<Arc<Semaphore>>,
	refuse_commit: Mutex<Option<StoreError>>,
	barriers: AtomicUsize,
	commit_gate: Option<Arc<Semaphore>>,
	commits_entered: AtomicUsize,
}

impl TestStore {
	fn new() -> Arc<Self> {
		Arc::new(Self::with(MemStore::new(), None))
	}

	fn with(inner: MemStore, barrier_gate: Option<Arc<Semaphore>>) -> Self {
		Self {
			inner,
			down: AtomicBool::new(false),
			barrier_gate,
			refuse_commit: Mutex::new(None),
			barriers: AtomicUsize::new(0),
			commit_gate: None,
			commits_entered: AtomicUsize::new(0),
		}
	}

	fn check(&self) -> Result<(), StoreError> {
		if self.down.load(Ordering::SeqCst) {
			Err(StoreError::Unreachable("test outage".into()))
		} else {
			Ok(())
		}
	}
}

#[async_trait]
impl SnapshotStore for TestStore {
	fn capabilities(&self) -> StoreCapabilities {
		self.inner.capabilities()
	}

	async fn missing(
		&self,
		entry: EntryKey,
		ids: &[ObjectId],
	) -> Result<Vec<ObjectId>, StoreError> {
		self.check()?;
		self.inner.missing(entry, ids).await
	}

	async fn put(
		&self,
		entry: EntryKey,
		id: ObjectId,
		kind: ObjectKind,
		source: &dyn ObjectSource,
	) -> Result<PutReceipt, StoreError> {
		self.check()?;
		self.inner.put(entry, id, kind, source).await
	}

	async fn get(
		&self,
		entry: EntryKey,
		id: ObjectId,
	) -> Result<Box<dyn AsyncRead + Send + Unpin>, StoreError> {
		self.check()?;
		self.inner.get(entry, id).await
	}

	async fn read_head(&self, entry: EntryKey) -> Result<Option<HeadRef>, StoreError> {
		self.check()?;
		self.inner.read_head(entry).await
	}

	async fn commit_head(
		&self,
		entry: EntryKey,
		expect: HeadExpect,
		new: NewHead,
	) -> Result<HeadRef, StoreError> {
		self.check()?;
		if let Some(error) = self.refuse_commit.lock().unwrap().clone() {
			return Err(error);
		}
		self.commits_entered.fetch_add(1, Ordering::SeqCst);
		if let Some(gate) = &self.commit_gate {
			gate.acquire().await.unwrap().forget();
		}
		self.inner.commit_head(entry, expect, new).await
	}

	async fn barrier(&self) -> Result<(), StoreError> {
		self.check()?;
		self.barriers.fetch_add(1, Ordering::SeqCst);
		if let Some(gate) = &self.barrier_gate {
			gate.acquire().await.unwrap().forget();
		}
		self.inner.barrier().await
	}
}

/// A capturer whose worktree is a counter. Each capture puts one object
/// and commits it unless the counter matches the head's.
struct FakeCapturer {
	located: Located,
	head: Mutex<HeadSeen>,
	content: AtomicU64,
	/// When each capture started, and why.
	starts: Mutex<Vec<(Instant, Trigger)>>,
	running: AtomicUsize,
	max_running: AtomicUsize,
	duration: Mutex<Duration>,
	gate: Mutex<Option<Arc<Semaphore>>>,
	complete: AtomicBool,
	ignored: Mutex<Vec<RepoPath>>,
	warnings: Mutex<VecDeque<Vec<Warning>>>,
	object_bytes: usize,
	head_delay: Mutex<Duration>,
	head_reads: AtomicUsize,
}

impl FakeCapturer {
	fn new() -> Arc<Self> {
		let root = PathBuf::from("/fake/work");
		Arc::new(Self {
			located: Located {
				git_dir: root.join(".git"),
				common_dir: root.join(".git"),
				root,
			},
			head: Mutex::new(HeadSeen {
				oid: Some("a".into()),
				branch: Some("refs/heads/main".into()),
			}),
			content: AtomicU64::new(0),
			starts: Mutex::new(Vec::new()),
			running: AtomicUsize::new(0),
			max_running: AtomicUsize::new(0),
			duration: Mutex::new(Duration::ZERO),
			gate: Mutex::new(None),
			complete: AtomicBool::new(true),
			ignored: Mutex::new(Vec::new()),
			warnings: Mutex::new(VecDeque::new()),
			object_bytes: 100,
			head_delay: Mutex::new(Duration::ZERO),
			head_reads: AtomicUsize::new(0),
		})
	}

	fn edit(&self) {
		self.content.fetch_add(1, Ordering::SeqCst);
	}

	fn captures(&self) -> usize {
		self.starts.lock().unwrap().len()
	}

	fn start(&self, n: usize) -> (Instant, Trigger) {
		self.starts.lock().unwrap()[n]
	}

	fn hold(&self) -> Arc<Semaphore> {
		let gate = Arc::new(Semaphore::new(0));
		*self.gate.lock().unwrap() = Some(gate.clone());
		gate
	}

	fn git(&self, rel: &str) -> PathBuf {
		self.located.git_dir.join(rel)
	}
}

#[async_trait]
impl Capturer for FakeCapturer {
	async fn locate(&self, root: &Path, _: &CaptureOptions) -> Result<Located, CaptureError> {
		if root.ends_with("not-a-repo") {
			return Err(CaptureError::NotAGitWorktree);
		}
		if root.ends_with("sub") {
			return Err(CaptureError::RootNotToplevel);
		}
		Ok(self.located.clone())
	}

	async fn head(&self, _: &Located, _: &CaptureOptions) -> Result<HeadSeen, CaptureError> {
		self.head_reads.fetch_add(1, Ordering::SeqCst);
		let delay = *self.head_delay.lock().unwrap();
		if !delay.is_zero() {
			sleep(delay).await;
		}
		Ok(self.head.lock().unwrap().clone())
	}

	async fn snapshot(
		&self,
		job: CaptureJob<'_>,
		_prior: &mut PriorState,
		store: &dyn SnapshotStore,
	) -> Result<Outcome, CaptureError> {
		self.starts
			.lock()
			.unwrap()
			.push((Instant::now(), job.trigger));
		let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
		self.max_running.fetch_max(running, Ordering::SeqCst);
		let _running = Running(&self.running);
		self.run(job, store).await
	}
}

/// Counts a capture as running until its future ends or is dropped.
struct Running<'a>(&'a AtomicUsize);

impl Drop for Running<'_> {
	fn drop(&mut self) {
		self.0.fetch_sub(1, Ordering::SeqCst);
	}
}

impl FakeCapturer {
	async fn run(
		&self,
		job: CaptureJob<'_>,
		store: &dyn SnapshotStore,
	) -> Result<Outcome, CaptureError> {
		let content = self.content.load(Ordering::SeqCst);
		let duration = *self.duration.lock().unwrap();
		if !duration.is_zero() {
			sleep(duration).await;
		}
		let gate = self.gate.lock().unwrap().clone();
		if let Some(gate) = gate {
			gate.acquire().await.unwrap().forget();
		}
		let key = EntryKey(job.entry.id);
		let current = store.read_head(key).await?;
		let mut bytes = vec![0u8; self.object_bytes];
		bytes[..8].copy_from_slice(&content.to_le_bytes());
		bytes[8..16].copy_from_slice(&job.epoch.to_le_bytes());
		let record = ObjectId::of(&bytes);
		let warnings = self
			.warnings
			.lock()
			.unwrap()
			.pop_front()
			.unwrap_or_default();
		let outcome = |head: HeadRef, committed: bool| Outcome {
			head,
			committed,
			taken_at: chrono::Utc::now().to_rfc3339(),
			complete: self.complete.load(Ordering::SeqCst),
			uploaded_bytes: if committed {
				self.object_bytes as u64
			} else {
				0
			},
			warnings: warnings.clone(),
			skipped: if self.complete.load(Ordering::SeqCst) {
				Vec::new()
			} else {
				vec![Skipped {
					path: RepoPath(b"big.bin".to_vec()),
					reason: SkipReason::FileTooLarge,
					detail: None,
				}]
			},
			ignored_dirs: self.ignored.lock().unwrap().clone(),
		};
		if let Some(head) = &current {
			if head.record == record {
				return Ok(outcome(head.clone(), false));
			}
		}
		store
			.put(key, record, ObjectKind::Record, &BytesSource(bytes))
			.await?;
		let head = store
			.commit_head(
				key,
				current.as_ref().map_or(HeadExpect::Absent, |h| {
					HeadExpect::Version(h.version.clone())
				}),
				NewHead {
					record,
					seq: current.as_ref().map_or(1, |h| h.seq + 1),
					epoch: job.epoch,
					holder: job.holder.to_string(),
					references: Vec::new(),
				},
			)
			.await?;
		Ok(outcome(head, true))
	}
}

struct FakePower {
	rx: Mutex<Option<mpsc::Receiver<PowerEvent>>>,
}

impl PowerEvents for FakePower {
	fn start(&self) -> mpsc::Receiver<PowerEvent> {
		self.rx.lock().unwrap().take().expect("started once")
	}
}

fn config() -> SchedulerConfig {
	SchedulerConfig {
		jitter: Duration::ZERO,
		watch: false,
		..SchedulerConfig::default()
	}
}

fn spec(id: Uuid, store: Arc<dyn SnapshotStore>) -> EntrySpec {
	EntrySpec {
		id,
		root: PathBuf::from("/fake/work"),
		options: CaptureOptions::new(std::env::temp_dir().join("sd-snapshotter-test")),
		cadence: Cadence::default(),
		holder: "device-a".into(),
		actor: Some("agent".into()),
		epoch: Arc::new(FixedEpoch(0)),
		store,
	}
}

struct Harness {
	scheduler: SnapshotScheduler,
	capturer: Arc<FakeCapturer>,
	store: Arc<TestStore>,
	id: Uuid,
}

impl Harness {
	async fn new() -> Self {
		Self::with_store(TestStore::new()).await
	}

	async fn with_store(store: Arc<TestStore>) -> Self {
		let capturer = FakeCapturer::new();
		let scheduler = SnapshotScheduler::with_parts(config(), capturer.clone(), None);
		let id = Uuid::new_v4();
		scheduler.register(spec(id, store.clone())).await.unwrap();
		let harness = Self {
			scheduler,
			capturer,
			store,
			id,
		};
		harness.settle_until(1).await;
		harness
	}

	/// Lets time run until `n` captures have finished, or 10 minutes pass.
	async fn settle_until(&self, n: usize) {
		let end = Instant::now() + secs(600);
		while Instant::now() < end {
			if self.capturer.captures() >= n && self.capturer.running.load(Ordering::SeqCst) == 0 {
				let status = self.scheduler.status(self.id).unwrap();
				if !matches!(status.state, EntryState::Capturing | EntryState::Uploading) {
					return;
				}
			}
			sleep(Duration::from_millis(10)).await;
		}
		panic!("only {} captures happened", self.capturer.captures());
	}

	fn dirty_now(&self) {
		self.scheduler.notify_dirty(self.id);
	}
}

#[tokio::test(start_paused = true)]
async fn registering_captures_at_once_with_the_startup_trigger() {
	let h = Harness::new().await;
	assert_eq!(h.capturer.start(0).1, Trigger::Startup);
	let status = h.scheduler.status(h.id).unwrap();
	assert_eq!(status.state, EntryState::Idle);
	assert!(!status.dirty);
	assert_eq!(status.last_snapshot.unwrap().seq, 1);
}

#[tokio::test(start_paused = true)]
async fn events_at_0_and_3_seconds_capture_at_8() {
	let h = Harness::new().await;
	let t0 = Instant::now();
	h.capturer.edit();
	h.dirty_now();
	sleep(secs(3)).await;
	h.dirty_now();
	h.settle_until(2).await;
	let (at, trigger) = h.capturer.start(1);
	assert_eq!(at - t0, secs(8));
	assert_eq!(trigger, Trigger::Debounce);
}

#[tokio::test(start_paused = true)]
async fn one_event_captures_after_the_debounce() {
	let h = Harness::new().await;
	let t0 = Instant::now();
	h.dirty_now();
	h.settle_until(2).await;
	assert_eq!(h.capturer.start(1).0 - t0, secs(5));
}

#[tokio::test(start_paused = true)]
async fn a_steady_stream_of_events_never_starves_capture() {
	let h = Harness::new().await;
	*h.capturer.duration.lock().unwrap() = Duration::from_millis(500);
	let t0 = Instant::now();
	for _ in 0..100 {
		h.capturer.edit();
		h.dirty_now();
		sleep(secs(1)).await;
	}
	let starts: Vec<Instant> = h.capturer.starts.lock().unwrap()[1..]
		.iter()
		.map(|(at, _)| *at)
		.collect();
	assert!(starts.len() >= 3, "{} captures in 100 s", starts.len());
	assert!(starts[0] - t0 <= secs(30));
	for pair in starts.windows(2) {
		assert!(
			pair[1] - pair[0] <= secs(30) + Duration::from_millis(500) + secs(1),
			"gap {:?}",
			pair[1] - pair[0]
		);
	}
	assert!(h
		.capturer
		.starts
		.lock()
		.unwrap()
		.iter()
		.skip(1)
		.all(|(_, t)| *t == Trigger::MaxInterval));
}

#[tokio::test(start_paused = true)]
async fn an_event_during_a_capture_starts_a_new_dirty_period() {
	let h = Harness::new().await;
	let gate = h.capturer.hold();
	h.dirty_now();
	sleep(secs(5)).await;
	sleep(Duration::from_millis(10)).await;
	assert_eq!(h.capturer.running.load(Ordering::SeqCst), 1);
	let during = Instant::now();
	h.capturer.edit();
	h.dirty_now();
	sleep(secs(2)).await;
	gate.add_permits(100);
	h.settle_until(3).await;
	assert_eq!(h.capturer.start(2).0 - during, secs(5));
}

#[tokio::test(start_paused = true)]
async fn a_commit_is_captured_at_once() {
	let h = Harness::new().await;
	let t0 = Instant::now();
	h.capturer.head.lock().unwrap().oid = Some("b".into());
	h.scheduler.notify_path(&h.capturer.git("refs/heads/main"));
	h.settle_until(2).await;
	assert_eq!(h.capturer.start(1), (t0, Trigger::Commit));
}

#[tokio::test(start_paused = true)]
async fn a_branch_switch_is_captured_at_once() {
	let h = Harness::new().await;
	let t0 = Instant::now();
	h.capturer.head.lock().unwrap().branch = Some("refs/heads/dev".into());
	h.scheduler.notify_path(&h.capturer.git("HEAD"));
	h.settle_until(2).await;
	assert_eq!(h.capturer.start(1), (t0, Trigger::BranchChange));
}

#[tokio::test(start_paused = true)]
async fn a_fetch_only_marks_dirty() {
	let h = Harness::new().await;
	let t0 = Instant::now();
	h.scheduler
		.notify_path(&h.capturer.git("refs/remotes/origin/main"));
	sleep(Duration::from_millis(10)).await;
	assert!(h.scheduler.status(h.id).unwrap().dirty);
	h.settle_until(2).await;
	assert_eq!(h.capturer.start(1), (t0 + secs(5), Trigger::Debounce));
}

#[tokio::test(start_paused = true)]
async fn git_internals_and_ignored_dirs_never_mark_dirty() {
	let h = Harness::new().await;
	*h.capturer.ignored.lock().unwrap() = vec![RepoPath(b"target".to_vec())];
	h.scheduler
		.flush(h.id, FlushOptions::default())
		.await
		.unwrap();
	let before = h.capturer.captures();
	let root = h.capturer.located.root.clone();
	for i in 0..10_000 {
		h.scheduler
			.notify_path(&root.join(format!("target/debug/deps/{i}.o")));
	}
	h.scheduler.notify_path(&h.capturer.git("objects/ab/cdef"));
	h.scheduler.notify_path(&h.capturer.git("index.lock"));
	h.scheduler
		.notify_path(&h.capturer.git("refs/heads/main.lock"));
	sleep(secs(120)).await;
	assert_eq!(h.capturer.captures(), before);
	assert!(!h.scheduler.status(h.id).unwrap().dirty);
	let put = h.store.inner.put_bytes();
	sleep(secs(60)).await;
	assert_eq!(h.store.inner.put_bytes(), put, "nothing uploaded");
}

#[tokio::test(start_paused = true)]
async fn a_flush_returns_only_after_the_barrier() {
	let gate = Arc::new(Semaphore::new(1));
	let store = Arc::new(TestStore::with(
		MemStore::write_behind(),
		Some(gate.clone()),
	));
	let h = Harness::with_store(store).await;
	h.capturer.edit();
	let scheduler = h.scheduler.clone();
	let id = h.id;
	let flush = tokio::spawn(async move { scheduler.flush(id, FlushOptions::default()).await });
	sleep(secs(10)).await;
	assert!(!flush.is_finished(), "flush waits for the barrier");
	assert!(h.scheduler.status(h.id).unwrap().pending_bytes > 0);
	gate.add_permits(1);
	let receipt = flush.await.unwrap().unwrap();
	assert_eq!(receipt.seq, 2);
	assert!(!receipt.unchanged);
	assert_eq!(h.store.inner.pending(), 0);
	assert_eq!(h.scheduler.status(h.id).unwrap().pending_bytes, 0);
}

#[tokio::test(start_paused = true)]
async fn a_capture_running_at_flush_time_does_not_count() {
	let h = Harness::new().await;
	let gate = h.capturer.hold();
	h.capturer.edit();
	h.scheduler.force(h.id, Trigger::Manual).await.unwrap();
	sleep(Duration::from_millis(10)).await;
	assert_eq!(h.capturer.running.load(Ordering::SeqCst), 1);
	h.capturer.edit();
	let scheduler = h.scheduler.clone();
	let id = h.id;
	let flush = tokio::spawn(async move { scheduler.flush(id, FlushOptions::default()).await });
	sleep(Duration::from_millis(10)).await;
	gate.add_permits(100);
	let receipt = flush.await.unwrap().unwrap();
	assert_eq!(h.capturer.captures(), 3);
	assert_eq!(h.capturer.start(2).1, Trigger::Flush);
	assert_eq!(receipt.seq, 3, "the receipt comes from the later capture");
}

#[tokio::test(start_paused = true)]
async fn ten_concurrent_flushes_share_at_most_two_captures() {
	let h = Harness::new().await;
	let gate = h.capturer.hold();
	h.scheduler.force(h.id, Trigger::Manual).await.unwrap();
	sleep(Duration::from_millis(10)).await;
	let flushes: Vec<_> = (0..10)
		.map(|_| {
			let scheduler = h.scheduler.clone();
			let id = h.id;
			tokio::spawn(async move { scheduler.flush(id, FlushOptions::default()).await })
		})
		.collect();
	sleep(Duration::from_millis(10)).await;
	gate.add_permits(100);
	for flush in flushes {
		flush.await.unwrap().unwrap();
	}
	assert_eq!(h.capturer.captures() - 1, 2);
}

#[tokio::test(start_paused = true)]
async fn a_flush_on_a_clean_entry_captures_again_and_reports_unchanged() {
	let h = Harness::new().await;
	let receipt = h
		.scheduler
		.flush(h.id, FlushOptions::default())
		.await
		.unwrap();
	assert_eq!(h.capturer.captures(), 2);
	assert!(receipt.unchanged);
	assert_eq!(receipt.seq, 1);
	assert!(h.store.barriers.load(Ordering::SeqCst) >= 2);
}

#[tokio::test(start_paused = true)]
async fn a_handoff_flush_refuses_an_incomplete_snapshot() {
	let h = Harness::new().await;
	h.capturer.complete.store(false, Ordering::SeqCst);
	h.capturer.edit();
	let result = h
		.scheduler
		.flush(
			h.id,
			FlushOptions {
				require_complete: true,
				trigger: Trigger::Handoff,
				..FlushOptions::default()
			},
		)
		.await;
	match result {
		Err(FlushError::Incomplete { skipped }) => assert_eq!(skipped.len(), 1),
		other => panic!("expected Incomplete, got {other:?}"),
	}
	assert_eq!(h.capturer.start(1).1, Trigger::Handoff);
	assert!(!h.scheduler.status(h.id).unwrap().complete);
}

#[tokio::test(start_paused = true)]
async fn a_file_changing_during_capture_makes_flush_capture_again() {
	let h = Harness::new().await;
	h.capturer
		.warnings
		.lock()
		.unwrap()
		.push_back(vec![Warning::FileChangedDuringCapture]);
	h.capturer.edit();
	let receipt = h
		.scheduler
		.flush(h.id, FlushOptions::default())
		.await
		.unwrap();
	assert_eq!(h.capturer.captures(), 3);
	assert!(receipt.warnings.is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_unreachable_store_times_out_the_flush_then_recovers() {
	let h = Harness::new().await;
	let mut events = h.scheduler.subscribe();
	h.store.down.store(true, Ordering::SeqCst);
	h.capturer.edit();
	let result = h
		.scheduler
		.flush(
			h.id,
			FlushOptions {
				deadline: secs(20),
				..FlushOptions::default()
			},
		)
		.await;
	assert!(
		matches!(result, Err(FlushError::Timeout { .. })),
		"{result:?}"
	);
	let status = h.scheduler.status(h.id).unwrap();
	assert!(status.dirty);
	assert!(!status.backend_reachable);
	assert!(matches!(status.state, EntryState::Backoff { .. }));

	let errors = std::iter::from_fn(|| events.try_recv().ok())
		.filter(|e| matches!(e, SnapshotEvent::Error { .. }))
		.count();
	assert_eq!(errors, 1, "one error event per outage");

	h.store.down.store(false, Ordering::SeqCst);
	let receipt = h
		.scheduler
		.flush(h.id, FlushOptions::default())
		.await
		.unwrap();
	assert!(!receipt.unchanged);
	let status = h.scheduler.status(h.id).unwrap();
	assert!(status.backend_reachable);
	assert!(!status.dirty);
	assert_eq!(
		h.store
			.inner
			.read_head(EntryKey(h.id))
			.await
			.unwrap()
			.unwrap()
			.seq,
		receipt.seq
	);
}

#[tokio::test(start_paused = true)]
async fn backoff_retries_at_1_2_and_4_seconds() {
	let h = Harness::new().await;
	h.store.down.store(true, Ordering::SeqCst);
	let t0 = Instant::now();
	h.scheduler.force(h.id, Trigger::Manual).await.unwrap();
	h.settle_until(5).await;
	let offsets: Vec<Duration> = h.capturer.starts.lock().unwrap()[1..5]
		.iter()
		.map(|(at, _)| *at - t0)
		.collect();
	assert_eq!(offsets, vec![secs(0), secs(1), secs(3), secs(7)]);
}

#[tokio::test(start_paused = true)]
async fn a_stale_epoch_fences_the_entry_until_resumed() {
	let h = Harness::new().await;
	let mut events = h.scheduler.subscribe();
	*h.store.refuse_commit.lock().unwrap() = Some(StoreError::StaleEpoch { current: 4 });
	h.capturer.edit();
	let result = h.scheduler.flush(h.id, FlushOptions::default()).await;
	assert_eq!(result, Err(FlushError::Fenced { current_epoch: 4 }));
	assert_eq!(
		h.scheduler.status(h.id).unwrap().state,
		EntryState::Fenced { current_epoch: 4 }
	);
	assert_eq!(
		events.try_recv().unwrap(),
		SnapshotEvent::Fenced {
			id: h.id,
			current_epoch: 4
		}
	);

	let captures = h.capturer.captures();
	h.dirty_now();
	h.scheduler.force(h.id, Trigger::Commit).await.unwrap();
	sleep(secs(600)).await;
	assert_eq!(h.capturer.captures(), captures, "no retries while fenced");
	assert_eq!(
		h.scheduler.flush(h.id, FlushOptions::default()).await,
		Err(FlushError::Fenced { current_epoch: 4 })
	);

	*h.store.refuse_commit.lock().unwrap() = None;
	h.scheduler.resume(h.id);
	h.settle_until(captures + 1).await;
	assert_eq!(h.scheduler.status(h.id).unwrap().state, EntryState::Idle);
}

#[tokio::test(start_paused = true)]
async fn a_conflicting_head_fences_and_is_reported() {
	let h = Harness::new().await;
	let mut events = h.scheduler.subscribe();
	*h.store.refuse_commit.lock().unwrap() = Some(StoreError::Conflict { current: None });
	h.capturer.edit();
	h.scheduler.force(h.id, Trigger::Manual).await.unwrap();
	h.settle_until(2).await;
	assert!(matches!(
		h.scheduler.status(h.id).unwrap().state,
		EntryState::Fenced { .. }
	));
	assert!(matches!(
		events.try_recv(),
		Ok(SnapshotEvent::Fenced { .. })
	));
}

#[tokio::test(start_paused = true)]
async fn a_missing_key_is_a_hard_error_not_a_retry() {
	let h = Harness::new().await;
	*h.store.refuse_commit.lock().unwrap() = Some(StoreError::KeyUnavailable("locked".into()));
	h.capturer.edit();
	let result = h.scheduler.flush(h.id, FlushOptions::default()).await;
	assert_eq!(result, Err(FlushError::KeyUnavailable("locked".into())));
	let captures = h.capturer.captures();
	sleep(secs(600)).await;
	assert_eq!(h.capturer.captures(), captures);
	assert!(matches!(
		h.scheduler.status(h.id).unwrap().state,
		EntryState::Error { .. }
	));
}

#[tokio::test(start_paused = true)]
async fn a_restart_recaptures_with_the_startup_trigger() {
	let store = TestStore::new();
	let id = Uuid::new_v4();
	let capturer = FakeCapturer::new();
	let first = SnapshotScheduler::with_parts(config(), capturer.clone(), None);
	first.register(spec(id, store.clone())).await.unwrap();
	sleep(Duration::from_millis(10)).await;
	capturer.edit();
	first.flush(id, FlushOptions::default()).await.unwrap();
	first.shutdown().await;

	let capturer = FakeCapturer::new();
	capturer.content.store(1, Ordering::SeqCst);
	let second = SnapshotScheduler::with_parts(config(), capturer.clone(), None);
	second.register(spec(id, store.clone())).await.unwrap();
	sleep(Duration::from_millis(10)).await;
	let receipt = second.flush(id, FlushOptions::default()).await.unwrap();
	assert_eq!(capturer.start(0).1, Trigger::Startup);
	assert!(receipt.unchanged, "the stored head already holds the state");
	assert_eq!(receipt.seq, 2);
}

#[tokio::test(start_paused = true)]
async fn registration_refuses_bad_entries() {
	let capturer = FakeCapturer::new();
	let scheduler = SnapshotScheduler::with_parts(config(), capturer, None);
	let unencrypted = Arc::new(TestStore::with(MemStore::unencrypted(), None));
	assert_eq!(
		scheduler.register(spec(Uuid::new_v4(), unencrypted)).await,
		Err(RegisterError::StoreNotEncrypted)
	);
	let mut not_repo = spec(Uuid::new_v4(), TestStore::new());
	not_repo.root = PathBuf::from("/fake/not-a-repo");
	assert_eq!(
		scheduler.register(not_repo).await,
		Err(RegisterError::NotAGitWorktree)
	);
	let mut sub = spec(Uuid::new_v4(), TestStore::new());
	sub.root = PathBuf::from("/fake/work/sub");
	assert_eq!(
		scheduler.register(sub).await,
		Err(RegisterError::RootNotToplevel)
	);
	let id = Uuid::new_v4();
	scheduler
		.register(spec(id, TestStore::new()))
		.await
		.unwrap();
	assert_eq!(
		scheduler.register(spec(id, TestStore::new())).await,
		Err(RegisterError::AlreadyRegistered)
	);
	assert_eq!(
		scheduler
			.flush(Uuid::new_v4(), FlushOptions::default())
			.await,
		Err(FlushError::NotRegistered)
	);
}

#[tokio::test(start_paused = true)]
async fn fifty_dirty_entries_respect_the_capture_cap() {
	let capturer = FakeCapturer::new();
	*capturer.duration.lock().unwrap() = secs(1);
	let scheduler = SnapshotScheduler::with_parts(config(), capturer.clone(), None);
	for _ in 0..50 {
		scheduler
			.register(spec(Uuid::new_v4(), TestStore::new()))
			.await
			.unwrap();
	}
	let end = Instant::now() + secs(300);
	while capturer.captures() < 50 && Instant::now() < end {
		sleep(Duration::from_millis(100)).await;
	}
	sleep(secs(2)).await;
	assert_eq!(capturer.captures(), 50);
	assert_eq!(capturer.max_running.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn status_tracks_pending_bytes_and_the_last_snapshot() {
	let gate = Arc::new(Semaphore::new(1));
	let store = Arc::new(TestStore::with(
		MemStore::write_behind(),
		Some(gate.clone()),
	));
	let h = Harness::with_store(store).await;
	let mut events = h.scheduler.subscribe();
	h.capturer.edit();
	h.scheduler.force(h.id, Trigger::Manual).await.unwrap();
	sleep(secs(1)).await;
	let status = h.scheduler.status(h.id).unwrap();
	assert_eq!(status.state, EntryState::Uploading);
	assert_eq!(status.pending_bytes, 100);
	gate.add_permits(1);
	h.settle_until(2).await;
	let status = h.scheduler.status(h.id).unwrap();
	assert_eq!(status.pending_bytes, 0);
	let head = h
		.store
		.inner
		.read_head(EntryKey(h.id))
		.await
		.unwrap()
		.unwrap();
	let last = status.last_snapshot.unwrap();
	assert_eq!((last.seq, last.head_version), (head.seq, head.version));
	assert_eq!(
		events.try_recv().unwrap(),
		SnapshotEvent::Snapshotted { id: h.id, seq: 2 }
	);
}

#[tokio::test(start_paused = true)]
async fn an_idle_entry_reports_a_change_once() {
	let h = Harness::new().await;
	let mut events = h.scheduler.subscribe();
	h.dirty_now();
	h.dirty_now();
	sleep(Duration::from_millis(10)).await;
	assert_eq!(
		events.try_recv().unwrap(),
		SnapshotEvent::Changed { id: h.id }
	);
	assert!(events.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn deadlines_follow_the_monotonic_clock() {
	// The scheduler only reads tokio's monotonic clock; a paused clock that
	// never advances must never reach a deadline, whatever the wall clock does.
	let h = Harness::new().await;
	h.dirty_now();
	tokio::task::yield_now().await;
	let t0 = Instant::now();
	tokio::time::advance(Duration::from_millis(4_999)).await;
	assert_eq!(h.capturer.captures(), 1);
	h.settle_until(2).await;
	assert_eq!(h.capturer.start(1).0 - t0, secs(5));
}

#[tokio::test(start_paused = true)]
async fn sleep_flushes_every_entry_then_acknowledges() {
	let (tx, rx) = mpsc::channel(4);
	let power = Arc::new(FakePower {
		rx: Mutex::new(Some(rx)),
	});
	let capturer = FakeCapturer::new();
	let scheduler = SnapshotScheduler::with_parts(config(), capturer.clone(), Some(power));
	let id = Uuid::new_v4();
	scheduler
		.register(spec(id, TestStore::new()))
		.await
		.unwrap();
	scheduler.flush(id, FlushOptions::default()).await.unwrap();
	capturer.edit();

	let (notice, acked) = SleepNotice::new(secs(5));
	let t0 = Instant::now();
	tx.send(PowerEvent::WillSleep(notice)).await.unwrap();
	acked.await.unwrap();
	assert!(Instant::now() - t0 < secs(5));
	assert_eq!(
		capturer.starts.lock().unwrap().last().unwrap().1,
		Trigger::Sleep
	);
	assert_eq!(
		scheduler.status(id).unwrap().last_snapshot.unwrap().seq,
		2,
		"the edit is durable before sleep"
	);
}

#[tokio::test(start_paused = true)]
async fn sleep_is_acknowledged_at_the_budget_when_the_store_hangs() {
	let (tx, rx) = mpsc::channel(4);
	let power = Arc::new(FakePower {
		rx: Mutex::new(Some(rx)),
	});
	let capturer = FakeCapturer::new();
	let scheduler = SnapshotScheduler::with_parts(config(), capturer.clone(), Some(power));
	let id = Uuid::new_v4();
	let gate = Arc::new(Semaphore::new(1));
	let store = Arc::new(TestStore::with(MemStore::write_behind(), Some(gate)));
	scheduler.register(spec(id, store)).await.unwrap();
	sleep(secs(1)).await;
	capturer.edit();

	let (notice, acked) = SleepNotice::new(secs(5));
	let t0 = Instant::now();
	tx.send(PowerEvent::WillSleep(notice)).await.unwrap();
	acked.await.unwrap();
	assert_eq!(Instant::now() - t0, secs(5));
}

#[tokio::test(start_paused = true)]
async fn a_flood_of_ref_events_cannot_hold_off_captures() {
	let h = Harness::new().await;
	*h.capturer.head_delay.lock().unwrap() = secs(1);
	let t0 = Instant::now();
	let path = h.capturer.git("refs/heads/main");
	while Instant::now() - t0 < secs(120) {
		h.capturer.edit();
		h.scheduler.notify_path(&path);
		sleep(Duration::from_millis(50)).await;
	}
	let starts: Vec<Instant> = h.capturer.starts.lock().unwrap()[1..]
		.iter()
		.map(|(at, _)| *at)
		.collect();
	assert!(starts.len() >= 3, "{} captures in 120 s", starts.len());
	assert!(starts[0] - t0 <= secs(32));
	for pair in starts.windows(2) {
		assert!(pair[1] - pair[0] <= secs(32), "gap {:?}", pair[1] - pair[0]);
	}
	assert!(
		h.capturer.head_reads.load(Ordering::SeqCst) < 200,
		"ref events are read in batches, not one HEAD read each"
	);
}

#[tokio::test(start_paused = true)]
async fn unregistering_stops_a_running_capture_before_returning() {
	let h = Harness::new().await;
	let gate = h.capturer.hold();
	h.capturer.edit();
	h.scheduler.force(h.id, Trigger::Manual).await.unwrap();
	sleep(Duration::from_millis(10)).await;
	assert_eq!(h.capturer.running.load(Ordering::SeqCst), 1);
	h.scheduler.unregister(h.id, false).await.unwrap();
	assert_eq!(
		h.capturer.running.load(Ordering::SeqCst),
		0,
		"the capture was stopped"
	);
	gate.add_permits(100);
	sleep(secs(60)).await;
	let head = h
		.store
		.inner
		.read_head(EntryKey(h.id))
		.await
		.unwrap()
		.unwrap();
	assert_eq!(head.seq, 1, "nothing committed after unregister returned");
	assert!(h.scheduler.status(h.id).is_none());
	h.scheduler
		.register(spec(h.id, h.store.clone()))
		.await
		.unwrap();
	let receipt = h
		.scheduler
		.flush(h.id, FlushOptions::default())
		.await
		.unwrap();
	assert_eq!(receipt.seq, 2);
}

#[tokio::test(start_paused = true)]
async fn unregistering_waits_for_a_head_commit_already_sent() {
	let gate = Arc::new(Semaphore::new(1));
	let mut store = TestStore::with(MemStore::new(), None);
	store.commit_gate = Some(gate.clone());
	let h = Harness::with_store(Arc::new(store)).await;
	h.capturer.edit();
	h.scheduler.force(h.id, Trigger::Manual).await.unwrap();
	while h.store.commits_entered.load(Ordering::SeqCst) < 2 {
		sleep(Duration::from_millis(10)).await;
	}
	let scheduler = h.scheduler.clone();
	let id = h.id;
	let unregister = tokio::spawn(async move { scheduler.unregister(id, false).await });
	sleep(secs(10)).await;
	assert!(
		!unregister.is_finished(),
		"the commit in flight is drained first"
	);
	gate.add_permits(1);
	unregister.await.unwrap().unwrap();
	let head = h
		.store
		.inner
		.read_head(EntryKey(h.id))
		.await
		.unwrap()
		.unwrap();
	assert_eq!(head.seq, 2, "the commit landed before unregister returned");

	gate.add_permits(100);
	h.capturer.edit();
	h.scheduler
		.register(spec(h.id, h.store.clone()))
		.await
		.unwrap();
	let receipt = h
		.scheduler
		.flush(h.id, FlushOptions::default())
		.await
		.unwrap();
	assert_eq!(receipt.seq, 3);
}

#[tokio::test(start_paused = true)]
async fn an_entry_whose_watch_fails_is_captured_every_maximum_interval() {
	let capturer = FakeCapturer::new();
	let scheduler = SnapshotScheduler::with_parts(
		SchedulerConfig {
			jitter: Duration::ZERO,
			watch: true,
			..SchedulerConfig::default()
		},
		capturer.clone(),
		None,
	);
	// The fake root does not exist, so the watch cannot be installed.
	let id = Uuid::new_v4();
	scheduler
		.register(spec(id, TestStore::new()))
		.await
		.unwrap();
	sleep(secs(95)).await;
	let starts = capturer.starts.lock().unwrap().clone();
	assert_eq!(starts.len(), 4, "startup, then every 30 s");
	assert!(starts[1..].iter().all(|(_, t)| *t == Trigger::MaxInterval));
	for pair in starts.windows(2) {
		assert_eq!(pair[1].0 - pair[0].0, secs(30));
	}
	scheduler.shutdown().await;
}

mod real {
	//! Real git capture through the scheduler against the in-memory store.

	use super::*;
	use crate::support::Fixture;
	use sd_core::ops::worktree_snapshot::{capture::read_object, record::WorktreeSnapshot};

	fn real_spec(fx: &Fixture, store: Arc<MemStore>) -> EntrySpec {
		EntrySpec {
			id: fx.entry.id,
			root: fx.work.clone(),
			options: fx.opts.clone(),
			cadence: Cadence::default(),
			holder: "device-a".into(),
			actor: None,
			epoch: Arc::new(FixedEpoch(0)),
			store,
		}
	}

	async fn head_record(store: &MemStore, id: Uuid) -> WorktreeSnapshot {
		let head = store.read_head(EntryKey(id)).await.unwrap().unwrap();
		WorktreeSnapshot::from_json(&read_object(store, id, head.record).await.unwrap()).unwrap()
	}

	fn has_change(record: &WorktreeSnapshot, path: &str) -> bool {
		record.changes.iter().any(|c| c.path.lossy() == path)
	}

	#[tokio::test]
	async fn registration_checks_the_root_with_git() {
		let fx = Fixture::new();
		let scheduler = SnapshotScheduler::with_parts(
			config(),
			Arc::new(sd_core::service::snapshotter::GitCapturer),
			None,
		);
		let mut not_repo = real_spec(&fx, Arc::new(MemStore::new()));
		not_repo.root = fx.root().join("elsewhere");
		std::fs::create_dir_all(&not_repo.root).unwrap();
		assert_eq!(
			scheduler.register(not_repo).await,
			Err(RegisterError::NotAGitWorktree)
		);
		let mut sub = real_spec(&fx, Arc::new(MemStore::new()));
		sub.root = fx.work.join("src");
		assert_eq!(
			scheduler.register(sub).await,
			Err(RegisterError::RootNotToplevel)
		);
	}

	#[tokio::test]
	async fn a_flush_right_after_a_write_covers_it_without_the_watcher() {
		let fx = Fixture::new();
		let store = Arc::new(MemStore::new());
		let scheduler = SnapshotScheduler::with_parts(
			config(),
			Arc::new(sd_core::service::snapshotter::GitCapturer),
			None,
		);
		scheduler
			.register(real_spec(&fx, store.clone()))
			.await
			.unwrap();
		fx.write("notes.md", "written just before flush\n");
		let receipt = scheduler
			.flush(fx.entry.id, FlushOptions::default())
			.await
			.unwrap();
		assert!(receipt.complete);
		let record = head_record(&store, fx.entry.id).await;
		assert!(has_change(&record, "notes.md"));
		assert_eq!(record.seq, receipt.seq);
	}

	#[tokio::test]
	async fn the_watcher_drives_debounced_and_commit_captures() {
		let fx = Fixture::new();
		let store = Arc::new(MemStore::new());
		let scheduler = SnapshotScheduler::with_parts(
			SchedulerConfig {
				jitter: Duration::ZERO,
				..SchedulerConfig::default()
			},
			Arc::new(sd_core::service::snapshotter::GitCapturer),
			None,
		);
		let id = fx.entry.id;
		let mut events = scheduler.subscribe();
		scheduler
			.register(real_spec(&fx, store.clone()))
			.await
			.unwrap();
		wait_for_seq(&mut events, 1, secs(30)).await;
		// Let the watcher settle on the new watch before writing.
		tokio::time::sleep(Duration::from_millis(500)).await;

		fx.write("src/edited.rs", "pub fn edited() {}\n");
		let seq = wait_for_seq(&mut events, 2, secs(30)).await;
		let record = head_record(&store, id).await;
		assert!(has_change(&record, "src/edited.rs"));
		assert_eq!(record.trigger, Trigger::Debounce);
		assert_eq!(record.seq, seq);

		fx.git(&["add", "-A"]);
		fx.git(&["commit", "-q", "-m", "edit"]);
		let started = std::time::Instant::now();
		wait_for_seq(&mut events, seq + 1, secs(10)).await;
		let record = head_record(&store, id).await;
		assert!(
			matches!(record.trigger, Trigger::Commit | Trigger::BranchChange),
			"{:?}",
			record.trigger
		);
		assert!(record.unpushed.is_some(), "the commit is in the bundle");
		assert!(
			started.elapsed() < secs(5),
			"a commit is captured without waiting for the debounce ({:?})",
			started.elapsed()
		);
		scheduler.shutdown().await;
	}

	async fn wait_for_seq(
		events: &mut tokio::sync::broadcast::Receiver<SnapshotEvent>,
		seq: u64,
		limit: Duration,
	) -> u64 {
		let wait = async {
			loop {
				if let Ok(SnapshotEvent::Snapshotted { seq: got, .. }) = events.recv().await {
					if got >= seq {
						return got;
					}
				}
			}
		};
		tokio::time::timeout(limit, wait)
			.await
			.unwrap_or_else(|_| panic!("no snapshot {seq} within {limit:?}"))
	}
}
