//! # Backup stores
//!
//! A store is where a drive's backup lives. The engine talks to every store
//! through [`BackupStore`], so a plain bucket and Spacedrive Cloud differ only
//! behind this trait. A store keeps four kinds of data: immutable objects
//! named by the BLAKE3 hash of their bytes, two mutable heads that are only
//! ever replaced by a conditional commit, wrapped drive keys, and recovery
//! blobs.
//!
//! A wrapped key slot is written once and never replaced, so the first of two
//! devices that wrap the same epoch to the same device wins and the other
//! sees its bytes.
//!
//! Wrapped keys and recovery blobs are keyed by drive incarnation as well as
//! by device and epoch. Epochs restart at 1 when a drive is deleted and
//! created again, so without the incarnation a new drive's keys would land on
//! top of the old drive's.
//!
//! ## Example
//! ```rust,no_run
//! use bytes::Bytes;
//! use sd_backup::store::{bucket::BucketStore, memory::MemBucket, BackupStore};
//!
//! # async fn run() -> Result<(), sd_backup::store::StoreError> {
//! let store = BucketStore::new(MemBucket::new(), "drives/example");
//! store.probe().await?;
//! let bytes = Bytes::from_static(b"ciphertext");
//! let name = sd_backup_format::object::name_of(&bytes);
//! store.put_object(&name, bytes).await?;
//! # Ok(())
//! # }
//! ```

pub mod bucket;
pub mod memory;

#[cfg(test)]
mod tests;

use std::fmt;
use std::ops::Range;
use std::time::SystemTime;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{self, BoxStream, StreamExt};
use thiserror::Error;

use sd_backup_format::ids::{DeviceId, Epoch, Incarnation, ObjectName};

/// The store layout and probe rules this crate implements.
pub const SPEC_VERSION: u32 = 1;

pub type Result<T, E = StoreError> = std::result::Result<T, E>;

/// Which kind of service sits behind a store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
	/// A plain object bucket the user owns.
	Bucket,
	/// Spacedrive Cloud.
	Cloud,
}

/// What a store can do, as established by [`BackupStore::probe`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreInfo {
	pub kind: StoreKind,
	pub spec_version: u32,
	/// The largest object one `put_object` accepts, in bytes.
	pub max_object: u64,
	pub supports_listing: bool,
	/// Whether the service collects garbage itself, in which case the engine
	/// never deletes objects.
	pub runs_gc_server_side: bool,
	/// Whether `get_object` honors a byte range. A store that does not is
	/// still usable; readers fetch whole objects instead.
	pub ranged_reads: bool,
}

/// One immutable object as a listing reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectMeta {
	pub name: ObjectName,
	pub size: u64,
	/// When the object was written. Garbage collection uses it to spare
	/// objects young enough to belong to a commit still in flight.
	pub created: SystemTime,
}

/// One lease as a listing reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseMeta {
	pub id: String,
	/// When the lease was last written, by the service's clock. Every
	/// renewal moves it.
	pub written: SystemTime,
}

/// The version tag of a head object, as the service reports it.
///
/// Callers hand it back unchanged to [`BackupStore::commit_head`] and never
/// parse it: services differ in what a tag looks like, and a store that
/// relied on one format would break on the next service.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct HeadTag(pub String);

impl fmt::Debug for HeadTag {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "HeadTag({:?})", self.0)
	}
}

/// A head object and the tag of the version that was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadRead {
	pub bytes: Bytes,
	pub tag: HeadTag,
}

/// The result of a conditional head commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
	/// The new head is in place under `tag`.
	Committed { tag: HeadTag },
	/// Another writer moved the head first. `current` is its tag at the time
	/// of the refusal, or `None` when the head is gone.
	Stale { current: Option<HeadTag> },
}

/// What a create-only wrapped-key write found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotWrite {
	/// The slot was empty and now holds the bytes written.
	Created,
	/// The slot already held these bytes, which were kept.
	Taken(Bytes),
}

impl SlotWrite {
	/// Whether the slot now holds `bytes`, either because this write
	/// created it or because an earlier attempt of the same write landed.
	pub fn holds(&self, bytes: &[u8]) -> bool {
		match self {
			SlotWrite::Created => true,
			SlotWrite::Taken(held) => held.as_ref() == bytes,
		}
	}
}

/// The two mutable heads of a drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Head {
	Root,
	DeviceList,
}

/// Facts a commit carries beside the record itself.
///
/// Spacedrive Cloud compares `expected_epoch` with the epoch it stores so it
/// can refuse a stale writer early, stores `authority_epoch` as the drive's
/// new epoch, and keeps the objects a head names in `refs` alive. A plain
/// bucket ignores all three, since readers reject such roots anyway.
///
/// The default is a commit that keeps the epoch it was built on and declares
/// no references, which is what every caller did before the two fields
/// existed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommitContext {
	pub expected_epoch: u64,
	/// The epoch the commit stores. `None` keeps `expected_epoch`. A writer
	/// taking authority sets `expected_epoch + 1`; Cloud refuses any other
	/// value. Only root commits carry it.
	pub authority_epoch: Option<u64>,
	/// Objects the committed record references, in the order they are
	/// declared. For a root head these are its directory node, the root it
	/// builds on and the device list it cites.
	pub refs: Vec<ObjectName>,
}

