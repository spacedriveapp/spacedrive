//! Cloud storage backend implementation using OpenDAL
//!
//! This module provides cloud storage support for S3, Google Drive, Dropbox,
//! OneDrive, and 40+ other services via Apache OpenDAL.

use async_trait::async_trait;
use bytes::Bytes;
use futures::{stream::BoxStream, StreamExt, TryStreamExt};
use opendal::Lister;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tracing::debug;

use super::{
	BackendType, CloudServiceType, FlatEntry, RawDirEntry, RawMetadata, VolumeBackend,
	WriteCondition,
};
use crate::ops::indexing::state::EntryKind;
use crate::volume::error::VolumeError;

/// How long a bucket's versioning state is trusted before it is checked
/// again.
const VERSIONING_TTL: Duration = Duration::from_secs(60);

/// The object written to learn whether a bucket keeps versions.
const VERSIONING_PROBE: &str = ".spacedrive/versioning-probe";

/// Cloud storage backend powered by OpenDAL
///
/// Provides unified access to S3, Google Drive, Dropbox, OneDrive, and 40+ other
/// cloud services. Uses OpenDAL's Operator abstraction for consistent I/O operations.
#[derive(Debug, Clone)]
pub struct CloudBackend {
	/// OpenDAL operator for cloud I/O
	operator: opendal::Operator,

	/// Cloud service type for metadata
	service_type: CloudServiceType,

	/// Root path within the cloud storage (e.g., bucket prefix)
	root: PathBuf,

	/// When the bucket's versioning was last seen, and whether it was on.
	versioning: Arc<Mutex<Option<(Instant, bool)>>>,
}

impl CloudBackend {
	/// Create a new cloud backend for S3
	///
	/// # Example
	/// ```ignore
	/// let backend = CloudBackend::new_s3(
	///     "my-bucket",
	///     "us-west-2",
	///     "access_key_id",
	///     "secret_access_key",
	///     None, // Custom endpoint (None for AWS)
	/// ).await?;
	/// ```
	pub async fn new_s3(
		bucket: impl AsRef<str>,
		region: impl AsRef<str>,
		access_key_id: impl AsRef<str>,
		secret_access_key: impl AsRef<str>,
		endpoint: Option<String>,
	) -> Result<Self, VolumeError> {
		let mut builder = opendal::services::S3::default()
			.bucket(bucket.as_ref())
			.region(region.as_ref())
			.access_key_id(access_key_id.as_ref())
			.secret_access_key(secret_access_key.as_ref());

		if let Some(ep) = endpoint {
			builder = builder.endpoint(&ep);
		}

		let operator = opendal::Operator::new(builder)
			.map_err(|e| VolumeError::Platform(format!("Failed to create S3 operator: {}", e)))?
			.finish();

		Ok(Self {
			operator,
			service_type: CloudServiceType::S3,
			root: PathBuf::from("/"),
			versioning: Arc::default(),
		})
	}

	/// Create a new cloud backend for Google Drive
	pub async fn new_google_drive(
		access_token: impl AsRef<str>,
		refresh_token: impl AsRef<str>,
		client_id: impl AsRef<str>,
		client_secret: impl AsRef<str>,
		root: Option<String>,
	) -> Result<Self, VolumeError> {
		let mut builder = opendal::services::Gdrive::default()
			.access_token(access_token.as_ref())
			.refresh_token(refresh_token.as_ref())
			.client_id(client_id.as_ref())
			.client_secret(client_secret.as_ref());

		if let Some(r) = &root {
			builder = builder.root(r);
		}

		let operator = opendal::Operator::new(builder)
			.map_err(|e| {
				VolumeError::Platform(format!("Failed to create Google Drive operator: {}", e))
			})?
			.finish();

		Ok(Self {
			operator,
			service_type: CloudServiceType::GoogleDrive,
			root: PathBuf::from(root.unwrap_or_else(|| "/".to_string())),
			versioning: Arc::default(),
		})
	}

