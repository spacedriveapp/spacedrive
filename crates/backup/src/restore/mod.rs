//! # Restore and the pinned reader
//!
//! `sd_backup::restore` reads a backup drive back. Every read starts from a
//! root record the reader has verified: the name hash, the decryption, the
//! signature, the author's membership in the device list the root cites, and
//! the root's place in the drive's history. The reader then pins that root.
//! A [`DriveReader`] never moves to a newer root on its own, so a mount or a
//! restore sees one consistent tree even while other devices keep writing.
//!
//! Everything below the root is checked as it is fetched: each object's name
//! hash first, then its decryption, then its kind. A file entry must agree
//! with its manifest. A range read authenticates every chunk it touches, but
//! only a full read that hashes to the manifest's `content_hash` counts as
//! Confirmed, and only a Confirmed file is ever renamed into place.
//!
//! Three things the reader needs are behind traits, because they are decided
//! elsewhere: [`verify::MembershipSource`] verifies the device list chain,
//! [`verify::KeyringSource`] supplies drive keys (key custody is still open,
//! so only test providers exist here), and [`verify::ChainCheckpoint`] keeps
//! the highest verified root durably so a hostile store cannot roll a reader
//! back across restarts.
//!
//! ## Example
//! ```rust,no_run
//! use sd_backup::restore::{open_reader, DriveContext, DriveReader, ReaderDeps, RootSelector};
//!
//! # async fn run(deps: ReaderDeps, cx: DriveContext) -> Result<(), sd_backup::restore::ReadError> {
//! let reader = open_reader(&deps, &cx, RootSelector::Head).await?;
//! let names: Vec<String> = reader.list("").await?.into_iter().map(|e| e.name).collect();
//! let bytes = reader.read_range("notes.md", 0..128).await?;
//! # Ok(())
//! # }
//! ```

pub mod materialize;
pub mod reader;
pub mod verify;

use std::ops::Range;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use thiserror::Error;

use sd_backup_format::{
	ids::{
		ContentHash, DeviceId, DriveId, FileVersionId, Incarnation, ObjectName, Timestamp, Version,
	},
	model::RootRecord,
	FormatError,
};

use crate::store::{BackupStore, StoreError};

pub use materialize::{
	restore_to_directory, DirectoryRestore, RestoreOptions, RestoreReport, SymlinkPolicy,
};
pub use reader::{open_reader, PinnedReader, ReaderDeps};
pub use verify::{
	ChainCheckpoint, Checkpoint, FileCheckpoint, KeyringSource, MemCheckpoint, Membership,
	MembershipSource, ProviderKeys,
};

/// The top-level drive directory that holds worktree snapshots. Restores of
/// a whole space leave it out unless asked for by path.
pub use crate::upload::source::WORKTREE_DIR;

/// Which root a reader pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootSelector {
	/// The current head, verified and checked against the reader's
	/// checkpoint.
	Head,
	/// One retained root version, reached from the verified head through
	/// `prior_root_hash`.
	Version(Version),
	/// The newest retained root created at or before this time.
	At(Timestamp),
}

/// The drive a reader opens, as the drive registry knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveContext {
	pub drive: DriveId,
	pub incarnation: Incarnation,
}

/// What kind of object a check failed on, so a corruption report names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
	Root,
	DeviceList,
	Directory,
	FileManifest,
	ChunkList,
	Chunk,
}

impl std::fmt::Display for ObjectKind {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::Root => "root record",
			Self::DeviceList => "device list",
			Self::Directory => "directory node",
			Self::FileManifest => "file manifest",
			Self::ChunkList => "chunk-list segment",
			Self::Chunk => "chunk",
		})
	}
}

