//! The test harness proves what it claims: each wrapper produces the failure
//! it names, and the store reacts the way the engine relies on.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::TryStreamExt;
use sd_backup::store::bucket::{BucketError, BucketStore, PutCondition};
use sd_backup::store::memory::{Clock, MemBucket};
use sd_backup::store::{BackupStore, CommitContext, CommitOutcome, Head, ProbeStep, StoreError};
use sd_backup::testing::{unique_prefix, FakeClock, Fault, FaultBucket, Op, RecordingBucket};
use sd_backup_format::object::name_of;

#[tokio::test]
async fn ignoring_conditions_fails_the_probe_at_the_second_create() {
	let bucket = FaultBucket::new(MemBucket::new());
	bucket.ignore_conditions();
	let store = BucketStore::new(bucket, &unique_prefix("ignore"));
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
	assert!(
		store.bucket().inner().keys().is_empty(),
		"probe object left behind"
	);
}

#[tokio::test]
async fn an_error_at_the_wrong_tag_step_still_cleans_up() {
	let bucket = FaultBucket::new(MemBucket::new());
	bucket.fault_nth(
		Op::Put,
		2,
		Fault::Fail(BucketError::Other("injected".into())),
	);
	let store = BucketStore::new(bucket, &unique_prefix("step3"));
	let refused = store.probe().await;
	assert!(
		matches!(
			refused,
			Err(StoreError::ProbeFailed {
				step: ProbeStep::RefuseWrongTag,
				..
			})
		),
		"{refused:?}"
	);
	assert!(store.bucket().inner().keys().is_empty());
}

#[tokio::test]
async fn the_probe_sends_exactly_its_five_steps() {
	let store = BucketStore::new(RecordingBucket::new(MemBucket::new()), "drive");
	store.probe().await.unwrap();
	let puts = store.bucket().puts_to("drive/probe/");
	assert_eq!(puts.len(), 3 + 1, "{puts:?}");
	assert_eq!(puts[0].condition, Some(PutCondition::Absent));
	assert_eq!(puts[1].condition, Some(PutCondition::Absent));
	assert!(matches!(puts[2].condition, Some(PutCondition::Matches(_))));
	assert!(matches!(puts[3].condition, Some(PutCondition::Matches(_))));
	assert_ne!(puts[2].condition, puts[3].condition);
	let requests = store.bucket().requests();
	assert!(requests.iter().all(|r| r.key.starts_with("drive/probe/")));
	assert!(requests.iter().any(|r| r.op == Op::Delete));
	assert!(store.bucket().inner().keys().is_empty());
}

#[tokio::test]
async fn a_lost_commit_response_is_an_error_not_an_outcome() {
	let bucket = FaultBucket::new(MemBucket::new());
	bucket.fault_matching(Op::Put, "head/root", Fault::DropResponse);
	let store = BucketStore::new(bucket, "drive");
	let result = store
		.commit_head(
			Head::Root,
			Bytes::from_static(b"root 1"),
			None,
			CommitContext::default(),
		)
		.await;
	assert!(
		result.is_err(),
		"a lost response must not read as Committed or Stale: {result:?}"
	);
	store.bucket().clear_faults();
	let head = store.read_head(Head::Root).await.unwrap().unwrap();
	assert_eq!(
		head.bytes, "root 1",
		"the write landed although the caller saw an error"
	);
}

#[tokio::test]
async fn ages_can_be_hidden_or_shifted() {
	let clock = Arc::new(FakeClock::default());
	let bucket = FaultBucket::new(MemBucket::with_clock(clock.clone()));
	let store = BucketStore::new(bucket, "drive");
	let body = Bytes::from_static(b"object");
	store.put_object(&name_of(&body), body).await.unwrap();
	let written = clock.now();

	clock.advance(Duration::from_secs(60));
	let listed: Vec<_> = store.list_objects().try_collect().await.unwrap();
	assert_eq!(listed[0].created, written);

	store.bucket().age_by(Duration::from_secs(25 * 3600));
	let listed: Vec<_> = store.list_objects().try_collect().await.unwrap();
	assert_eq!(listed[0].created, written - Duration::from_secs(25 * 3600));

	store.bucket().hide_ages();
	let hidden: Result<Vec<_>, _> = store.list_objects().try_collect().await;
	assert!(matches!(hidden, Err(StoreError::NoObjectAge)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn races_under_latency_still_have_one_winner() {
	let bucket = FaultBucket::new(MemBucket::new());
	bucket.latency(Duration::from_micros(0), Duration::from_millis(3));
	let store = Arc::new(BucketStore::new(bucket, "drive"));
	let tasks: Vec<_> = (0..4)
		.map(|i| {
			let store = store.clone();
			tokio::spawn(async move {
				store
					.commit_head(
						Head::DeviceList,
						Bytes::from(format!("list {i}")),
						None,
						CommitContext::default(),
					)
					.await
					.unwrap()
			})
		})
		.collect();
	let mut committed = 0;
	for task in tasks {
		if matches!(task.await.unwrap(), CommitOutcome::Committed { .. }) {
			committed += 1;
		}
	}
	assert_eq!(committed, 1);
	assert!(store.bucket().calls(Op::Put) >= 4);
}

#[tokio::test]
async fn unique_prefixes_keep_tests_apart() {
	let shared = Arc::new(MemBucket::new());
	let a = BucketStore::new(shared.clone(), &unique_prefix("isolation"));
	let b = BucketStore::new(shared.clone(), &unique_prefix("isolation"));
	let body = Bytes::from_static(b"only in a");
	a.put_object(&name_of(&body), body.clone()).await.unwrap();
	a.commit_head(Head::Root, body, None, CommitContext::default())
		.await
		.unwrap();
	assert!(b.read_head(Head::Root).await.unwrap().is_none());
	let listed: Vec<_> = b.list_objects().try_collect().await.unwrap();
	assert!(listed.is_empty());
}

#[tokio::test]
async fn listings_wait_out_injected_latency() {
	let bucket = FaultBucket::new(MemBucket::new());
	bucket.latency(Duration::from_millis(40), Duration::from_millis(40));
	let store = BucketStore::new(bucket, "drive");
	let started = std::time::Instant::now();
	let listed: Vec<_> = store.list_objects().try_collect().await.unwrap();
	assert!(listed.is_empty());
	assert!(started.elapsed() >= Duration::from_millis(40));
}
