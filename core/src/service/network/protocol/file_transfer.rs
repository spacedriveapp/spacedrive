//! File transfer protocol for cross-device file operations

use super::staged_receive::{self, StagedReceive};
use crate::service::network::device::PairingLease;
use crate::service::network::utils::logging::NetworkLogger;
use crate::service::network::{NetworkingError, Result};
use async_trait::async_trait;
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use std::{
	collections::{HashMap, VecDeque},
	path::{Path, PathBuf},
	sync::{Arc, RwLock},
	time::{Duration, SystemTime},
};
use tokio::{fs::File, io::AsyncReadExt};
use uuid::Uuid;

// Encryption imports
use chacha20poly1305::{
	aead::{Aead, AeadCore, KeyInit, OsRng},
	ChaCha20Poly1305, Nonce,
};
use hkdf::Hkdf;
use sha2::Sha256;

/// Largest message a stream may carry.
///
/// The largest valid one is a 64 KiB chunk. MessagePack writes `Vec<u8>` as an
/// array of integers, up to two bytes each, so a chunk takes about 128 KiB.
const MAX_MESSAGE_SIZE: usize = 1024 * 1024;

/// Finished pushes remembered, so a repeated completion changes nothing.
const FINISHED_PUSHES: usize = 1024;

/// Refused requests one stream remembers, to answer their completions.
const REFUSED_PER_STREAM: usize = 64;

/// A push that landed: who sent it, and what its completion declared.
struct FinishedPush {
	device_id: Uuid,
	transfer_id: Uuid,
	total_bytes: u64,
	final_checksum: String,
}

/// Session keys for device-to-device encryption
#[derive(Debug, Clone)]
pub struct SessionKeys {
	pub send_key: Vec<u8>,    // 32-byte HKDF-derived send key
	pub receive_key: Vec<u8>, // 32-byte HKDF-derived receive key
}

/// File transfer protocol handler
pub struct FileTransferProtocolHandler {
	/// Active transfer sessions
	sessions: Arc<RwLock<HashMap<Uuid, TransferSession>>>,
	/// Partials for pushes this device is receiving, keyed by transfer id.
	/// Removing an entry without committing it deletes the partial.
	staged: Arc<std::sync::Mutex<HashMap<Uuid, StagedReceive>>>,
	/// The latest pushes that landed, oldest first.
	finished: Arc<std::sync::Mutex<VecDeque<FinishedPush>>>,
	/// Protocol configuration
	config: TransferConfig,
	/// Device registry for session keys
	device_registry:
		Option<Arc<tokio::sync::RwLock<crate::service::network::device::DeviceRegistry>>>,
	/// Logger for protocol operations
	logger: Arc<dyn NetworkLogger>,
	/// Allowed paths for file transfers (source roots).
	/// File writes are restricted to these directories for security.
	allowed_paths: Arc<RwLock<Vec<PathBuf>>>,
	/// Core context for source root lookup (if available).
	core_context: Option<std::sync::Arc<crate::context::CoreContext>>,
}

/// Configuration for file transfers
#[derive(Debug, Clone)]
pub struct TransferConfig {
	/// Default chunk size for file streaming
	pub chunk_size: u32,
	/// Maximum concurrent transfers
	pub max_concurrent_transfers: u32,
	/// Transfer timeout
	pub transfer_timeout: Duration,
	/// Enable integrity verification
	pub verify_checksums: bool,
}

impl Default for TransferConfig {
	fn default() -> Self {
		Self {
			chunk_size: 64 * 1024, // 64KB chunks
			max_concurrent_transfers: 10,
			transfer_timeout: Duration::from_secs(300), // 5 minutes
			verify_checksums: true,
		}
	}
}

/// Active transfer session
#[derive(Debug, Clone)]
pub struct TransferSession {
	pub id: Uuid,
	pub file_metadata: FileMetadata,
	pub mode: TransferMode,
	pub state: TransferState,
	pub created_at: SystemTime,
	pub bytes_transferred: u64,
	pub chunks_received: Vec<u32>,
	pub source_device: Option<Uuid>,
	pub destination_device: Option<Uuid>,
	pub destination_path: String,
}

/// Transfer state machine
#[derive(Debug, Clone, PartialEq)]
pub enum TransferState {
	/// Waiting for transfer to be accepted
	Pending,
	/// Transfer in progress
	Active,
	/// Transfer completed successfully
	Completed,
	/// Transfer failed
	Failed(String),
	/// Transfer cancelled
	Cancelled,
}

/// Transfer modes for different use cases
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TransferMode {
	/// Trusted device copy (automatic, uses session keys)
	TrustedCopy,
	/// Ephemeral sharing (requires consent, uses ephemeral keys)
	EphemeralShare {
		ephemeral_pubkey: [u8; 32],
		sender_identity: String,
	},
}

/// File metadata for transfer operations
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileMetadata {
	pub name: String,
	pub size: u64,
	pub modified: Option<SystemTime>,
	pub is_directory: bool,
	pub checksum: Option<String>, // ContentHashGenerator hash
	pub mime_type: Option<String>,
}

/// Universal message types for file operations
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FileTransferMessage {
	/// Request to initiate file transfer (PUSH: sender → receiver)
	TransferRequest {
		transfer_id: Uuid,
		file_metadata: FileMetadata,
		transfer_mode: TransferMode,
		chunk_size: u32,
		total_chunks: u32,
		destination_path: String,
	},

	/// Response to transfer request
	TransferResponse {
		transfer_id: Uuid,
		accepted: bool,
		reason: Option<String>,
		supported_resume: bool,
	},

	/// File data chunk
	FileChunk {
		transfer_id: Uuid,
		chunk_index: u32,
		data: Vec<u8>,            // Encrypted data
		nonce: [u8; 12],          // ChaCha20-Poly1305 nonce
		chunk_checksum: [u8; 32], // Checksum of original (unencrypted) data
	},

	/// Acknowledge received chunk
	ChunkAck {
		transfer_id: Uuid,
		chunk_index: u32,
		next_expected: u32,
	},

	/// Transfer completion notification
	TransferComplete {
		transfer_id: Uuid,
		/// Hex blake3 of every file byte (`ContentHashGenerator::generate_integrity_hash`).
		/// Empty when the sender could not compute it.
		final_checksum: String,
		total_bytes: u64,
	},

	/// Transfer error or cancellation
	TransferError {
		transfer_id: Uuid,
		error_type: TransferErrorType,
		message: String,
		recoverable: bool,
	},

	/// Final acknowledgment from receiver after getting TransferComplete
	TransferFinalAck { transfer_id: Uuid },

	/// Request to pull a file from remote device (PULL: requester ← source)
	PullRequest {
		/// Unique identifier for this transfer
		transfer_id: Uuid,
		/// The path on the remote device to pull from
		source_path: PathBuf,
		/// The device ID making the request
		requested_by: Uuid,
	},

	/// Response to a pull request
	PullResponse {
		transfer_id: Uuid,
		/// File metadata if accepted
		file_metadata: Option<FileMetadata>,
		/// Whether the pull was accepted
		accepted: bool,
		/// Error message if rejected
		error: Option<String>,
	},

	/// Sent before a `TransferRequest` whose file may replace what is at its
	/// destination. Without it a push never replaces anything. A receiver
	/// that predates it cannot read it and passes over it. Keep it last, so
	/// the variants before it keep their numbers on the wire.
	TransferPolicy { transfer_id: Uuid, replace: bool },
}

/// Types of transfer errors
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TransferErrorType {
	NetworkError,
	FileSystemError,
	PermissionDenied,
	InsufficientSpace,
	ChecksumMismatch,
	Timeout,
	Cancelled,
	ProtocolError,
	PathNotFound,
	AccessDenied,
}

/// Transfer direction for cross-device operations
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
	/// Local source -> Remote destination (existing PUSH behavior)
	Push,
	/// Remote source -> Local destination (new PULL behavior)
	Pull,
}

impl FileTransferProtocolHandler {
	/// Create a new file transfer protocol handler
	pub fn new(config: TransferConfig, logger: Arc<dyn NetworkLogger>) -> Self {
		Self {
			sessions: Arc::new(RwLock::new(HashMap::new())),
			staged: Arc::new(std::sync::Mutex::new(HashMap::new())),
			finished: Arc::new(std::sync::Mutex::new(VecDeque::new())),
			config,
			device_registry: None,
			logger,
			allowed_paths: Arc::new(RwLock::new(Vec::new())),
			core_context: None,
		}
	}

	/// Helper function to create a truncated version of FileTransferMessage for logging
	fn truncate_message_for_logging(message: &FileTransferMessage) -> String {
		match message {
			FileTransferMessage::TransferRequest {
				transfer_id,
				file_metadata,
				transfer_mode,
				chunk_size,
				total_chunks,
				destination_path,
			} => {
				format!("TransferRequest {{ transfer_id: {}, file_metadata: FileMetadata {{ name: \"{}\", size: {}, is_directory: {}, checksum: {:?}, .. }}, transfer_mode: {:?}, chunk_size: {}, total_chunks: {}, destination_path: \"{}\" }}",
					transfer_id, file_metadata.name, file_metadata.size, file_metadata.is_directory,
					file_metadata.checksum.as_ref().map(|c| &c[..16]).unwrap_or("None"),
					transfer_mode, chunk_size, total_chunks, destination_path)
			}
			FileTransferMessage::FileChunk {
				transfer_id,
				chunk_index,
				data,
				nonce,
				chunk_checksum,
			} => {
				format!("FileChunk {{ transfer_id: {}, chunk_index: {}, data: [{} bytes], nonce: [{} bytes], chunk_checksum: [{} bytes] }}",
					transfer_id, chunk_index, data.len(), nonce.len(), chunk_checksum.len())
			}
			FileTransferMessage::TransferComplete {
				transfer_id,
				final_checksum,
				total_bytes,
			} => {
				format!("TransferComplete {{ transfer_id: {}, final_checksum: \"{}\", total_bytes: {} }}",
					transfer_id,
					if final_checksum.len() > 16 { format!("{}...", &final_checksum[..16]) } else { final_checksum.clone() },
					total_bytes)
			}
			FileTransferMessage::TransferResponse {
				transfer_id,
				accepted,
				reason,
				supported_resume,
			} => {
				format!("TransferResponse {{ transfer_id: {}, accepted: {}, reason: {:?}, supported_resume: {} }}",
					transfer_id, accepted, reason, supported_resume)
			}
			FileTransferMessage::ChunkAck {
				transfer_id,
				chunk_index,
				next_expected,
			} => {
				format!(
					"ChunkAck {{ transfer_id: {}, chunk_index: {}, next_expected: {} }}",
					transfer_id, chunk_index, next_expected
				)
			}
			FileTransferMessage::TransferError {
				transfer_id,
				error_type,
				message,
				recoverable,
			} => {
				format!("TransferError {{ transfer_id: {}, error_type: {:?}, message: \"{}\", recoverable: {} }}",
					transfer_id, error_type, message, recoverable)
			}
			FileTransferMessage::TransferFinalAck { transfer_id } => {
				format!("TransferFinalAck {{ transfer_id: {} }}", transfer_id)
			}
			FileTransferMessage::TransferPolicy {
				transfer_id,
				replace,
			} => {
				format!(
					"TransferPolicy {{ transfer_id: {}, replace: {} }}",
					transfer_id, replace
				)
			}
			FileTransferMessage::PullRequest {
				transfer_id,
				source_path,
				requested_by,
			} => {
				format!(
					"PullRequest {{ transfer_id: {}, source_path: \"{}\", requested_by: {} }}",
					transfer_id,
					source_path.display(),
					requested_by
				)
			}
			FileTransferMessage::PullResponse {
				transfer_id,
				file_metadata,
				accepted,
				error,
			} => {
				format!(
					"PullResponse {{ transfer_id: {}, file_metadata: {:?}, accepted: {}, error: {:?} }}",
					transfer_id,
					file_metadata.as_ref().map(|m| &m.name),
					accepted,
					error
				)
			}
		}
	}

	/// Set the device registry for session key lookup
	pub fn set_device_registry(
		&mut self,
		device_registry: Arc<tokio::sync::RwLock<crate::service::network::device::DeviceRegistry>>,
	) {
		self.device_registry = Some(device_registry);
	}

	/// A lease on the pairing behind a node, or `None` when it is not paired
	/// or there is no registry to ask.
	async fn lease(&self, node_id: EndpointId) -> Option<PairingLease> {
		let registry = self.device_registry.as_ref()?.read().await;
		registry.lease_for_node(node_id)
	}

	/// Set the allowed paths for file transfers.
	/// Only paths under these directories will be accepted for read/write operations.
	/// This is a critical security measure to prevent arbitrary file access.
	pub fn set_allowed_paths(&self, paths: Vec<PathBuf>) {
		let mut allowed = self.allowed_paths.write().unwrap();
		*allowed = paths;
	}

	/// Add a single allowed path.
	pub fn add_allowed_path(&self, path: PathBuf) {
		let mut allowed = self.allowed_paths.write().unwrap();
		if !allowed.iter().any(|p| p == &path) {
			allowed.push(path);
		}
	}

	/// Set the core context for source root lookup.
	/// This enables the handler to allow every registered source root.
	pub fn set_context(&mut self, context: std::sync::Arc<crate::context::CoreContext>) {
		self.core_context = Some(context);
	}

	/// The journal that names open partials, when a data directory is known.
	fn receive_journal(&self) -> Option<PathBuf> {
		self.core_context
			.as_ref()
			.map(|context| context.data_dir.join(staged_receive::JOURNAL_DIR))
	}

	/// Remove partials that receives killed with an earlier process left.
	///
	/// Call this once, before the handler is registered, so no receive of
	/// this process has written a journal entry yet.
	pub async fn sweep_abandoned_receives(&self) {
		if let Some(journal) = self.receive_journal() {
			staged_receive::sweep(&journal).await;
		}
	}

	/// Open a partial beside `destination` for a file arriving from a peer.
	pub(crate) async fn stage_receive(&self, destination: &Path) -> std::io::Result<StagedReceive> {
		StagedReceive::create(destination, self.receive_journal().as_deref()).await
	}

	/// Stage a push this device has accepted, so its chunks have a file to land in.
	async fn stage_push(&self, transfer_id: Uuid, destination: &Path) -> Result<()> {
		let staged = self.stage_receive(destination).await.map_err(|e| {
			NetworkingError::file_system_error(format!("Failed to stage received file: {}", e))
		})?;
		self.staged.lock().unwrap().insert(transfer_id, staged);
		Ok(())
	}

