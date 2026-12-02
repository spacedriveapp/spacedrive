//! Garbage collection against an in-memory bucket with a fake clock and the
//! fault wrapper: what retention keeps, what the grace window spares, when
//! collection refuses or defers, and a collector racing an upload commit.

use std::{
	path::PathBuf,
	sync::{Arc, Mutex},
	time::Duration,
};

use async_trait::async_trait;
use bytes::Bytes;
use futures::{future::BoxFuture, stream::BoxStream, StreamExt};

use sd_backup::{
	commit::{commit_root, find_root_version, open_root_at},
	drive::{now, CreateOptions, Drive},
	gc::{collect, GcOptions, GcOutcome, GcReport, RetentionPolicy, MIN_GRACE},
	keys::{KeyProvider, MemKeyProvider},
	lease::{Lease, LeaseKind, LeaseTiming},
	store::{
		bucket::BucketStore, memory::MemBucket, BackupStore, CommitContext, CommitOutcome, Head,
		HeadRead, HeadTag, LeaseMeta, ObjectMeta, SlotWrite, StoreError, StoreInfo,
	},
	testing::{FakeClock, Fault, FaultBucket, Op},
	upload::{
		next_root, pipeline::read_file, source::FsSource, state::State, tree::Nodes, RunMode,
		RunReport, Uploader,
	},
	BackupError,
};
use sd_backup_format::{
	entropy::OsEntropy,
	ids::{DeviceId, DriveId, Epoch, Incarnation, ObjectName, Version},
	keys::{test_key, Keyring},
	model::{DirEntry, RootRecord},
	object::name_of,
};

const SPACE: [u8; 16] = [
	0x01, 0x93, 0x8a, 0x5e, 0x7c, 0x3b, 0x7d, 0x4e, 0x8f, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde,
];
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

type Hook = Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>;

/// A store that runs a hook once at the first root commit or the first
/// listing, so a test can put a collector or another writer exactly there.
struct Hooked {
	inner: Arc<dyn BackupStore>,
	server_side: bool,
	on_commit: Mutex<Option<(Hook, bool)>>,
	on_list: Mutex<Option<Hook>>,
}

impl Hooked {
	fn new(inner: Arc<dyn BackupStore>) -> Self {
		Self {
			inner,
			server_side: false,
			on_commit: Mutex::new(None),
			on_list: Mutex::new(None),
		}
	}

	/// Runs `hook` at the first root commit on top of an existing head, then
	/// answers `Stale` when `stale` is set, as if another writer won.
	fn at_commit(self, stale: bool, hook: Hook) -> Self {
		*self.on_commit.lock().unwrap() = Some((hook, stale));
		self
	}

	fn at_list(self, hook: Hook) -> Self {
		*self.on_list.lock().unwrap() = Some(hook);
		self
	}
}

