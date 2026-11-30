//! The boundary between worktree capture and wherever snapshots are kept.
//!
//! Capture and the scheduler depend on this trait and nothing below it. A
//! store owns encryption, so no key ever reaches capture code, and it owns the
//! head, which is the one pointer that makes a snapshot visible.
//!
//! The head carries the authority epoch and the device that holds it. A store
//! accepts a new head only from the holder at the current epoch, or from any
//! device that advances the epoch by exactly one and names itself the new
//! holder. Everything else is refused, so a machine that lost authority cannot
//! move the head even when it guesses the current version. These are the same
//! rules a reader of the backup root record applies, so a store that passes
//! [`super::store_conformance`] never accepts a head a reader would reject.

use std::{fmt, io};

use async_trait::async_trait;
use futures::future::BoxFuture;
use tokio::io::AsyncRead;
use uuid::Uuid;

pub use super::record::ObjectId;

/// The binding entry a snapshot belongs to. An adapter maps it to a space or
/// drive on its own; one drive may hold several entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryKey(pub Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjectKind {
	FileContent,
	Bundle,
	StashPack,
	Record,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreCapabilities {
	/// Bytes are encrypted before they leave the process. Capture refuses a
	/// store without it.
	pub encrypts_before_upload: bool,
	/// The head can be replaced with compare-and-set.
	pub conditional_head: bool,
	/// `put` may return before the backend has the bytes, so durability needs
	/// [`SnapshotStore::barrier`].
	pub write_behind: bool,
	pub max_object_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PutReceipt {
	/// False when the store already had the object.
	pub stored: bool,
	/// True when the backend has the bytes.
	pub durable: bool,
}

/// What the head must be for a commit to go through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadExpect {
	/// No head exists yet.
	Absent,
	/// The head is at this version.
	Version(String),
}

/// The committed head of one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadRef {
	/// Opaque token that changes on every commit, like an entity tag.
	pub version: String,
	pub record: ObjectId,
	pub seq: u64,
	pub epoch: u64,
	/// The device that holds authority at `epoch`.
	pub holder: String,
}

/// A head to commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewHead {
	pub record: ObjectId,
	pub seq: u64,
	pub epoch: u64,
	/// The committing device. It must be the current holder, unless the
	/// commit advances the epoch by one, which makes it the holder.
	pub holder: String,
	/// Every object the record names. A store that cannot read the record
	/// still refuses a head that would point at missing objects.
	pub references: Vec<ObjectId>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
	#[error("store unreachable: {0}")]
	Unreachable(String),
	/// The head is not what the commit expected. `None` when no head exists.
	#[error("head is not at the expected version")]
	Conflict { current: Option<HeadRef> },
	#[error("authority epoch {current} is newer than the commit's")]
	StaleEpoch { current: u64 },
	/// The commit raised the epoch by more than one.
	#[error("authority epoch may only advance from {current} to {}", current + 1)]
	EpochSkip { current: u64 },
	/// The commit kept the epoch but came from a device that does not hold it.
	#[error("{holder} holds authority at epoch {epoch}")]
	NotHolder { epoch: u64, holder: String },
	/// The head would name objects the store does not have.
	#[error("{} referenced objects are missing", .0.len())]
	Missing(Vec<ObjectId>),
	#[error("store does not encrypt before upload")]
	NotEncrypted,
	#[error("object too large")]
	TooLarge,
	#[error("object bytes do not match their id")]
	HashMismatch,
	#[error("key unavailable: {0}")]
	KeyUnavailable(String),
	#[error("unsupported: {0}")]
	Unsupported(String),
	#[error("store io: {0}")]
	Io(String),
}

impl From<io::Error> for StoreError {
	fn from(e: io::Error) -> Self {
		Self::Io(e.to_string())
	}
}

