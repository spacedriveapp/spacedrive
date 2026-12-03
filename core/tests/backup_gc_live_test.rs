//! Garbage collection on a real S3-compatible service, through the daemon's
//! volume bridge and the fault wrapper, which ages `objects/` so the grace
//! window can be crossed without waiting a day. Leases keep their real ages.
//!
//! Uses the environment of `backup_bucket_test`: `SD_TEST_S3_ENDPOINT`,
//! `SD_TEST_S3_PLAIN_BUCKET` or `SD_TEST_S3_BUCKET`, and the access keys.
//! Without an endpoint it skips with a reason unless `SD_REQUIRE_S3` is set.
//! Keys are public test keys.

use std::{
	path::Path,
	sync::{Arc, Mutex},
	time::Duration,
};

use async_trait::async_trait;
use bytes::Bytes;
use futures::{future::BoxFuture, stream::BoxStream};

use sd_backup::{
	commit::find_root_version,
	drive::{CreateOptions, Drive},
	gc::{collect, GcOptions, GcOutcome, GcReport, RetentionPolicy},
	keys::{KeyProvider, MemKeyProvider},
	lease::{Lease, LeaseKind, LeaseTiming},
	store::{
		bucket::BucketStore, memory::SystemClock, BackupStore, CommitContext, CommitOutcome, Head,
		HeadRead, HeadTag, LeaseMeta, ObjectMeta, SlotWrite, StoreError, StoreInfo,
	},
	testing::FaultBucket,
	upload::{pipeline::read_file, source::FsSource, state::State, tree::Nodes, RunMode, Uploader},
};
use sd_backup_format::{
	ids::{DeviceId, DriveId, Epoch, Incarnation, ObjectName, Version},
	keys::Keyring,
	model::{DirEntry, RootRecord},
	object::name_of,
};
use sd_core::ops::backup::bucket::VolumeBucket;
use sd_core::volume::{CloudBackend, VolumeBackend};
use uuid::Uuid;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

struct Live {
	backend: Arc<CloudBackend>,
	prefix: String,
}

async fn live() -> Option<Live> {
	let Ok(endpoint) = std::env::var("SD_TEST_S3_ENDPOINT") else {
		let reason = "SD_TEST_S3_ENDPOINT is not set";
		if std::env::var_os("SD_REQUIRE_S3").is_some() {
			panic!("SD_REQUIRE_S3 is set but {reason}");
		}
		eprintln!("skipping: {reason}");
		return None;
	};
	let bucket = std::env::var("SD_TEST_S3_PLAIN_BUCKET")
		.or_else(|_| std::env::var("SD_TEST_S3_BUCKET"))
		.unwrap_or_else(|_| "spacedrive-test".into());
	let access = std::env::var("SD_TEST_S3_ACCESS_KEY").unwrap_or_else(|_| "test".into());
	let secret = std::env::var("SD_TEST_S3_SECRET_KEY").unwrap_or_else(|_| "test".into());
	let backend = CloudBackend::new_s3(&bucket, "us-east-1", &access, &secret, Some(endpoint))
		.await
		.expect("S3 backend");
	Some(Live {
		backend: Arc::new(backend),
		prefix: format!("backup-gc/{}", Uuid::now_v7().simple()),
	})
}

#[derive(Clone)]
struct Case {
	bucket: Arc<FaultBucket<VolumeBucket>>,
	store: Arc<dyn BackupStore>,
	keys: Arc<MemKeyProvider>,
	space: Uuid,
}

impl Case {
	async fn new(live: &Live, name: &str) -> Self {
		let bucket = Arc::new(FaultBucket::new(VolumeBucket::new(live.backend.clone())));
		let store: Arc<dyn BackupStore> = Arc::new(BucketStore::new(
			bucket.clone(),
			&format!("{}/{name}", live.prefix),
		));
		let keys = Arc::new(MemKeyProvider::new());
		keys.insert_device(
			DeviceId::new("studio").unwrap(),
			MemKeyProvider::test_device_keys("studio"),
		);
		let case = Self {
			bucket,
			store,
			keys,
			space: Uuid::now_v7(),
		};
		case.drive_on(case.store.clone())
			.create(CreateOptions::default())
			.await
			.unwrap();
		case
	}

