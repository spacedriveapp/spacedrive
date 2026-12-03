use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{BoxStream, TryStreamExt};

use sd_backup_format::entropy::{random, OsEntropy};
use sd_backup_format::ids::{DeviceId, Epoch, Incarnation, ObjectName};
use sd_backup_format::object::name_of;

use super::bucket::{BucketEntry, BucketError, BucketStore, ObjectBucket, PutCondition};
use super::memory::{Clock, ManualClock, MemBucket};
use super::{
	BackupStore, CommitContext, CommitOutcome, Head, HeadTag, ProbeStep, SlotWrite, StoreError,
};

const PREFIX: &str = "drives/test";

fn store() -> BucketStore<MemBucket> {
	BucketStore::new(MemBucket::new(), PREFIX)
}

fn probe_keys(bucket: &MemBucket) -> Vec<String> {
	bucket
		.keys()
		.into_iter()
		.filter(|key| key.contains("/probe/"))
		.collect()
}

/// A bucket that claims conditional writes and then ignores them, which is
/// what the probe exists to catch.
struct IgnoresConditions(MemBucket);

#[async_trait]
impl ObjectBucket for IgnoresConditions {
	async fn put(&self, key: &str, bytes: Bytes, _: PutCondition) -> Result<String, BucketError> {
		self.0.put(key, bytes, PutCondition::Unconditional).await
	}
	async fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Bytes, BucketError> {
		self.0.get(key, range).await
	}
	async fn etag(&self, key: &str) -> Result<Option<String>, BucketError> {
		self.0.etag(key).await
	}
	async fn delete(&self, key: &str) -> Result<(), BucketError> {
		self.0.delete(key).await
	}
	fn list(&self, prefix: &str) -> BoxStream<'_, Result<BucketEntry, BucketError>> {
		self.0.list(prefix)
	}
	fn conditional_writes(&self) -> bool {
		true
	}
}

/// A bucket whose `fail_at`th PUT (counting from 1) errors out.
struct FailsPut {
	inner: MemBucket,
	fail_at: usize,
	puts: AtomicUsize,
}

#[async_trait]
impl ObjectBucket for FailsPut {
	async fn put(&self, key: &str, bytes: Bytes, c: PutCondition) -> Result<String, BucketError> {
		if self.puts.fetch_add(1, Ordering::SeqCst) + 1 == self.fail_at {
			return Err(BucketError::Other("injected failure".into()));
		}
		self.inner.put(key, bytes, c).await
	}
	async fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Bytes, BucketError> {
		self.inner.get(key, range).await
	}
	async fn etag(&self, key: &str) -> Result<Option<String>, BucketError> {
		self.inner.etag(key).await
	}
	async fn delete(&self, key: &str) -> Result<(), BucketError> {
		self.inner.delete(key).await
	}
	fn list(&self, prefix: &str) -> BoxStream<'_, Result<BucketEntry, BucketError>> {
		self.inner.list(prefix)
	}
	fn conditional_writes(&self) -> bool {
		true
	}
}

/// A bucket that does not even claim conditional writes.
struct NoClaim(MemBucket);

#[async_trait]
impl ObjectBucket for NoClaim {
	async fn put(&self, key: &str, bytes: Bytes, c: PutCondition) -> Result<String, BucketError> {
		self.0.put(key, bytes, c).await
	}
	async fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Bytes, BucketError> {
		self.0.get(key, range).await
	}
	async fn etag(&self, key: &str) -> Result<Option<String>, BucketError> {
		self.0.etag(key).await
	}
	async fn delete(&self, key: &str) -> Result<(), BucketError> {
		self.0.delete(key).await
	}
	fn list(&self, prefix: &str) -> BoxStream<'_, Result<BucketEntry, BucketError>> {
		self.0.list(prefix)
	}
	fn conditional_writes(&self) -> bool {
		false
	}
}

#[tokio::test]
async fn probe_passes_on_a_conforming_bucket() {
	let store = store();
	assert!(!store.info().ranged_reads);
	let info = store.probe().await.expect("probe");
	assert!(info.ranged_reads);
	assert_eq!(info.spec_version, 1);
	assert!(
		store.bucket().keys().is_empty(),
		"the probe left keys behind"
	);
}

#[tokio::test]
async fn probe_refuses_a_bucket_that_does_not_claim_conditions() {
	let store = BucketStore::new(NoClaim(MemBucket::new()), PREFIX);
	let err = store.probe().await.unwrap_err();
	assert!(matches!(
		err,
		StoreError::ProbeFailed {
			step: ProbeStep::Capability,
			..
		}
	));
	assert!(store.bucket().0.keys().is_empty());
}