	/// Create a new cloud backend for OneDrive
	pub async fn new_onedrive(
		access_token: impl AsRef<str>,
		refresh_token: impl AsRef<str>,
		client_id: impl AsRef<str>,
		client_secret: impl AsRef<str>,
		root: Option<String>,
	) -> Result<Self, VolumeError> {
		let mut builder = opendal::services::Onedrive::default()
			.access_token(access_token.as_ref())
			.refresh_token(refresh_token.as_ref())
			.client_id(client_id.as_ref())
			.client_secret(client_secret.as_ref());

		if let Some(r) = &root {
			builder = builder.root(r);
		}

		let operator = opendal::Operator::new(builder)
			.map_err(|e| {
				VolumeError::Platform(format!("Failed to create OneDrive operator: {}", e))
			})?
			.finish();

		Ok(Self {
			operator,
			service_type: CloudServiceType::OneDrive,
			root: PathBuf::from(root.unwrap_or_else(|| "/".to_string())),
			versioning: Arc::default(),
		})
	}

	/// Create a new cloud backend for Dropbox
	///
	/// Uses OAuth 2.0 refresh token for long-term access. OpenDAL automatically
	/// refreshes the access token when it expires, ensuring continuous operation
	/// without manual intervention.
	pub async fn new_dropbox(
		refresh_token: impl AsRef<str>,
		client_id: impl AsRef<str>,
		client_secret: impl AsRef<str>,
		root: Option<String>,
	) -> Result<Self, VolumeError> {
		let mut builder = opendal::services::Dropbox::default()
			.refresh_token(refresh_token.as_ref())
			.client_id(client_id.as_ref())
			.client_secret(client_secret.as_ref());

		if let Some(r) = &root {
			builder = builder.root(r);
		}

		let operator = opendal::Operator::new(builder)
			.map_err(|e| {
				VolumeError::Platform(format!("Failed to create Dropbox operator: {}", e))
			})?
			.finish();

		Ok(Self {
			operator,
			service_type: CloudServiceType::Dropbox,
			root: PathBuf::from(root.unwrap_or_else(|| "/".to_string())),
			versioning: Arc::default(),
		})
	}

	/// Create a new cloud backend for Azure Blob Storage
	pub async fn new_azure_blob(
		container: impl AsRef<str>,
		account_name: impl AsRef<str>,
		account_key: impl AsRef<str>,
		endpoint: Option<String>,
	) -> Result<Self, VolumeError> {
		let mut builder = opendal::services::Azblob::default()
			.container(container.as_ref())
			.account_name(account_name.as_ref())
			.account_key(account_key.as_ref());

		if let Some(ep) = endpoint {
			builder = builder.endpoint(&ep);
		}

		let operator = opendal::Operator::new(builder)
			.map_err(|e| {
				VolumeError::Platform(format!("Failed to create Azure Blob operator: {}", e))
			})?
			.finish();

		Ok(Self {
			operator,
			service_type: CloudServiceType::AzureBlob,
			root: PathBuf::from("/"),
			versioning: Arc::default(),
		})
	}

	/// Create a new cloud backend for Google Cloud Storage
	pub async fn new_google_cloud_storage(
		bucket: impl AsRef<str>,
		credential: impl AsRef<str>,
		root: Option<String>,
		endpoint: Option<String>,
	) -> Result<Self, VolumeError> {
		let mut builder = opendal::services::Gcs::default()
			.bucket(bucket.as_ref())
			.credential(credential.as_ref());

		if let Some(r) = &root {
			builder = builder.root(r);
		}

		if let Some(ep) = endpoint {
			builder = builder.endpoint(&ep);
		}

		let operator = opendal::Operator::new(builder)
			.map_err(|e| VolumeError::Platform(format!("Failed to create GCS operator: {}", e)))?
			.finish();

		Ok(Self {
			operator,
			service_type: CloudServiceType::GoogleCloudStorage,
			root: PathBuf::from(root.unwrap_or_else(|| "/".to_string())),
			versioning: Arc::default(),
		})
	}

	/// Create a cloud backend from a pre-configured OpenDAL operator
	pub fn from_operator(operator: opendal::Operator, service_type: CloudServiceType) -> Self {
		Self {
			operator,
			service_type,
			root: PathBuf::from("/"),
			versioning: Arc::default(),
		}
	}
}