#[async_trait]
impl BackupStore for Hooked {
	fn info(&self) -> StoreInfo {
		let mut info = self.inner.info();
		info.runs_gc_server_side |= self.server_side;
		info
	}
	async fn probe(&self) -> Result<StoreInfo, StoreError> {
		self.inner.probe().await
	}
	async fn put_object(&self, n: &ObjectName, b: Bytes) -> Result<(), StoreError> {
		self.inner.put_object(n, b).await
	}
	async fn has_object(&self, n: &ObjectName) -> Result<bool, StoreError> {
		self.inner.has_object(n).await
	}
	async fn have_objects(&self, n: &[ObjectName]) -> Result<Vec<bool>, StoreError> {
		self.inner.have_objects(n).await
	}
	async fn get_object(
		&self,
		n: &ObjectName,
		r: Option<std::ops::Range<u64>>,
	) -> Result<Bytes, StoreError> {
		self.inner.get_object(n, r).await
	}
	async fn read_head(&self, h: Head) -> Result<Option<HeadRead>, StoreError> {
		self.inner.read_head(h).await
	}
	async fn commit_head(
		&self,
		head: Head,
		bytes: Bytes,
		expected: Option<HeadTag>,
		ctx: CommitContext,
	) -> Result<CommitOutcome, StoreError> {
		let hook = if head == Head::Root && expected.is_some() {
			self.on_commit.lock().unwrap().take()
		} else {
			None
		};
		if let Some((hook, stale)) = hook {
			hook().await;
			if stale {
				return Ok(CommitOutcome::Stale { current: expected });
			}
		}
		self.inner.commit_head(head, bytes, expected, ctx).await
	}
	async fn create_wrapped_key(
		&self,
		i: Incarnation,
		d: &DeviceId,
		e: Epoch,
		b: Bytes,
	) -> Result<SlotWrite, StoreError> {
		self.inner.create_wrapped_key(i, d, e, b).await
	}
	async fn get_wrapped_key(
		&self,
		i: Incarnation,
		d: &DeviceId,
		e: Epoch,
	) -> Result<Option<Bytes>, StoreError> {
		self.inner.get_wrapped_key(i, d, e).await
	}
	async fn put_recovery(&self, i: Incarnation, id: &str, b: Bytes) -> Result<(), StoreError> {
		self.inner.put_recovery(i, id, b).await
	}
	fn list_objects(&self) -> BoxStream<'_, Result<ObjectMeta, StoreError>> {
		let hook = self.on_list.lock().unwrap().take();
		let inner = &self.inner;
		futures::stream::once(async move {
			if let Some(hook) = hook {
				hook().await;
			}
		})
		.map(move |()| inner.list_objects())
		.flatten()
		.boxed()
	}
	async fn delete_object(&self, n: &ObjectName) -> Result<(), StoreError> {
		self.inner.delete_object(n).await
	}
	async fn put_lease(&self, id: &str) -> Result<(), StoreError> {
		self.inner.put_lease(id).await
	}
	fn list_leases(&self) -> BoxStream<'_, Result<LeaseMeta, StoreError>> {
		self.inner.list_leases()
	}
	async fn delete_lease(&self, id: &str) -> Result<(), StoreError> {
		self.inner.delete_lease(id).await
	}
}

#[derive(Clone)]
struct Env {
	bucket: Arc<FaultBucket<MemBucket>>,
	store: Arc<dyn BackupStore>,
	keys: Arc<MemKeyProvider>,
	clock: Arc<FakeClock>,
	root: PathBuf,
	_dir: Arc<tempfile::TempDir>,
}

impl Env {
	async fn new() -> Self {
		let clock = Arc::new(FakeClock::new(std::time::SystemTime::now()));
		let bucket = Arc::new(FaultBucket::new(MemBucket::with_clock(clock.clone())));
		let store: Arc<dyn BackupStore> = Arc::new(BucketStore::new(bucket.clone(), "drive"));
		let keys = Arc::new(MemKeyProvider::new());
		keys.insert_device(
			DeviceId::new("studio").unwrap(),
			MemKeyProvider::test_device_keys("studio"),
		);
		let dir = tempfile::tempdir().unwrap();
		let env = Self {
			bucket,
			store,
			keys,
			clock,
			root: dir.path().to_path_buf(),
			_dir: Arc::new(dir),
		};
		env.drive_on(env.store.clone())
			.create(CreateOptions::default())
			.await
			.unwrap();
		env
	}

	fn drive_on(&self, store: Arc<dyn BackupStore>) -> Drive {
		Drive::new(
			store,
			self.keys.clone(),
			SPACE,
			Incarnation(1),
			DeviceId::new("studio").unwrap(),
		)
		.unwrap()
	}

	async fn ring(&self) -> Keyring {
		self.keys
			.keyring(&drive_id(), Incarnation(1))
			.await
			.unwrap()
			.unwrap()
	}

	async fn uploader_on(&self, store: Arc<dyn BackupStore>) -> Uploader {
		let mut up = Uploader::new(
			self.drive_on(store),
			Arc::new(FsSource::new(&self.root)),
			State::in_memory(self.ring().await).await.unwrap(),
		);
		up.clock = self.clock.clone();
		up
	}

	fn write(&self, rel: &str, bytes: &[u8]) {
		std::fs::write(self.root.join(rel), bytes).unwrap();
	}

	fn options(&self, keep_last: u32) -> GcOptions {
		GcOptions {
			retain: RetentionPolicy {
				keep_last,
				keep_days: 0,
			},
			..GcOptions::default()
		}
	}

	async fn gc_on(
		&self,
		store: Arc<dyn BackupStore>,
		options: &GcOptions,
	) -> sd_backup::error::Result<GcReport> {
		collect(&self.drive_on(store), options, self.clock.clone()).await
	}

	async fn gc(&self, keep_last: u32) -> GcReport {
		self.gc_on(self.store.clone(), &self.options(keep_last))
			.await
			.unwrap()
	}