	/// Verify a received push and move it to its destination.
	///
	/// The partial must hold exactly `total_bytes` and, when checksums are on
	/// and the sender sent one, hash to `final_checksum`. Only then is it
	/// given the destination's name. On any failure the partial is removed.
	///
	/// `replace` says whether the push may take the place of a file already at
	/// the destination, which then goes to the Trash. Without it the push
	/// lands only where nothing is.
	///
	/// A completion repeated for a push that landed changes nothing.
	///
	/// Success does not say this push wrote what is at the destination: a
	/// replacement identical to the file there leaves that file. It must never
	/// be taken as leave to delete a move's source.
	///
	/// Errors go to the sending device, so they name no path.
	async fn finish_push(
		&self,
		device_id: Uuid,
		transfer_id: Uuid,
		final_checksum: &str,
		total_bytes: u64,
		replace: bool,
	) -> Result<()> {
		let earlier = self
			.finished
			.lock()
			.unwrap()
			.iter()
			.find(|done| done.device_id == device_id && done.transfer_id == transfer_id)
			.map(|done| done.total_bytes == total_bytes && done.final_checksum == final_checksum);
		let result = match earlier {
			Some(true) => Ok(()),
			Some(false) => Err(NetworkingError::file_system_error(
				"This transfer already finished with other contents, so nothing was changed"
					.to_string(),
			)),
			None => {
				self.verify_and_commit_push(
					device_id,
					transfer_id,
					final_checksum,
					total_bytes,
					replace,
				)
				.await
			}
		};
		match &result {
			Ok(()) => self.update_session_state(&transfer_id, TransferState::Completed)?,
			Err(e) => {
				let _ =
					self.update_session_state(&transfer_id, TransferState::Failed(e.to_string()));
			}
		}
		result
	}

	async fn verify_and_commit_push(
		&self,
		device_id: Uuid,
		transfer_id: Uuid,
		final_checksum: &str,
		total_bytes: u64,
		replace: bool,
	) -> Result<()> {
		let destination = self
			.get_session(&transfer_id)
			.map(|session| PathBuf::from(session.destination_path))
			.ok_or_else(|| NetworkingError::transfer_not_found_error(transfer_id))?;
		let staged = self
			.staged
			.lock()
			.unwrap()
			.remove(&transfer_id)
			.ok_or_else(|| NetworkingError::transfer_not_found_error(transfer_id))?;

		let landed = tokio::fs::metadata(staged.path())
			.await
			.map_err(|e| NetworkingError::file_system_error(e.to_string()))?
			.len();
		if landed != total_bytes {
			return Err(NetworkingError::Protocol(format!(
				"Size mismatch: expected {} bytes, received {}",
				total_bytes, landed
			)));
		}

		if self.config.verify_checksums {
			if final_checksum.is_empty() {
				self.logger
					.warn(&format!(
						"Transfer {}: sender provided no checksum, skipping verification",
						transfer_id
					))
					.await;
			} else {
				let received_checksum = self.calculate_integrity_checksum(staged.path()).await?;
				if received_checksum != final_checksum {
					return Err(NetworkingError::Protocol(format!(
						"Final checksum mismatch: expected {}, got {}",
						final_checksum, received_checksum
					)));
				}
				tracing::debug!("File checksum verified: {}", received_checksum);
			}
		}

		let identical = replace && staged.matches(&destination).await;

		// Asked again now: what may be changed can differ from what was true
		// when the push was accepted.
		let there = tokio::fs::symlink_metadata(&destination).await;
		if there.is_ok_and(|there| there.is_dir()) {
			return Err(NetworkingError::file_system_error(
				"A folder is at that name, so nothing was replaced".to_string(),
			));
		}
		if !self.may_commit(&destination).await {
			return Err(NetworkingError::file_system_error(
				"Destination path not allowed, so nothing was changed".to_string(),
			));
		}

		// Its own task: a stream or pairing that ends must not stop it between
		// moving the old file away and placing the new one.
		let finished = self.finished.clone();
		let done = FinishedPush {
			device_id,
			transfer_id,
			total_bytes,
			final_checksum: final_checksum.to_string(),
		};
		tokio::spawn(async move {
			let mut staged = staged;
			if identical {
				drop(staged);
			} else if replace {
				staged.replace(&destination).await?;
			} else {
				staged
					.commit_new(&destination)
					.await
					.map_err(|e| staged_receive::unplaced(&e))?;
			}
			let mut finished = finished.lock().unwrap();
			finished.push_back(done);
			if finished.len() > FINISHED_PUSHES {
				finished.pop_front();
			}
			Ok::<_, String>(())
		})
		.await
		.map_err(|e| NetworkingError::file_system_error(e.to_string()))?
		.map_err(NetworkingError::file_system_error)
	}

	/// Whether a received file may take `destination`'s name now.
	async fn may_commit(&self, destination: &Path) -> bool {
		if !self.is_path_allowed(destination).await {
			return false;
		}
		match &self.core_context {
			Some(context) => super::peer_paths::may_change(context, destination).await,
			None => true,
		}
	}

	/// Get all allowed paths by combining static allowed_paths with every
	/// registered source root.
	async fn get_all_allowed_paths(&self) -> Vec<PathBuf> {
		let mut paths = Vec::new();

		// Add statically configured allowed paths (clone to avoid holding lock across await)
		let static_paths = {
			let allowed = self.allowed_paths.read().unwrap();
			allowed.clone()
		};

		paths.extend(static_paths);

		// Every source root on this machine, read from the volume index with
		// no database round trip.
		if let Some(ctx) = &self.core_context {
			paths.extend(
				ctx.volume_index()
					.sources()
					.into_iter()
					.map(|source| source.root),
			);
		}

		paths
	}

	/// Check if a path is within one of the allowed paths and outside
	/// Spacedrive's own folders.
	/// Uses canonicalization to prevent traversal attacks.
	async fn is_path_allowed(&self, path: &std::path::Path) -> bool {
		// A source can hold Spacedrive's own folders, which are not its files.
		if let Some(context) = &self.core_context {
			if !super::peer_paths::may_open(context, path).await {
				tracing::warn!(path = ?path, "File transfer denied: not a path a peer may name");
				return false;
			}
		}

		// Canonicalize the target path to resolve symlinks and `..`
		let canonical_path = match path.canonicalize() {
			Ok(p) => p,
			Err(_) => {
				// If the path doesn't exist yet (for writes), check the parent
				if let Some(parent) = path.parent() {
					match parent.canonicalize() {
						Ok(p) => p,
						Err(e) => {
							tracing::warn!(
								path = ?path,
								error = %e,
								"File transfer path validation failed: parent directory doesn't exist"
							);
							return false; // Parent doesn't exist
						}
					}
				} else {
					tracing::warn!(
						path = ?path,
						"File transfer path validation failed: no parent directory"
					);
					return false; // No parent (root path)
				}
			}
		};

		// Get all allowed paths (static + source roots)
		let allowed_paths = self.get_all_allowed_paths().await;

		// If no allowed paths are configured and no context, deny all (fail-safe)
		if allowed_paths.is_empty() {
			tracing::warn!("No allowed paths configured for file transfer - denying access");
			return false;
		}

		for allowed_root in allowed_paths.iter() {
			// Canonicalize the allowed root for comparison
			let canonical_root = match allowed_root.canonicalize() {
				Ok(p) => p,
				Err(_) => continue, // Skip non-existent allowed paths
			};

			// Check if the target path starts with the allowed root
			if canonical_path.starts_with(&canonical_root) {
				return true;
			}
		}

		tracing::warn!(
			path = ?path,
			allowed_paths = ?allowed_paths.iter().take(5).collect::<Vec<_>>(),
			"File transfer denied: path is not within any allowed root"
		);
		false
	}

	/// Derive chunk encryption key from session keys
	fn derive_chunk_key(
		&self,
		session_send_key: &[u8],
		transfer_id: &Uuid,
		chunk_index: u32,
	) -> Result<[u8; 32]> {
		let hk = Hkdf::<Sha256>::new(None, session_send_key);
		let info = format!("spacedrive-chunk-{}-{}", transfer_id, chunk_index);
		let mut key = [0u8; 32];
		hk.expand(info.as_bytes(), &mut key)
			.map_err(|e| NetworkingError::Protocol(format!("Key derivation failed: {}", e)))?;
		Ok(key)
	}

	/// Encrypt chunk data using ChaCha20-Poly1305
	pub fn encrypt_chunk(
		&self,
		session_send_key: &[u8],
		transfer_id: &Uuid,
		chunk_index: u32,
		data: &[u8],
	) -> Result<(Vec<u8>, [u8; 12])> {
		// Derive chunk-specific key
		let chunk_key = self.derive_chunk_key(session_send_key, transfer_id, chunk_index)?;

		// Create cipher
		let cipher = ChaCha20Poly1305::new_from_slice(&chunk_key)
			.map_err(|e| NetworkingError::Protocol(format!("Cipher creation failed: {}", e)))?;

		// Generate nonce
		let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);

		// Encrypt data
		let ciphertext = cipher
			.encrypt(&nonce, data)
			.map_err(|e| NetworkingError::Protocol(format!("Encryption failed: {}", e)))?;