	fn drive_id(&self) -> DriveId {
		DriveId::from_bytes(*self.space.as_bytes()).unwrap()
	}

	fn drive_on(&self, store: Arc<dyn BackupStore>) -> Drive {
		Drive::new(
			store,
			self.keys.clone(),
			*self.space.as_bytes(),
			Incarnation(1),
			DeviceId::new("studio").unwrap(),
		)
		.unwrap()
	}

	async fn ring(&self) -> Keyring {
		self.keys
			.keyring(&self.drive_id(), Incarnation(1))
			.await
			.unwrap()
			.unwrap()
	}

	async fn uploader(&self, root: &Path) -> Uploader {
		Uploader::new(
			self.drive_on(self.store.clone()),
			Arc::new(FsSource::new(root)),
			State::in_memory(self.ring().await).await.unwrap(),
		)
	}

	async fn gc(&self, options: &GcOptions) -> GcReport {
		collect(
			&self.drive_on(self.store.clone()),
			options,
			Arc::new(SystemClock),
		)
		.await
		.unwrap()
	}

	async fn head(&self) -> RootRecord {
		let head = self.store.read_head(Head::Root).await.unwrap().unwrap();
		find_root_version(
			&self.ring().await,
			self.drive_id(),
			Incarnation(1),
			&name_of(&head.bytes),
			&head.bytes,
			Version(1),
			1000,
		)
		.unwrap()
	}

	async fn manifest(&self, root: &RootRecord, file: &str) -> ObjectName {
		let ring = self.ring().await;
		let nodes = Nodes {
			store: self.store.as_ref(),
			keyring: &ring,
			drive: self.drive_id(),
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
				_ => None,
			})
			.unwrap()
	}

	async fn read(&self, file: &str) -> Vec<u8> {
		let head = self.head().await;
		let manifest = self.manifest(&head, file).await;
		read_file(
			self.store.as_ref(),
			&self.ring().await,
			self.drive_id(),
			&manifest,
		)
		.await
		.unwrap()
	}
}