	/// Every root from the head down, while their records last.
	async fn roots(&self) -> Vec<(ObjectName, RootRecord)> {
		let ring = self.ring().await;
		let head = self.store.read_head(Head::Root).await.unwrap().unwrap();
		let name = name_of(&head.bytes);
		let mut record = find_root_version(
			&ring,
			drive_id(),
			Incarnation(1),
			&name,
			&head.bytes,
			Version(1),
			1000,
		)
		.unwrap();
		let mut out = vec![(name, record.clone())];
		while let (Some(prior), Some(version)) = (record.prior_root_hash, record.parent_version) {
			let Ok(bytes) = self.store.get_object(&prior, None).await else {
				break;
			};
			record =
				open_root_at(&ring, drive_id(), Incarnation(1), &prior, &bytes, version).unwrap();
			out.push((prior, record.clone()));
		}
		out
	}

	async fn root_at(&self, version: u32) -> RootRecord {
		self.roots()
			.await
			.into_iter()
			.find(|(_, r)| r.version.0 == version)
			.unwrap()
			.1
	}

	/// The manifest a top-level file has in `root`, live or tombstoned.
	async fn manifest(&self, root: &RootRecord, file: &str) -> Option<ObjectName> {
		let ring = self.ring().await;
		let nodes = Nodes {
			store: self.store.as_ref(),
			keyring: &ring,
			drive: drive_id(),
		};
		nodes
			.read(&root.root)
			.await
			.unwrap()
			.into_iter()
			.find_map(|entry| match entry {
				DirEntry::File {
					name,
					file_manifest,
					..
				} if name == file => Some(file_manifest),
				DirEntry::Tombstone {
					name,
					last_file_manifest,
					..
				} if name == file => Some(last_file_manifest),
				_ => None,
			})
	}

	async fn read(&self, root: &RootRecord, file: &str) -> Vec<u8> {
		let manifest = self.manifest(root, file).await.unwrap();
		read_file(
			self.store.as_ref(),
			&self.ring().await,
			drive_id(),
			&manifest,
		)
		.await
		.unwrap()
	}

	async fn exists(&self, name: &ObjectName) -> bool {
		self.store.has_object(name).await.unwrap()
	}

	fn age(&self, by: Duration) {
		self.clock.advance(by);
	}
}

fn drive_id() -> DriveId {
	DriveId::from_bytes(SPACE).unwrap()
}

fn pattern(len: usize, seed: u64) -> Vec<u8> {
	let mut x = seed
		.wrapping_mul(6364136223846793005)
		.wrapping_add(1442695040888963407);
	(0..len)
		.map(|_| {
			x ^= x << 13;
			x ^= x >> 7;
			x ^= x << 17;
			x as u8
		})
		.collect()
}

async fn run(up: &mut Uploader) -> RunReport {
	let report = up.run(RunMode::Reconcile).await.unwrap();
	assert!(report.committed);
	report
}

fn fast_leases() -> LeaseTiming {
	LeaseTiming {
		wait_for_collector: Duration::from_millis(300),
		poll: Duration::from_millis(50),
		..LeaseTiming::default()
	}
}

/// Roots 2 to 5: `a.bin` changes each time, `b.txt` exists in 2 and 3 and
/// is deleted in 4.
async fn history(env: &Env) -> Uploader {
	let mut up = env.uploader_on(env.store.clone()).await;
	env.write("a.bin", &pattern(300_000, 1));
	env.write("b.txt", b"short lived");
	run(&mut up).await;
	env.write("a.bin", &pattern(300_001, 2));
	run(&mut up).await;
	env.write("a.bin", &pattern(300_002, 3));
	std::fs::remove_file(env.root.join("b.txt")).unwrap();
	run(&mut up).await;
	env.write("a.bin", &pattern(300_003, 4));
	run(&mut up).await;
	up
}

#[tokio::test]
async fn retained_roots_keep_everything_they_reach() {
	let env = Env::new().await;
	history(&env).await;
	env.age(2 * DAY);
	let report = env.gc(10).await;
	assert_eq!(report.outcome, GcOutcome::Collected);
	assert_eq!(report.head_version, 5);
	assert_eq!(report.retained_roots, 5);
	assert_eq!(report.candidates, 0);
	assert_eq!(report.deleted, 0);
	for version in 2..=5 {
		let root = env.root_at(version).await;
		let expected = pattern(300_000 + version as usize - 2, version as u64 - 1);
		assert_eq!(
			env.read(&root, "a.bin").await,
			expected,
			"version {version}"
		);
	}
}