		Ok((ciphertext, nonce.into()))
	}

	/// Decrypt chunk data using ChaCha20-Poly1305
	fn decrypt_chunk(
		&self,
		session_receive_key: &[u8],
		transfer_id: &Uuid,
		chunk_index: u32,
		encrypted_data: &[u8],
		nonce: &[u8; 12],
	) -> Result<Vec<u8>> {
		// Derive same chunk-specific key (using receive key)
		let chunk_key = self.derive_chunk_key(session_receive_key, transfer_id, chunk_index)?;

		// Create cipher
		let cipher = ChaCha20Poly1305::new_from_slice(&chunk_key)
			.map_err(|e| NetworkingError::Protocol(format!("Cipher creation failed: {}", e)))?;

		// Decrypt data
		let nonce = Nonce::from_slice(nonce);
		let plaintext = cipher
			.decrypt(nonce, encrypted_data)
			.map_err(|e| NetworkingError::Protocol(format!("Decryption failed: {}", e)))?;

		Ok(plaintext)
	}

	/// Get session keys for a device from the device registry
	pub async fn get_session_keys_for_device(&self, device_id: Uuid) -> Result<SessionKeys> {
		let device_registry = self
			.device_registry
			.as_ref()
			.ok_or_else(|| NetworkingError::Protocol("Device registry not set".to_string()))?;

		let registry_guard = device_registry.read().await;
		let session_keys = registry_guard.get_session_keys(device_id).ok_or_else(|| {
			NetworkingError::Protocol(format!("No session keys found for device {}", device_id))
		})?;

		tracing::debug!(
			"Retrieved session keys for device {}: send_key={}, receive_key={}",
			device_id,
			hex::encode(&session_keys.send_key[..8]),
			hex::encode(&session_keys.receive_key[..8])
		);

		Ok(SessionKeys {
			send_key: session_keys.send_key,
			receive_key: session_keys.receive_key,
		})
	}

	/// Create with default configuration
	pub fn new_default(logger: Arc<dyn NetworkLogger>) -> Self {
		Self::new(TransferConfig::default(), logger)
	}

	/// Initiate a file transfer to a device
	pub async fn initiate_transfer(
		&self,
		target_device: Uuid,
		file_path: PathBuf,
		transfer_mode: TransferMode,
	) -> Result<Uuid> {
		// Read file metadata
		let metadata = tokio::fs::metadata(&file_path).await.map_err(|e| {
			NetworkingError::file_system_error(format!("Failed to read file metadata: {}", e))
		})?;

		let file_metadata = FileMetadata {
			name: file_path
				.file_name()
				.unwrap_or_default()
				.to_string_lossy()
				.to_string(),
			size: metadata.len(),
			modified: metadata.modified().ok(),
			is_directory: metadata.is_dir(),
			checksum: if self.config.verify_checksums {
				Some(self.calculate_file_checksum(&file_path).await?)
			} else {
				None
			},
			mime_type: None, // TODO: Add MIME type detection
		};

		let transfer_id = Uuid::new_v4();
		let session = TransferSession {
			id: transfer_id,
			file_metadata: file_metadata.clone(),
			mode: transfer_mode.clone(),
			state: TransferState::Pending,
			created_at: SystemTime::now(),
			bytes_transferred: 0,
			chunks_received: Vec::new(),
			source_device: None, // Will be set when we know our device ID
			destination_device: Some(target_device),
			destination_path: std::env::temp_dir().to_string_lossy().to_string(), // Default destination, will be set by caller
		};

		// Store session
		{
			let mut sessions = self.sessions.write().unwrap();
			sessions.insert(transfer_id, session);
		}

		Ok(transfer_id)
	}

	/// Get transfer session by ID
	pub fn get_session(&self, transfer_id: &Uuid) -> Option<TransferSession> {
		let sessions = self.sessions.read().unwrap();
		sessions.get(transfer_id).cloned()
	}

	/// Update transfer session state
	pub fn update_session_state(&self, transfer_id: &Uuid, state: TransferState) -> Result<()> {
		let mut sessions = self.sessions.write().unwrap();
		if let Some(session) = sessions.get_mut(transfer_id) {
			session.state = state;
			Ok(())
		} else {
			Err(NetworkingError::transfer_not_found_error(*transfer_id))
		}
	}

	/// Record chunk received
	pub fn record_chunk_received(
		&self,
		transfer_id: &Uuid,
		chunk_index: u32,
		bytes: u64,
	) -> Result<()> {
		let mut sessions = self.sessions.write().unwrap();
		if let Some(session) = sessions.get_mut(transfer_id) {
			session.chunks_received.push(chunk_index);
			session.bytes_transferred += bytes;
			Ok(())
		} else {
			Err(NetworkingError::transfer_not_found_error(*transfer_id))
		}
	}

	/// Calculate file checksum using ContentHashGenerator
	async fn calculate_file_checksum(&self, path: &PathBuf) -> Result<String> {
		crate::domain::content_identity::ContentHashGenerator::generate_content_hash(path)
			.await
			.map_err(|e| {
				NetworkingError::file_system_error(format!(
					"Failed to generate content hash: {}",
					e
				))
			})
	}

	/// Hash every byte of a file for end-to-end transfer verification.
	///
	/// The sampled content hash identifies files in the stores but skips most
	/// bytes of a large file, so it cannot prove a transfer arrived intact.
	/// Both transfer directions compare this full hash on both ends.
	async fn calculate_integrity_checksum(&self, path: &Path) -> Result<String> {
		crate::domain::content_identity::ContentHashGenerator::generate_integrity_hash(path)
			.await
			.map_err(|e| {
				NetworkingError::file_system_error(format!(
					"Failed to generate integrity hash: {}",
					e
				))
			})
	}

	/// Handle transfer request message
	async fn handle_transfer_request(
		&self,
		from_device: Uuid,
		request: FileTransferMessage,
	) -> Result<FileTransferMessage> {
		if let FileTransferMessage::TransferRequest {
			transfer_id,
			file_metadata,
			transfer_mode,
			destination_path,
			..
		} = request
		{
			// SECURITY: Validate destination path is within allowed roots
			let dest_path = std::path::Path::new(&destination_path);
			if !self.is_path_allowed(dest_path).await {
				tracing::warn!(
					path = %destination_path,
					from_device = %from_device,
					"Transfer request rejected: destination path outside allowed roots"
				);
				return Ok(FileTransferMessage::TransferResponse {
					transfer_id,
					accepted: false,
					reason: Some("Destination path not within allowed roots".to_string()),
					supported_resume: false,
				});
			}

			// For trusted devices, auto-accept transfers
			let accepted = match transfer_mode {
				TransferMode::TrustedCopy => true,
				TransferMode::EphemeralShare { .. } => {
					// For ephemeral shares, would need user consent
					// For now, auto-accept but this should trigger UI prompt
					true
				}
			};

			if accepted {
				if let Err(e) = self.stage_push(transfer_id, dest_path).await {
					return Ok(FileTransferMessage::TransferResponse {
						transfer_id,
						accepted: false,
						reason: Some(e.to_string()),
						supported_resume: false,
					});
				}

				// Create session for incoming transfer
				let session = TransferSession {
					id: transfer_id,
					file_metadata,
					mode: transfer_mode,
					state: TransferState::Active,
					created_at: SystemTime::now(),
					bytes_transferred: 0,
					chunks_received: Vec::new(),
					source_device: Some(from_device),
					destination_device: None, // We are the destination
					destination_path,
				};

				let mut sessions = self.sessions.write().unwrap();
				sessions.insert(transfer_id, session);
			}

			Ok(FileTransferMessage::TransferResponse {
				transfer_id,
				accepted,
				reason: if accepted {
					None
				} else {
					Some("User declined".to_string())
				},
				supported_resume: true,
			})
		} else {
			Err(NetworkingError::Protocol(
				"Invalid transfer request message".to_string(),
			))
		}
	}

	/// Handle file chunk message
	async fn handle_file_chunk(
		&self,
		from_device: Uuid,
		chunk: FileTransferMessage,
	) -> Result<FileTransferMessage> {
		if let FileTransferMessage::FileChunk {
			transfer_id,
			chunk_index,
			data,
			nonce,
			chunk_checksum,
		} = chunk
		{
			// Get session keys for decryption
			let session_keys = self.get_session_keys_for_device(from_device).await?;

			// Decrypt chunk data
			let decrypted_data = self.decrypt_chunk(
				&session_keys.receive_key,
				&transfer_id,
				chunk_index,
				&data,
				&nonce,
			)?;

			// Verify chunk checksum (of decrypted data)
			if self.config.verify_checksums {
				let calculated_checksum = blake3::hash(&decrypted_data);
				if calculated_checksum.as_bytes() != &chunk_checksum {
					return Ok(FileTransferMessage::TransferError {
						transfer_id,
						error_type: TransferErrorType::ChecksumMismatch,
						message: format!("Chunk {} checksum mismatch", chunk_index),
						recoverable: true,
					});
				}
			}

			// Record chunk received (using decrypted size)
			self.record_chunk_received(&transfer_id, chunk_index, decrypted_data.len() as u64)?;

			// Write decrypted chunk to file
			self.write_chunk_to_file(&transfer_id, chunk_index, &decrypted_data)
				.await
				.map_err(|e| {
					NetworkingError::Protocol(format!("Failed to write chunk to file: {}", e))
				})?;

			// Calculate next expected chunk
			let next_expected = {
				let sessions = self.sessions.read().unwrap();
				if let Some(session) = sessions.get(&transfer_id) {
					let mut received_chunks = session.chunks_received.clone();
					received_chunks.sort();

					// Find the first missing chunk
					let mut next = 0;
					for &chunk in &received_chunks {
						if chunk == next {
							next += 1;
						} else {
							break;
						}
					}
					next
				} else {
					return Err(NetworkingError::transfer_not_found_error(transfer_id));
				}
			};

			Ok(FileTransferMessage::ChunkAck {
				transfer_id,
				chunk_index,
				next_expected,
			})
		} else {
			Err(NetworkingError::Protocol(
				"Invalid file chunk message".to_string(),
			))
		}
	}

	/// Handle transfer completion
	async fn handle_transfer_complete(
		&self,
		from_device: Uuid,
		completion: FileTransferMessage,
	) -> Result<FileTransferMessage> {
		if let FileTransferMessage::TransferComplete {
			transfer_id,
			final_checksum,
			total_bytes,
		} = completion
		{
			if let Err(e) = self
				// This path carries no `TransferPolicy`, so it never replaces.
				.finish_push(
					from_device,
					transfer_id,
					&final_checksum,
					total_bytes,
					false,
				)
				.await
			{
				return Ok(FileTransferMessage::TransferError {
					transfer_id,
					error_type: TransferErrorType::ChecksumMismatch,
					message: e.to_string(),
					recoverable: false,
				});
			}

			tracing::info!(
				"File transfer {} completed: {} bytes",
				transfer_id,
				total_bytes
			);

			// Return final acknowledgment
			Ok(FileTransferMessage::TransferFinalAck { transfer_id })
		} else {
			Err(NetworkingError::Protocol(
				"Invalid transfer complete message".to_string(),
			))
		}
	}

	/// Get active transfers
	pub fn get_active_transfers(&self) -> Vec<TransferSession> {
		let sessions = self.sessions.read().unwrap();
		sessions
			.values()
			.filter(|session| {
				matches!(
					session.state,
					TransferState::Active | TransferState::Pending
				)
			})
			.cloned()
			.collect()
	}

	/// Cancel a transfer
	pub fn cancel_transfer(&self, transfer_id: &Uuid) -> Result<()> {
		self.update_session_state(transfer_id, TransferState::Cancelled)
	}

	/// Clean up completed/failed transfers older than specified duration
	pub fn cleanup_old_transfers(&self, max_age: Duration) {
		let mut sessions = self.sessions.write().unwrap();
		let cutoff = SystemTime::now() - max_age;

		sessions.retain(|_, session| match session.state {
			TransferState::Active | TransferState::Pending => true,
			_ => session.created_at > cutoff,
		});
	}

	/// Write a file chunk to the destination file
	async fn write_chunk_to_file(
		&self,
		transfer_id: &Uuid,
		chunk_index: u32,
		data: &[u8],
	) -> std::result::Result<(), String> {
		use tokio::io::{AsyncSeekExt, AsyncWriteExt};

		// Chunks land in the transfer's partial, never at the destination, so
		// a receive that stops early leaves the destination as it was.
		let file_path = self
			.staged
			.lock()
			.unwrap()
			.get(transfer_id)
			.map(|staged| staged.path().to_path_buf())
			.ok_or_else(|| "Transfer session not found".to_string())?;
		let chunk_size = 64 * 1024u32;

		let mut file = tokio::fs::OpenOptions::new()
			.write(true)
			.open(&file_path)
			.await
			.map_err(|e| format!("Failed to open file for writing: {}", e))?;

		// Calculate file offset for this chunk
		let offset = chunk_index as u64 * chunk_size as u64;

		// Seek to the correct position and write the chunk
		file.seek(std::io::SeekFrom::Start(offset))
			.await
			.map_err(|e| format!("Failed to seek in file: {}", e))?;
		file.write_all(data)
			.await
			.map_err(|e| format!("Failed to write chunk data: {}", e))?;
		file.flush()
			.await
			.map_err(|e| format!("Failed to flush file: {}", e))?;

		Ok(())
	}

	/// Handle incoming transfer request
	async fn handle_incoming_transfer_request(
		&self,
		device_id: Uuid,
		transfer_id: Uuid,
		file_metadata: FileMetadata,
		destination_path: String,
	) -> Result<()> {
		self.logger
			.info(&format!(
				"Handling transfer request for file: {} ({} bytes) -> {}",
				file_metadata.name, file_metadata.size, destination_path
			))
			.await;

		// Validate destination path is within allowed roots
		// This prevents arbitrary file write attacks from malicious peers.
		let dest_path_buf = PathBuf::from(&destination_path);
		if !self.is_path_allowed(&dest_path_buf).await {
			self.logger
				.warn(&format!(
					"Transfer {} rejected: destination path {:?} is not within allowed roots",
					transfer_id, destination_path
				))
				.await;
			// Sent to the peer, so it names no path.
			return Err(NetworkingError::Protocol(
				"Destination path not allowed".to_string(),
			));
		}

		// Every byte lands in a partial that replaces the destination only once
		// the completion verifies, so a push that stops early leaves the old
		// file intact. A zero-byte source sends no chunks and commits the
		// empty partial.
		self.stage_push(transfer_id, &dest_path_buf).await?;

		// Create new transfer session
		let session = TransferSession {
			id: transfer_id,
			file_metadata: file_metadata.clone(),
			mode: TransferMode::TrustedCopy,
			state: TransferState::Pending,
			created_at: SystemTime::now(),
			bytes_transferred: 0,
			chunks_received: Vec::new(),
			source_device: Some(device_id),
			destination_device: None,
			destination_path: destination_path.clone(),
		};

		// Store session
		{
			let mut sessions = self.sessions.write().unwrap();
			sessions.insert(transfer_id, session);
		}

		// Accept the transfer (for trusted devices, auto-accept)
		self.update_session_state(&transfer_id, TransferState::Active)?;
		self.logger
			.info(&format!(
				"Auto-accepted transfer {} from trusted device {}",
				transfer_id, device_id
			))
			.await;

		Ok(())
	}

	/// Handle incoming file chunk
	async fn handle_incoming_file_chunk(
		&self,
		transfer_id: Uuid,
		chunk_index: u32,
		encrypted_data: Vec<u8>,
		nonce: [u8; 12],
		chunk_checksum: [u8; 32],
	) -> Result<()> {
		self.logger
			.debug(&format!(
				"Handling file chunk {} for transfer {}",
				chunk_index, transfer_id
			))
			.await;

		// Get the source device ID from the session
		let source_device_id = {
			let sessions = self.sessions.read().unwrap();
			if let Some(session) = sessions.get(&transfer_id) {
				session.source_device.ok_or_else(|| {
					NetworkingError::Protocol("No source device for transfer".to_string())
				})?
			} else {
				return Err(NetworkingError::Protocol(
					"Transfer session not found".to_string(),
				));
			}
		};

		// Skip decryption - Iroh already provides E2E encryption for the connection
		let chunk_data = encrypted_data;

		self.logger
			.debug(&format!(
				"Received chunk {} ({} bytes)",
				chunk_index,
				chunk_data.len()
			))
			.await;

		// Verify chunk checksum (of plaintext data)
		let calculated_checksum = blake3::hash(&chunk_data);
		if calculated_checksum.as_bytes() != &chunk_checksum {
			self.logger
				.error(&format!(
					"Chunk {} checksum mismatch after decryption",
					chunk_index
				))
				.await;
			return Err(NetworkingError::Protocol(format!(
				"Chunk {} checksum mismatch after decryption",
				chunk_index
			)));
		}

		self.logger
			.debug(&format!("Checksum verified for chunk {}", chunk_index))
			.await;

		// Write chunk to file
		if let Err(e) = self
			.write_chunk_to_file(&transfer_id, chunk_index, &chunk_data)
			.await
		{
			return Err(NetworkingError::Protocol(format!(
				"Failed to write chunk {}: {}",
				chunk_index, e
			)));
		}

		// Update session progress
		{
			let mut sessions = self.sessions.write().unwrap();
			if let Some(session) = sessions.get_mut(&transfer_id) {
				session.bytes_transferred += chunk_data.len() as u64;
				session.chunks_received.push(chunk_index);
				session.chunks_received.sort();
			}
		}

		self.logger
			.debug(&format!(
				"Successfully processed chunk {} for transfer {}",
				chunk_index, transfer_id
			))
			.await;
		Ok(())
	}

	/// Handle incoming transfer completion
	async fn handle_incoming_transfer_complete(
		&self,
		device_id: Uuid,
		transfer_id: Uuid,
		final_checksum: String,
		total_bytes: u64,
		replace: bool,
	) -> Result<()> {
		let truncated_checksum = if final_checksum.len() > 16 {
			format!("{}...", &final_checksum[..16])
		} else {
			final_checksum.clone()
		};
		self.logger
			.info(&format!(
				"Handling transfer completion for transfer {} ({} bytes, checksum: {})",
				transfer_id, total_bytes, truncated_checksum
			))
			.await;

		self.finish_push(
			device_id,
			transfer_id,
			&final_checksum,
			total_bytes,
			replace,
		)
		.await?;

		self.logger
			.info(&format!("Transfer {} completed successfully", transfer_id))
			.await;
		Ok(())
	}

	/// Validate that a path is safe to access for PULL requests.
	/// Prevents directory traversal attacks and enforces access boundaries.
	/// SECURITY: Only allows access to files within registered source roots.
	async fn validate_path_access(&self, path: &std::path::Path, _requested_by: Uuid) -> bool {
		// Normalize path to prevent directory traversal.
		// canonicalize() resolves all symlinks and `..` components.
		let normalized = match path.canonicalize() {
			Ok(p) => p,
			Err(_) => return false, // Path doesn't exist or can't be accessed
		};

		// Verify the path exists and is a file (not a directory for file transfers)
		if !normalized.exists() || normalized.is_dir() {
			return false;
		}

		// Validate path is within allowed roots
		// This prevents arbitrary file read attacks from malicious peers.
		if !self.is_path_allowed(&normalized).await {
			tracing::warn!("Path access denied: {:?} is not within allowed roots", path);
			return false;
		}

		true
	}

	/// Handle an incoming PULL request - stream file back to requester
	pub async fn handle_pull_request(
		&self,
		transfer_id: Uuid,
		source_path: PathBuf,
		requested_by: Uuid,
		send: &mut (dyn tokio::io::AsyncWrite + Send + Unpin),
	) -> Result<()> {
		use tokio::io::AsyncWriteExt;

		// Convert forward-slash-normalized path back to native separators.
		// Paths are normalized to '/' for cross-platform transmission (see strategy.rs).
		let source_path = PathBuf::from(
			source_path
				.to_string_lossy()
				.replace('/', std::path::MAIN_SEPARATOR_STR),
		);

		self.logger
			.info(&format!(
				"Handling PULL request {} for path: {} from device {}",
				transfer_id,
				source_path.display(),
				requested_by
			))
			.await;

		// Security validation
		if !self.validate_path_access(&source_path, requested_by).await {
			self.logger
				.warn(&format!(
					"PULL request {} rejected: access denied for path {}",
					transfer_id,
					source_path.display()
				))
				.await;

			let response = FileTransferMessage::PullResponse {
				transfer_id,
				file_metadata: None,
				accepted: false,
				error: Some("Access denied".to_string()),
			};

			let response_data = rmp_serde::to_vec(&response)
				.map_err(|e| NetworkingError::Protocol(format!("Serialization failed: {}", e)))?;

			send.write_u8(0).await.map_err(|e| {
				NetworkingError::Protocol(format!("Failed to write message type: {}", e))
			})?;
			send.write_all(&(response_data.len() as u32).to_be_bytes())
				.await
				.map_err(|e| {
					NetworkingError::Protocol(format!("Failed to write message length: {}", e))
				})?;
			send.write_all(&response_data).await.map_err(|e| {
				NetworkingError::Protocol(format!("Failed to write response: {}", e))
			})?;
			send.flush()
				.await
				.map_err(|e| NetworkingError::Protocol(format!("Failed to flush stream: {}", e)))?;

			return Ok(());
		}

		// Get file metadata
		let metadata = tokio::fs::metadata(&source_path).await.map_err(|e| {
			NetworkingError::file_system_error(format!("Failed to read file metadata: {}", e))
		})?;

		let file_size = metadata.len();

		// Calculate checksum
		let checksum = self.calculate_file_checksum(&source_path).await.ok();

		let file_metadata = FileMetadata {
			name: source_path
				.file_name()
				.unwrap_or_default()
				.to_string_lossy()
				.to_string(),
			size: file_size,
			modified: metadata.modified().ok(),
			is_directory: metadata.is_dir(),
			checksum: checksum.clone(),
			mime_type: None,
		};

		// Send acceptance response
		let response = FileTransferMessage::PullResponse {
			transfer_id,
			file_metadata: Some(file_metadata.clone()),
			accepted: true,
			error: None,
		};

		let response_data = rmp_serde::to_vec(&response)
			.map_err(|e| NetworkingError::Protocol(format!("Serialization failed: {}", e)))?;

		send.write_u8(0).await.map_err(|e| {
			NetworkingError::Protocol(format!("Failed to write message type: {}", e))
		})?;
		send.write_all(&(response_data.len() as u32).to_be_bytes())
			.await
			.map_err(|e| {
				NetworkingError::Protocol(format!("Failed to write message length: {}", e))
			})?;
		send.write_all(&response_data)
			.await
			.map_err(|e| NetworkingError::Protocol(format!("Failed to write response: {}", e)))?;
		send.flush()
			.await
			.map_err(|e| NetworkingError::Protocol(format!("Failed to flush stream: {}", e)))?;

		self.logger
			.info(&format!(
				"PULL request {} accepted, streaming {} bytes",
				transfer_id, file_size
			))
			.await;

		// Stream file chunks to requester
		self.stream_file_for_pull(transfer_id, &source_path, send)
			.await?;

		Ok(())
	}

	/// Stream file data back to a PULL requester.
	///
	/// The final checksum is a blake3 over the bytes as they are sent, so the
	/// receiver can verify it against its own streaming hash without either
	/// side reading the file a second time.
	async fn stream_file_for_pull(
		&self,
		transfer_id: Uuid,
		source_path: &PathBuf,
		send: &mut (dyn tokio::io::AsyncWrite + Send + Unpin),
	) -> Result<()> {
		use tokio::io::{AsyncReadExt, AsyncWriteExt};

		let mut file = File::open(source_path).await.map_err(|e| {
			NetworkingError::file_system_error(format!("Failed to open file: {}", e))
		})?;

		let chunk_size = self.config.chunk_size as usize;
		let mut buffer = vec![0u8; chunk_size];
		let mut chunk_index = 0u32;
		let mut bytes_sent = 0u64;
		let mut file_hasher = blake3::Hasher::new();

		loop {
			let bytes_read = file.read(&mut buffer).await.map_err(|e| {
				NetworkingError::file_system_error(format!("Failed to read file: {}", e))
			})?;

			if bytes_read == 0 {
				break;
			}

			let chunk_data = &buffer[..bytes_read];
			let chunk_checksum = blake3::hash(chunk_data);
			file_hasher.update(chunk_data);

			// Skip encryption - Iroh provides E2E encryption
			let chunk_message = FileTransferMessage::FileChunk {
				transfer_id,
				chunk_index,
				data: chunk_data.to_vec(),
				nonce: [0u8; 12], // Dummy nonce since we're not encrypting
				chunk_checksum: *chunk_checksum.as_bytes(),
			};

			let message_data = rmp_serde::to_vec(&chunk_message)
				.map_err(|e| NetworkingError::Protocol(format!("Serialization failed: {}", e)))?;

			send.write_u8(0).await.map_err(|e| {
				NetworkingError::Protocol(format!("Failed to write message type: {}", e))
			})?;
			send.write_all(&(message_data.len() as u32).to_be_bytes())
				.await
				.map_err(|e| {
					NetworkingError::Protocol(format!("Failed to write message length: {}", e))
				})?;
			send.write_all(&message_data)
				.await
				.map_err(|e| NetworkingError::Protocol(format!("Failed to write chunk: {}", e)))?;
			send.flush()
				.await
				.map_err(|e| NetworkingError::Protocol(format!("Failed to flush stream: {}", e)))?;

			bytes_sent += bytes_read as u64;
			chunk_index += 1;

			if chunk_index % 100 == 0 {
				self.logger
					.debug(&format!(
						"PULL transfer {}: sent chunk {}, {} bytes total",
						transfer_id, chunk_index, bytes_sent
					))
					.await;
			}
		}

		// Send completion message
		let completion_message = FileTransferMessage::TransferComplete {
			transfer_id,
			final_checksum: file_hasher.finalize().to_hex().to_string(),
			total_bytes: bytes_sent,
		};

		let completion_data = rmp_serde::to_vec(&completion_message)
			.map_err(|e| NetworkingError::Protocol(format!("Serialization failed: {}", e)))?;

		send.write_u8(0).await.map_err(|e| {
			NetworkingError::Protocol(format!("Failed to write message type: {}", e))
		})?;
		send.write_all(&(completion_data.len() as u32).to_be_bytes())
			.await
			.map_err(|e| {
				NetworkingError::Protocol(format!("Failed to write message length: {}", e))
			})?;
		send.write_all(&completion_data)
			.await
			.map_err(|e| NetworkingError::Protocol(format!("Failed to write completion: {}", e)))?;
		send.flush()
			.await
			.map_err(|e| NetworkingError::Protocol(format!("Failed to flush stream: {}", e)))?;

		self.logger
			.info(&format!(
				"PULL transfer {} completed: {} chunks, {} bytes",
				transfer_id, chunk_index, bytes_sent
			))
			.await;

		Ok(())
	}
}

