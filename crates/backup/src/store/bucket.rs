//! # Bucket store
//!
//! [`BucketStore`] keeps a drive's backup in a plain object bucket, over the
//! small conditional API in [`ObjectBucket`]. Everything the engine needs
//! from the bucket comes down to two conditions on a PUT: create only when
//! the key is empty, and replace only when the object still has the tag the
//! writer read. [`BucketStore::probe`] checks both against the live service
//! before the engine writes anything, because services that ignore the
//! conditions accept the request and silently overwrite.
//!
//! The layout under the store's prefix:
//!
//! - `objects/<name>`: immutable objects
//! - `head/root` and `head/device-list`: the two mutable heads
//! - `keys/<incarnation>/<device_id>/<epoch>`: wrapped drive keys
//! - `recovery/<incarnation>/<id>`: recovery blobs
//! - `probe/<random>`: probe objects, deleted after every probe
//! - `leases/<kind>-<random>`: leases that writers, readers and the garbage
//!   collector hold while they work (see [`crate::lease`])

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{BoxStream, StreamExt, TryStreamExt};
use thiserror::Error;
use tracing::{debug, warn};

use sd_backup_format::entropy::{random, OsEntropy};
use sd_backup_format::ids::{DeviceId, Epoch, Incarnation, ObjectName};
use sd_backup_format::object::check_name;

use super::{
	BackupStore, CommitContext, CommitOutcome, Head, HeadRead, HeadTag, LeaseMeta, ObjectMeta,
	ProbeStep, Result, SlotWrite, StoreError, StoreInfo, StoreKind, SPEC_VERSION,
};

/// The largest single PUT S3 accepts. Objects are written in one request, so
/// this is also the largest object a bucket store takes.
pub const BUCKET_MAX_OBJECT: u64 = 5 * 1024 * 1024 * 1024;

/// How many existence checks `have_objects` keeps in flight.
const HAVE_CONCURRENCY: usize = 16;

/// How often `read_head` re-reads when the head moves under it.
const HEAD_READ_ATTEMPTS: usize = 5;

/// What a PUT requires of the object it replaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PutCondition {
	Unconditional,
	/// Nothing exists at the key (`If-None-Match: *`).
	Absent,
	/// The object at the key has this entity tag (`If-Match`).
	Matches(String),
}

/// Failures of the raw bucket API.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum BucketError {
	#[error("the bucket refused the write's precondition")]
	PreconditionFailed,
	#[error("no such key")]
	NotFound,
	#[error("the bucket does not support this operation")]
	Unsupported,
	#[error("{0}")]
	Other(String),
}

/// One key in a flat listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BucketEntry {
	/// The full key, relative to the bucket root.
	pub key: String,
	pub size: u64,
	pub created: Option<SystemTime>,
}

/// The raw object API a bucket store needs.
#[async_trait]
pub trait ObjectBucket: Send + Sync {
	/// Writes `bytes` at `key` if `condition` holds and answers the new
	/// object's entity tag. A refused condition is
	/// [`BucketError::PreconditionFailed`].
	async fn put(
		&self,
		key: &str,
		bytes: Bytes,
		condition: PutCondition,
	) -> Result<String, BucketError>;

	async fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Bytes, BucketError>;

	/// The entity tag of the object at `key`, or `None` when the key is empty.
	async fn etag(&self, key: &str) -> Result<Option<String>, BucketError>;

	/// Deletes the object at `key`. Deleting an empty key succeeds.
	async fn delete(&self, key: &str) -> Result<(), BucketError>;

	/// Lists every key that starts with `prefix`, at any depth.
	fn list(&self, prefix: &str) -> BoxStream<'_, Result<BucketEntry, BucketError>>;

	/// Whether the service claims to enforce [`PutCondition`]. A hint only:
	/// the probe tests the conditions themselves.
	fn conditional_writes(&self) -> bool;
}