fn options(keep_last: u32, lease: LeaseTiming) -> GcOptions {
	GcOptions {
		retain: RetentionPolicy {
			keep_last,
			keep_days: 0,
		},
		lease,
		..GcOptions::default()
	}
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

type Hook = Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>;

/// Runs a hook at the first root commit on top of a head and then answers
/// `Stale`, as if the writer stalled there and lost the race.
struct StallAtCommit {
	inner: Arc<dyn BackupStore>,
	hook: Mutex<Option<Hook>>,
}

#[async_trait]
impl BackupStore for StallAtCommit {
	fn info(&self) -> StoreInfo {
		self.inner.info()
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
			self.hook.lock().unwrap().take()
		} else {
			None
		};
		if let Some(hook) = hook {
			hook().await;
			return Ok(CommitOutcome::Stale { current: expected });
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
		self.inner.list_objects()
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

/// One runtime for every case, as in `backup_bucket_test`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_gc_on_s3() {
	let Some(live) = live().await else { return };
	assert!(live.backend.conditional_writes());
	history_past_retention_is_collected(&live).await;
	a_live_upload_lease_defers_collection(&live).await;
	a_collector_racing_a_long_commit_never_strands_it(&live).await;
}

async fn history_past_retention_is_collected(live: &Live) {
	let case = Case::new(live, "history").await;
	let dir = tempfile::tempdir().unwrap();
	let mut up = case.uploader(dir.path()).await;
	std::fs::write(dir.path().join("a.bin"), pattern(300_000, 1)).unwrap();
	up.run(RunMode::Reconcile).await.unwrap();
	let old = case.manifest(&case.head().await, "a.bin").await;
	std::fs::write(dir.path().join("a.bin"), pattern(300_001, 2)).unwrap();
	up.run(RunMode::Reconcile).await.unwrap();

	let young = case.gc(&options(1, LeaseTiming::default())).await;
	assert!(young.candidates > 0, "{young:?}");
	assert_eq!(young.deleted, 0, "nothing is past the grace window yet");

	case.bucket.age_matching("/objects/", 2 * DAY);
	let report = case.gc(&options(1, LeaseTiming::default())).await;
	assert_eq!(report.outcome, GcOutcome::Collected);
	assert!(report.deleted > 0, "{report:?}");
	assert!(!case.store.has_object(&old).await.unwrap());
	assert_eq!(case.read("a.bin").await, pattern(300_001, 2));
}

async fn a_live_upload_lease_defers_collection(live: &Live) {
	let case = Case::new(live, "deferred").await;
	let dir = tempfile::tempdir().unwrap();
	let mut up = case.uploader(dir.path()).await;
	std::fs::write(dir.path().join("a.bin"), pattern(300_000, 3)).unwrap();
	up.run(RunMode::Reconcile).await.unwrap();
	std::fs::write(dir.path().join("a.bin"), pattern(300_001, 4)).unwrap();
	up.run(RunMode::Reconcile).await.unwrap();
	case.bucket.age_matching("/objects/", 2 * DAY);

	let writer = Lease::take(
		case.store.clone(),
		LeaseKind::Write,
		LeaseTiming::default(),
		Arc::new(SystemClock),
	)
	.await
	.unwrap()
	.unwrap();
	let report = case.gc(&options(1, LeaseTiming::default())).await;
	assert_eq!(report.outcome, GcOutcome::Deferred);
	assert_eq!(report.deleted, 0);
	writer.release().await;
	let report = case.gc(&options(1, LeaseTiming::default())).await;
	assert_eq!(report.outcome, GcOutcome::Collected);
	assert!(report.deleted > 0);
}

/// The long-commit case on a real server: the writer reuses chunks only an
/// old root reaches, stalls past its lease before committing, and a
/// collector deletes them in the gap. The writer must notice and upload
/// them again. Leases here live seconds instead of an hour.
async fn a_collector_racing_a_long_commit_never_strands_it(live: &Live) {
	let case = Case::new(live, "long-commit").await;
	let dir = tempfile::tempdir().unwrap();
	let mut up = case.uploader(dir.path()).await;
	let a = pattern(3 << 20, 5);
	std::fs::write(dir.path().join("f.bin"), &a).unwrap();
	up.run(RunMode::Reconcile).await.unwrap();
	let a_manifest = case.manifest(&case.head().await, "f.bin").await;
	std::fs::write(dir.path().join("f.bin"), pattern((3 << 20) + 1, 6)).unwrap();
	up.run(RunMode::Reconcile).await.unwrap();
	case.bucket.age_matching("/objects/", 2 * DAY);

	let short = LeaseTiming::default()
		.with_renew_every(Duration::from_secs(600))
		.with_wait(Duration::from_secs(60), Duration::from_millis(200))
		.with_ttl(Duration::from_secs(8));
	let collector = case.clone();
	let seen: Arc<Mutex<Option<GcReport>>> = Arc::default();
	let seen_in_hook = seen.clone();
	let stalled = StallAtCommit {
		inner: case.store.clone(),
		hook: Mutex::new(Some(Box::new(move || {
			Box::pin(async move {
				tokio::time::sleep(short.ttl() + Duration::from_secs(1)).await;
				let report = collector.gc(&options(1, short)).await;
				*seen_in_hook.lock().unwrap() = Some(report);
			})
		}))),
	};
	up.drive.store = Arc::new(stalled);
	up.lease_timing = short;
	std::fs::write(dir.path().join("f.bin"), &a).unwrap();
	let report = up.run(RunMode::Reconcile).await.unwrap();
	assert!(report.committed);
	let collected = seen.lock().unwrap().take().unwrap();
	assert_eq!(collected.outcome, GcOutcome::Collected, "{collected:?}");
	assert!(collected.deleted > 0, "{collected:?}");
	assert!(!case.store.has_object(&a_manifest).await.unwrap());
	assert_eq!(case.read("f.bin").await, a);
}
