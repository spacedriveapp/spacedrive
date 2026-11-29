//! # Volume bucket
//!
//! [`VolumeBucket`] lets the backup engine's bucket store write through any
//! [`VolumeBackend`], so a backup can target the same S3-compatible buckets
//! the daemon already tracks as cloud volumes. Conditions map straight onto
//! the backend's conditional writes; the store's probe decides whether the
//! service really enforces them.

use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{BoxStream, StreamExt, TryStreamExt};

use sd_backup::store::bucket::{BucketEntry, BucketError, ObjectBucket, PutCondition};

use crate::volume::{VolumeBackend, VolumeError, WriteCondition};

/// A [`VolumeBackend`] as the raw bucket API of a backup store.
#[derive(Clone)]
pub struct VolumeBucket {
	backend: Arc<dyn VolumeBackend>,
}

impl VolumeBucket {
	pub fn new(backend: Arc<dyn VolumeBackend>) -> Self {
		Self { backend }
	}
}

#[async_trait]
impl ObjectBucket for VolumeBucket {
	async fn put(
		&self,
		key: &str,
		bytes: Bytes,
		condition: PutCondition,
	) -> Result<String, BucketError> {
		let path = Path::new(key);
		let written = bytes.clone();
		let etag = match condition {
			PutCondition::Unconditional => {
				self.backend
					.write(path, bytes)
					.await
					.map_err(bucket_error)?;
				None
			}
			PutCondition::Absent => self
				.backend
				.write_if(path, bytes, WriteCondition::Absent)
				.await
				.map_err(bucket_error)?,
			PutCondition::Matches(tag) => self
				.backend
				.write_if(path, bytes, WriteCondition::Matches(tag))
				.await
				.map_err(bucket_error)?,
		};
		if let Some(etag) = etag {
			return Ok(etag);
		}
		// Some services answer a PUT without its tag. A tag looked up
		// afterwards may belong to another writer's newer object, and handing
		// that back would let this writer's next commit overwrite a head it
		// never saw, so the tag is returned only while it still names these
		// bytes.
		let etag = self
			.backend
			.entity_tag(path)
			.await
			.map_err(bucket_error)?
			.ok_or_else(|| BucketError::Other("the service reported no entity tag".into()))?;
		let current = self
			.backend
			.read_if_match(path, &etag)
			.await
			.map_err(bucket_error)?;
		if current != written {
			return Err(BucketError::Other(
				"the object changed before its entity tag could be read".into(),
			));
		}
		Ok(etag)
	}

	async fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Bytes, BucketError> {
		let path = Path::new(key);
		match range {
			Some(range) => self.backend.read_range(path, range).await,
			None => self.backend.read(path).await,
		}
		.map_err(bucket_error)
	}

	async fn etag(&self, key: &str) -> Result<Option<String>, BucketError> {
		self.backend
			.entity_tag(Path::new(key))
			.await
			.map_err(bucket_error)
	}

	async fn delete(&self, key: &str) -> Result<(), BucketError> {
		match self.backend.delete(Path::new(key)).await {
			Err(error) if is_not_found(&error) => Ok(()),
			other => other.map_err(bucket_error),
		}
	}

	fn list(&self, prefix: &str) -> BoxStream<'_, Result<BucketEntry, BucketError>> {
		self.backend
			.list_flat(Path::new(prefix))
			.map_ok(|entry| BucketEntry {
				key: entry.key,
				size: entry.size,
				created: entry.created,
			})
			.map_err(bucket_error)
			.boxed()
	}

	fn conditional_writes(&self) -> bool {
		self.backend.conditional_writes()
	}
}

fn is_not_found(error: &VolumeError) -> bool {
	matches!(error, VolumeError::Io(e) if e.kind() == std::io::ErrorKind::NotFound)
}

fn bucket_error(error: VolumeError) -> BucketError {
	match error {
		VolumeError::PreconditionFailed(_) => BucketError::PreconditionFailed,
		VolumeError::Unsupported(_) => BucketError::Unsupported,
		ref e if is_not_found(e) => BucketError::NotFound,
		other => BucketError::Other(other.to_string()),
	}
}
