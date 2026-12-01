//! Restore against a real S3-compatible service: a drive committed into the
//! bucket reads back, restores into a new directory and refuses a rolled
//! back head, on whichever server the environment names.
//!
//! Uses the same environment as `backup_bucket_test`. Without an endpoint
//! the test skips with a reason, unless `SD_REQUIRE_S3` is set.

use std::path::PathBuf;
use std::sync::Arc;

use sd_backup::restore::{
	open_reader, restore_to_directory, DirectoryRestore, DriveContext, DriveReader, FileCheckpoint,
	ReadError, ReaderDeps, RestoreOptions, RootSelector,
};
use sd_backup::store::bucket::BucketStore;
use sd_backup::testing::chain::{LinearChain, StaticKeys};
use sd_backup::testing::fixture::{DriveFixture, TestDevice};
use sd_core::ops::backup::bucket::VolumeBucket;
use sd_core::volume::CloudBackend;
use uuid::Uuid;

async fn live_store() -> Option<Arc<BucketStore<VolumeBucket>>> {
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
	let prefix = PathBuf::from("restore")
		.join(Uuid::now_v7().simple().to_string())
		.to_string_lossy()
		.into_owned();
	Some(Arc::new(BucketStore::new(
		VolumeBucket::new(Arc::new(backend)),
		&prefix,
	)))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_drive_on_s3_restores_and_refuses_rollback() {
	let Some(store) = live_store().await else {
		return;
	};
	let alice = TestDevice::new("alice");
	let mut fixture = DriveFixture::create(store.clone(), "live-restore", &[&alice]).await;
	let big: Vec<u8> = (0..9 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
	fixture.write("media/clip.bin", big.clone()).await;
	fixture.write("notes.md", "first").await;
	fixture.symlink("latest", "notes.md");
	let first = fixture.commit_root(&alice).await;
	fixture.write("notes.md", "second").await;
	fixture.commit_root(&alice).await;

	let checkpoints = tempfile::tempdir().unwrap();
	let deps = ReaderDeps {
		store: store.clone(),
		keys: Arc::new(StaticKeys(fixture.keyring())),
		membership: Arc::new(LinearChain {
			store: store.clone(),
			keys: Arc::new(StaticKeys(fixture.keyring())),
		}),
		checkpoint: Arc::new(FileCheckpoint::new(checkpoints.path())),
		hash_index: None,
	};
	let cx = DriveContext {
		drive: fixture.drive,
		incarnation: fixture.incarnation,
	};
	let reader = open_reader(&deps, &cx, RootSelector::Head).await.unwrap();
	assert_eq!(
		reader.read_range("notes.md", 0..64).await.unwrap(),
		"second".as_bytes()
	);
	let offset = 5 * 1024 * 1024 + 3;
	assert_eq!(
		reader
			.read_range("media/clip.bin", offset..offset + 4)
			.await
			.unwrap(),
		big[offset as usize..offset as usize + 4]
	);

	let target = tempfile::tempdir().unwrap();
	let request = DirectoryRestore {
		path: None,
		file_version: None,
		target: target.path().to_path_buf(),
	};
	let report = restore_to_directory(&deps, &reader, &request, &RestoreOptions::default())
		.await
		.unwrap();
	assert!(report.failed.is_empty(), "{:?}", report.failed);
	assert_eq!(
		std::fs::read(target.path().join("media/clip.bin")).unwrap(),
		big
	);
	#[cfg(unix)]
	assert_eq!(
		std::fs::read_link(target.path().join("latest")).unwrap(),
		std::path::Path::new("notes.md")
	);

	let old = open_reader(&deps, &cx, RootSelector::Version(first.version))
		.await
		.unwrap();
	assert_eq!(
		old.read_range("notes.md", 0..64).await.unwrap(),
		"first".as_bytes()
	);

	fixture.serve_root_head(first.bytes.clone()).await;
	assert!(matches!(
		open_reader(&deps, &cx, RootSelector::Head).await,
		Err(ReadError::Rollback { .. })
	));
}