/// An OpenDAL failure as a volume error, keeping the kinds callers act on:
/// a missing object stays `NotFound` and a refused condition stays a
/// precondition failure.
fn volume_error(error: opendal::Error) -> VolumeError {
	match error.kind() {
		opendal::ErrorKind::NotFound => {
			VolumeError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, error))
		}
		opendal::ErrorKind::ConditionNotMatch => VolumeError::PreconditionFailed(error.to_string()),
		opendal::ErrorKind::PermissionDenied => VolumeError::PermissionDenied(error.to_string()),
		opendal::ErrorKind::Unsupported => VolumeError::Unsupported(error.to_string()),
		_ => VolumeError::Io(std::io::Error::new(std::io::ErrorKind::Other, error)),
	}
}

/// [`volume_error`] for a request that named a version: an object deleted
/// since its tag was read is as changed as one rewritten.
fn changed(error: opendal::Error) -> VolumeError {
	match error.kind() {
		opendal::ErrorKind::NotFound => VolumeError::PreconditionFailed(error.to_string()),
		_ => volume_error(error),
	}
}

impl CloudBackend {
	/// Convert path to cloud storage path (removes leading /)
	fn to_cloud_path(&self, path: &Path) -> String {
		// Cloud storage paths should not have leading /
		path.to_str()
			.unwrap_or("")
			.trim_start_matches('/')
			.to_string()
	}
}

#[async_trait]
impl VolumeBackend for CloudBackend {
	async fn read(&self, path: &Path) -> Result<Bytes, VolumeError> {
		let cloud_path = self.to_cloud_path(path);
		debug!("CloudBackend::read: {}", cloud_path);

		let data = self
			.operator
			.read(&cloud_path)
			.await
			.map_err(volume_error)?;

		Ok(data.to_bytes())
	}

	async fn read_range(&self, path: &Path, range: Range<u64>) -> Result<Bytes, VolumeError> {
		let cloud_path = self.to_cloud_path(path);
		debug!(
			"CloudBackend::read_range: {} ({}..{})",
			cloud_path, range.start, range.end
		);

		let data = self
			.operator
			.read_with(&cloud_path)
			.range(range.start..range.end)
			.await
			.map_err(volume_error)?;

		Ok(data.to_bytes())
	}

	async fn write(&self, path: &Path, data: Bytes) -> Result<(), VolumeError> {
		let cloud_path = self.to_cloud_path(path);
		debug!("CloudBackend::write: {} ({} bytes)", cloud_path, data.len());

		self.operator
			.write(&cloud_path, data)
			.await
			.map_err(volume_error)?;

		Ok(())
	}

	async fn read_dir(&self, path: &Path) -> Result<Vec<RawDirEntry>, VolumeError> {
		// A listing without the trailing `/` names the prefix itself rather
		// than what is under it.
		let cloud_path = match self.to_cloud_path(path).trim_end_matches('/') {
			"" => "/".to_string(),
			prefix => format!("{prefix}/"),
		};
		debug!("CloudBackend::read_dir: {}", cloud_path);

		let mut entries = Vec::new();
		let lister = self
			.operator
			.lister(&cloud_path)
			.await
			.map_err(volume_error)?;

		// Collect entries from async iterator

		let mut lister = lister;
		while let Some(entry_result) = lister.try_next().await.transpose() {
			let entry = entry_result.map_err(volume_error)?;
			if entry.path() == cloud_path || entry.path().trim_end_matches('/').is_empty() {
				continue;
			}

			let metadata = entry.metadata();
			let name = entry
				.name()
				.trim_end_matches('/')
				.split('/')
				.last()
				.unwrap_or(entry.name())
				.to_string();

			let kind = if metadata.is_dir() {
				EntryKind::Directory
			} else {
				EntryKind::File
			};

			entries.push(RawDirEntry {
				name,
				kind,
				size: metadata.content_length(),
				modified: metadata.last_modified().map(|t| {
					// Convert chrono::DateTime to SystemTime
					SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(t.timestamp() as u64)
				}),
				// Object storage exposes neither birth time, access time nor
				// unix permissions.
				created: None,
				accessed: None,
				inode: None,
				permissions: None,
				uid: None,
				gid: None,
				link_target: None,
				etag: metadata.etag().map(str::to_string),
			});
		}

		Ok(entries)
	}