#[async_trait]
impl super::ProtocolHandler for FileTransferProtocolHandler {
	fn protocol_name(&self) -> &str {
		"file_transfer"
	}

	fn as_any(&self) -> &dyn std::any::Any {
		self
	}

	async fn handle_stream(
		&self,
		mut send: Box<dyn tokio::io::AsyncWrite + Send + Unpin>,
		mut recv: Box<dyn tokio::io::AsyncRead + Send + Unpin>,
		remote_node_id: EndpointId,
	) {
		use tokio::io::{AsyncReadExt, AsyncWriteExt};

		self.logger
			.debug(&format!(
				"FILE_TRANSFER: handle_stream called from node {}",
				remote_node_id
			))
			.await;

		// Only paired devices are served. Others are told so and nothing they
		// sent is read. Every version can decode this message, in place of a
		// pull response, a chunk or a final acknowledgment.
		let Some(lease) = self.lease(remote_node_id).await else {
			self.logger
				.warn(&format!(
					"File transfer refused: node {} is not a paired device",
					remote_node_id
				))
				.await;
			let refusal = FileTransferMessage::TransferError {
				transfer_id: Uuid::nil(),
				error_type: TransferErrorType::AccessDenied,
				message: "device not paired".to_string(),
				recoverable: false,
			};
			if let Ok(data) = rmp_serde::to_vec(&refusal) {
				let mut framed = vec![0u8];
				framed.extend((data.len() as u32).to_be_bytes());
				framed.extend(data);
				let _ = send.write_all(&framed).await;
				let _ = send.flush().await;
			}
			return;
		};
		// A stream can outlive the pairing it was opened under.
		let mut send = lease.guard(send);
		let mut recv = lease.guard(recv);

		// Read transfer type (1 byte)
		let mut transfer_type = [0u8; 1];
		if let Err(e) = recv.read_exact(&mut transfer_type).await {
			self.logger
				.error(&format!("Failed to read transfer type: {}", e))
				.await;
			return;
		}

		self.logger
			.debug(&format!(
				"FILE_TRANSFER: Received transfer type: {}",
				transfer_type[0]
			))
			.await;

		match transfer_type[0] {
			0 => {
				// File metadata request - this is now a message stream
				// Keep reading messages until stream closes or TransferComplete received
				// Note: The first type byte (0) was already read above
				let mut first_message = true;
				let mut receives = StreamReceives {
					staged: self.staged.clone(),
					sessions: self.sessions.clone(),
					transfer_ids: Vec::new(),
					replacing: std::collections::HashSet::new(),
				};
				// Why a request was refused, told when its completion
				// arrives: a sender reads one reply, after sending it all.
				let mut refused = HashMap::new();

				loop {
					// For messages after the first, read the type byte
					if !first_message {
						let mut msg_type = [0u8; 1];
						match recv.read_exact(&mut msg_type).await {
							Ok(_) => {
								if msg_type[0] != 0 {
									self.logger
										.error(&format!(
											"Unexpected message type in stream: {}",
											msg_type[0]
										))
										.await;
									break;
								}
							}
							Err(e) => {
								self.logger
									.debug(&format!("Stream ended or error reading type: {}", e))
									.await;
								break;
							}
						}
					}
					first_message = false;

					// Read message length
					let mut len_buf = [0u8; 4];
					match recv.read_exact(&mut len_buf).await {
						Ok(_) => {}
						Err(e) => {
							self.logger
								.error(&format!("Failed to read message length: {}", e))
								.await;
							break;
						}
					}
					let msg_len = u32::from_be_bytes(len_buf) as usize;

					if msg_len > MAX_MESSAGE_SIZE {
						self.logger
							.error(&format!(
								"Rejecting oversized message: {} bytes (max: {} bytes)",
								msg_len, MAX_MESSAGE_SIZE
							))
							.await;
						break;
					}

					// Read message
					let mut msg_buf = vec![0u8; msg_len];
					if let Err(e) = recv.read_exact(&mut msg_buf).await {
						self.logger
							.error(&format!("Failed to read message: {}", e))
							.await;
						break;
					}

					if !lease.is_active() {
						self.logger
							.warn(&format!(
								"File transfer stopped: node {} is no longer a paired device",
								remote_node_id
							))
							.await;
						break;
					}

					// Deserialize and handle
					if let Ok(message) = rmp_serde::from_slice::<FileTransferMessage>(&msg_buf) {
						self.logger
							.debug(&format!(
								"Received file transfer message: {}",
								Self::truncate_message_for_logging(&message)
							))
							.await;

						// Process the message based on type
						match message {
							FileTransferMessage::TransferRequest {
								transfer_id,
								file_metadata,
								destination_path,
								..
							} => {
								receives.transfer_ids.push(transfer_id);
								refused.remove(&transfer_id);
								if let Err(e) = self
									.handle_incoming_transfer_request(
										lease.device_id(),
										transfer_id,
										file_metadata,
										destination_path,
									)
									.await
								{
									self.logger
										.error(&format!("Failed to handle transfer request: {}", e))
										.await;
									if refused.len() < REFUSED_PER_STREAM {
										refused.insert(transfer_id, e.to_string());
									}
								}
							}
							FileTransferMessage::TransferPolicy {
								transfer_id,
								replace,
							} => {
								// Held by this stream alone: it ends with
								// the stream and no other stream can use it.
								if replace {
									receives.replacing.insert(transfer_id);
								}
							}
							FileTransferMessage::FileChunk {
								transfer_id,
								chunk_index,
								data,
								nonce,
								chunk_checksum,
							} => {
								// A refused push has nowhere for its bytes.
								if refused.contains_key(&transfer_id) {
									continue;
								}
								// Handle file chunk
								if let Err(e) = self
									.handle_incoming_file_chunk(
										transfer_id,
										chunk_index,
										data,
										nonce,
										chunk_checksum,
									)
									.await
								{
									self.logger
										.error(&format!("Failed to handle file chunk: {}", e))
										.await;
								}
							}
							FileTransferMessage::TransferComplete {
								transfer_id,
								final_checksum,
								total_bytes,
							} => {
								// Handle transfer completion. The permission
								// is spent here, used or not.
								let replace = receives.replacing.remove(&transfer_id);
								let refusal = refused.remove(&transfer_id);
								// Hashing a large file takes a while. Dropping it
								// partway removes the partial. Once the old file is
								// being moved, the swap finishes on its own task.
								let landed = tokio::select! {
									biased;
									_ = lease.ended() => {
										let _ = self.update_session_state(
											&transfer_id,
											TransferState::Failed("device no longer paired".into()),
										);
										break;
									}
									landed = async {
										match refusal {
											Some(reason) => Err(NetworkingError::Protocol(reason)),
											None => self
												.handle_incoming_transfer_complete(
													lease.device_id(),
													transfer_id,
													final_checksum.clone(),
													total_bytes,
													replace,
												)
												.await,
										}
									} => landed,
								};
								if let Err(e) = landed {
									self.logger
										.error(&format!(
											"Failed to handle transfer completion: {}",
											e
										))
										.await;

									let error_message = FileTransferMessage::TransferError {
										transfer_id,
										error_type: TransferErrorType::ChecksumMismatch,
										message: e.to_string(),
										recoverable: false,
									};
									if let Ok(error_data) = rmp_serde::to_vec(&error_message) {
										let _ = send.write_u8(0).await;
										let _ = send
											.write_all(&(error_data.len() as u32).to_be_bytes())
											.await;
										let _ = send.write_all(&error_data).await;
										let _ = send.flush().await;
									}
								} else {
									// Send TransferFinalAck response back to sender
									self.logger
										.info(&format!(
											"Sending TransferFinalAck for transfer {}",
											transfer_id
										))
										.await;

									let ack_message =
										FileTransferMessage::TransferFinalAck { transfer_id };
									if let Ok(ack_data) = rmp_serde::to_vec(&ack_message) {
										// Send type (0) + length + data
										let _ = send.write_u8(0).await;
										let _ = send
											.write_all(&(ack_data.len() as u32).to_be_bytes())
											.await;
										let _ = send.write_all(&ack_data).await;
										let _ = send.flush().await;

										self.logger
											.info(&format!(
												"TransferFinalAck sent for transfer {}",
												transfer_id
											))
											.await;
									}
								}
							}
							FileTransferMessage::PullRequest {
								transfer_id,
								source_path,
								requested_by,
							} => {
								// Handle PULL request - stream file back to requester
								self.logger
									.info(&format!(
										"Received PullRequest {} for path: {} from device {}",
										transfer_id,
										source_path.display(),
										requested_by
									))
									.await;

								if let Err(e) = self
									.handle_pull_request(
										transfer_id,
										source_path,
										requested_by,
										&mut send,
									)
									.await
								{
									self.logger
										.error(&format!("Failed to handle PULL request: {}", e))
										.await;
								}
							}
							_ => {
								self.logger
									.warn("Received unexpected file transfer message type")
									.await;
							}
						}
					} // Close the if let Ok(message)
				} // Close the loop
			}
			1 => {
				// File data stream
				// This would be a raw file transfer
				// For now, just read and discard
				let mut buffer = vec![0u8; 8192];
				while let Ok(n) = recv.read(&mut buffer).await {
					if n == 0 {
						break;
					}
					// Process file data chunk
				}
			}
			_ => {
				self.logger
					.error(&format!("Unknown transfer type: {}", transfer_type[0]))
					.await;
			}
		}
	}

	async fn handle_request(&self, from_device: Uuid, request_data: Vec<u8>) -> Result<Vec<u8>> {
		// Deserialize the request
		let request: FileTransferMessage = rmp_serde::from_slice(&request_data).map_err(|e| {
			NetworkingError::Protocol(format!("Failed to deserialize request: {}", e))
		})?;

		let response = match request {
			FileTransferMessage::TransferRequest { .. } => {
				self.handle_transfer_request(from_device, request).await?
			}
			FileTransferMessage::FileChunk { .. } => {
				self.handle_file_chunk(from_device, request).await?
			}
			FileTransferMessage::TransferComplete { .. } => {
				self.handle_transfer_complete(from_device, request).await?
			}
			_ => {
				return Err(NetworkingError::Protocol(
					"Unsupported request message type".to_string(),
				));
			}
		};

		// Serialize the response
		rmp_serde::to_vec(&response)
			.map_err(|e| NetworkingError::Protocol(format!("Failed to serialize response: {}", e)))
	}