#[tokio::test]
async fn roots_past_retention_lose_their_objects_but_not_their_records() {
	let env = Env::new().await;
	history(&env).await;
	let v2 = env.root_at(2).await;
	let v3 = env.root_at(3).await;
	let old_a = env.manifest(&v2, "a.bin").await.unwrap();
	let older_a = env.manifest(&v3, "a.bin").await.unwrap();
	let b = env.manifest(&v3, "b.txt").await.unwrap();
	env.age(2 * DAY);

	let report = env.gc(2).await;
	assert_eq!(report.outcome, GcOutcome::Collected);
	assert_eq!(report.retained_roots, 2);
	assert_eq!(report.oldest_retained, 4);
	assert!(report.deleted > 0, "{report:?}");
	assert_eq!(report.deleted, report.candidates);
	assert!(!env.exists(&old_a).await);
	assert!(!env.exists(&older_a).await);
	// Root 4 deleted b.txt, and its tombstone keeps the last manifest while
	// root 4 is retained.
	assert!(env.exists(&b).await);
	for version in 4..=5 {
		let root = env.root_at(version).await;
		let expected = pattern(300_000 + version as usize - 2, version as u64 - 1);
		assert_eq!(env.read(&root, "a.bin").await, expected);
	}
	assert_eq!(
		env.roots().await.len(),
		5,
		"root records are never collected"
	);

	let again = env.gc(2).await;
	assert_eq!(again.candidates, 0, "{again:?}");
	assert_eq!(again.deleted, 0);
}

#[tokio::test]
async fn candidates_younger_than_the_grace_window_stay() {
	let env = Env::new().await;
	history(&env).await;
	env.age(DAY - Duration::from_secs(60));
	let report = env.gc(1).await;
	assert!(report.candidates > 0);
	assert_eq!(report.skipped_young, report.candidates);
	assert_eq!(report.deleted, 0);
}

#[tokio::test]
async fn uncommitted_uploads_are_never_candidates() {
	let env = Env::new().await;
	history(&env).await;
	let orphan = Bytes::from_static(b"uploaded by a run that never committed");
	let name = name_of(&orphan);
	env.store.put_object(&name, orphan).await.unwrap();
	env.age(30 * DAY);
	let report = env.gc(1).await;
	assert!(report.deleted > 0);
	assert!(report.unclassified > 0);
	assert!(env.exists(&name).await);
}

#[tokio::test]
async fn collection_refuses_what_it_cannot_do_safely() {
	let env = Env::new().await;
	history(&env).await;
	env.age(2 * DAY);
	let objects = env.bucket.inner().keys().len();

	let short = GcOptions {
		grace: MIN_GRACE - Duration::from_secs(1),
		..env.options(1)
	};
	let refused = env.gc_on(env.store.clone(), &short).await;
	assert!(
		matches!(refused, Err(BackupError::GcRefused(_))),
		"{refused:?}"
	);

	let mut hosted = Hooked::new(env.store.clone());
	hosted.server_side = true;
	let refused = env.gc_on(Arc::new(hosted), &env.options(1)).await;
	assert!(
		matches!(refused, Err(BackupError::GcRefused(_))),
		"{refused:?}"
	);

	env.bucket.hide_ages();
	let refused = env.gc_on(env.store.clone(), &env.options(1)).await;
	assert!(
		matches!(refused, Err(BackupError::Store(StoreError::NoObjectAge))),
		"{refused:?}"
	);
	assert_eq!(env.bucket.inner().keys().len(), objects);
}