/// Every way a read or restore can refuse.
///
/// Messages carry object kinds, versions and paths inside the drive, never
/// key material, plaintext or content hashes.
#[derive(Debug, Error)]
pub enum ReadError {
	#[error("store: {0}")]
	Store(#[from] StoreError),

	#[error("{kind} is corrupt: {error}")]
	Corrupt {
		kind: ObjectKind,
		error: FormatError,
	},

	#[error("{kind} is invalid: {reason}")]
	Invalid { kind: ObjectKind, reason: String },

	#[error("{kind} named by the tree is missing from the store")]
	Missing { kind: ObjectKind },

	#[error("no key for drive key epoch {0}")]
	MissingEpoch(u32),

	#[error("no keys for this drive: {0}")]
	Keys(String),

	#[error("the drive has no committed root")]
	NoHead,

	#[error("the head root opens under no version tried")]
	HeadUnopenable,

	#[error("rollback: the store served root {served:?} after this device verified {seen:?}")]
	Rollback {
		seen: (u32, u32),
		served: (u32, u32),
	},

	#[error("the root history from the head down to verified version {checkpoint} is unavailable at version {reached}")]
	UnverifiedHistory { checkpoint: u32, reached: u32 },

	#[error("the root history is broken at version {0}")]
	BrokenChain(u32),

	#[error("root {root} cites device list version {cited}, below its parent's {parent}")]
	DeviceListRollback { root: u32, cited: u32, parent: u32 },

	#[error("root {root} lowers the authority epoch")]
	AuthorityRollback { root: u32 },

	#[error("root {root} names a different drive or incarnation")]
	WrongDrive { root: u32 },

	#[error("root {root} is authored by {author}, who is not in the device list it cites")]
	UnknownAuthor { root: u32, author: DeviceId },

	#[error("root {root} is authored by {author}, whom a verified device list removed")]
	RevokedAuthor { root: u32, author: DeviceId },

	#[error("root {root} signature does not verify")]
	BadSignature { root: u32 },

	#[error("the device list is forked, so no newer root can be accepted")]
	Forked,

	#[error("device list: {0}")]
	Membership(String),

	#[error("root version {requested} is past retention; the oldest retained is {oldest}")]
	VersionPruned { requested: u32, oldest: u32 },

	#[error("no retained root is that old; the oldest retained is {oldest}, created {oldest_at}")]
	NothingThatOld { oldest: u32, oldest_at: String },

	#[error("root version {0} does not exist yet")]
	FutureVersion(u32),

	#[error("file version is not retained at {path}")]
	FileVersionNotFound { path: String },

	#[error("no such path in the drive: {0}")]
	NotFound(String),

	#[error("not a file: {0}")]
	NotAFile(String),

	#[error("not a directory: {0}")]
	NotADirectory(String),

	#[error("invalid drive path: {0}")]
	BadPath(String),

	#[error("the file reference was not reached from this reader's root")]
	NotInRoot,

	#[error("{0} holds chunks that are not durable yet")]
	Pending(String),

	#[error("restored bytes of {0} do not match the recorded content hash")]
	ContentMismatch(String),

	#[error("refused symlink {path}: its target leaves the restore")]
	UnsafeSymlink { path: String },

	#[error("{0} already exists at the target")]
	Exists(String),

	#[error("i/o: {0}")]
	Io(String),
}

impl ReadError {
	pub(crate) fn corrupt(kind: ObjectKind, error: FormatError) -> Self {
		match error {
			FormatError::MissingEpoch(epoch) => Self::MissingEpoch(epoch),
			error => Self::Corrupt { kind, error },
		}
	}

	pub(crate) fn invalid(kind: ObjectKind, reason: impl Into<String>) -> Self {
		Self::Invalid {
			kind,
			reason: reason.into(),
		}
	}
}

impl From<std::io::Error> for ReadError {
	fn from(error: std::io::Error) -> Self {
		Self::Io(error.to_string())
	}
}

/// A root this device verified, and the facts a reader pins with it.
#[derive(Debug, Clone)]
pub struct VerifiedRoot {
	pub drive: DriveId,
	pub incarnation: Incarnation,
	pub version: Version,
	/// The name of the encrypted root record.
	pub name: ObjectName,
	pub record: RootRecord,
}

/// A file version inside one pinned root. A reader only honors a reference
/// it reached from its own root, so a reference can never be used to read
/// outside the tree it came from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileRef {
	pub manifest: ObjectName,
	pub version: FileVersionId,
	pub content_hash: ContentHash,
}

/// One file, as its manifest and its directory entry agree it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileView {
	pub file: FileRef,
	pub path: String,
	pub size: u64,
	pub modified_at: Timestamp,
	pub mode: u32,
	pub content_hash: ContentHash,
	pub file_version_id: FileVersionId,
}

