//! The backup bucket store against a real S3-compatible service.
//!
//! Uses the same environment as `bucket_conditional_writes_test`:
//! `SD_TEST_S3_ENDPOINT` and `SD_TEST_S3_BUCKET`, with `SD_TEST_S3_ACCESS_KEY`
//! and `SD_TEST_S3_SECRET_KEY` when the service checks credentials. When
//! `SD_TEST_S3_PLAIN_BUCKET` names an unversioned bucket it is used instead,
//! since delete markers in a versioned bucket would show up in later
//! listings. Without an endpoint the test skips with a reason, unless
//! `SD_REQUIRE_S3` is set, in which case it fails.
//!
//! `SD_BACKUP_RACE_ITERATIONS` sets how many same-holder races run (25 by
//! default). Each run writes under its own prefix.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use futures::TryStreamExt;
use sd_backup::store::bucket::{BucketStore, ObjectBucket};
use sd_backup::store::{BackupStore, CommitContext, CommitOutcome, Head, ProbeStep, StoreError};
use sd_backup::testing::{FaultBucket, RecordingBucket};
use sd_backup_format::object::name_of;
use sd_core::ops::backup::bucket::VolumeBucket;
use sd_core::volume::{CloudBackend, VolumeBackend};
use uuid::Uuid;

struct Live {
	backend: Arc<CloudBackend>,
	prefix: String,
}

impl Live {
	/// A fresh store under its own sub-prefix, so cases never see each
	/// other's heads.
	fn store(&self, case: &str) -> BucketStore<VolumeBucket> {
		BucketStore::new(
			VolumeBucket::new(self.backend.clone()),
			&format!("{}/{case}", self.prefix),
		)
	}
}

/// The test bucket, or `None` with the reason printed when none is set.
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
	let prefix = PathBuf::from("backup")
		.join(Uuid::now_v7().simple().to_string())
		.to_string_lossy()
		.into_owned();
	Some(Live {
		backend: Arc::new(backend),
		prefix,
	})
}

/// One runtime for every case: OpenDAL shares one HTTP client across the
/// process, and a pooled connection from a runtime a finished test dropped
/// fails the next test's first request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_store_on_s3() {
	let Some(live) = live().await else { return };
	assert!(live.backend.conditional_writes());
	the_probe_passes(&live).await;
	the_first_commit_has_one_winner(&live).await;
	same_holder_commits_have_one_winner(&live).await;
	listings_report_a_creation_time(&live).await;
	put_object_is_idempotent(&live).await;
	a_server_that_ignores_conditions_is_refused(&live).await;
	the_probe_writes_only_under_probe(&live).await;
}

/// The probe must catch a service that accepts the condition headers and
/// ignores them. A real server enforces them, so the fault wrapper plays
/// that service on top of it.
async fn a_server_that_ignores_conditions_is_refused(live: &Live) {
	let bucket = FaultBucket::new(VolumeBucket::new(live.backend.clone()));
	bucket.ignore_conditions();
	let prefix = format!("{}/ignores-conditions", live.prefix);
	let store = BucketStore::new(bucket, &prefix);
	let refused = store.probe().await;
	assert!(
		matches!(
			refused,
			Err(StoreError::ProbeFailed {
				step: ProbeStep::RefuseSecondCreate,
				..
			})
		),
		"{refused:?}"
	);
	let left: Vec<_> = store
		.bucket()
		.list(&format!("{prefix}/"))
		.try_collect()
		.await
		.unwrap();
	assert!(left.is_empty(), "the refused probe left {left:?} behind");
}

async fn the_probe_writes_only_under_probe(live: &Live) {
	let prefix = format!("{}/recorded", live.prefix);
	let store = BucketStore::new(
		RecordingBucket::new(VolumeBucket::new(live.backend.clone())),
		&prefix,
	);
	store.probe().await.unwrap();
	let probe = format!("{prefix}/probe/");
	let requests = store.bucket().requests();
	assert!(
		requests.iter().all(|r| r.key.starts_with(&probe)),
		"{requests:?}"
	);
	assert_eq!(store.bucket().puts_to(&probe).len(), 4);
}

async fn the_probe_passes(live: &Live) {
	let store = live.store("probe");
	let info = store.probe().await.expect("a conforming service passes");
	assert!(info.ranged_reads, "S3 serves ranged reads");
	let left: Vec<_> = store
		.bucket()
		.list(&format!("{}/probe/", live.prefix))
		.try_collect()
		.await
		.unwrap();
	assert!(left.is_empty(), "the probe left {left:?} behind");
}