	async fn handle_response(
		&self,
		from_device: Uuid,
		_from_node: EndpointId,
		response_data: Vec<u8>,
	) -> Result<()> {
		// Deserialize the response
		let response: FileTransferMessage = rmp_serde::from_slice(&response_data).map_err(|e| {
			NetworkingError::Protocol(format!("Failed to deserialize response: {}", e))
		})?;

		match response {
			FileTransferMessage::TransferResponse {
				transfer_id,
				accepted,
				reason,
				..
			} => {
				if accepted {
					self.update_session_state(&transfer_id, TransferState::Active)?;
					self.logger
						.info(&format!(
							"Transfer {} accepted by device {}",
							transfer_id, from_device
						))
						.await;
				} else {
					let reason = reason.unwrap_or_else(|| "No reason given".to_string());
					self.update_session_state(&transfer_id, TransferState::Failed(reason.clone()))?;
					self.logger
						.warn(&format!(
							"Transfer {} rejected by device {}: {}",
							transfer_id, from_device, reason
						))
						.await;
				}
			}
			FileTransferMessage::ChunkAck {
				transfer_id,
				chunk_index,
				next_expected,
			} => {
				self.logger
					.debug(&format!(
						"Chunk {} acknowledged for transfer {}, next expected: {}",
						chunk_index, transfer_id, next_expected
					))
					.await;
				// TODO: Continue sending next chunks
			}
			FileTransferMessage::TransferError {
				transfer_id,
				error_type,
				message,
				..
			} => {
				self.update_session_state(&transfer_id, TransferState::Failed(message.clone()))?;
				self.logger
					.error(&format!(
						"Transfer {} error: {:?} - {}",
						transfer_id, error_type, message
					))
					.await;
			}
			FileTransferMessage::TransferFinalAck { transfer_id } => {
				self.logger
					.info(&format!(
						"Transfer {} fully acknowledged by receiver",
						transfer_id
					))
					.await;
				// The sender can now consider the transfer fully and cleanly closed
			}
			_ => {
				return Err(NetworkingError::Protocol(
					"Unsupported response message type".to_string(),
				));
			}
		}

		Ok(())
	}

	async fn handle_event(&self, event: super::ProtocolEvent) -> Result<()> {
		match event {
			super::ProtocolEvent::DeviceConnected { device_id } => {
				self.logger
					.info(&format!(
						"Device {} connected - file transfer available",
						device_id
					))
					.await;
			}
			super::ProtocolEvent::DeviceDisconnected { device_id } => {
				self.logger
					.info(&format!(
						"Device {} disconnected - pausing active transfers",
						device_id
					))
					.await;
				// TODO: Pause transfers to this device
			}
			super::ProtocolEvent::ConnectionFailed { device_id, reason } => {
				self.logger
					.warn(&format!(
						"Connection to device {} failed: {} - cancelling transfers",
						device_id, reason
					))
					.await;
				// TODO: Cancel transfers to this device
			}
			_ => {}
		}
		Ok(())
	}
}

/// Error extensions for file transfer
/// The pushes one stream carried, abandoned when the stream ends.
///
/// A sender streams a whole push over one stream, so a push whose
/// completion has not arrived by the time the stream closes, errors or is
/// dropped with its task will never finish. Dropping its partial here keeps
/// it from sitting beside the destination until the next start.
struct StreamReceives {
	staged: Arc<std::sync::Mutex<HashMap<Uuid, StagedReceive>>>,
	sessions: Arc<RwLock<HashMap<Uuid, TransferSession>>>,
	transfer_ids: Vec<Uuid>,
	/// Pushes on this stream whose sender asked to replace what is at the
	/// destination. Every other push lands only where nothing is. The set
	/// belongs to the stream, so it goes when the stream does.
	replacing: std::collections::HashSet<Uuid>,
}

impl Drop for StreamReceives {
	fn drop(&mut self) {
		let abandoned: Vec<StagedReceive> = {
			let Ok(mut staged) = self.staged.lock() else {
				return;
			};
			self.transfer_ids
				.iter()
				.filter_map(|id| staged.remove(id))
				.collect()
		};
		if abandoned.is_empty() {
			return;
		}
		if let Ok(mut sessions) = self.sessions.write() {
			for id in &self.transfer_ids {
				if let Some(session) = sessions.get_mut(id) {
					if session.state == TransferState::Active {
						session.state = TransferState::Failed(
							"stream closed before the transfer completed".into(),
						);
					}
				}
			}
		}
		tracing::warn!(
			count = abandoned.len(),
			"Discarding partial receives from a stream that closed early"
		);
	}
}

impl NetworkingError {
	pub fn transfer_not_found(transfer_id: Uuid) -> Self {
		Self::Protocol(format!("Transfer not found: {}", transfer_id))
	}

	pub fn file_system(message: String) -> Self {
		Self::Protocol(format!("File system error: {}", message))
	}
}

// Custom error variants for file transfer
impl NetworkingError {
	pub fn transfer_not_found_error(transfer_id: Uuid) -> Self {
		Self::Protocol(format!("Transfer not found: {}", transfer_id))
	}