/// A shared bucket is still a bucket, so several stores can sit on one.
#[async_trait]
impl<B: ObjectBucket + ?Sized> ObjectBucket for std::sync::Arc<B> {
	async fn put(
		&self,
		key: &str,
		bytes: Bytes,
		condition: PutCondition,
	) -> Result<String, BucketError> {
		(**self).put(key, bytes, condition).await
	}

	async fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Bytes, BucketError> {
		(**self).get(key, range).await
	}

	async fn etag(&self, key: &str) -> Result<Option<String>, BucketError> {
		(**self).etag(key).await
	}

	async fn delete(&self, key: &str) -> Result<(), BucketError> {
		(**self).delete(key).await
	}

	fn list(&self, prefix: &str) -> BoxStream<'_, Result<BucketEntry, BucketError>> {
		(**self).list(prefix)
	}

	fn conditional_writes(&self) -> bool {
		(**self).conditional_writes()
	}
}

/// A backup store in a plain object bucket.
pub struct BucketStore<B: ObjectBucket> {
	bucket: B,
	/// Empty, or ends with `/`.
	prefix: String,
	ranged_reads: AtomicBool,
}

impl<B: ObjectBucket> BucketStore<B> {
	/// A store for the drive under `prefix` in `bucket`. An empty prefix puts
	/// the layout at the bucket root.
	pub fn new(bucket: B, prefix: &str) -> Self {
		let trimmed = prefix.trim_matches('/');
		let prefix = if trimmed.is_empty() {
			String::new()
		} else {
			format!("{trimmed}/")
		};
		Self {
			bucket,
			prefix,
			ranged_reads: AtomicBool::new(false),
		}
	}

	pub fn bucket(&self) -> &B {
		&self.bucket
	}

	fn key(&self, relative: &str) -> String {
		format!("{}{relative}", self.prefix)
	}

	fn object_key(&self, name: &ObjectName) -> String {
		self.key(&format!("objects/{name}"))
	}

	fn head_key(&self, head: Head) -> String {
		self.key(match head {
			Head::Root => "head/root",
			Head::DeviceList => "head/device-list",
		})
	}

	fn wrapped_key_key(&self, incarnation: Incarnation, device: &DeviceId, epoch: Epoch) -> String {
		self.key(&format!(
			"keys/{}/{}/{}",
			incarnation.0,
			device.as_str(),
			epoch.0
		))
	}

	fn recovery_key(&self, incarnation: Incarnation, id: &str) -> Result<String> {
		if id.is_empty() || id.contains('/') || id == "." || id == ".." {
			return Err(StoreError::Backend(
				"a recovery id must be a single path segment".into(),
			));
		}
		Ok(self.key(&format!("recovery/{}/{id}", incarnation.0)))
	}

	fn lease_key(&self, id: &str) -> Result<String> {
		if id.is_empty() || id.contains('/') || id == "." || id == ".." {
			return Err(StoreError::Backend(
				"a lease id must be a single path segment".into(),
			));
		}
		Ok(self.key(&format!("leases/{id}")))
	}