/// What a directory listing says about one name, before any manifest is
/// fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryKind {
	File {
		size: u64,
		modified_at: Timestamp,
		mode: u32,
		file_version_id: FileVersionId,
		pending: bool,
	},
	Directory,
	Symlink {
		target: String,
	},
	Tombstone {
		deleted_at: Timestamp,
		last_file_version_id: FileVersionId,
	},
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntryView {
	pub name: String,
	pub kind: EntryKind,
}

/// The read side of a backup drive, pinned to one verified root.
#[async_trait]
pub trait DriveReader: Send + Sync {
	fn root(&self) -> &VerifiedRoot;

	/// The entries of the directory at `path`, `""` for the drive root,
	/// tombstones included.
	async fn list(&self, path: &str) -> Result<Vec<DirEntryView>, ReadError>;

	async fn stat(&self, path: &str) -> Result<FileView, ReadError>;

	/// Bytes of the file at `path` in the pinned root. A short result means
	/// end of file. Every chunk touched is authenticated; the bytes are not
	/// Confirmed.
	async fn read_range(&self, path: &str, range: Range<u64>) -> Result<Bytes, ReadError>;

	/// Bytes of a file this reader resolved earlier.
	async fn read_file_range(&self, file: &FileRef, range: Range<u64>) -> Result<Bytes, ReadError>;

	/// The file in the pinned root whose Confirmed hash is `hash`, through
	/// the local hash index. The hash never leaves this device. `None` when
	/// the pinned root holds no such file.
	async fn open_by_hash(&self, hash: &ContentHash) -> Result<Option<HydratedFile>, ReadError>;
}

/// A file opened by content hash. Its range reads are authenticated per
/// chunk; [`HydratedFile::finish`] reads it whole and checks the hash, and
/// only then may a caller treat the bytes as Confirmed.
pub struct HydratedFile {
	pub(crate) reader: Arc<dyn DriveReader>,
	pub view: FileView,
}

impl std::fmt::Debug for HydratedFile {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("HydratedFile")
			.field("path", &self.view.path)
			.field("size", &self.view.size)
			.finish()
	}
}

impl HydratedFile {
	pub fn new(reader: Arc<dyn DriveReader>, view: FileView) -> Self {
		Self { reader, view }
	}

	pub async fn read_range(&self, range: Range<u64>) -> Result<Bytes, ReadError> {
		self.reader.read_file_range(&self.view.file, range).await
	}

	/// Reads every byte, feeding each run to `sink`, and checks the whole
	/// file against its recorded hash. The sink must not treat what it got
	/// as Confirmed until this returns `Ok`.
	pub async fn copy_verified(
		&self,
		mut sink: impl FnMut(&[u8]) -> std::io::Result<()> + Send,
	) -> Result<(), ReadError> {
		let mut hasher = blake3::Hasher::new();
		let mut offset = 0u64;
		while offset < self.view.size {
			let end = (offset + reader::READ_RUN).min(self.view.size);
			let bytes = self.read_range(offset..end).await?;
			if bytes.is_empty() {
				return Err(ReadError::ContentMismatch(self.view.path.clone()));
			}
			hasher.update(&bytes);
			sink(&bytes)?;
			offset += bytes.len() as u64;
		}
		if hasher.finalize().as_bytes() != &self.view.content_hash.0 {
			return Err(ReadError::ContentMismatch(self.view.path.clone()));
		}
		Ok(())
	}

	/// Writes every byte to `path`, creating or truncating it, and checks
	/// the whole file against its recorded hash. On a mismatch the file is
	/// left as written; the caller owns `path` and discards it.
	pub async fn write_to(&self, path: &std::path::Path) -> Result<u64, ReadError> {
		use tokio::io::AsyncWriteExt;
		let mut file = tokio::fs::File::create(path).await?;
		let mut hasher = blake3::Hasher::new();
		let mut offset = 0u64;
		while offset < self.view.size {
			let end = (offset + reader::READ_RUN).min(self.view.size);
			let bytes = self.read_range(offset..end).await?;
			if bytes.is_empty() {
				return Err(ReadError::ContentMismatch(self.view.path.clone()));
			}
			hasher.update(&bytes);
			file.write_all(&bytes).await?;
			offset += bytes.len() as u64;
		}
		if hasher.finalize().as_bytes() != &self.view.content_hash.0 {
			return Err(ReadError::ContentMismatch(self.view.path.clone()));
		}
		file.flush().await?;
		file.sync_all().await?;
		Ok(offset)
	}

