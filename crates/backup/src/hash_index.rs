//! # Content hash index
//!
//! The mount layer asks for bytes by Confirmed hash. The answer comes from a
//! local index from hash to the file that holds it, never from the store:
//! sending a content hash to a backend would tell it what the drive holds.
//!
//! An index only proposes candidates. The reader resolves each one inside
//! its own pinned root and accepts it only when the manifest there is the
//! one the index named and records the same hash, so a stale or wrong index
//! can make a lookup miss but never serve other bytes. The upload side keeps
//! a persisted index and implements [`HashIndex`] over it; [`MemHashIndex`]
//! is rebuilt from the pinned root's manifests when none is supplied.

use std::collections::HashMap;

use async_trait::async_trait;

use sd_backup_format::ids::{ContentHash, FileVersionId, ObjectName};

use crate::restore::{ReadError, VerifiedRoot};

/// One file an index believes holds a hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedFile {
	/// Relative to the drive root, `/`-separated.
	pub path: String,
	pub file_version_id: FileVersionId,
	pub manifest: ObjectName,
}

/// A local lookup from Confirmed hash to candidate files.
#[async_trait]
pub trait HashIndex: Send + Sync {
	/// Candidates for `hash` as of `root`. An index that is not scoped to
	/// one root may return files from other roots; the reader filters them.
	async fn lookup(
		&self,
		root: &VerifiedRoot,
		hash: &ContentHash,
	) -> Result<Vec<IndexedFile>, ReadError>;
}

/// An index built in memory from one root's file manifests.
#[derive(Debug, Default, Clone)]
pub struct MemHashIndex {
	by_hash: HashMap<ContentHash, Vec<IndexedFile>>,
}

impl MemHashIndex {
	pub fn insert(&mut self, hash: ContentHash, file: IndexedFile) {
		self.by_hash.entry(hash).or_default().push(file);
	}

	pub fn get(&self, hash: &ContentHash) -> &[IndexedFile] {
		self.by_hash.get(hash).map(Vec::as_slice).unwrap_or(&[])
	}

	pub fn len(&self) -> usize {
		self.by_hash.len()
	}

	pub fn is_empty(&self) -> bool {
		self.by_hash.is_empty()
	}
}

#[async_trait]
impl HashIndex for MemHashIndex {
	async fn lookup(
		&self,
		_root: &VerifiedRoot,
		hash: &ContentHash,
	) -> Result<Vec<IndexedFile>, ReadError> {
		Ok(self.get(hash).to_vec())
	}
}