	/// Runs the four conditional steps on `key` and the ranged read. Answers
	/// whether ranged reads work. The caller deletes the probe object.
	async fn probe_conditions(&self, key: &str) -> Result<bool> {
		let fail = |step: ProbeStep, detail: String| StoreError::ProbeFailed { step, detail };

		let tag = self
			.bucket
			.put(key, Bytes::from_static(b"probe 1"), PutCondition::Absent)
			.await
			.map_err(|e| fail(ProbeStep::CreateAbsent, e.to_string()))?;

		match self
			.bucket
			.put(key, Bytes::from_static(b"probe 2"), PutCondition::Absent)
			.await
		{
			Err(BucketError::PreconditionFailed) => {}
			Ok(_) => {
				return Err(fail(
					ProbeStep::RefuseSecondCreate,
					"the bucket overwrote an existing object".into(),
				))
			}
			Err(e) => return Err(fail(ProbeStep::RefuseSecondCreate, e.to_string())),
		}

		// A tag no service could have issued for this object, so only a
		// bucket that ignores If-Match accepts the write.
		let wrong = format!("\"sd-probe-{}\"", hex(&random::<8>(&mut OsEntropy)));
		match self
			.bucket
			.put(
				key,
				Bytes::from_static(b"probe 3"),
				PutCondition::Matches(wrong),
			)
			.await
		{
			Err(BucketError::PreconditionFailed) => {}
			Ok(_) => {
				return Err(fail(
					ProbeStep::RefuseWrongTag,
					"the bucket accepted a write against a wrong tag".into(),
				))
			}
			Err(e) => return Err(fail(ProbeStep::RefuseWrongTag, e.to_string())),
		}

		self.bucket
			.put(
				key,
				Bytes::from_static(b"probe 4"),
				PutCondition::Matches(tag),
			)
			.await
			.map_err(|e| fail(ProbeStep::ReplaceMatching, e.to_string()))?;

		let ranged = match self.bucket.get(key, Some(0..1)).await {
			Ok(bytes) if bytes.as_ref() == b"p" => true,
			Ok(bytes) => {
				warn!(
					returned = bytes.len(),
					"bucket ignored a ranged read; readers will fetch whole objects"
				);
				false
			}
			Err(e) => {
				warn!(error = %e, "bucket refused a ranged read; readers will fetch whole objects");
				false
			}
		};
		Ok(ranged)
	}

	async fn get_optional(&self, key: &str) -> Result<Option<Bytes>> {
		match self.bucket.get(key, None).await {
			Ok(bytes) => Ok(Some(bytes)),
			Err(BucketError::NotFound) => Ok(None),
			Err(e) => Err(backend(e)),
		}
	}
}

#[async_trait]
impl<B: ObjectBucket> BackupStore for BucketStore<B> {
	fn info(&self) -> StoreInfo {
		StoreInfo {
			kind: StoreKind::Bucket,
			spec_version: SPEC_VERSION,
			max_object: BUCKET_MAX_OBJECT,
			supports_listing: true,
			runs_gc_server_side: false,
			ranged_reads: self.ranged_reads.load(Ordering::Relaxed),
		}
	}

	/// Refuses any bucket that does not enforce both PUT conditions. There is
	/// no fallback: a lock file on a bucket without conditions is itself an
	/// unconditional write, so it cannot order two writers.
	async fn probe(&self) -> Result<StoreInfo> {
		if !self.bucket.conditional_writes() {
			return Err(StoreError::ProbeFailed {
				step: ProbeStep::Capability,
				detail: "the bucket does not claim conditional writes".into(),
			});
		}

		let key = self.key(&format!("probe/{}", hex(&random::<16>(&mut OsEntropy))));
		let outcome = self.probe_conditions(&key).await;

		let deleted = match self.bucket.delete(&key).await {
			Ok(()) => match self.bucket.etag(&key).await {
				Ok(None) => Ok(()),
				Ok(Some(_)) => Err("the probe object is still there after a delete".to_string()),
				Err(e) => Err(e.to_string()),
			},
			Err(e) => Err(e.to_string()),
		};

		let ranged = match (outcome, deleted) {
			(Ok(ranged), Ok(())) => ranged,
			(Ok(_), Err(detail)) => {
				return Err(StoreError::ProbeFailed {
					step: ProbeStep::Delete,
					detail,
				})
			}
			(Err(e), Ok(())) => return Err(e),
			(Err(e), Err(detail)) => {
				// The step failure is the finding; a stale probe object is
				// swept later because probe/ keys are never live data.
				warn!(%detail, "could not delete the probe object after a failed probe");
				return Err(e);
			}
		};

		self.ranged_reads.store(ranged, Ordering::Relaxed);
		debug!(ranged, "bucket store probe passed");
		Ok(self.info())
	}