	pub fn file_system_error(message: String) -> Self {
		Self::Protocol(format!("File system error: {}", message))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::crypto::key_manager::KeyManager;
	use crate::device::DeviceManager;
	use crate::service::network::device::{
		DeviceInfo, DeviceRegistry, DeviceType, DisconnectionReason, PairingType,
	};
	use crate::service::network::protocol::staged_receive::tests::{eventually, when_trashed};
	use crate::service::network::protocol::ProtocolHandler;
	use crate::service::network::utils::logging::SilentLogger;
	use crate::service::network::utils::NetworkIdentity;

	#[tokio::test]
	async fn test_file_transfer_handler_creation() {
		let logger = Arc::new(SilentLogger);
		let handler = FileTransferProtocolHandler::new_default(logger);
		assert_eq!(handler.protocol_name(), "file_transfer");
		assert!(handler.get_active_transfers().is_empty());
	}

	#[tokio::test]
	async fn test_transfer_session_lifecycle() {
		let logger = Arc::new(SilentLogger);
		let handler = FileTransferProtocolHandler::new_default(logger);
		let transfer_id = Uuid::new_v4();

		// Initially no session
		assert!(handler.get_session(&transfer_id).is_none());

		// Update state should fail for non-existent session
		assert!(handler
			.update_session_state(&transfer_id, TransferState::Active)
			.is_err());
	}

	/// Accept a push of `size` bytes to `name` under an allowed root.
	async fn accept_push(
		handler: &FileTransferProtocolHandler,
		root: &Path,
		name: &str,
		size: u64,
	) -> (Uuid, PathBuf) {
		handler.add_allowed_path(root.to_path_buf());
		let destination = root.join(name);
		let transfer_id = Uuid::new_v4();
		let metadata = FileMetadata {
			name: name.to_string(),
			size,
			modified: None,
			is_directory: false,
			checksum: None,
			mime_type: None,
		};
		handler
			.handle_incoming_transfer_request(
				Uuid::new_v4(),
				transfer_id,
				metadata,
				destination.to_string_lossy().to_string(),
			)
			.await
			.unwrap();
		(transfer_id, destination)
	}

	async fn push_chunks(handler: &FileTransferProtocolHandler, transfer_id: Uuid, payload: &[u8]) {
		for (index, chunk) in payload.chunks(64 * 1024).enumerate() {
			handler
				.write_chunk_to_file(&transfer_id, index as u32, chunk)
				.await
				.unwrap();
		}
	}

	fn partials(dir: &Path) -> Vec<String> {
		std::fs::read_dir(dir)
			.unwrap()
			.filter_map(|entry| entry.ok())
			.map(|entry| entry.file_name().to_string_lossy().to_string())
			.filter(|name| name.ends_with(".sdpart"))
			.collect()
	}

	/// A scratch folder whose trashed items land in the second folder, so no
	/// test reaches the real Trash. Both go when the pair is dropped.
	fn temp_root() -> ((tempfile::TempDir, tempfile::TempDir), PathBuf) {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path().canonicalize().unwrap();
		let bin = crate::ops::files::trash::diverted::under(&root);
		((dir, bin), root)
	}

	/// The contents of every file in the diverted Trash.
	fn trashed(bin: &Path) -> Vec<Vec<u8>> {
		let mut items: Vec<_> = std::fs::read_dir(bin)
			.unwrap()
			.map(|entry| std::fs::read(entry.unwrap().path()).unwrap())
			.collect();
		items.sort();
		items
	}

	fn replace_stream(transfer_id: Uuid, destination: &Path, payload: &[u8]) -> Vec<u8> {
		let mut stream = frame(&FileTransferMessage::TransferPolicy {
			transfer_id,
			replace: true,
		});
		stream.extend(push_stream(transfer_id, destination, payload));
		stream
	}

	/// Run `stream`, calling `meanwhile` once the handler has taken all of it
	/// but the completion.
	async fn run_stream_pausing(
		handler: &FileTransferProtocolHandler,
		node: EndpointId,
		mut stream: Vec<u8>,
		payload: &[u8],
		meanwhile: impl FnOnce(),
	) -> Vec<u8> {
		use tokio::io::AsyncWriteExt;

		let completion = frame(&FileTransferMessage::TransferComplete {
			transfer_id: Uuid::nil(),
			final_checksum: blake3::hash(payload).to_hex().to_string(),
			total_bytes: payload.len() as u64,
		});
		let completion = stream.split_off(stream.len() - completion.len());
		// Far smaller than the stream, so the write returns only once the
		// handler has read past the request.
		let (mut sender, recv) = tokio::io::duplex(1024);
		let (send, mut reply) = tokio::io::duplex(64 * 1024);
		let driver = async {
			sender.write_all(&stream).await.unwrap();
			meanwhile();
			sender.write_all(&completion).await.unwrap();
			sender.shutdown().await.unwrap();
			let mut answer = Vec::new();
			reply.read_to_end(&mut answer).await.unwrap();
			answer
		};
		let ((), answer) = tokio::join!(
			handler.handle_stream(Box::new(send), Box::new(recv), node),
			driver
		);
		answer
	}

	fn acknowledged(reply: &[u8], transfer_id: Uuid) -> bool {
		matches!(
			messages(reply)[..],
			[FileTransferMessage::TransferFinalAck { transfer_id: id }] if id == transfer_id
		)
	}

	/// A paired peer and the handler serving it.
	async fn paired() -> (Served, EndpointId) {
		let served = Served::new();
		let peer = NetworkIdentity::new().await.unwrap();
		served.pair(Uuid::new_v4(), &peer).await;
		(served, peer.node_id())
	}

	#[tokio::test]
	async fn a_replaced_file_is_in_the_trash() {
		let (served, node) = paired().await;
		let destination = served.root.join("pushed.bin");
		std::fs::write(&destination, b"the old bytes").unwrap();
		let payload = vec![6u8; 70 * 1024];
		let id = Uuid::new_v4();

		let stream = replace_stream(id, &destination, &payload);
		let (reply, _) = run_stream(&served.handler, node, stream).await;

		assert!(acknowledged(&reply, id), "{:?}", messages(&reply));
		assert_eq!(std::fs::read(&destination).unwrap(), payload);
		assert_eq!(trashed(served.bin()), [b"the old bytes".to_vec()]);
	}

	#[tokio::test]
	async fn a_file_that_appeared_during_the_transfer_is_in_the_trash() {
		let (served, node) = paired().await;
		let destination = served.root.join("pushed.bin");
		let payload = vec![6u8; 70 * 1024];
		let id = Uuid::new_v4();

		let stream = replace_stream(id, &destination, &payload);
		let reply = run_stream_pausing(&served.handler, node, stream, &payload, || {
			std::fs::write(&destination, b"arrived meanwhile").unwrap();
		})
		.await;

		assert!(acknowledged(&reply, id), "{:?}", messages(&reply));
		assert_eq!(std::fs::read(&destination).unwrap(), payload);
		assert_eq!(trashed(served.bin()), [b"arrived meanwhile".to_vec()]);
	}

	#[tokio::test]
	async fn test_push_completion_verifies_full_file_hash() {
		let handler = FileTransferProtocolHandler::new_default(Arc::new(SilentLogger));
		let (_dir, root) = temp_root();
		let payload = vec![7u8; 3 * 1024 * 1024];
		let (transfer_id, destination) =
			accept_push(&handler, &root, "received.bin", payload.len() as u64).await;
		push_chunks(&handler, transfer_id, &payload).await;
		assert!(
			!destination.exists(),
			"chunks must not land at the destination before verification"
		);

		let good = blake3::hash(&payload).to_hex().to_string();
		handler
			.handle_incoming_transfer_complete(
				Uuid::new_v4(),
				transfer_id,
				good,
				payload.len() as u64,
				false,
			)
			.await
			.expect("matching full hash completes the transfer");
		assert_eq!(
			handler.get_session(&transfer_id).unwrap().state,
			TransferState::Completed
		);
		assert_eq!(tokio::fs::read(&destination).await.unwrap(), payload);
		assert!(partials(&root).is_empty());
	}

	#[tokio::test]
	async fn test_push_replaces_longer_destination_without_stale_bytes() {
		let handler = FileTransferProtocolHandler::new_default(Arc::new(SilentLogger));
		let (_dir, root) = temp_root();
		let payload = vec![2u8; 1024];
		let (transfer_id, destination) =
			accept_push(&handler, &root, "shrunk.bin", payload.len() as u64).await;
		tokio::fs::write(&destination, vec![1u8; 10 * 1024])
			.await
			.unwrap();

		push_chunks(&handler, transfer_id, &payload).await;
		let hash = blake3::hash(&payload).to_hex().to_string();
		handler
			.handle_incoming_transfer_complete(
				Uuid::new_v4(),
				transfer_id,
				hash,
				payload.len() as u64,
				true,
			)
			.await
			.unwrap();
		assert_eq!(tokio::fs::read(&destination).await.unwrap(), payload);
	}

	#[tokio::test]
	async fn test_zero_byte_push_lands_empty_destination_on_completion() {
		let handler = FileTransferProtocolHandler::new_default(Arc::new(SilentLogger));
		let (_dir, root) = temp_root();
		let destination = root.join("emptied.bin");
		tokio::fs::write(&destination, vec![1u8; 10 * 1024])
			.await
			.unwrap();

		let (transfer_id, destination) = accept_push(&handler, &root, "emptied.bin", 0).await;
		assert_eq!(
			tokio::fs::metadata(&destination).await.unwrap().len(),
			10 * 1024,
			"the old file stays until the empty push verifies"
		);

		let empty_hash = blake3::hash(&[]).to_hex().to_string();
		handler
			.handle_incoming_transfer_complete(Uuid::new_v4(), transfer_id, empty_hash, 0, true)
			.await
			.expect("a zero-byte push verifies against the empty partial");
		assert_eq!(tokio::fs::metadata(&destination).await.unwrap().len(), 0);
		assert!(partials(&root).is_empty());
	}

	/// A push lands only where nothing is, unless its sender asked to
	/// replace: a sender under Skip or Keep Both never asks, and neither does
	/// one that predates the request. The old file keeps its bytes and the
	/// partial goes.
	#[tokio::test]
	async fn a_push_replaces_an_existing_file_only_when_asked() {
		for replace in [false, true] {
			let handler = FileTransferProtocolHandler::new_default(Arc::new(SilentLogger));
			let (_dir, root) = temp_root();
			let destination = root.join("there.bin");
			tokio::fs::write(&destination, b"the only copy")
				.await
				.unwrap();
			let payload = vec![4u8; 100 * 1024];
			let (transfer_id, destination) =
				accept_push(&handler, &root, "there.bin", payload.len() as u64).await;
			push_chunks(&handler, transfer_id, &payload).await;
			let result = handler
				.handle_incoming_transfer_complete(
					Uuid::new_v4(),
					transfer_id,
					blake3::hash(&payload).to_hex().to_string(),
					payload.len() as u64,
					replace,
				)
				.await;
			if replace {
				result.expect("asked to replace");
				assert_eq!(tokio::fs::read(&destination).await.unwrap(), payload);
			} else {
				let error = result.expect_err("nothing may be replaced");
				assert!(error.to_string().contains("already exists"), "{error}");
				assert_eq!(
					tokio::fs::read(&destination).await.unwrap(),
					b"the only copy"
				);
			}
			crate::service::network::protocol::staged_receive::tests::eventually(
				"the partial to be removed",
				|| partials(&root).is_empty(),
			)
			.await;
		}
	}

	/// Over a stream, the sender's `TransferPolicy` is what lets a push
	/// replace; without it the receiver refuses and says why.
	#[tokio::test]
	async fn a_pushed_stream_replaces_only_after_a_replace_policy() {
		let served = Served::new();
		let peer = NetworkIdentity::new().await.unwrap();
		let node = peer.node_id();
		served.pair(Uuid::new_v4(), &peer).await;
		let payload = vec![6u8; 70 * 1024];
		let destination = served.root.join("pushed.bin");

		std::fs::write(&destination, b"old").unwrap();
		let transfer_id = Uuid::new_v4();
		let (reply, _) = run_stream(
			&served.handler,
			node,
			push_stream(transfer_id, &destination, &payload),
		)
		.await;
		assert!(
			matches!(
				&messages(&reply)[..],
				[FileTransferMessage::TransferError { message, .. }] if message.contains("already exists")
			),
			"{:?}",
			messages(&reply)
		);
		assert_eq!(std::fs::read(&destination).unwrap(), b"old");

		let transfer_id = Uuid::new_v4();
		let mut stream = frame(&FileTransferMessage::TransferPolicy {
			transfer_id,
			replace: true,
		});
		stream.extend(push_stream(transfer_id, &destination, &payload));
		let (reply, _) = run_stream(&served.handler, node, stream).await;
		assert!(
			matches!(
				messages(&reply)[..],
				[FileTransferMessage::TransferFinalAck { transfer_id: id }] if id == transfer_id
			),
			"{:?}",
			messages(&reply)
		);
		assert_eq!(std::fs::read(&destination).unwrap(), payload);
	}

	/// Everything Spacedrive put beside a file, partials and held names.
	fn leftovers(dir: &Path) -> Vec<String> {
		std::fs::read_dir(dir)
			.unwrap()
			.map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
			.filter(|name| name.starts_with(".sd-"))
			.collect()
	}

	/// The one message of a refusal, which may not name any path.
	fn refusal(served: &Served, reply: &[u8]) -> String {
		match &messages(reply)[..] {
			[FileTransferMessage::TransferError { message, .. }] => {
				for path in [&served.root, served.bin()] {
					let name = path.file_name().unwrap().to_string_lossy();
					assert!(!message.contains(&*name), "a path in {message}");
				}
				message.clone()
			}
			other => panic!("expected one refusal, got {other:?}"),
		}
	}

	async fn replace_once(served: &Served, node: EndpointId, to: &Path, payload: &[u8]) -> Vec<u8> {
		let stream = replace_stream(Uuid::new_v4(), to, payload);
		run_stream(&served.handler, node, stream).await.0
	}

	#[tokio::test]
	async fn a_trash_that_fails_keeps_the_old_file() {
		let (served, node) = paired().await;
		let destination = served.root.join("pushed.bin");
		std::fs::write(&destination, b"old").unwrap();
		// Nothing can be moved into a Trash that is not there.
		std::fs::remove_dir(served.bin()).unwrap();

		let reply = replace_once(&served, node, &destination, b"new bytes").await;

		let message = refusal(&served, &reply);
		assert!(
			message.contains("could not be moved to the Trash, so it was left"),
			"{message}"
		);
		assert_eq!(std::fs::read(&destination).unwrap(), b"old");
		eventually("the partial to go", || leftovers(&served.root).is_empty()).await;
	}

	/// Replace `pushed.bin`, which holds `old`, with `meanwhile` run between
	/// the Trash step and the placement.
	async fn replace_interrupted(
		served: &Served,
		node: EndpointId,
		meanwhile: impl FnOnce(&Path, &mut std::io::Result<Option<PathBuf>>) + Send + 'static,
	) -> (PathBuf, String) {
		let destination = served.root.join("pushed.bin");
		std::fs::write(&destination, b"old").unwrap();
		let at = destination.clone();
		when_trashed(&destination, move |trashed| meanwhile(&at, trashed));
		let reply = replace_once(served, node, &destination, b"new bytes").await;
		(destination, refusal(served, &reply))
	}

	fn lose_the_partial(destination: &Path) {
		let root = destination.parent().unwrap();
		for name in leftovers(root) {
			if name.ends_with(".sdpart") {
				std::fs::remove_file(root.join(name)).unwrap();
			}
		}
	}

	#[tokio::test]
	async fn a_placement_that_fails_puts_the_old_file_back() {
		let (served, node) = paired().await;

		let (destination, message) =
			replace_interrupted(&served, node, |to, _| lose_the_partial(to)).await;

		assert!(message.contains("was put back"), "{message}");
		assert_eq!(std::fs::read(&destination).unwrap(), b"old");
		assert!(trashed(served.bin()).is_empty());
		assert!(leftovers(&served.root).is_empty());
	}

	#[tokio::test]
	async fn a_name_taken_during_the_swap_is_not_overwritten() {
		let (served, node) = paired().await;

		let (destination, message) = replace_interrupted(&served, node, |to, _| {
			std::fs::write(to, b"someone else's").unwrap();
		})
		.await;

		assert!(message.contains("is in the Trash"), "{message}");
		assert_eq!(std::fs::read(&destination).unwrap(), b"someone else's");
		assert_eq!(trashed(served.bin()), [b"old".to_vec()]);
		eventually("the partial to go", || leftovers(&served.root).is_empty()).await;
	}

	/// What Windows does on a drive without a Recycle Bin: the file is gone
	/// and nothing in the Trash answers for it.
	fn destroy(served_bin: &Path, trashed: &mut std::io::Result<Option<PathBuf>>) {
		for entry in std::fs::read_dir(served_bin).unwrap() {
			std::fs::remove_file(entry.unwrap().path()).unwrap();
		}
		*trashed = Ok(None);
	}

	#[tokio::test]
	async fn a_file_the_trash_cannot_show_is_put_back() {
		let (served, node) = paired().await;
		let bin = served.bin().to_path_buf();

		let (destination, message) =
			replace_interrupted(&served, node, move |_, trashed| destroy(&bin, trashed)).await;

		assert!(message.contains("no Trash"), "{message}");
		assert_eq!(std::fs::read(&destination).unwrap(), b"old");
		eventually("the partial to go", || leftovers(&served.root).is_empty()).await;
	}

	#[tokio::test]
	async fn a_file_the_trash_cannot_show_is_kept_when_its_name_is_taken() {
		let (served, node) = paired().await;
		let bin = served.bin().to_path_buf();

		let (destination, message) = replace_interrupted(&served, node, move |to, trashed| {
			destroy(&bin, trashed);
			std::fs::write(to, b"someone else's").unwrap();
		})
		.await;

		assert!(message.contains("hidden file"), "{message}");
		assert_eq!(std::fs::read(&destination).unwrap(), b"someone else's");
		eventually("the partial to go", || leftovers(&served.root).len() == 1).await;
		let held = served.root.join(&leftovers(&served.root)[0]);
		assert_eq!(std::fs::read(held).unwrap(), b"old");
	}

	#[tokio::test]
	async fn a_folder_at_the_name_is_never_trashed() {
		let (served, node) = paired().await;
		let destination = served.root.join("pushed.bin");
		std::fs::create_dir(&destination).unwrap();
		std::fs::write(destination.join("inside"), b"kept").unwrap();

		let reply = replace_once(&served, node, &destination, b"new bytes").await;

		let message = refusal(&served, &reply);
		assert!(message.contains("A folder is at that name"), "{message}");
		assert_eq!(std::fs::read(destination.join("inside")).unwrap(), b"kept");
		assert!(trashed(served.bin()).is_empty());
	}

	/// A link is what gets replaced, even when what it leads to holds the
	/// same bytes as the file arriving.
	#[cfg(unix)]
	#[tokio::test]
	async fn a_link_is_trashed_itself() {
		use std::os::unix::fs::symlink;

		let (served, node) = paired().await;
		let file = served.root.join("file");
		std::fs::write(&file, b"new bytes").unwrap();
		let folder = served.root.join("folder");
		std::fs::create_dir(&folder).unwrap();
		let gone = served.root.join("gone");
		for (name, target) in [
			("to file", &file),
			("to folder", &folder),
			("to gone", &gone),
		] {
			let link = served.root.join(name);
			symlink(target, &link).unwrap();

			let id = Uuid::new_v4();
			let stream = replace_stream(id, &link, b"new bytes");
			let (reply, _) = run_stream(&served.handler, node, stream).await;

			assert!(acknowledged(&reply, id), "{name}: {:?}", messages(&reply));
			assert!(
				std::fs::symlink_metadata(&link).unwrap().is_file(),
				"{name}"
			);
			let moved: Vec<_> = std::fs::read_dir(served.bin())
				.unwrap()
				.map(|entry| std::fs::read_link(entry.unwrap().path()).unwrap())
				.filter(|to| to == target)
				.collect();
			assert_eq!(moved.len(), 1, "{name}: the link is in the Trash");
		}
		assert_eq!(std::fs::read(&file).unwrap(), b"new bytes");
		assert!(folder.is_dir() && !gone.exists());
	}

	#[tokio::test]
	async fn an_identical_file_is_left_alone() {
		let (served, node) = paired().await;
		let destination = served.root.join("pushed.bin");
		let payload = vec![6u8; 70 * 1024];
		std::fs::write(&destination, &payload).unwrap();
		let before = staged_receive::identity(&destination);
		let id = Uuid::new_v4();

		let stream = replace_stream(id, &destination, &payload);
		let (reply, _) = run_stream(&served.handler, node, stream).await;

		assert!(acknowledged(&reply, id), "{:?}", messages(&reply));
		assert_eq!(staged_receive::identity(&destination), before);
		assert!(trashed(served.bin()).is_empty());
		eventually("the partial to go", || leftovers(&served.root).is_empty()).await;

		// The same size with one different byte is another file.
		let mut other = payload.clone();
		other[40_000] ^= 1;
		replace_once(&served, node, &destination, &other).await;
		assert_eq!(std::fs::read(&destination).unwrap(), other);
		assert_eq!(trashed(served.bin()), [payload]);
	}

	#[tokio::test]
	async fn a_repeated_completion_changes_nothing() {
		let (served, node) = paired().await;
		let destination = served.root.join("pushed.bin");
		std::fs::write(&destination, b"old").unwrap();
		let id = Uuid::new_v4();
		let completion = |payload: &[u8]| {
			frame(&FileTransferMessage::TransferComplete {
				transfer_id: id,
				final_checksum: blake3::hash(payload).to_hex().to_string(),
				total_bytes: payload.len() as u64,
			})
		};

		let mut stream = replace_stream(id, &destination, b"new bytes");
		stream.extend(completion(b"new bytes"));
		let (reply, _) = run_stream(&served.handler, node, stream).await;
		assert!(
			matches!(
				messages(&reply)[..],
				[
					FileTransferMessage::TransferFinalAck { .. },
					FileTransferMessage::TransferFinalAck { .. }
				]
			),
			"{:?}",
			messages(&reply)
		);

		// Again on another stream, after the receiver edited the file: alone,
		// and with the whole push sent again under the same id.
		std::fs::write(&destination, b"edited here").unwrap();
		for stream in [
			completion(b"new bytes"),
			replace_stream(id, &destination, b"new bytes"),
		] {
			let (reply, _) = run_stream(&served.handler, node, stream).await;
			assert!(acknowledged(&reply, id), "{:?}", messages(&reply));
		}
		// Other contents under a finished id are not acknowledged.
		let (reply, _) = run_stream(&served.handler, node, completion(b"other")).await;
		let message = refusal(&served, &reply);
		assert!(message.contains("already finished"), "{message}");

		assert_eq!(std::fs::read(&destination).unwrap(), b"edited here");
		assert_eq!(trashed(served.bin()), [b"old".to_vec()]);
		eventually("the partials to go", || leftovers(&served.root).is_empty()).await;
	}

	#[tokio::test]
	async fn the_finished_pushes_remembered_are_bounded() {
		let (served, node) = paired().await;
		served
			.handler
			.finished
			.lock()
			.unwrap()
			.extend((0..FINISHED_PUSHES).map(|n| FinishedPush {
				device_id: Uuid::nil(),
				transfer_id: Uuid::from_u128(n as u128),
				total_bytes: 0,
				final_checksum: String::new(),
			}));

		replace_once(&served, node, &served.root.join("pushed.bin"), b"new").await;

		let finished = served.handler.finished.lock().unwrap();
		assert_eq!(finished.len(), FINISHED_PUSHES);
		assert_eq!(finished[0].transfer_id, Uuid::from_u128(1));
	}

	/// A sender that lost the reply sends again under a new transfer id.
	#[tokio::test]
	async fn a_resend_after_a_lost_reply() {
		for edited in [false, true] {
			let (served, node) = paired().await;
			let destination = served.root.join("pushed.bin");
			std::fs::write(&destination, b"old").unwrap();
			replace_once(&served, node, &destination, b"new bytes").await;
			if edited {
				std::fs::write(&destination, b"edited here").unwrap();
			}

			replace_once(&served, node, &destination, b"new bytes").await;

			assert_eq!(std::fs::read(&destination).unwrap(), b"new bytes");
			let mut kept = vec![b"old".to_vec()];
			if edited {
				kept.insert(0, b"edited here".to_vec());
			}
			assert_eq!(trashed(served.bin()), kept, "edited: {edited}");
		}
	}

	#[tokio::test]
	async fn a_root_withdrawn_before_the_commit_refuses_it() {
		for replace in [false, true] {
			let (served, node) = paired().await;
			let destination = served.root.join("pushed.bin");
			if replace {
				std::fs::write(&destination, b"old").unwrap();
			}
			let mut stream = push_stream(Uuid::new_v4(), &destination, b"new bytes");
			if replace {
				stream = replace_stream(Uuid::new_v4(), &destination, b"new bytes");
			}

			let reply = run_stream_pausing(&served.handler, node, stream, b"new bytes", || {
				served.handler.set_allowed_paths(Vec::new());
			})
			.await;

			let message = refusal(&served, &reply);
			assert!(message.contains("not allowed"), "{message}");
			assert_eq!(
				std::fs::read(&destination).ok(),
				replace.then(|| b"old".to_vec())
			);
			assert!(trashed(served.bin()).is_empty());
		}
	}

	/// A link that appears during the transfer and leads above the data
	/// directory may be opened but not changed.
	#[cfg(unix)]
	#[tokio::test]
	async fn the_commit_asks_whether_the_peer_may_change_the_path() {
		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let above = context.data_dir.parent().unwrap().to_path_buf();
		let (mut served, node) = paired().await;
		served.handler.set_context(context.clone());
		served.handler.add_allowed_path(above.clone());
		let destination = served.root.join("pushed.bin");
		let stream = replace_stream(Uuid::new_v4(), &destination, b"new bytes");

		let reply = run_stream_pausing(&served.handler, node, stream, b"new bytes", || {
			std::os::unix::fs::symlink(&above, &destination).unwrap();
		})
		.await;

		assert!(served.handler.is_path_allowed(&destination).await);
		let message = refusal(&served, &reply);
		assert!(message.contains("not allowed"), "{message}");
		assert_eq!(std::fs::read_link(&destination).unwrap(), above);
		assert!(trashed(served.bin()).is_empty());
	}

	/// A sender reads one reply, after its completion.
	#[tokio::test]
	async fn a_refused_request_tells_the_sender_why() {
		let (served, node) = paired().await;
		let outside = tempfile::tempdir().unwrap();
		let file = served.root.join("a file");
		std::fs::write(&file, b"").unwrap();

		for (destination, why) in [
			(outside.path().join("x"), "Destination path not allowed"),
			(file.join("x"), "Failed to stage received file"),
		] {
			let reply = replace_once(&served, node, &destination, b"new bytes").await;
			let message = refusal(&served, &reply);
			assert!(message.contains(why), "{message}");
			assert!(!message.contains(&*outside.path().to_string_lossy()));
			assert!(!destination.exists());
		}
	}

	/// The swap finishes even when the stream that asked for it is dropped
	/// between the two steps.
	#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
	async fn a_dropped_stream_does_not_stop_a_started_swap() {
		let (served, node) = paired().await;
		let served = Arc::new(served);
		let destination = served.root.join("pushed.bin");
		std::fs::write(&destination, b"old").unwrap();
		let (reached, at_the_swap) = tokio::sync::oneshot::channel();
		let (resume, resumed) = std::sync::mpsc::channel();
		when_trashed(&destination, move |_| {
			reached.send(()).unwrap();
			resumed.recv().unwrap();
		});

		let stream = replace_stream(Uuid::new_v4(), &destination, b"new bytes");
		let handling = tokio::spawn({
			let served = served.clone();
			async move { run_stream(&served.handler, node, stream).await }
		});
		at_the_swap.await.unwrap();
		handling.abort();
		assert!(handling.await.unwrap_err().is_cancelled());
		resume.send(()).unwrap();

		eventually("the new file to be placed", || {
			std::fs::read(&destination).is_ok_and(|bytes| bytes == b"new bytes")
		})
		.await;
		assert_eq!(trashed(served.bin()), [b"old".to_vec()]);
	}

	/// Whether a reply is the refusal for a push onto a file that is there.
	fn refused_as_existing(reply: &[u8]) -> bool {
		matches!(
			&messages(reply)[..],
			[FileTransferMessage::TransferError { message, .. }] if message.contains("already exists")
		)
	}

	/// A replace policy belongs to the stream that sent it. While stream A
	/// holds one for a transfer id, stream B pushing that same id is still
	/// refused, and A keeps its own permission.
	#[tokio::test]
	async fn a_replace_policy_on_one_stream_does_not_reach_another() {
		use tokio::io::{AsyncReadExt, AsyncWriteExt};

		let served = Served::new();
		let peer = NetworkIdentity::new().await.unwrap();
		let node = peer.node_id();
		served.pair(Uuid::new_v4(), &peer).await;
		let payload = vec![8u8; 70 * 1024];
		let destination = served.root.join("pushed.bin");
		std::fs::write(&destination, b"old").unwrap();
		let transfer_id = Uuid::new_v4();

		let (mut a_sender, a_recv) = tokio::io::duplex(64 * 1024);
		let (a_send, mut a_reply) = tokio::io::duplex(64 * 1024);
		let stream_a = served
			.handler
			.handle_stream(Box::new(a_send), Box::new(a_recv), node);
		let driver = async {
			a_sender
				.write_all(&frame(&FileTransferMessage::TransferPolicy {
					transfer_id,
					replace: true,
				}))
				.await
				.unwrap();
			// Stream A stays open, and gets time to read its policy.
			tokio::time::sleep(std::time::Duration::from_millis(100)).await;

			let (reply, _) = run_stream(
				&served.handler,
				node,
				push_stream(transfer_id, &destination, &payload),
			)
			.await;
			assert!(refused_as_existing(&reply), "{:?}", messages(&reply));
			assert_eq!(std::fs::read(&destination).unwrap(), b"old");

			// Stream A still holds its own permission.
			a_sender
				.write_all(&push_stream(transfer_id, &destination, &payload))
				.await
				.unwrap();
			a_sender.shutdown().await.unwrap();
			let mut reply = Vec::new();
			a_reply.read_to_end(&mut reply).await.unwrap();
			reply
		};
		let ((), reply) = tokio::join!(stream_a, driver);
		assert!(
			matches!(
				messages(&reply)[..],
				[FileTransferMessage::TransferFinalAck { transfer_id: id }] if id == transfer_id
			),
			"{:?}",
			messages(&reply)
		);
		assert_eq!(std::fs::read(&destination).unwrap(), payload);
	}

	/// A stream that ends early leaves no permission behind: the policy it
	/// carried, even with its push cut short, does not let a later stream
	/// push the same transfer id over the file, and a policy for a transfer
	/// that never starts does not either.
	#[tokio::test]
	async fn a_dropped_stream_leaves_no_replace_permission_behind() {
		let served = Served::new();
		let peer = NetworkIdentity::new().await.unwrap();
		let node = peer.node_id();
		served.pair(Uuid::new_v4(), &peer).await;
		let payload = vec![8u8; 70 * 1024];
		let destination = served.root.join("pushed.bin");
		std::fs::write(&destination, b"old").unwrap();

		// A policy for a transfer that never starts.
		let never_started = Uuid::new_v4();
		let stream = frame(&FileTransferMessage::TransferPolicy {
			transfer_id: never_started,
			replace: true,
		});
		run_stream(&served.handler, node, stream).await;

		// A push that is cut off before its completion arrives.
		let cut_off = Uuid::new_v4();
		let mut stream = frame(&FileTransferMessage::TransferPolicy {
			transfer_id: cut_off,
			replace: true,
		});
		let whole = push_stream(cut_off, &destination, &payload);
		let completion = frame(&FileTransferMessage::TransferComplete {
			transfer_id: cut_off,
			final_checksum: blake3::hash(&payload).to_hex().to_string(),
			total_bytes: payload.len() as u64,
		});
		stream.extend(&whole[..whole.len() - completion.len()]);
		run_stream(&served.handler, node, stream).await;
		assert_eq!(std::fs::read(&destination).unwrap(), b"old");
		assert!(served.handler.staged.lock().unwrap().is_empty());

		for transfer_id in [never_started, cut_off] {
			let (reply, _) = run_stream(
				&served.handler,
				node,
				push_stream(transfer_id, &destination, &payload),
			)
			.await;
			assert!(refused_as_existing(&reply), "{:?}", messages(&reply));
			assert_eq!(std::fs::read(&destination).unwrap(), b"old");
		}
	}

	#[tokio::test]
	async fn test_push_keeps_destination_until_verified() {
		let handler = FileTransferProtocolHandler::new_default(Arc::new(SilentLogger));
		let (_dir, root) = temp_root();
		let destination = root.join("kept.bin");
		let existing = vec![1u8; 10 * 1024];
		tokio::fs::write(&destination, &existing).await.unwrap();

		let payload = vec![3u8; 200 * 1024];
		let (transfer_id, destination) =
			accept_push(&handler, &root, "kept.bin", payload.len() as u64).await;
		push_chunks(&handler, transfer_id, &payload[..128 * 1024]).await;

		assert_eq!(
			tokio::fs::read(&destination).await.unwrap(),
			existing,
			"a push that has not completed must not touch the old file"
		);
		assert_eq!(partials(&root).len(), 1);
	}

	#[tokio::test]
	async fn test_push_completion_rejects_corrupted_file() {
		let handler = FileTransferProtocolHandler::new_default(Arc::new(SilentLogger));
		let (_dir, root) = temp_root();
		// Large enough that the sampled content hash would skip the middle.
		let mut payload = vec![7u8; 3 * 1024 * 1024];
		let sent_hash = blake3::hash(&payload).to_hex().to_string();
		let middle = payload.len() / 2;
		payload[middle] ^= 0xff;
		let (transfer_id, destination) =
			accept_push(&handler, &root, "received.bin", payload.len() as u64).await;
		push_chunks(&handler, transfer_id, &payload).await;

		let result = handler
			.handle_incoming_transfer_complete(
				Uuid::new_v4(),
				transfer_id,
				sent_hash,
				payload.len() as u64,
				false,
			)
			.await;
		assert!(result.is_err(), "a flipped byte must fail verification");
		assert!(
			matches!(
				handler.get_session(&transfer_id).unwrap().state,
				TransferState::Failed(_)
			),
			"session must record the failure"
		);
		assert!(
			!destination.exists(),
			"corrupted file must not be left at the destination"
		);
		crate::service::network::protocol::staged_receive::tests::eventually(
			"the corrupted partial to be removed",
			|| partials(&root).is_empty(),
		)
		.await;
	}

	#[tokio::test]
	async fn test_short_push_keeps_old_destination() {
		let handler = FileTransferProtocolHandler::new_default(Arc::new(SilentLogger));
		let (_dir, root) = temp_root();
		let destination = root.join("short.bin");
		tokio::fs::write(&destination, b"old").await.unwrap();

		let payload = vec![5u8; 100 * 1024];
		let (transfer_id, destination) =
			accept_push(&handler, &root, "short.bin", payload.len() as u64).await;
		push_chunks(&handler, transfer_id, &payload[..64 * 1024]).await;

		let result = handler
			.handle_incoming_transfer_complete(
				Uuid::new_v4(),
				transfer_id,
				blake3::hash(&payload).to_hex().to_string(),
				payload.len() as u64,
				false,
			)
			.await;
		assert!(result.is_err(), "missing bytes must fail the size check");
		assert_eq!(tokio::fs::read(&destination).await.unwrap(), b"old");
		crate::service::network::protocol::staged_receive::tests::eventually(
			"the short partial to be removed",
			|| partials(&root).is_empty(),
		)
		.await;
	}

	#[tokio::test]
	async fn test_stream_end_discards_unfinished_push() {
		let handler = FileTransferProtocolHandler::new_default(Arc::new(SilentLogger));
		let (_dir, root) = temp_root();
		let payload = vec![9u8; 200 * 1024];
		let (transfer_id, destination) =
			accept_push(&handler, &root, "dropped.bin", payload.len() as u64).await;
		push_chunks(&handler, transfer_id, &payload[..64 * 1024]).await;
		assert_eq!(partials(&root).len(), 1);

		drop(StreamReceives {
			staged: handler.staged.clone(),
			sessions: handler.sessions.clone(),
			transfer_ids: vec![transfer_id],
			replacing: std::collections::HashSet::new(),
		});

		crate::service::network::protocol::staged_receive::tests::eventually(
			"the partial to go",
			|| partials(&root).is_empty(),
		)
		.await;
		assert!(!destination.exists());
		assert!(matches!(
			handler.get_session(&transfer_id).unwrap().state,
			TransferState::Failed(_)
		));
	}

	/// A stream's receiving half that records how the handler reads it.
	struct RecordedReader {
		data: std::io::Cursor<Vec<u8>>,
		reads: Arc<std::sync::Mutex<Reads>>,
	}

	#[derive(Debug, Default, Clone, Copy, PartialEq)]
	struct Reads {
		/// Bytes handed to the handler.
		bytes: usize,
		/// Largest buffer the handler asked to have filled.
		largest_buffer: usize,
	}

	impl tokio::io::AsyncRead for RecordedReader {
		fn poll_read(
			mut self: std::pin::Pin<&mut Self>,
			cx: &mut std::task::Context<'_>,
			buf: &mut tokio::io::ReadBuf<'_>,
		) -> std::task::Poll<std::io::Result<()>> {
			let (asked, before) = (buf.remaining(), buf.filled().len());
			let result = std::pin::Pin::new(&mut self.data).poll_read(cx, buf);
			let mut reads = self.reads.lock().unwrap();
			reads.bytes += buf.filled().len() - before;
			reads.largest_buffer = reads.largest_buffer.max(asked);
			result
		}
	}

	/// Run one stream carrying `data` to its end. Returns the reply and what
	/// the handler read.
	async fn run_stream(
		handler: &FileTransferProtocolHandler,
		node: EndpointId,
		data: Vec<u8>,
	) -> (Vec<u8>, Reads) {
		let reads = Arc::new(std::sync::Mutex::new(Reads::default()));
		let reader = RecordedReader {
			data: std::io::Cursor::new(data),
			reads: reads.clone(),
		};
		let (near, mut far) = tokio::io::duplex(64 * 1024);
		let mut reply = Vec::new();
		let (_, read) = tokio::join!(
			handler.handle_stream(Box::new(near), Box::new(reader), node),
			far.read_to_end(&mut reply),
		);
		read.unwrap();
		let reads = *reads.lock().unwrap();
		(reply, reads)
	}

	fn frame(message: &FileTransferMessage) -> Vec<u8> {
		let data = rmp_serde::to_vec(message).unwrap();
		let mut framed = vec![0u8];
		framed.extend((data.len() as u32).to_be_bytes());
		framed.extend(data);
		framed
	}

	fn messages(mut framed: &[u8]) -> Vec<FileTransferMessage> {
		let mut messages = Vec::new();
		while !framed.is_empty() {
			let len = u32::from_be_bytes(framed[1..5].try_into().unwrap()) as usize;
			messages.push(rmp_serde::from_slice(&framed[5..5 + len]).unwrap());
			framed = &framed[5 + len..];
		}
		messages
	}

	fn pull_stream(source_path: &Path) -> Vec<u8> {
		frame(&FileTransferMessage::PullRequest {
			transfer_id: Uuid::new_v4(),
			source_path: source_path.to_path_buf(),
			requested_by: Uuid::new_v4(),
		})
	}

	fn push_stream(transfer_id: Uuid, destination: &Path, payload: &[u8]) -> Vec<u8> {
		let chunks = payload.chunks(64 * 1024);
		let mut stream = frame(&FileTransferMessage::TransferRequest {
			transfer_id,
			file_metadata: FileMetadata {
				name: "pushed.bin".to_string(),
				size: payload.len() as u64,
				modified: None,
				is_directory: false,
				checksum: None,
				mime_type: None,
			},
			transfer_mode: TransferMode::TrustedCopy,
			chunk_size: 64 * 1024,
			total_chunks: chunks.len() as u32,
			destination_path: destination.to_string_lossy().to_string(),
		});
		for (index, chunk) in chunks.enumerate() {
			stream.extend(frame(&FileTransferMessage::FileChunk {
				transfer_id,
				chunk_index: index as u32,
				data: chunk.to_vec(),
				nonce: [0u8; 12],
				chunk_checksum: *blake3::hash(chunk).as_bytes(),
			}));
		}
		stream.extend(frame(&FileTransferMessage::TransferComplete {
			transfer_id,
			final_checksum: blake3::hash(payload).to_hex().to_string(),
			total_bytes: payload.len() as u64,
		}));
		stream
	}

	/// A handler serving one scratch root, with its own empty registry.
	struct Served {
		handler: FileTransferProtocolHandler,
		registry: Arc<tokio::sync::RwLock<DeviceRegistry>>,
		root: PathBuf,
		_dirs: (tempfile::TempDir, (tempfile::TempDir, tempfile::TempDir)),
	}

	impl Served {
		/// Where this handler's trashed files land.
		fn bin(&self) -> &Path {
			self._dirs.1 .1.path()
		}

		fn new() -> Self {
			let config = tempfile::tempdir().unwrap();
			let path = config.path().to_path_buf();
			let keys = Arc::new(
				KeyManager::new_with_fallback(path.clone(), Some(path.join("device_key"))).unwrap(),
			);
			let devices = Arc::new(
				DeviceManager::init(&path, keys.clone(), Some("served".to_string())).unwrap(),
			);
			let registry = Arc::new(tokio::sync::RwLock::new(DeviceRegistry::new(
				devices,
				keys,
				Arc::new(SilentLogger),
			)));
			let (dir, root) = temp_root();
			let mut handler = FileTransferProtocolHandler::new_default(Arc::new(SilentLogger));
			handler.set_device_registry(registry.clone());
			handler.add_allowed_path(root.clone());
			Self {
				handler,
				registry,
				root,
				_dirs: (config, dir),
			}
		}

		async fn pair(&self, device_id: Uuid, identity: &NetworkIdentity) {
			let info = DeviceInfo {
				device_id,
				device_name: "peer".to_string(),
				device_slug: "peer".to_string(),
				device_type: DeviceType::Desktop,
				os_version: "test".to_string(),
				app_version: "test".to_string(),
				network_fingerprint: identity.network_fingerprint(),
				last_seen: chrono::Utc::now(),
			};
			self.registry
				.write()
				.await
				.complete_pairing(
					device_id,
					info,
					crate::service::network::device::SessionKeys::from_shared_secret(vec![9; 32]),
					None,
					PairingType::Direct,
					None,
					None,
				)
				.await
				.unwrap();
		}

		async fn unpair(&self, device_id: Uuid) {
			let mut registry = self.registry.write().await;
			assert_eq!(
				registry.revoke_device(device_id).await.unwrap(),
				[device_id]
			);
		}

		/// Neither direction is served to `node`, and nothing it sent is read.
		async fn assert_refused(&self, node: EndpointId, case: &str) {
			let existing = self.root.join("existing.bin");
			std::fs::write(&existing, b"existing").unwrap();
			let transfer_id = Uuid::new_v4();
			for (direction, stream) in [
				("pull", pull_stream(&existing)),
				("push", push_stream(transfer_id, &existing, b"replaced")),
				(
					"new file",
					push_stream(transfer_id, &self.root.join("new.bin"), b"new"),
				),
			] {
				let (reply, reads) = run_stream(&self.handler, node, stream).await;
				assert!(
					matches!(
						&messages(&reply)[..],
						[FileTransferMessage::TransferError { message, .. }]
							if message == "device not paired"
					),
					"{case}: {direction} was not refused"
				);
				assert_eq!(reads, Reads::default(), "{case}: {direction} was read");
			}
			assert_eq!(std::fs::read(&existing).unwrap(), b"existing", "{case}");
			assert_eq!(std::fs::read_dir(&self.root).unwrap().count(), 1, "{case}");
			assert!(self.handler.sessions.read().unwrap().is_empty(), "{case}");
			assert!(self.handler.staged.lock().unwrap().is_empty(), "{case}");
		}

		/// Both directions work for `node`, with bytes that encode largest.
		async fn assert_served(&self, node: EndpointId, case: &str) {
			let payload = vec![0xffu8; 150 * 1024];
			let source = self.root.join("source.bin");
			std::fs::write(&source, &payload).unwrap();

			let (reply, _) = run_stream(&self.handler, node, pull_stream(&source)).await;
			let mut pulled = Vec::new();
			let mut completed = false;
			for message in messages(&reply) {
				match message {
					FileTransferMessage::PullResponse { accepted, .. } => {
						assert!(accepted, "{case}")
					}
					FileTransferMessage::FileChunk { data, .. } => pulled.extend(data),
					FileTransferMessage::TransferComplete { total_bytes, .. } => {
						assert_eq!(total_bytes, payload.len() as u64, "{case}");
						completed = true;
					}
					other => panic!("{case}: unexpected {other:?}"),
				}
			}
			assert!(completed, "{case}: pull did not complete");
			assert_eq!(pulled, payload, "{case}");

			let destination = self.root.join("pushed.bin");
			let transfer_id = Uuid::new_v4();
			let stream = push_stream(transfer_id, &destination, &payload);
			let (reply, _) = run_stream(&self.handler, node, stream).await;
			assert!(
				matches!(
					messages(&reply)[..],
					[FileTransferMessage::TransferFinalAck { transfer_id: id }] if id == transfer_id
				),
				"{case}: push was not acknowledged"
			);
			assert_eq!(std::fs::read(&destination).unwrap(), payload, "{case}");
			std::fs::remove_file(&destination).unwrap();
		}
	}

	#[tokio::test]
	async fn an_unknown_node_is_refused() {
		let served = Served::new();
		let peer = NetworkIdentity::new().await.unwrap();
		served.assert_refused(peer.node_id(), "unknown").await;
	}

	#[tokio::test]
	async fn a_handler_without_a_registry_refuses() {
		let mut served = Served::new();
		let peer = NetworkIdentity::new().await.unwrap();
		served.pair(Uuid::new_v4(), &peer).await;
		served.handler.device_registry = None;
		served.assert_refused(peer.node_id(), "no registry").await;
	}

	#[tokio::test]
	async fn a_device_that_has_not_finished_pairing_is_refused() {
		let served = Served::new();
		let peer = NetworkIdentity::new().await.unwrap();
		let node = peer.node_id();
		let device_id = Uuid::new_v4();

		let address = iroh::EndpointAddr::new(node);
		served
			.registry
			.write()
			.await
			.add_discovered_node(device_id, node, address.clone());
		served.assert_refused(node, "discovered").await;

		served
			.registry
			.write()
			.await
			.start_pairing(device_id, node, Uuid::new_v4(), address)
			.unwrap();
		served.assert_refused(node, "pairing").await;
	}

	#[tokio::test]
	async fn an_unpaired_device_is_refused() {
		let served = Served::new();
		let peer = NetworkIdentity::new().await.unwrap();
		let device_id = Uuid::new_v4();
		served.pair(device_id, &peer).await;
		served.unpair(device_id).await;
		served.assert_refused(peer.node_id(), "unpaired").await;

		// A connection report for a removed device does not pair it again.
		let mut registry = served.registry.write().await;
		assert!(registry
			.set_device_connected(device_id, peer.node_id())
			.await
			.is_err());
		drop(registry);
		served.assert_refused(peer.node_id(), "late report").await;
	}

	#[tokio::test]
	async fn a_node_its_device_no_longer_uses_is_refused() {
		let served = Served::new();
		let old = NetworkIdentity::new().await.unwrap();
		let new = NetworkIdentity::new().await.unwrap();
		let device_id = Uuid::new_v4();
		served.pair(device_id, &old).await;
		served.pair(device_id, &new).await;
		served.assert_refused(old.node_id(), "replaced node").await;
		served.assert_served(new.node_id(), "current node").await;
	}

	#[tokio::test]
	async fn a_paired_device_pushes_and_pulls_in_every_paired_state() {
		let served = Served::new();
		let peer = NetworkIdentity::new().await.unwrap();
		let node = peer.node_id();
		let device_id = Uuid::new_v4();
		served.pair(device_id, &peer).await;
		served.assert_served(node, "paired").await;

		let mut registry = served.registry.write().await;
		registry
			.set_device_connected(device_id, node)
			.await
			.unwrap();
		drop(registry);
		served.assert_served(node, "connected").await;

		let mut registry = served.registry.write().await;
		registry
			.mark_disconnected(device_id, DisconnectionReason::ConnectionLost)
			.await
			.unwrap();
		drop(registry);
		served.assert_served(node, "disconnected").await;
	}

	#[tokio::test]
	async fn unpairing_stops_an_open_stream() {
		use tokio::io::AsyncWriteExt;

		let served = Served::new();
		let peer = NetworkIdentity::new().await.unwrap();
		let device_id = Uuid::new_v4();
		served.pair(device_id, &peer).await;
		let source = served.root.join("source.bin");
		std::fs::write(&source, b"").unwrap();

		let (near, far) = tokio::io::duplex(64 * 1024);
		let (near_recv, near_send) = tokio::io::split(near);
		let (mut far_recv, mut far_send) = tokio::io::split(far);
		let script = async {
			far_send.write_all(&pull_stream(&source)).await.unwrap();
			// An empty file answers with a response and a completion.
			for _ in 0..2 {
				let mut head = [0u8; 5];
				far_recv.read_exact(&mut head).await.unwrap();
				let len = u32::from_be_bytes(head[1..].try_into().unwrap());
				far_recv
					.read_exact(&mut vec![0u8; len as usize])
					.await
					.unwrap();
			}

			// The next message is already under way when the pairing ends.
			let next = pull_stream(&source);
			far_send.write_all(&next[..5]).await.unwrap();
			served.unpair(device_id).await;
			// The handler may have closed the stream by now.
			let _ = far_send.write_all(&next[5..]).await;
			let _ = far_send.shutdown().await;
			let mut rest = Vec::new();
			far_recv.read_to_end(&mut rest).await.unwrap();
			rest
		};
		let (_, rest) = tokio::join!(
			served
				.handler
				.handle_stream(Box::new(near_send), Box::new(near_recv), peer.node_id()),
			script,
		);
		assert!(rest.is_empty(), "a message was answered after unpairing");
	}

	#[tokio::test]
	async fn an_oversized_message_is_refused_before_its_buffer_exists() {
		let served = Served::new();
		let peer = NetworkIdentity::new().await.unwrap();
		served.pair(Uuid::new_v4(), &peer).await;
		for len in [MAX_MESSAGE_SIZE as u32 + 1, u32::MAX] {
			let mut stream = vec![0u8];
			stream.extend(len.to_be_bytes());
			stream.extend([0u8; 16]);
			let (reply, reads) = run_stream(&served.handler, peer.node_id(), stream).await;
			assert!(reply.is_empty());
			assert_eq!(
				reads,
				Reads {
					bytes: 5,
					largest_buffer: 4
				},
				"only the type and length of a {len} byte message are read"
			);
		}
	}

	// Path validation security tests

	#[tokio::test]
	async fn test_is_path_allowed_rejects_paths_outside_allowed_roots() {
		let logger = Arc::new(SilentLogger);
		let handler = FileTransferProtocolHandler::new_default(logger);

		// Create a temp directory as the only allowed root
		let temp_dir = std::env::temp_dir().join("spacedrive_test_allowed");
		std::fs::create_dir_all(&temp_dir).ok();
		handler.set_allowed_paths(vec![temp_dir.clone()]);

		// Test: Path outside allowed root should be REJECTED
		let outside_path = std::path::Path::new("/etc/passwd");
		assert!(
			!handler.is_path_allowed(outside_path).await,
			"Paths outside allowed roots must be rejected"
		);

		// Test: Windows system path should be REJECTED
		#[cfg(windows)]
		{
			let system_path = std::path::Path::new("C:\\Windows\\System32\\config\\SAM");
			assert!(
				!handler.is_path_allowed(system_path).await,
				"System paths must be rejected"
			);
		}

		// Clean up
		std::fs::remove_dir_all(&temp_dir).ok();
	}

	#[tokio::test]
	async fn test_is_path_allowed_accepts_paths_inside_allowed_roots() {
		let logger = Arc::new(SilentLogger);
		let handler = FileTransferProtocolHandler::new_default(logger);

		// Create a temp directory as the allowed root
		let temp_dir = std::env::temp_dir().join("spacedrive_test_allowed_inner");
		let inner_path = temp_dir.join("subdir").join("file.txt");
		std::fs::create_dir_all(inner_path.parent().unwrap()).ok();
		std::fs::write(&inner_path, "test content").ok();

		handler.set_allowed_paths(vec![temp_dir.clone()]);

		// Test: Path inside allowed root should be ACCEPTED
		assert!(
			handler.is_path_allowed(&inner_path).await,
			"Paths inside allowed roots should be accepted"
		);

		// Clean up
		std::fs::remove_dir_all(&temp_dir).ok();
	}

	#[tokio::test]
	async fn test_is_path_allowed_rejects_traversal_attempts() {
		let logger = Arc::new(SilentLogger);
		let handler = FileTransferProtocolHandler::new_default(logger);

		// Create a temp directory as the only allowed root
		let temp_dir = std::env::temp_dir().join("spacedrive_test_traversal");
		std::fs::create_dir_all(&temp_dir).ok();
		handler.set_allowed_paths(vec![temp_dir.clone()]);

		// Test: Path traversal attempt should be REJECTED
		// Note: canonicalize() will resolve this, but if it resolves outside, it's rejected
		let traversal_path = temp_dir.join("..").join("..").join("etc").join("passwd");
		assert!(
			!handler.is_path_allowed(&traversal_path).await,
			"Path traversal attempts must be rejected"
		);

		// Clean up
		std::fs::remove_dir_all(&temp_dir).ok();
	}

	#[tokio::test]
	async fn test_is_path_allowed_denies_all_when_no_paths_configured() {
		let logger = Arc::new(SilentLogger);
		let handler = FileTransferProtocolHandler::new_default(logger);

		// Don't configure any allowed paths - this should deny ALL access (fail-safe)
		let any_path = std::env::temp_dir().join("some_file.txt");
		assert!(
			!handler.is_path_allowed(&any_path).await,
			"When no allowed paths configured, all access should be denied"
		);
	}

	#[tokio::test]
	async fn test_add_allowed_path_works() {
		let logger = Arc::new(SilentLogger);
		let handler = FileTransferProtocolHandler::new_default(logger);

		let temp_dir = std::env::temp_dir().join("spacedrive_test_add_path");
		std::fs::create_dir_all(&temp_dir).ok();
		let file_path = temp_dir.join("test_file.txt");
		std::fs::write(&file_path, "content").ok();

		// Initially denied
		assert!(!handler.is_path_allowed(&file_path).await);

		// Add the path
		handler.add_allowed_path(temp_dir.clone());

		// Now allowed
		assert!(
			handler.is_path_allowed(&file_path).await,
			"add_allowed_path should permit access to paths within the added directory"
		);

		// Clean up
		std::fs::remove_dir_all(&temp_dir).ok();
	}

	/// An allowed root does not open Spacedrive's own folders inside it.
	#[tokio::test]
	async fn spacedrives_own_folders_are_not_allowed() {
		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let data = context.data_dir.clone();
		let mut handler = FileTransferProtocolHandler::new_default(Arc::new(SilentLogger));
		handler.set_context(context);
		handler.add_allowed_path(data.clone());

		assert!(!handler.is_path_allowed(&data.join("new")).await);
		let inside = fixture.library.path().join("library.db");
		assert!(inside.exists());
		assert!(!handler.is_path_allowed(&inside).await);
		assert!(handler.is_path_allowed(&fixture.source.join("new")).await);
	}
}