#[tokio::test]
async fn a_keyring_missing_an_epoch_the_retained_roots_use_deletes_nothing() {
	let env = Env::new().await;
	let mut up = history(&env).await;
	let mut ring = env.ring().await;
	ring.insert(Epoch(2), test_key("gc rotation epoch 2"));
	env.keys
		.store_keyring(&drive_id(), Incarnation(1), &ring)
		.await
		.unwrap();
	up.state.set_keyring(ring.clone());
	env.write("a.bin", &pattern(300_004, 5));
	run(&mut up).await;
	env.age(2 * DAY);
	let objects = env.bucket.inner().keys().len();

	let mut only_new = Keyring::default();
	only_new.insert(Epoch(2), test_key("gc rotation epoch 2"));
	env.keys
		.store_keyring(&drive_id(), Incarnation(1), &only_new)
		.await
		.unwrap();
	let refused = env.gc_on(env.store.clone(), &env.options(2)).await;
	assert!(refused.is_err(), "{refused:?}");
	assert_eq!(env.bucket.inner().keys().len(), objects);

	env.keys
		.store_keyring(&drive_id(), Incarnation(1), &ring)
		.await
		.unwrap();
	let report = env.gc(2).await;
	assert!(
		report.deleted > 0,
		"epoch 1 objects past retention go: {report:?}"
	);
	let head = env.root_at(6).await;
	assert_eq!(env.read(&head, "a.bin").await, pattern(300_004, 5));
}

#[tokio::test]
async fn a_live_upload_or_restore_lease_defers_collection() {
	let env = Env::new().await;
	history(&env).await;
	env.age(2 * DAY);
	for kind in [LeaseKind::Write, LeaseKind::Read, LeaseKind::Collect] {
		let lease = Lease::take(
			env.store.clone(),
			kind,
			LeaseTiming::default(),
			env.clock.clone(),
		)
		.await
		.unwrap()
		.unwrap();
		let report = env.gc(1).await;
		assert_eq!(report.outcome, GcOutcome::Deferred, "{kind:?}");
		assert_eq!(report.deleted, 0);
		assert_eq!(report.deferred_by, vec![lease.id().to_owned()]);
		lease.release().await;
	}
	// A holder that stopped renewing a TTL ago no longer defers anything.
	let _stale = Lease::take(
		env.store.clone(),
		LeaseKind::Write,
		LeaseTiming::default(),
		env.clock.clone(),
	)
	.await
	.unwrap()
	.unwrap();
	env.age(LeaseTiming::default().ttl);
	let report = env.gc(1).await;
	assert_eq!(report.outcome, GcOutcome::Collected);
	assert!(report.deleted > 0);
}

#[tokio::test]
async fn an_upload_waits_for_a_running_collector() {
	let env = Env::new().await;
	let collector = Lease::take(
		env.store.clone(),
		LeaseKind::Collect,
		LeaseTiming::default(),
		env.clock.clone(),
	)
	.await
	.unwrap()
	.unwrap();
	let mut up = env.uploader_on(env.store.clone()).await;
	up.lease_timing = fast_leases();
	env.write("a.bin", b"blocked");
	let refused = up.run(RunMode::Reconcile).await;
	assert!(
		matches!(refused, Err(BackupError::CollectorRunning)),
		"{refused:?}"
	);
	assert_eq!(env.roots().await.len(), 1);

	collector.release().await;
	run(&mut up).await;
	assert_eq!(env.roots().await.len(), 2);
}

#[tokio::test]
async fn an_in_flight_upload_keeps_collection_away() {
	let env = Env::new().await;
	history(&env).await;
	let collector_env = env.clone();
	let seen: Arc<Mutex<Option<GcReport>>> = Arc::default();
	let seen_in_hook = seen.clone();
	let hooked = Hooked::new(env.store.clone()).at_commit(
		false,
		Box::new(move || {
			Box::pin(async move {
				// The writer has uploaded everything and holds its lease;
				// every object is past the grace window.
				collector_env.bucket.age_matching("/objects/", 2 * DAY);
				let report = collector_env.gc(1).await;
				*seen_in_hook.lock().unwrap() = Some(report);
			})
		}),
	);
	let mut up = env.uploader_on(Arc::new(hooked)).await;
	let data = pattern(2 << 20, 9);
	env.write("late.bin", &data);
	let report = run(&mut up).await;
	let collector = seen.lock().unwrap().take().unwrap();
	assert_eq!(collector.outcome, GcOutcome::Deferred);
	assert_eq!(collector.deleted, 0);
	let head = env.root_at(report.root_version).await;
	assert_eq!(env.read(&head, "late.bin").await, data);
}

