//! Mount bytes from a backup drive.
//!
//! [`BackupProvider`] serves one pinned backup root through the byte plane.
//! Its bytes are decrypted plaintext, so it is only ever cached under
//! [`CachePolicy::MemoryOnly`]: a backup of an encrypted drive must not leave
//! plaintext blocks on this machine's disk. [`cached`] is the one way the
//! resolver should wrap it.
//!
//! A range read authenticates every chunk it touches but is never a
//! Confirmed read of the whole file. A caller that needs Confirmed bytes
//! goes through `DriveReader::open_by_hash` and `HydratedFile::finish`.

use std::ops::Range;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use sd_backup::restore::{system_time, DriveReader, ReadError};

use super::cache::{BlockCache, CachePolicy, CachedProvider};
use super::provider::{ByteError, ByteProvider, ByteStat, ByteTarget, ProviderClass};

/// A pinned backup root as a byte provider. `ByteTarget.path` is a path
/// inside the drive.
pub struct BackupProvider {
	reader: Arc<dyn DriveReader>,
}

impl BackupProvider {
	pub fn new(reader: Arc<dyn DriveReader>) -> Self {
		Self { reader }
	}

	fn drive_path(target: &ByteTarget) -> String {
		target.path.to_string_lossy().replace('\\', "/")
	}
}

fn byte_error(error: ReadError) -> ByteError {
	match error {
		ReadError::NotFound(path) => ByteError::NotFound(path),
		ReadError::NotAFile(path) | ReadError::NotADirectory(path) | ReadError::BadPath(path) => {
			ByteError::NotFound(path)
		}
		ReadError::Store(e) => ByteError::NoBackend(e.to_string()),
		ReadError::MissingEpoch(_) | ReadError::Keys(_) => {
			ByteError::Unsupported(error.to_string())
		}
		other => ByteError::Io(other.to_string()),
	}
}

/// A version for cache keys that changes with every file version, so a new
/// version of a file never meets an old version's blocks.
fn version_key(id: &[u8; 16]) -> u64 {
	let hash = blake3::hash(id);
	u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("8 of 32 bytes"))
}

#[async_trait]
impl ByteProvider for BackupProvider {
	async fn stat(&self, target: &ByteTarget) -> Result<ByteStat, ByteError> {
		let view = self
			.reader
			.stat(&Self::drive_path(target))
			.await
			.map_err(byte_error)?;
		Ok(ByteStat {
			size: view.size,
			modified: Some(system_time(&view.modified_at)),
			version: Some(version_key(&view.file_version_id.0)),
		})
	}

	async fn read_range(&self, target: &ByteTarget, range: Range<u64>) -> Result<Bytes, ByteError> {
		self.reader
			.read_range(&Self::drive_path(target), range)
			.await
			.map_err(byte_error)
	}

	fn class(&self) -> ProviderClass {
		ProviderClass::Cloud
	}
}

/// Wraps a backup provider in the block cache, memory tier only. Without a
/// running cache the provider is served straight through.
pub fn cached(provider: BackupProvider, cache: Option<Arc<BlockCache>>) -> Arc<dyn ByteProvider> {
	let provider: Arc<dyn ByteProvider> = Arc::new(provider);
	match cache {
		Some(cache) => Arc::new(CachedProvider::with_policy(
			provider,
			cache,
			CachePolicy::MemoryOnly,
		)),
		None => provider,
	}
}
