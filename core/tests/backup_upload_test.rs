//! A space backed up into an encrypted drive on a real S3-compatible
//! service, through the daemon's volume bridge.
//!
//! Uses the environment of `backup_bucket_test`: `SD_TEST_S3_ENDPOINT`,
//! `SD_TEST_S3_PLAIN_BUCKET` or `SD_TEST_S3_BUCKET`, and the access keys.
//! Without an endpoint it skips with a reason unless `SD_REQUIRE_S3` is set.
//! Keys are public test keys; nothing here is a real custody model.

use std::{path::Path, sync::Arc};

use sd_backup::{
	drive::{CreateOptions, Drive},
	keys::{KeyProvider, MemKeyProvider},
	store::{bucket::BucketStore, BackupStore, Head},
	testing::{FaultBucket, RecordingBucket},
	upload::{source::FsSource, state::State, RunMode, Uploader},
	BackupError,
};
use sd_backup_format::ids::{DeviceId, DriveId, Incarnation};
use sd_core::ops::backup::bucket::VolumeBucket;
use sd_core::volume::{CloudBackend, VolumeBackend};
use uuid::Uuid;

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
		prefix: format!("backup-upload/{}", Uuid::now_v7().simple()),
	})
}

type Recorded = Arc<RecordingBucket<FaultBucket<VolumeBucket>>>;

struct Case {
	bucket: Recorded,
	store: Arc<dyn BackupStore>,
	keys: Arc<MemKeyProvider>,
	space: Uuid,
}

impl Case {
	fn new(live: &Live, name: &str) -> Self {
		let bucket = Arc::new(RecordingBucket::new(FaultBucket::new(VolumeBucket::new(
			live.backend.clone(),
		))));
		let store: Arc<dyn BackupStore> = Arc::new(BucketStore::new(
			bucket.clone(),
			&format!("{}/{name}", live.prefix),
		));
		let keys = Arc::new(MemKeyProvider::new());
		keys.insert_device(
			DeviceId::new("studio").unwrap(),
			MemKeyProvider::test_device_keys("studio"),
		);
		Self {
			bucket,
			store,
			keys,
			space: Uuid::now_v7(),
		}
	}

	fn drive(&self) -> Drive {
		Drive::new(
			self.store.clone(),
			self.keys.clone(),
			*self.space.as_bytes(),
			Incarnation(1),
			DeviceId::new("studio").unwrap(),
		)
		.unwrap()
	}

	async fn uploader(&self, root: &Path) -> Uploader {
		let ring = self
			.keys
			.keyring(
				&DriveId::from_bytes(*self.space.as_bytes()).unwrap(),
				Incarnation(1),
			)
			.await
			.unwrap()
			.unwrap();
		Uploader::new(
			self.drive(),
			Arc::new(FsSource::new(root)),
			State::in_memory(ring).await.unwrap(),
		)
	}
}

/// One runtime for every case, as in `backup_bucket_test`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_upload_on_s3() {
	let Some(live) = live().await else { return };
	assert!(live.backend.conditional_writes());
	uploads_edits_and_stays_private(&live).await;
	same_holder_runs_race_without_loss(&live).await;
	a_store_ignoring_conditions_is_refused(&live).await;
}

async fn uploads_edits_and_stays_private(live: &Live) {
	let case = Case::new(live, "private");
	case.drive().create(CreateOptions::default()).await.unwrap();
	let dir = tempfile::tempdir().unwrap();
	let secret = b"plaintext that must never reach the bucket ".repeat(40_000);
	std::fs::write(dir.path().join("secret.txt"), &secret).unwrap();
	std::fs::create_dir(dir.path().join("docs")).unwrap();
	std::fs::write(dir.path().join("docs/notes.md"), b"first").unwrap();
	let mut up = case.uploader(dir.path()).await;
	let first = up.run(RunMode::Incremental).await.unwrap();
	assert!(first.committed);
	assert_eq!(first.root_version, 2);

	std::fs::write(dir.path().join("docs/notes.md"), b"second version").unwrap();
	std::fs::remove_file(dir.path().join("secret.txt")).unwrap();
	let second = up.run(RunMode::Reconcile).await.unwrap();
	assert!(second.committed);
	assert_eq!(second.root_version, 3);
	assert_eq!(second.files_deleted, 1);
	assert_eq!(second.counters.chunks_reused, 0);

	let hash = blake3::hash(&secret);
	assert!(!case
		.bucket
		.any_put_contains(b"plaintext that must never reach"));
	assert!(!case.bucket.any_put_contains(hash.as_bytes()));
	assert!(!case.bucket.any_put_contains(b"notes.md"));
	for request in case.bucket.requests() {
		assert!(!request.key.contains(hash.to_hex().as_str()));
	}
	assert!(case.store.read_head(Head::Root).await.unwrap().is_some());
}

async fn same_holder_runs_race_without_loss(live: &Live) {
	let case = Case::new(live, "race");
	case.drive().create(CreateOptions::default()).await.unwrap();
	let dir = tempfile::tempdir().unwrap();
	std::fs::write(dir.path().join("a.txt"), b"base").unwrap();
	let mut ua = case.uploader(dir.path()).await;
	let mut ub = case.uploader(dir.path()).await;
	assert!(ua.run(RunMode::Incremental).await.unwrap().committed);
	assert!(!ub.run(RunMode::Incremental).await.unwrap().committed);
	for round in 0..5 {
		std::fs::write(
			dir.path().join(format!("r{round}.txt")),
			format!("round {round}"),
		)
		.unwrap();
		// Two runs of the same holder see the same new file and race to
		// commit it. Both succeed and neither leaves a conflict copy,
		// because the bytes are the same.
		let (ra, rb) = tokio::join!(ua.run(RunMode::Reconcile), ub.run(RunMode::Reconcile));
		let (ra, rb) = (ra.unwrap(), rb.unwrap());
		assert!(ra.committed || rb.committed);
		assert!(ra.conflicts.is_empty() && rb.conflicts.is_empty());
	}
}

async fn a_store_ignoring_conditions_is_refused(live: &Live) {
	let case = Case::new(live, "unconditional");
	case.bucket.inner().ignore_conditions();
	let err = case
		.drive()
		.create(CreateOptions::default())
		.await
		.unwrap_err();
	assert!(matches!(err, BackupError::Store(_)), "{err}");
	assert!(case.store.read_head(Head::Root).await.unwrap().is_none());
	assert!(case
		.store
		.read_head(Head::DeviceList)
		.await
		.unwrap()
		.is_none());
}