	async fn put_object(&self, name: &ObjectName, bytes: Bytes) -> Result<()> {
		let key = self.object_key(name);
		match self.bucket.put(&key, bytes, PutCondition::Absent).await {
			Ok(_) => Ok(()),
			// Objects are content-addressed, so an existing object is a
			// harmless duplicate exactly when it hashes to its name.
			Err(BucketError::PreconditionFailed) => {
				let existing = self.bucket.get(&key, None).await.map_err(backend)?;
				check_name(name, &existing).map_err(|_| StoreError::NameMismatch)
			}
			Err(e) => Err(backend(e)),
		}
	}

	async fn has_object(&self, name: &ObjectName) -> Result<bool> {
		Ok(self
			.bucket
			.etag(&self.object_key(name))
			.await
			.map_err(backend)?
			.is_some())
	}

	async fn have_objects(&self, names: &[ObjectName]) -> Result<Vec<bool>> {
		let keys: Vec<String> = names.iter().map(|name| self.object_key(name)).collect();
		futures::stream::iter(keys)
			.map(|key| async move { Ok(self.bucket.etag(&key).await.map_err(backend)?.is_some()) })
			.buffered(HAVE_CONCURRENCY)
			.try_collect()
			.await
	}

	async fn get_object(&self, name: &ObjectName, range: Option<Range<u64>>) -> Result<Bytes> {
		self.bucket
			.get(&self.object_key(name), range)
			.await
			.map_err(backend)
	}

	/// Reads the tag on both sides of the body so the pair is consistent. A
	/// tag read only before could name an older version than the body, and
	/// a commit against it would then be refused as stale, which is safe
	/// but wasteful; a tag read only after could name a newer version and
	/// let a commit land on top of a head the writer never saw.
	async fn read_head(&self, head: Head) -> Result<Option<HeadRead>> {
		let key = self.head_key(head);
		for _ in 0..HEAD_READ_ATTEMPTS {
			let Some(before) = self.bucket.etag(&key).await.map_err(backend)? else {
				return Ok(None);
			};
			let Some(bytes) = self.get_optional(&key).await? else {
				continue;
			};
			let after = self.bucket.etag(&key).await.map_err(backend)?;
			if after.as_deref() == Some(before.as_str()) {
				return Ok(Some(HeadRead {
					bytes,
					tag: HeadTag(before),
				}));
			}
		}
		Err(StoreError::Backend(
			"the head kept changing while it was read".into(),
		))
	}

	async fn commit_head(
		&self,
		head: Head,
		bytes: Bytes,
		expected: Option<HeadTag>,
		_ctx: CommitContext,
	) -> Result<CommitOutcome> {
		let key = self.head_key(head);
		let condition = match expected {
			None => PutCondition::Absent,
			Some(HeadTag(tag)) => PutCondition::Matches(tag),
		};
		match self.bucket.put(&key, bytes, condition).await {
			Ok(tag) => Ok(CommitOutcome::Committed { tag: HeadTag(tag) }),
			Err(BucketError::PreconditionFailed) => {
				let current = self.bucket.etag(&key).await.map_err(backend)?;
				Ok(CommitOutcome::Stale {
					current: current.map(HeadTag),
				})
			}
			// Never retried without the condition: an unconditional head
			// write could replace a commit this writer never saw.
			Err(e) => Err(backend(e)),
		}
	}

	/// Creates the slot with `If-None-Match: *`. A refused write reads back
	/// what the slot holds.
	async fn create_wrapped_key(
		&self,
		incarnation: Incarnation,
		device: &DeviceId,
		epoch: Epoch,
		bytes: Bytes,
	) -> Result<SlotWrite> {
		let key = self.wrapped_key_key(incarnation, device, epoch);
		match self.bucket.put(&key, bytes, PutCondition::Absent).await {
			Ok(_) => Ok(SlotWrite::Created),
			Err(BucketError::PreconditionFailed) => match self.get_optional(&key).await? {
				Some(held) => Ok(SlotWrite::Taken(held)),
				// Only a delete outside the engine empties a slot. Refuse
				// rather than write again, since the bytes that were there
				// may already have been read.
				None => Err(StoreError::Backend(
					"a wrapped key slot was emptied while it was written".into(),
				)),
			},
			Err(e) => Err(backend(e)),
		}
	}