/// The long-commit case: a writer reuses chunks an older root holds, then
/// stalls past its lease before committing. A collector that runs in the
/// gap deletes those chunks. The writer notices the lapse, fences again and
/// uploads them once more, so the committed root reads back whole.
#[tokio::test]
async fn a_collector_racing_a_long_commit_never_strands_it() {
	let env = Env::new().await;
	let mut up = env.uploader_on(env.store.clone()).await;
	let a = pattern(3 << 20, 21);
	env.write("f.bin", &a);
	run(&mut up).await;
	let v2 = env.root_at(2).await;
	let a_manifest = env.manifest(&v2, "f.bin").await.unwrap();
	env.write("f.bin", &pattern((3 << 20) + 1, 22));
	run(&mut up).await;

	let collector_env = env.clone();
	let seen: Arc<Mutex<Option<GcReport>>> = Arc::default();
	let seen_in_hook = seen.clone();
	let hooked = Hooked::new(env.store.clone()).at_commit(
		true,
		Box::new(move || {
			Box::pin(async move {
				// The writer stalls for a day: its lease goes stale, and the
				// chunks it reused, which only root 2 reaches, are old.
				collector_env.age(DAY + Duration::from_secs(3600));
				let report = collector_env.gc(1).await;
				*seen_in_hook.lock().unwrap() = Some(report);
			})
		}),
	);
	up.drive.store = Arc::new(hooked);
	env.write("f.bin", &a);
	let report = up.run(RunMode::Reconcile).await.unwrap();
	assert!(report.committed);
	let collector = seen.lock().unwrap().take().unwrap();
	assert_eq!(collector.outcome, GcOutcome::Collected);
	assert!(collector.deleted > 0, "{collector:?}");
	assert!(!env.exists(&a_manifest).await);
	assert!(report.counters.objects_put > 1, "{report:?}");
	let head = env.root_at(report.root_version).await;
	assert_eq!(env.read(&head, "f.bin").await, a);
}

/// A root committed after marking, pointing at a tree only history reached,
/// makes the collector mark again before it deletes anything.
#[tokio::test]
async fn a_root_committed_during_collection_is_marked_again() {
	let env = Env::new().await;
	let mut up = env.uploader_on(env.store.clone()).await;
	let a = pattern(400_000, 31);
	env.write("f.bin", &a);
	run(&mut up).await;
	let v2 = env.root_at(2).await;
	let a_manifest = env.manifest(&v2, "f.bin").await.unwrap();
	env.write("f.bin", &pattern(400_001, 32));
	run(&mut up).await;
	let v3 = env.root_at(3).await;
	let b_manifest = env.manifest(&v3, "f.bin").await.unwrap();
	env.age(2 * DAY);

	let writer_env = env.clone();
	let hooked = Hooked::new(env.store.clone()).at_list(Box::new(move || {
		Box::pin(async move {
			// Another device restores the drive to root 2 by committing a
			// root that points at root 2's tree.
			let drive = writer_env.drive_on(writer_env.store.clone());
			let ring = writer_env.ring().await;
			let head = drive
				.read_head(&ring, Version(3), None)
				.await
				.unwrap()
				.unwrap();
			let v2 = writer_env.root_at(2).await;
			let (epoch, _) = ring.current().unwrap();
			let record = next_root(&head, &drive, epoch, v2.root, now());
			let keys = drive.device_keys().await.unwrap();
			let (outcome, _, _) = commit_root(
				drive.store.as_ref(),
				&ring,
				&keys.signing,
				record,
				Some(head.tag.clone()),
				CommitContext::default(),
				&mut OsEntropy,
			)
			.await
			.unwrap();
			assert!(matches!(outcome, CommitOutcome::Committed { .. }));
		})
	}));
	let report = env.gc_on(Arc::new(hooked), &env.options(1)).await.unwrap();
	assert_eq!(report.restarts, 1, "{report:?}");
	assert_eq!(report.head_version, 4);
	assert!(env.exists(&a_manifest).await);
	assert!(!env.exists(&b_manifest).await);
	let head = env.root_at(4).await;
	assert_eq!(env.read(&head, "f.bin").await, a);
}