/// Applies the head rules every store shares, so implementations cannot
/// drift. `current` is the stored head, or `None` before the first commit.
pub fn check_commit(
	current: Option<&HeadRef>,
	expect: &HeadExpect,
	new: &NewHead,
) -> Result<(), StoreError> {
	let Some(current) = current else {
		return match expect {
			HeadExpect::Absent => Ok(()),
			HeadExpect::Version(_) => Err(StoreError::Conflict { current: None }),
		};
	};
	if new.epoch < current.epoch {
		return Err(StoreError::StaleEpoch {
			current: current.epoch,
		});
	}
	match expect {
		HeadExpect::Version(version) if *version == current.version => {}
		_ => {
			return Err(StoreError::Conflict {
				current: Some(current.clone()),
			})
		}
	}
	if new.epoch > current.epoch + 1 {
		return Err(StoreError::EpochSkip {
			current: current.epoch,
		});
	}
	if new.epoch == current.epoch && new.holder != current.holder {
		return Err(StoreError::NotHolder {
			epoch: current.epoch,
			holder: current.holder.clone(),
		});
	}
	Ok(())
}

/// A source a store can open more than once, so a failed upload can be
/// retried without the caller holding a file open.
pub trait ObjectSource: Send + Sync {
	fn open(&self) -> BoxFuture<'_, io::Result<Box<dyn AsyncRead + Send + Unpin>>>;
	fn size(&self) -> u64;
}

/// Bytes already in memory.
pub struct BytesSource(pub Vec<u8>);

impl ObjectSource for BytesSource {
	fn open(&self) -> BoxFuture<'_, io::Result<Box<dyn AsyncRead + Send + Unpin>>> {
		Box::pin(async move {
			Ok(Box::new(io::Cursor::new(self.0.clone())) as Box<dyn AsyncRead + Send + Unpin>)
		})
	}

	fn size(&self) -> u64 {
		self.0.len() as u64
	}
}

/// A file read fresh on every open.
pub struct FileSource {
	pub path: std::path::PathBuf,
	pub size: u64,
}

impl ObjectSource for FileSource {
	fn open(&self) -> BoxFuture<'_, io::Result<Box<dyn AsyncRead + Send + Unpin>>> {
		Box::pin(async move {
			let file = tokio::fs::File::open(&self.path).await?;
			Ok(Box::new(file) as Box<dyn AsyncRead + Send + Unpin>)
		})
	}

	fn size(&self) -> u64 {
		self.size
	}
}

impl fmt::Debug for dyn ObjectSource {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "ObjectSource({} bytes)", self.size())
	}
}

/// Reads a source to the end, failing with `HashMismatch` when the bytes do
/// not hash to `id` or their length disagrees with the declared size.
pub async fn read_verified(
	id: ObjectId,
	source: &dyn ObjectSource,
	max: Option<u64>,
) -> Result<Vec<u8>, StoreError> {
	use tokio::io::AsyncReadExt;
	if let Some(max) = max {
		if source.size() > max {
			return Err(StoreError::TooLarge);
		}
	}
	let mut reader = source.open().await?;
	let mut bytes = Vec::with_capacity(source.size() as usize);
	reader.read_to_end(&mut bytes).await?;
	if bytes.len() as u64 != source.size() || ObjectId::of(&bytes) != id {
		return Err(StoreError::HashMismatch);
	}
	Ok(bytes)
}

#[async_trait]
pub trait SnapshotStore: Send + Sync + 'static {
	fn capabilities(&self) -> StoreCapabilities;

	/// The ids in `ids` the store does not have, so capture can skip uploads.
	async fn missing(&self, entry: EntryKey, ids: &[ObjectId])
		-> Result<Vec<ObjectId>, StoreError>;

	/// Stores one object. Idempotent per entry and id. Verifies while reading
	/// that the bytes hash to `id`, else `HashMismatch`. Encrypts before any
	/// byte leaves the process.
	async fn put(
		&self,
		entry: EntryKey,
		id: ObjectId,
		kind: ObjectKind,
		source: &dyn ObjectSource,
	) -> Result<PutReceipt, StoreError>;

	/// The plaintext of one object.
	async fn get(
		&self,
		entry: EntryKey,
		id: ObjectId,
	) -> Result<Box<dyn AsyncRead + Send + Unpin>, StoreError>;

	async fn read_head(&self, entry: EntryKey) -> Result<Option<HeadRef>, StoreError>;

	/// Replaces the head atomically, following [`check_commit`]. The new head
	/// is not visible until the record and every id in `references` is
	/// durable.
	async fn commit_head(
		&self,
		entry: EntryKey,
		expect: HeadExpect,
		new: NewHead,
	) -> Result<HeadRef, StoreError>;

	/// Returns once every object accepted by `put`, including those with
	/// `durable: false`, is durable at the backend.
	async fn barrier(&self) -> Result<(), StoreError>;
}