	async fn get_wrapped_key(
		&self,
		incarnation: Incarnation,
		device: &DeviceId,
		epoch: Epoch,
	) -> Result<Option<Bytes>> {
		self.get_optional(&self.wrapped_key_key(incarnation, device, epoch))
			.await
	}

	/// Replaces any earlier blob under `id`, since a key rotation rewrites
	/// the recovery blob in place.
	async fn put_recovery(&self, incarnation: Incarnation, id: &str, bytes: Bytes) -> Result<()> {
		let key = self.recovery_key(incarnation, id)?;
		self.bucket
			.put(&key, bytes, PutCondition::Unconditional)
			.await
			.map(drop)
			.map_err(backend)
	}

	fn list_objects(&self) -> BoxStream<'_, Result<ObjectMeta>> {
		let prefix = self.key("objects/");
		self.bucket
			.list(&prefix)
			.map_err(backend)
			.try_filter_map(move |entry| {
				let parsed = entry
					.key
					.strip_prefix(prefix.as_str())
					.and_then(|rest| ObjectName::parse(rest).ok());
				let result = match parsed {
					None => {
						warn!(key = %entry.key, "skipping a key under objects/ that is not an object name");
						Ok(None)
					}
					Some(name) => match entry.created {
						Some(created) => Ok(Some(ObjectMeta {
							name,
							size: entry.size,
							created,
						})),
						None => Err(StoreError::NoObjectAge),
					},
				};
				futures::future::ready(result)
			})
			.boxed()
	}

	async fn delete_object(&self, name: &ObjectName) -> Result<()> {
		self.bucket
			.delete(&self.object_key(name))
			.await
			.map_err(backend)
	}

	/// Unconditional, so a renewal replaces the object and the service
	/// records a new write time.
	async fn put_lease(&self, id: &str) -> Result<()> {
		let key = self.lease_key(id)?;
		self.bucket
			.put(
				&key,
				Bytes::from_static(b"lease"),
				PutCondition::Unconditional,
			)
			.await
			.map(drop)
			.map_err(backend)
	}

	fn list_leases(&self) -> BoxStream<'_, Result<LeaseMeta>> {
		let prefix = self.key("leases/");
		self.bucket
			.list(&prefix)
			.map_err(backend)
			.try_filter_map(move |entry| {
				let id = entry
					.key
					.strip_prefix(prefix.as_str())
					.filter(|id| !id.is_empty() && !id.contains('/'))
					.map(str::to_owned);
				let result = match (id, entry.created) {
					(None, _) => Ok(None),
					(Some(id), Some(written)) => Ok(Some(LeaseMeta { id, written })),
					(Some(_), None) => Err(StoreError::NoObjectAge),
				};
				futures::future::ready(result)
			})
			.boxed()
	}

	async fn delete_lease(&self, id: &str) -> Result<()> {
		let key = self.lease_key(id)?;
		self.bucket.delete(&key).await.map_err(backend)
	}
}

fn backend(error: BucketError) -> StoreError {
	match error {
		BucketError::NotFound => StoreError::NotFound,
		BucketError::Unsupported => StoreError::Unsupported("this bucket operation".into()),
		BucketError::PreconditionFailed => {
			StoreError::Backend("the bucket refused an unexpected precondition".into())
		}
		BucketError::Other(detail) => StoreError::Backend(detail),
	}
}

fn hex(bytes: &[u8]) -> String {
	bytes.iter().map(|b| format!("{b:02x}")).collect()
}