/// A crash between delete batches leaves children whose parents are gone.
/// The journal lets the next run delete them; nothing reachable goes.
#[tokio::test]
async fn an_interrupted_collection_finishes_from_its_journal() {
	let env = Env::new().await;
	let mut up = env.uploader_on(env.store.clone()).await;
	for i in 0..300 {
		env.write(&format!("f{i:03}.txt"), format!("first {i}").as_bytes());
	}
	run(&mut up).await;
	for i in 0..300 {
		env.write(
			&format!("f{i:03}.txt"),
			format!("second version {i}").as_bytes(),
		);
	}
	run(&mut up).await;
	env.age(2 * DAY);
	let journal_dir = tempfile::tempdir().unwrap();
	let options = GcOptions {
		journal: Some(journal_dir.path().join("gc-journal")),
		..env.options(1)
	};
	let before = GcOptions {
		dry_run: true,
		..options.clone()
	};
	let planned = env.gc_on(env.store.clone(), &before).await.unwrap();
	assert!(planned.candidates > 600, "{planned:?}");

	env.bucket.fault_nth(
		Op::Delete,
		env.bucket.calls(Op::Delete) + 520,
		Fault::Fail(sd_backup::store::bucket::BucketError::Other("crash".into())),
	);
	let crashed = env.gc_on(env.store.clone(), &options).await;
	assert!(crashed.is_err(), "{crashed:?}");
	env.bucket.clear_faults();

	let finished = env.gc_on(env.store.clone(), &options).await.unwrap();
	assert!(finished.deleted > 0);
	let after = env.gc_on(env.store.clone(), &before).await.unwrap();
	assert_eq!(after.candidates, 0, "{after:?}");
	// The walk stops at root 2, whose tree is gone, so root 1's record now
	// counts as unclassified. Nothing else may.
	assert_eq!(after.unclassified, planned.unclassified + 1, "{after:?}");
	let head = env.root_at(3).await;
	for i in [0, 150, 299] {
		assert_eq!(
			env.read(&head, &format!("f{i:03}.txt")).await,
			format!("second version {i}").as_bytes()
		);
	}
}

#[tokio::test]
async fn a_lease_unrenewed_for_half_its_ttl_counts_as_lapsed() {
	let env = Env::new().await;
	let timing = LeaseTiming::default();
	let lease = Lease::take(
		env.store.clone(),
		LeaseKind::Write,
		timing,
		env.clock.clone(),
	)
	.await
	.unwrap()
	.unwrap();
	assert!(lease.intact());
	env.age(timing.lapse_after());
	assert!(!lease.intact());
	lease.renew().await.unwrap();
	assert!(
		!lease.intact(),
		"a renewal after a gap does not undo the gap"
	);
	lease.fence().await.unwrap();
	assert!(lease.intact());
	lease.release().await;
	let left: Vec<_> = futures::TryStreamExt::try_collect::<Vec<_>>(env.store.list_leases())
		.await
		.unwrap();
	assert!(left.is_empty());
}

/// A file version past retention but inside the grace window reuses old
/// chunks under its file key. Those chunks stay with it.
#[tokio::test]
async fn a_young_manifest_keeps_the_old_chunks_it_reuses() {
	let env = Env::new().await;
	let mut up = env.uploader_on(env.store.clone()).await;
	let a = pattern(3 << 20, 41);
	env.write("f.bin", &a);
	run(&mut up).await;
	env.age(2 * DAY);
	let mut grown = a.clone();
	grown.extend_from_slice(b"appended a day later");
	env.write("f.bin", &grown);
	let reused = run(&mut up).await;
	assert!(reused.counters.chunks_reused > 0, "{reused:?}");
	let v3 = env.root_at(3).await;
	let young = env.manifest(&v3, "f.bin").await.unwrap();
	env.write("f.bin", b"replaced");
	run(&mut up).await;

	let report = env.gc(1).await;
	assert!(
		report.deleted > 0,
		"the old manifest still goes: {report:?}"
	);
	assert!(env.exists(&young).await);
	let back = read_file(env.store.as_ref(), &env.ring().await, drive_id(), &young)
		.await
		.unwrap();
	assert_eq!(back, grown);
}

/// A failed manifest delete stops the run before any chunk goes, so the
/// manifest that is left still reads whole.
#[tokio::test]
async fn a_failed_parent_delete_leaves_its_children() {
	let env = Env::new().await;
	history(&env).await;
	let v2 = env.root_at(2).await;
	let old = env.manifest(&v2, "a.bin").await.unwrap();
	env.age(2 * DAY);
	env.bucket.fault_matching(
		Op::Delete,
		&old.to_string(),
		Fault::Fail(sd_backup::store::bucket::BucketError::Other(
			"refused".into(),
		)),
	);
	let failed = env.gc_on(env.store.clone(), &env.options(2)).await;
	assert!(failed.is_err(), "{failed:?}");
	let back = read_file(env.store.as_ref(), &env.ring().await, drive_id(), &old)
		.await
		.unwrap();
	assert_eq!(back, pattern(300_000, 1));
}