	async fn metadata(&self, path: &Path) -> Result<RawMetadata, VolumeError> {
		let cloud_path = self.to_cloud_path(path);
		debug!("CloudBackend::metadata: {}", cloud_path);

		let metadata = self
			.operator
			.stat(&cloud_path)
			.await
			.map_err(volume_error)?;

		let kind = if metadata.is_dir() {
			EntryKind::Directory
		} else {
			EntryKind::File
		};

		let modified = metadata.last_modified().map(|t| {
			// Convert chrono::DateTime to SystemTime
			SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(t.timestamp() as u64)
		});

		Ok(RawMetadata {
			kind,
			size: metadata.content_length(),
			modified,
			created: None, // Most cloud services don't provide creation time
			accessed: None,
			inode: None,       // Cloud storage doesn't have inodes
			permissions: None, // Cloud backends don't have Unix permissions
			uid: None,
			gid: None,
			link_target: None,
		})
	}

	async fn exists(&self, path: &Path) -> Result<bool, VolumeError> {
		let cloud_path = self.to_cloud_path(path);
		// OpenDAL doesn't have a direct exists() method, use stat() instead
		match self.operator.stat(&cloud_path).await {
			Ok(_) => Ok(true),
			Err(_) => Ok(false),
		}
	}

	async fn delete(&self, path: &Path) -> Result<(), VolumeError> {
		let cloud_path = self.to_cloud_path(path);
		debug!("CloudBackend::delete: {}", cloud_path);

		// Check if it's a directory
		let metadata = self
			.operator
			.stat(&cloud_path)
			.await
			.map_err(volume_error)?;

		if metadata.is_dir() {
			// Delete directory recursively
			self.operator
				.remove_all(&cloud_path)
				.await
				.map_err(volume_error)?;
		} else {
			// Delete file
			self.operator
				.delete(&cloud_path)
				.await
				.map_err(volume_error)?;
		}

		Ok(())
	}

	async fn create_directory(&self, path: &Path, recursive: bool) -> Result<(), VolumeError> {
		let mut cloud_path = self.to_cloud_path(path);
		debug!(
			"CloudBackend::create_directory: {} (recursive: {})",
			cloud_path, recursive
		);

		// Cloud storage directories are implicit, created by writing a marker object
		// Ensure path ends with / to indicate directory
		if !cloud_path.ends_with('/') {
			cloud_path.push('/');
		}

		// OpenDAL's create_dir creates the directory (some backends need explicit creation)
		self.operator
			.create_dir(&cloud_path)
			.await
			.map_err(volume_error)?;

		Ok(())
	}