impl CommitContext {
	/// The epoch the commit stores.
	pub fn stored_epoch(&self) -> u64 {
		self.authority_epoch.unwrap_or(self.expected_epoch)
	}
}

/// The step of [`BackupStore::probe`] that refused a store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProbeStep {
	/// The service does not claim conditional writes at all.
	Capability,
	/// Creating the probe object on an empty key.
	CreateAbsent,
	/// A second create on the same key must be refused.
	RefuseSecondCreate,
	/// A write naming a tag the object does not have must be refused.
	RefuseWrongTag,
	/// A write naming the object's current tag must land.
	ReplaceMatching,
	/// Deleting the probe object.
	Delete,
}

impl fmt::Display for ProbeStep {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Capability => "conditional write capability",
			Self::CreateAbsent => "create on an empty key",
			Self::RefuseSecondCreate => "refuse a second create",
			Self::RefuseWrongTag => "refuse a write against a wrong tag",
			Self::ReplaceMatching => "replace against the current tag",
			Self::Delete => "delete the probe object",
		})
	}
}

/// Store failures.
///
/// Messages name operations and steps, never key material, object bodies or
/// object names, so they are safe to log and to show to a user.
#[derive(Debug, Error)]
pub enum StoreError {
	#[error("the store does not support {0}")]
	Unsupported(String),

	#[error("no such object in the store")]
	NotFound,

	#[error("the store does not report when objects were created")]
	NoObjectAge,

	#[error("store probe failed at step \"{step}\": {detail}")]
	ProbeFailed { step: ProbeStep, detail: String },

	#[error("an object already stored under this name does not hash to it")]
	NameMismatch,

	#[error("store backend error: {0}")]
	Backend(String),
}

/// The backend-neutral store the backup engine writes through.
#[async_trait]
pub trait BackupStore: Send + Sync {
	/// What the store can do. `ranged_reads` is only known after
	/// [`BackupStore::probe`] and reads false before it.
	fn info(&self) -> StoreInfo;

	/// Checks that the store enforces the conditions the engine relies on,
	/// and refuses it otherwise. The engine probes before its first write.
	async fn probe(&self) -> Result<StoreInfo>;

	/// Stores an immutable object. Create-only: an object already under
	/// `name` is accepted only when its bytes hash to `name`.
	async fn put_object(&self, name: &ObjectName, bytes: Bytes) -> Result<()>;

	async fn has_object(&self, name: &ObjectName) -> Result<bool>;

	/// Answers [`BackupStore::has_object`] for each name, in input order.
	async fn have_objects(&self, names: &[ObjectName]) -> Result<Vec<bool>>;

	/// Reads an object, or `range` of it. A missing object is
	/// [`StoreError::NotFound`].
	async fn get_object(&self, name: &ObjectName, range: Option<Range<u64>>) -> Result<Bytes>;

	/// Reads a head and the tag of the version read, or `None` before the
	/// first commit.
	async fn read_head(&self, head: Head) -> Result<Option<HeadRead>>;

	/// Replaces a head only if it is still at `expected`, or creates it only
	/// if it does not exist when `expected` is `None`.
	async fn commit_head(
		&self,
		head: Head,
		bytes: Bytes,
		expected: Option<HeadTag>,
		ctx: CommitContext,
	) -> Result<CommitOutcome>;

	/// Writes a wrapped key into an empty slot and never replaces one. A
	/// slot that already holds bytes is left as it is and its bytes are
	/// returned, so a retried write of the same bytes is recognised and two
	/// devices that wrap the same epoch at once cannot both succeed.
	async fn create_wrapped_key(
		&self,
		incarnation: Incarnation,
		device: &DeviceId,
		epoch: Epoch,
		bytes: Bytes,
	) -> Result<SlotWrite>;

	async fn get_wrapped_key(
		&self,
		incarnation: Incarnation,
		device: &DeviceId,
		epoch: Epoch,
	) -> Result<Option<Bytes>>;

	/// Stores a recovery blob. `id` must be a single non-empty path segment.
	async fn put_recovery(&self, incarnation: Incarnation, id: &str, bytes: Bytes) -> Result<()>;

	/// Lists every immutable object with its size and creation time. A store
	/// that cannot say when an object was created yields
	/// [`StoreError::NoObjectAge`], and garbage collection refuses to run.
	fn list_objects(&self) -> BoxStream<'_, Result<ObjectMeta>>;

	async fn delete_object(&self, name: &ObjectName) -> Result<()>;

	/// Writes lease `id`, or renews it by writing it again. A store that
	/// collects no garbage on the client has no leases and answers
	/// [`StoreError::Unsupported`].
	async fn put_lease(&self, _id: &str) -> Result<()> {
		Err(StoreError::Unsupported("leases".into()))
	}

	/// Lists every lease with the service's time of its last write.
	fn list_leases(&self) -> BoxStream<'_, Result<LeaseMeta>> {
		stream::once(async { Err(StoreError::Unsupported("leases".into())) }).boxed()
	}

	async fn delete_lease(&self, _id: &str) -> Result<()> {
		Err(StoreError::Unsupported("leases".into()))
	}
}