	/// Reads the whole file and checks it against its Confirmed hash,
	/// discarding the bytes.
	pub async fn finish(&self) -> Result<(), ReadError> {
		self.copy_verified(|_| Ok(())).await
	}
}

/// Splits a drive path into its components, refusing anything that could
/// step outside the drive.
pub(crate) fn components(path: &str) -> Result<Vec<&str>, ReadError> {
	let trimmed = path.trim_matches('/');
	if trimmed.is_empty() {
		return Ok(Vec::new());
	}
	let parts: Vec<&str> = trimmed.split('/').collect();
	if parts
		.iter()
		.any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains('\0') || p.contains('\\'))
	{
		return Err(ReadError::BadPath(path.to_string()));
	}
	Ok(parts)
}

pub(crate) fn join(parent: &str, name: &str) -> String {
	if parent.is_empty() {
		name.to_string()
	} else {
		format!("{parent}/{name}")
	}
}

/// Shared handle to a store, as every reader holds it.
pub type StoreHandle = Arc<dyn BackupStore>;

/// The moment a format timestamp names.
pub fn system_time(ts: &Timestamp) -> std::time::SystemTime {
	let s = ts.as_str();
	let field = |from: usize, to: usize| s[from..to].parse::<i64>().unwrap_or(0);
	let (y, m, d) = (field(0, 4), field(5, 7), field(8, 10));
	let days = days_from_civil(y, m, d);
	let secs = days * 86_400 + field(11, 13) * 3600 + field(14, 16) * 60 + field(17, 19);
	let nanos = field(20, 23) as u32 * 1_000_000;
	if secs >= 0 {
		std::time::UNIX_EPOCH + std::time::Duration::new(secs as u64, nanos)
	} else {
		std::time::UNIX_EPOCH - std::time::Duration::from_secs((-secs) as u64)
			+ std::time::Duration::from_nanos(u64::from(nanos))
	}
}

/// The format's spelling of a moment, truncated to milliseconds.
pub fn timestamp_of(time: std::time::SystemTime) -> Timestamp {
	let millis = match time.duration_since(std::time::UNIX_EPOCH) {
		Ok(d) => d.as_millis() as i64,
		Err(e) => -(e.duration().as_millis() as i64),
	};
	let (secs, ms) = (millis.div_euclid(1000), millis.rem_euclid(1000));
	let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
	let (y, m, d) = civil_from_days(days);
	let text = format!(
		"{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{ms:03}Z",
		rem / 3600,
		rem % 3600 / 60,
		rem % 60
	);
	Timestamp::parse(&text).expect("a formatted timestamp parses")
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
	let y = if m <= 2 { y - 1 } else { y };
	let era = y.div_euclid(400);
	let yoe = y - era * 400;
	let mp = (m + 9) % 12;
	let doy = (153 * mp + 2) / 5 + d - 1;
	let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
	era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
	let z = z + 719_468;
	let era = z.div_euclid(146_097);
	let doe = z - era * 146_097;
	let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	let mp = (5 * doy + 2) / 153;
	let d = doy - (153 * mp + 2) / 5 + 1;
	let m = if mp < 10 { mp + 3 } else { mp - 9 };
	(
		if m <= 2 {
			yoe + era * 400 + 1
		} else {
			yoe + era * 400
		},
		m,
		d,
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn timestamps_round_trip() {
		for text in [
			"1970-01-01T00:00:00.000Z",
			"2026-11-24T07:59:00.123Z",
			"2000-02-29T23:59:59.999Z",
		] {
			let ts = Timestamp::parse(text).unwrap();
			assert_eq!(timestamp_of(system_time(&ts)), ts);
		}
	}

	#[test]
	fn paths_cannot_step_out() {
		assert!(components("a/../b").is_err());
		assert!(components("./a").is_err());
		assert!(components("a//b").is_err());
		assert_eq!(components("/a/b/").unwrap(), ["a", "b"]);
		assert!(components("").unwrap().is_empty());
	}
}