	fn list_flat(&self, prefix: &Path) -> BoxStream<'_, Result<FlatEntry, VolumeError>> {
		let mut cloud_path = self.to_cloud_path(prefix);
		if !cloud_path.is_empty() && !cloud_path.ends_with('/') {
			cloud_path.push('/');
		}
		debug!("CloudBackend::list_flat: {}", cloud_path);
		let lister = async move { self.operator.lister_with(&cloud_path).recursive(true).await };
		futures::stream::once(lister)
			.try_flatten()
			.map_err(volume_error)
			.try_filter_map(|entry| async move {
				let metadata = entry.metadata();
				if metadata.is_dir() {
					return Ok(None);
				}
				// S3 reports the last write, not a birth time. Backup objects
				// are written once and never replaced, so for them the two are
				// the same instant.
				let created = metadata.last_modified().and_then(|t| {
					let secs = u64::try_from(t.timestamp()).ok()?;
					Some(SystemTime::UNIX_EPOCH + Duration::new(secs, t.timestamp_subsec_nanos()))
				});
				Ok(Some(FlatEntry {
					key: entry.path().to_string(),
					size: metadata.content_length(),
					created,
				}))
			})
			.boxed()
	}

	fn conditional_writes(&self) -> bool {
		let capability = self.operator.info().full_capability();
		capability.write_with_if_match
			&& capability.write_with_if_not_exists
			&& capability.read_with_if_match
	}

	async fn write_if(
		&self,
		path: &Path,
		data: Bytes,
		condition: WriteCondition,
	) -> Result<Option<String>, VolumeError> {
		let cloud_path = self.to_cloud_path(path);
		debug!(
			"CloudBackend::write_if: {} ({} bytes, {:?})",
			cloud_path,
			data.len(),
			condition
		);
		if !self.conditional_writes() {
			return Err(VolumeError::Unsupported(format!(
				"{:?} cannot refuse a write against a changed object",
				self.service_type
			)));
		}
		let write = self.operator.write_with(&cloud_path, data);
		let metadata = match &condition {
			WriteCondition::Matches(etag) => write.if_match(etag).await,
			WriteCondition::Absent => write.if_not_exists(true).await,
		}
		.map_err(changed)?;
		Ok(metadata.etag().map(str::to_string))
	}

	async fn entity_tag(&self, path: &Path) -> Result<Option<String>, VolumeError> {
		let cloud_path = self.to_cloud_path(path);
		match self.operator.stat(&cloud_path).await {
			Ok(metadata) => metadata
				.etag()
				.map(|etag| Some(etag.to_string()))
				.ok_or_else(|| {
					VolumeError::Unsupported(format!(
						"{:?} reports no entity tag for {cloud_path}",
						self.service_type
					))
				}),
			Err(error) if error.kind() == opendal::ErrorKind::NotFound => Ok(None),
			Err(error) => Err(volume_error(error)),
		}
	}

	async fn read_if_match(&self, path: &Path, etag: &str) -> Result<Bytes, VolumeError> {
		let cloud_path = self.to_cloud_path(path);
		let data = self
			.operator
			.read_with(&cloud_path)
			.if_match(etag)
			.await
			.map_err(changed)?;
		Ok(data.to_bytes())
	}

	async fn read_range_if_match(
		&self,
		path: &Path,
		range: std::ops::Range<u64>,
		etag: &str,
	) -> Result<Bytes, VolumeError> {
		let data = self
			.operator
			.read_with(&self.to_cloud_path(path))
			.range(range)
			.if_match(etag)
			.await
			.map_err(changed)?;
		Ok(data.to_bytes())
	}

	async fn delete_if_match(&self, path: &Path, etag: &str) -> Result<(), VolumeError> {
		// OpenDAL sends no If-Match on an S3 DeleteObject, so the tag is
		// checked just before the delete instead.
		if self.entity_tag(path).await?.as_deref() != Some(etag) {
			return Err(VolumeError::PreconditionFailed(format!(
				"{} changed before it could be deleted",
				path.display()
			)));
		}
		self.operator
			.delete(&self.to_cloud_path(path))
			.await
			.map_err(volume_error)
	}

	async fn holds_marker(&self, path: &Path) -> Result<bool, VolumeError> {
		let cloud_path = self.to_cloud_path(path);
		// A flat listing returns keys in order, so a marker is the first key.
		let mut lister = self
			.operator
			.lister_with(&cloud_path)
			.recursive(true)
			.limit(1)
			.await
			.map_err(volume_error)?;
		Ok(match lister.try_next().await.map_err(volume_error)? {
			Some(entry) => entry.path() == cloud_path,
			None => false,
		})
	}

	async fn delete_marker(&self, path: &Path) -> Result<(), VolumeError> {
		let cloud_path = self.to_cloud_path(path);
		if !cloud_path.ends_with('/') {
			return Err(VolumeError::Unsupported(format!(
				"{cloud_path} is not a directory marker"
			)));
		}
		// Operator::delete removes the one key; remove_all would take the
		// objects below it too.
		self.operator
			.delete(&cloud_path)
			.await
			.map_err(volume_error)
	}

	async fn deletes_are_recoverable(&self) -> Result<bool, VolumeError> {
		if self.service_type != CloudServiceType::S3 {
			return Ok(false);
		}
		if let Some((seen, on)) = *self.versioning.lock().expect("versioning cache") {
			if seen.elapsed() < VERSIONING_TTL {
				return Ok(on);
			}
		}
		// OpenDAL has no GetBucketVersioning, but a write answers with the
		// version it made: an id while versioning is on, none or "null"
		// while it is off or suspended. The probe is empty and sits beside
		// the bucket's Spacedrive trash.
		let written = self
			.operator
			.write(VERSIONING_PROBE, Vec::<u8>::new())
			.await
			.map_err(volume_error)?;
		let on = written.version().is_some_and(|version| version != "null");
		*self.versioning.lock().expect("versioning cache") = Some((Instant::now(), on));
		Ok(on)
	}

	async fn copy_within(&self, from: &Path, to: &Path) -> Result<(), VolumeError> {
		self.operator
			.copy(&self.to_cloud_path(from), &self.to_cloud_path(to))
			.await
			.map_err(changed)
	}

	async fn stream_if_match(
		&self,
		path: &Path,
		etag: &str,
	) -> Result<BoxStream<'static, Result<Bytes, VolumeError>>, VolumeError> {
		let cloud_path = self.to_cloud_path(path);
		let reader = self
			.operator
			.reader_with(&cloud_path)
			.if_match(etag)
			.await
			.map_err(changed)?;
		let stream = reader.into_bytes_stream(..).await.map_err(changed)?;
		// Each ranged request carries If-Match, so a change mid-stream comes
		// back as an opendal error inside the io error.
		Ok(stream
			.map_err(|error| {
				let refused = error
					.get_ref()
					.and_then(|inner| inner.downcast_ref::<opendal::Error>())
					.is_some_and(|inner| {
						matches!(
							inner.kind(),
							opendal::ErrorKind::ConditionNotMatch | opendal::ErrorKind::NotFound
						)
					});
				if refused {
					VolumeError::PreconditionFailed(error.to_string())
				} else {
					VolumeError::Io(error)
				}
			})
			.boxed())
	}

	fn is_local(&self) -> bool {
		false
	}

	fn backend_type(&self) -> BackendType {
		BackendType::Cloud(self.service_type)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test]
	async fn a_service_without_conditional_writes_refuses_them() {
		let operator = opendal::Operator::new(opendal::services::Memory::default())
			.expect("memory operator")
			.finish();
		let backend = CloudBackend::from_operator(operator, CloudServiceType::Other);
		assert!(!backend.conditional_writes());
		let refused = backend
			.write_if(Path::new("a.txt"), Bytes::from("x"), WriteCondition::Absent)
			.await;
		assert!(matches!(refused, Err(VolumeError::Unsupported(_))));
		assert!(!backend.exists(Path::new("a.txt")).await.unwrap());
	}

	#[test]
	fn opendal_kinds_survive_as_volume_errors() {
		let missing = volume_error(opendal::Error::new(opendal::ErrorKind::NotFound, "gone"));
		assert!(
			matches!(missing, VolumeError::Io(ref e) if e.kind() == std::io::ErrorKind::NotFound)
		);
		let changed = volume_error(opendal::Error::new(
			opendal::ErrorKind::ConditionNotMatch,
			"etag",
		));
		assert!(matches!(changed, VolumeError::PreconditionFailed(_)));
	}

	// Note: These tests require actual cloud credentials and are disabled by default
	// They serve as examples of how to use the CloudBackend

	#[tokio::test]
	#[ignore]
	async fn test_cloud_backend_s3() {
		// This test requires actual S3 credentials
		// Set these environment variables to run:
		// AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY, AWS_BUCKET, AWS_REGION

		let bucket = std::env::var("AWS_BUCKET").unwrap();
		let region = std::env::var("AWS_REGION").unwrap_or_else(|_| "us-east-1".to_string());
		let access_key = std::env::var("AWS_ACCESS_KEY_ID").unwrap();
		let secret_key = std::env::var("AWS_SECRET_ACCESS_KEY").unwrap();

		let backend = CloudBackend::new_s3(&bucket, &region, &access_key, &secret_key, None)
			.await
			.unwrap();

		// Test write
		let test_data = Bytes::from("Hello, cloud!");
		backend
			.write(Path::new("test.txt"), test_data.clone())
			.await
			.unwrap();

		// Test read
		let read_data = backend.read(Path::new("test.txt")).await.unwrap();
		assert_eq!(test_data, read_data);

		// Test metadata
		let metadata = backend.metadata(Path::new("test.txt")).await.unwrap();
		assert_eq!(metadata.size, test_data.len() as u64);
		assert_eq!(metadata.kind, EntryKind::File);

		// Test exists
		assert!(backend.exists(Path::new("test.txt")).await.unwrap());
	}
}