async fn the_first_commit_has_one_winner(live: &Live) {
	let store = Arc::new(live.store("first-commit"));
	let tasks: Vec<_> = (0..2)
		.map(|i| {
			let store = store.clone();
			tokio::spawn(async move {
				store
					.commit_head(
						Head::Root,
						Bytes::from(format!("root {i}")),
						None,
						CommitContext::default(),
					)
					.await
					.expect("commit")
			})
		})
		.collect();
	let mut committed = 0;
	for task in tasks {
		match task.await.unwrap() {
			CommitOutcome::Committed { .. } => committed += 1,
			CommitOutcome::Stale { current } => assert!(current.is_some()),
		}
	}
	assert_eq!(committed, 1, "exactly one first commit lands");
}

async fn same_holder_commits_have_one_winner(live: &Live) {
	let iterations: usize = std::env::var("SD_BACKUP_RACE_ITERATIONS")
		.ok()
		.and_then(|n| n.parse().ok())
		.unwrap_or(25);
	let store = Arc::new(live.store("same-holder"));
	let CommitOutcome::Committed { mut tag } = store
		.commit_head(
			Head::Root,
			Bytes::from_static(b"genesis"),
			None,
			CommitContext::default(),
		)
		.await
		.unwrap()
	else {
		panic!("first commit on an empty prefix");
	};

	for round in 0..iterations {
		let tasks: Vec<_> = (0..2)
			.map(|i| {
				let store = store.clone();
				let tag = tag.clone();
				tokio::spawn(async move {
					tokio::time::sleep(Duration::from_millis((round as u64 * 7 + i * 3) % 5)).await;
					let body = Bytes::from(format!("round {round} writer {i}"));
					let outcome = store
						.commit_head(
							Head::Root,
							body.clone(),
							Some(tag),
							CommitContext::default(),
						)
						.await
						.expect("commit");
					(body, outcome)
				})
			})
			.collect();

		let mut winner = None;
		let mut stale = None;
		for task in tasks {
			match task.await.unwrap() {
				(body, CommitOutcome::Committed { tag }) => {
					assert!(winner.is_none(), "round {round}: two writers committed");
					winner = Some((body, tag));
				}
				(_, CommitOutcome::Stale { current }) => stale = Some(current),
			}
		}
		let (body, won) = winner.expect("one writer commits");
		assert_eq!(
			stale.expect("one writer is stale").as_ref(),
			Some(&won),
			"round {round}"
		);

		let read = store.read_head(Head::Root).await.unwrap().expect("head");
		assert_eq!(read.bytes, body);
		match store
			.commit_head(
				Head::Root,
				Bytes::from(format!("round {round} retry")),
				Some(read.tag),
				CommitContext::default(),
			)
			.await
			.unwrap()
		{
			CommitOutcome::Committed { tag: next } => tag = next,
			outcome => panic!("round {round}: retry on a fresh read was {outcome:?}"),
		}
	}
}

async fn listings_report_a_creation_time(live: &Live) {
	let store = live.store("listing");
	let before = SystemTime::now() - Duration::from_secs(300);
	let mut names = Vec::new();
	for i in 0..3u8 {
		let bytes = Bytes::from(vec![i; 64]);
		let name = name_of(&bytes);
		store.put_object(&name, bytes).await.unwrap();
		names.push(name);
	}
	let listed: Vec<_> = store.list_objects().try_collect().await.expect("listing");
	assert_eq!(listed.len(), names.len());
	for meta in &listed {
		assert!(names.contains(&meta.name));
		assert_eq!(meta.size, 64);
		assert!(meta.created > before, "creation time {:?}", meta.created);
	}

	let flat: Vec<_> = live
		.backend
		.list_flat(&PathBuf::from(format!("{}/listing", live.prefix)))
		.try_collect()
		.await
		.unwrap();
	assert_eq!(flat.len(), names.len());
	assert!(flat.iter().all(|entry| entry.created.is_some()));
	assert!(flat.iter().all(|entry| entry
		.key
		.starts_with(&format!("{}/listing/objects/", live.prefix))));
}

async fn put_object_is_idempotent(live: &Live) {
	let store = live.store("idempotent");
	let bytes = Bytes::from_static(b"sealed object body");
	let name = name_of(&bytes);
	store.put_object(&name, bytes.clone()).await.unwrap();
	store.put_object(&name, bytes.clone()).await.unwrap();
	assert!(store.has_object(&name).await.unwrap());
	assert_eq!(store.get_object(&name, None).await.unwrap(), bytes);
	assert_eq!(store.get_object(&name, Some(0..6)).await.unwrap(), "sealed");
	store.delete_object(&name).await.unwrap();
	assert!(!store.has_object(&name).await.unwrap());
}