#[tokio::test]
async fn probe_refuses_a_bucket_that_ignores_conditions() {
	let store = BucketStore::new(IgnoresConditions(MemBucket::new()), PREFIX);
	let err = store.probe().await.unwrap_err();
	assert!(
		matches!(
			err,
			StoreError::ProbeFailed {
				step: ProbeStep::RefuseSecondCreate,
				..
			}
		),
		"got {err:?}"
	);
	assert!(err.to_string().contains("refuse a second create"));
	assert!(probe_keys(&store.bucket().0).is_empty());
}

#[tokio::test]
async fn probe_cleans_up_after_an_error_at_step_three() {
	let store = BucketStore::new(
		FailsPut {
			inner: MemBucket::new(),
			fail_at: 3,
			puts: AtomicUsize::new(0),
		},
		PREFIX,
	);
	let err = store.probe().await.unwrap_err();
	assert!(
		matches!(
			err,
			StoreError::ProbeFailed {
				step: ProbeStep::RefuseWrongTag,
				..
			}
		),
		"got {err:?}"
	);
	assert!(store.bucket().inner.keys().is_empty());
}

/// Race rounds: `default`, or `SD_BACKUP_RACE_ITERATIONS` when the nightly
/// soak job sets it.
fn race_rounds(default: usize) -> usize {
	std::env::var("SD_BACKUP_RACE_ITERATIONS")
		.ok()
		.and_then(|n| n.parse().ok())
		.unwrap_or(default)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_commit_race_has_one_winner() {
	for _ in 0..race_rounds(50) {
		let store = Arc::new(store());
		let tasks: Vec<_> = (0..2)
			.map(|i| {
				let store = store.clone();
				tokio::spawn(async move {
					jitter().await;
					store
						.commit_head(
							Head::Root,
							Bytes::from(format!("root {i}")),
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
			match task.await.unwrap() {
				CommitOutcome::Committed { .. } => committed += 1,
				CommitOutcome::Stale { current } => assert!(current.is_some()),
			}
		}
		assert_eq!(committed, 1);
	}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn same_holder_race_has_one_winner_and_the_loser_commits_next() {
	let store = Arc::new(store());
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
		panic!("first commit on an empty store");
	};

	for round in 0..race_rounds(200) {
		let tasks: Vec<_> = (0..2)
			.map(|i| {
				let store = store.clone();
				let tag = tag.clone();
				tokio::spawn(async move {
					jitter().await;
					let body = Bytes::from(format!("round {round} writer {i}"));
					(
						body.clone(),
						store
							.commit_head(Head::Root, body, Some(tag), CommitContext::default())
							.await
							.unwrap(),
					)
				})
			})
			.collect();

		let mut winner: Option<(Bytes, HeadTag)> = None;
		let mut loser: Option<Option<HeadTag>> = None;
		for task in tasks {
			match task.await.unwrap() {
				(body, CommitOutcome::Committed { tag }) => {
					assert!(winner.is_none(), "round {round}: two writers committed");
					winner = Some((body, tag));
				}
				(_, CommitOutcome::Stale { current }) => loser = Some(current),
			}
		}
		let (body, won) = winner.expect("one writer commits");
		let current = loser.expect("one writer is stale");
		assert_eq!(current.as_ref(), Some(&won));

		let read = store.read_head(Head::Root).await.unwrap().unwrap();
		assert_eq!(read.bytes, body);
		assert_eq!(read.tag, won);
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
			stale => panic!("round {round}: retry on a fresh read was {stale:?}"),
		}
	}
}

#[tokio::test]
async fn heads_are_independent() {
	let store = store();
	assert!(store.read_head(Head::Root).await.unwrap().is_none());
	store
		.commit_head(
			Head::DeviceList,
			Bytes::from_static(b"devices"),
			None,
			CommitContext::default(),
		)
		.await
		.unwrap();
	assert!(store.read_head(Head::Root).await.unwrap().is_none());
	let stale = store
		.commit_head(
			Head::DeviceList,
			Bytes::from_static(b"other"),
			Some(HeadTag("\"nope\"".into())),
			CommitContext::default(),
		)
		.await
		.unwrap();
	assert!(matches!(stale, CommitOutcome::Stale { current: Some(_) }));
}

#[tokio::test]
async fn put_object_is_idempotent_and_refuses_a_foreign_body() {
	let store = store();
	let bytes = Bytes::from_static(b"sealed chunk");
	let name = name_of(&bytes);
	store.put_object(&name, bytes.clone()).await.unwrap();
	store.put_object(&name, bytes.clone()).await.unwrap();
	assert_eq!(store.get_object(&name, None).await.unwrap(), bytes);
	assert_eq!(store.get_object(&name, Some(0..6)).await.unwrap(), "sealed");

	// An object planted under a name it does not hash to.
	let planted = name_of(b"something else");
	store
		.bucket()
		.put(
			&format!("{PREFIX}/objects/{planted}"),
			Bytes::from_static(b"not the right body"),
			PutCondition::Unconditional,
		)
		.await
		.unwrap();
	let err = store
		.put_object(&planted, Bytes::from_static(b"something else"))
		.await
		.unwrap_err();
	assert!(matches!(err, StoreError::NameMismatch), "got {err:?}");
	assert!(!err.to_string().contains(&planted.to_string()));
}

#[tokio::test]
async fn missing_object_is_not_found() {
	let err = store()
		.get_object(&name_of(b"absent"), None)
		.await
		.unwrap_err();
	assert!(matches!(err, StoreError::NotFound));
}

#[tokio::test]
async fn have_objects_answers_in_input_order() {
	let store = store();
	let names: Vec<ObjectName> = (0..40u8).map(|i| name_of(&[i])).collect();
	for (i, name) in names.iter().enumerate() {
		if i % 3 == 0 {
			store
				.put_object(name, Bytes::from(vec![i as u8]))
				.await
				.unwrap();
		}
	}
	let have = store.have_objects(&names).await.unwrap();
	let expected: Vec<bool> = (0..40).map(|i| i % 3 == 0).collect();
	assert_eq!(have, expected);
	assert!(store.has_object(&names[0]).await.unwrap());
	assert!(!store.has_object(&names[1]).await.unwrap());
}

#[tokio::test]
async fn list_objects_reports_ages_and_skips_foreign_keys() {
	let clock = Arc::new(ManualClock::default());
	let store = BucketStore::new(MemBucket::with_clock(clock.clone()), PREFIX);
	let first = Bytes::from_static(b"first");
	let second = Bytes::from_static(b"second");
	let t0 = clock.now();
	store
		.put_object(&name_of(&first), first.clone())
		.await
		.unwrap();
	clock.advance(Duration::from_secs(3600));
	store
		.put_object(&name_of(&second), second.clone())
		.await
		.unwrap();
	store
		.bucket()
		.put(
			&format!("{PREFIX}/objects/not-a-name"),
			Bytes::new(),
			PutCondition::Unconditional,
		)
		.await
		.unwrap();
	store
		.commit_head(
			Head::Root,
			Bytes::from_static(b"head"),
			None,
			CommitContext::default(),
		)
		.await
		.unwrap();

	let mut listed: Vec<_> = store.list_objects().try_collect().await.unwrap();
	listed.sort_by_key(|meta| meta.created);
	assert_eq!(listed.len(), 2);
	assert_eq!(listed[0].name, name_of(&first));
	assert_eq!(listed[0].size, 5);
	assert_eq!(listed[0].created, t0);
	assert_eq!(listed[1].name, name_of(&second));
	assert_eq!(listed[1].created, t0 + Duration::from_secs(3600));

	store.delete_object(&name_of(&first)).await.unwrap();
	let listed: Vec<_> = store.list_objects().try_collect().await.unwrap();
	assert_eq!(listed.len(), 1);
}

#[tokio::test]
async fn list_objects_without_ages_is_refused() {
	let store = BucketStore::new(MemBucket::new().without_creation_time(), PREFIX);
	let bytes = Bytes::from_static(b"object");
	store.put_object(&name_of(&bytes), bytes).await.unwrap();
	let err = store
		.list_objects()
		.try_collect::<Vec<_>>()
		.await
		.unwrap_err();
	assert!(matches!(err, StoreError::NoObjectAge));
}

#[tokio::test]
async fn a_wrapped_key_slot_is_written_once() {
	let store = store();
	let device = DeviceId::new("device-a").unwrap();
	let first = Bytes::from_static(b"first");
	assert_eq!(
		store
			.create_wrapped_key(Incarnation(1), &device, Epoch(2), first.clone())
			.await
			.unwrap(),
		SlotWrite::Created
	);
	let second = store
		.create_wrapped_key(
			Incarnation(1),
			&device,
			Epoch(2),
			Bytes::from_static(b"second"),
		)
		.await
		.unwrap();
	assert_eq!(second, SlotWrite::Taken(first.clone()));
	assert!(!second.holds(b"second"));
	// A retry of the write that landed is recognised as that write.
	assert!(store
		.create_wrapped_key(Incarnation(1), &device, Epoch(2), first.clone())
		.await
		.unwrap()
		.holds(&first));
	assert_eq!(
		store
			.get_wrapped_key(Incarnation(1), &device, Epoch(2))
			.await
			.unwrap(),
		Some(first)
	);
}

#[tokio::test]
async fn keys_and_recovery_are_scoped_by_incarnation() {
	let store = store();
	let device = DeviceId::new("device-a").unwrap();
	store
		.create_wrapped_key(
			Incarnation(1),
			&device,
			Epoch(1),
			Bytes::from_static(b"old"),
		)
		.await
		.unwrap();
	store
		.create_wrapped_key(
			Incarnation(2),
			&device,
			Epoch(1),
			Bytes::from_static(b"new"),
		)
		.await
		.unwrap();
	assert_eq!(
		store
			.get_wrapped_key(Incarnation(1), &device, Epoch(1))
			.await
			.unwrap()
			.unwrap(),
		"old"
	);
	assert_eq!(
		store
			.get_wrapped_key(Incarnation(2), &device, Epoch(1))
			.await
			.unwrap()
			.unwrap(),
		"new"
	);
	assert!(store
		.get_wrapped_key(Incarnation(3), &device, Epoch(1))
		.await
		.unwrap()
		.is_none());

	store
		.put_recovery(Incarnation(1), "primary", Bytes::from_static(b"r1"))
		.await
		.unwrap();
	store
		.put_recovery(Incarnation(2), "primary", Bytes::from_static(b"r2"))
		.await
		.unwrap();
	assert!(store
		.put_recovery(Incarnation(2), "../escape", Bytes::new())
		.await
		.is_err());

	let keys = store.bucket().keys();
	for expected in [
		"drives/test/keys/1/device-a/1",
		"drives/test/keys/2/device-a/1",
		"drives/test/recovery/1/primary",
		"drives/test/recovery/2/primary",
	] {
		assert!(
			keys.iter().any(|k| k == expected),
			"missing {expected} in {keys:?}"
		);
	}
	assert_eq!(
		store
			.bucket()
			.get("drives/test/recovery/2/primary", None)
			.await
			.unwrap(),
		"r2"
	);
}

#[tokio::test]
async fn mem_bucket_tags_are_opaque() {
	let bucket = MemBucket::new();
	let body = Bytes::from_static(b"same body");
	let a = bucket
		.put("a", body.clone(), PutCondition::Absent)
		.await
		.unwrap();
	let b = bucket
		.put("b", body.clone(), PutCondition::Absent)
		.await
		.unwrap();
	assert_ne!(a, b, "tags must not be derived from content");
	assert!(!a.contains(&blake3::hash(&body).to_hex().to_string()));
}

/// Up to about a millisecond of random delay so the two racers interleave
/// differently from round to round.
async fn jitter() {
	let [micros] = random::<1>(&mut OsEntropy);
	tokio::time::sleep(Duration::from_micros(u64::from(micros) * 4)).await;
}

#[tokio::test]
async fn ranges_past_the_end_are_errors_not_panics() {
	let bucket = MemBucket::new();
	bucket
		.put("empty", Bytes::new(), PutCondition::Absent)
		.await
		.unwrap();
	bucket
		.put("abc", Bytes::from_static(b"abc"), PutCondition::Absent)
		.await
		.unwrap();
	assert!(bucket.get("empty", Some(1..2)).await.is_err());
	assert_eq!(bucket.get("empty", Some(0..0)).await.unwrap(), Bytes::new());
	assert!(bucket.get("abc", Some(3..4)).await.is_err());
	assert_eq!(bucket.get("abc", Some(1..9)).await.unwrap(), "bc");
}

#[tokio::test]
async fn the_epoch_fields_change_nothing_on_a_bucket() {
	let plain_bucket = Arc::new(MemBucket::new());
	let fielded_bucket = Arc::new(MemBucket::new());
	let plain = BucketStore::new(plain_bucket.clone(), PREFIX);
	let fielded = BucketStore::new(fielded_bucket.clone(), PREFIX);
	let refs = vec![name_of(b"a"), name_of(b"b")];
	let mut tags = Vec::new();
	for (store, ctx) in [
		(&plain, CommitContext::default()),
		(
			&fielded,
			CommitContext {
				expected_epoch: 7,
				authority_epoch: Some(8),
				refs,
			},
		),
	] {
		let CommitOutcome::Committed { tag } = store
			.commit_head(Head::Root, Bytes::from_static(b"root"), None, ctx.clone())
			.await
			.unwrap()
		else {
			panic!("first commit on an empty store");
		};
		let read = store.read_head(Head::Root).await.unwrap().unwrap();
		assert_eq!(read.bytes, Bytes::from_static(b"root"));
		assert_eq!(read.tag, tag);
		let stale = store
			.commit_head(
				Head::Root,
				Bytes::from_static(b"other"),
				Some(HeadTag("\"nope\"".into())),
				ctx,
			)
			.await
			.unwrap();
		assert!(matches!(stale, CommitOutcome::Stale { current: Some(_) }));
		tags.push(tag);
	}
	let version = |tag: &HeadTag| tag.0.rsplit('-').next().map(str::to_string);
	assert_eq!(
		version(&tags[0]),
		version(&tags[1]),
		"the fields do not move the version counter"
	);
	assert_eq!(plain_bucket.keys(), fielded_bucket.keys());
}
