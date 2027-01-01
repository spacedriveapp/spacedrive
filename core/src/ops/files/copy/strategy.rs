//! # Copy Strategy Implementations
//!
//! `core::ops::files::copy::strategy` provides 4 specialized copy strategies, each optimized
//! for specific scenarios. The router selects strategies based on user preferences and system
//! topology to maximize performance while respecting user intent.
//!
//! ## Why Multiple Strategies?
//!
//! A single copy implementation can't optimize for all scenarios. Same-volume moves are instant
//! (metadata update only). CoW filesystems can clone files without copying data. Cross-volume
//! copies need progress tracking and cancellation. Network transfers require encryption and
//! fault tolerance.
//!
//! ## Strategy Selection
//!
//! 1. **`LocalMoveStrategy`** - Atomic filesystem rename (same volume, microseconds)
//! 2. **`FastCopyStrategy`** - CoW-optimized copy (APFS clones, Btrfs reflinks)
//! 3. **`LocalStreamCopyStrategy`** - Chunked streaming with progress (cross-volume)
//! 4. **`RemoteTransferStrategy`** - Encrypted network transfer (cross-device)
//!
//! The router picks RemoteTransferStrategy for cross-device transfers, LocalMoveStrategy for
//! same-volume moves, and FastCopyStrategy for same-volume copies in Atomic mode. Streaming
//! mode or cross-volume operations use LocalStreamCopyStrategy for progress tracking.
//!
//! ## Example
//! Inside a running job, where `ctx` is its `JobContext`:
//! ```rust,ignore
//! use sd_core::ops::files::copy::strategy::{CopyStrategy, LocalMoveStrategy};
//!
//! let strategy = LocalMoveStrategy;
//! let bytes_moved = strategy.execute(
//!     ctx,
//!     &source_path,
//!     &dest_path,
//!     true,  // verify_checksum
//!     &mut Placing::new(WhenTaken::Refuse, &dest),
//!     None,  // no progress callback
//! ).await?;
//! ```

use super::{
	carry::{special_file, Stamp},
	link,
	place::{before_reading, before_verifying, Placing},
};
use crate::{
	domain::addressing::SdPath, infra::job::prelude::*, ops::files::copy::job::CopyPhase,
	volume::VolumeManager,
};
use anyhow::Result;
use async_trait::async_trait;
use std::path::{Path, PathBuf};
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::{debug, error, info};

/// Largest file transfer message a peer may answer with. The largest valid one
/// is a 64 KiB chunk, which MessagePack writes as an integer array of up to
/// 128 KiB.
const MAX_TRANSFER_MESSAGE_SIZE: usize = 1024 * 1024;

/// Read one file transfer message, after its type byte.
async fn read_transfer_message<R>(recv: &mut R) -> std::io::Result<Vec<u8>>
where
	R: tokio::io::AsyncRead + Unpin,
{
	crate::service::network::utils::framing::read_message(recv, MAX_TRANSFER_MESSAGE_SIZE).await
}

/// Send one encoded message of a push.
///
/// A device that refuses a push says why and stops reading, so a failed write
/// is the first sign of it. The reason is then waiting on the other half.
async fn send_transfer_message<W, R>(send: &mut W, recv: &mut R, data: &[u8]) -> Result<()>
where
	W: tokio::io::AsyncWrite + Unpin,
	R: tokio::io::AsyncRead + Unpin,
{
	use crate::service::network::protocol::FileTransferMessage;

	let sent = async {
		send.write_u8(0).await?;
		send.write_all(&(data.len() as u32).to_be_bytes()).await?;
		send.write_all(data).await?;
		send.flush().await
	};
	let Err(error) = sent.await else {
		return Ok(());
	};
	let reason = async {
		recv.read_u8().await.ok()?;
		let answer = read_transfer_message(recv).await.ok()?;
		match rmp_serde::from_slice(&answer).ok()? {
			FileTransferMessage::TransferError { message, .. } => Some(message),
			_ => None,
		}
	};
	match tokio::time::timeout(std::time::Duration::from_secs(5), reason).await {
		Ok(Some(reason)) => Err(anyhow::anyhow!("Transfer rejected: {reason}")),
		_ => Err(anyhow::anyhow!("Failed to send to the device: {error}")),
	}
}

/// Progress callback for strategy implementations to report granular progress
/// Parameters: bytes_copied_for_current_file, total_bytes_for_current_file
pub type ProgressCallback<'a> = Box<dyn Fn(u64, u64) + Send + Sync + 'a>;

/// Strategy pattern for file copy operations with different performance characteristics.
///
/// Each implementation optimizes for specific scenarios (same-volume moves, CoW filesystems,
/// cross-device transfers). The trait abstracts these differences so callers don't need to
/// know which strategy is running - they all provide the same interface with progress callbacks
/// and checksum verification.
#[async_trait]
pub trait CopyStrategy: Send + Sync {
	/// Executes the copy strategy for a single source path. The finished item
	/// takes its name through `placing`, which never replaces what is there.
	async fn execute<'a>(
		&self,
		ctx: &JobContext<'a>,
		source: &SdPath,
		destination: &SdPath,
		verify_checksum: bool,
		placing: &mut Placing,
		progress_callback: Option<&ProgressCallback<'a>>,
	) -> Result<u64>;
}

/// Strategy for an atomic move on the same volume
pub struct LocalMoveStrategy;

#[async_trait]
impl CopyStrategy for LocalMoveStrategy {
	async fn execute<'a>(
		&self,
		ctx: &JobContext<'a>,
		source: &SdPath,
		destination: &SdPath,
		verify_checksum: bool,
		placing: &mut Placing,
		progress_callback: Option<&ProgressCallback<'a>>,
	) -> Result<u64> {
		let source_path = source
			.as_local_path()
			.ok_or_else(|| anyhow::anyhow!("Source path is not local"))?;
		let dest_path = destination
			.as_local_path()
			.ok_or_else(|| anyhow::anyhow!("Destination path is not local"))?;

		// Read size before rename since source path becomes invalid after move.
		// Only for progress: a rename moves whatever is there, so what cannot
		// be measured does not stop it.
		let size = measure(source_path, true)
			.await
			.map_or(0, |(_, bytes)| bytes);

		// Send initial progress event so UI shows 0% before the instant rename.
		if let Some(callback) = progress_callback {
			callback(0, size);
		}

		if let Some(parent) = dest_path.parent() {
			fs::create_dir_all(parent).await?;
		}

		placing
			.put(ctx, source_path, dest_path, Some(source_path))
			.await?;
		let dest_path = placing.landed().unwrap_or(dest_path);

		if let Some(callback) = progress_callback {
			callback(size, u64::MAX);
		}

		ctx.log(format!(
			"Atomic move: {} -> {}",
			source_path.display(),
			dest_path.display()
		));

		Ok(size)
	}
}

/// Strategy for streaming a copy between different local volumes
pub struct LocalStreamCopyStrategy;

#[async_trait]
impl CopyStrategy for LocalStreamCopyStrategy {
	async fn execute<'a>(
		&self,
		ctx: &JobContext<'a>,
		source: &SdPath,
		destination: &SdPath,
		verify_checksum: bool,
		placing: &mut Placing,
		progress_callback: Option<&ProgressCallback<'a>>,
	) -> Result<u64> {
		let source_path = source
			.as_local_path()
			.ok_or_else(|| anyhow::anyhow!("Source path is not local"))?;
		let dest_path = destination
			.as_local_path()
			.ok_or_else(|| anyhow::anyhow!("Destination path is not local"))?;

		// Query volume characteristics for optimal buffer sizing (SSD vs HDD, USB speeds, etc).
		let (source_vol, dest_vol) = if let Some(volume_manager) = ctx.volume_manager() {
			let source_vol = volume_manager.volume_for_path(source_path).await;
			let dest_vol = volume_manager.volume_for_path(dest_path).await;
			(source_vol, dest_vol)
		} else {
			(None, None)
		};

		let volume_info = match (&source_vol, &dest_vol) {
			(Some(s), Some(d)) => Some((s, d)),
			_ => None,
		};

		let bytes_copied = copy_file_streaming(
			source_path,
			dest_path,
			volume_info,
			ctx,
			verify_checksum,
			placing,
			progress_callback,
		)
		.await?;
		let dest_path = placing.landed().unwrap_or(dest_path);

		ctx.log(format!(
			"Streaming copy: {} -> {} ({} bytes)",
			source_path.display(),
			dest_path.display(),
			bytes_copied
		));

		Ok(bytes_copied)
	}
}

/// Fast copy strategy leveraging CoW filesystem optimizations.
///
/// Uses std::fs::copy which automatically invokes APFS clones, Btrfs reflinks, ZFS clones,
/// and ReFS block clones when available. On traditional filesystems, falls back to standard
/// copy. Directory copies delegate to streaming strategy since std::fs::copy only handles files.
pub struct FastCopyStrategy;

#[async_trait]
impl CopyStrategy for FastCopyStrategy {
	async fn execute<'a>(
		&self,
		ctx: &JobContext<'a>,
		source: &SdPath,
		destination: &SdPath,
		verify_checksum: bool,
		placing: &mut Placing,
		progress_callback: Option<&ProgressCallback<'a>>,
	) -> Result<u64> {
		let source_path = source
			.as_local_path()
			.ok_or_else(|| anyhow::anyhow!("Source path is not local"))?;
		let dest_path = destination
			.as_local_path()
			.ok_or_else(|| anyhow::anyhow!("Destination path is not local"))?;

		let metadata = fs::metadata(source_path).await?;
		if metadata.is_dir() {
			// std::fs::copy only handles files; delegate recursive copies to streaming strategy.
			ctx.log(format!(
				"FastCopyStrategy delegating directory to LocalStreamCopyStrategy: {}",
				source_path.display()
			));
			return LocalStreamCopyStrategy
				.execute(
					ctx,
					source,
					destination,
					verify_checksum,
					placing,
					progress_callback,
				)
				.await;
		}
		if !metadata.is_file() {
			return Err(special_file().into());
		}

		if let Some(parent) = dest_path.parent() {
			fs::create_dir_all(parent).await?;
		}

		let partial = partial_path(dest_path);
		before_reading(source_path);
		let copied = tokio::task::spawn_blocking({
			let source_path = source_path.to_path_buf();
			let partial = partial.clone();
			move || -> Result<u64, std::io::Error> {
				std::fs::OpenOptions::new()
					.write(true)
					.create_new(true)
					.open(&partial)?;
				std::fs::copy(&source_path, &partial)
			}
		})
		.await?;
		let bytes_copied = match copied {
			Ok(bytes) => bytes,
			Err(error) => {
				let _ = fs::remove_file(&partial).await;
				return Err(error.into());
			}
		};

		// Post-copy verification detects CoW bugs and hardware errors (bit flips, bad sectors).
		if verify_checksum {
			if let Err(error) = verify_copy(ctx, source_path, &partial).await {
				let _ = fs::remove_file(&partial).await;
				return Err(error.into());
			}
		}
		if let Err(error) = placing
			.put(ctx, &partial, dest_path, Some(source_path))
			.await
		{
			let _ = fs::remove_file(&partial).await;
			return Err(error.into());
		}
		let dest_path = placing.landed().unwrap_or(dest_path);

		// Signal file completion to aggregator
		if let Some(callback) = progress_callback {
			callback(bytes_copied, u64::MAX);
		}

		ctx.log(format!(
			"Fast copy: {} -> {} ({} bytes)",
			source_path.display(),
			dest_path.display(),
			bytes_copied
		));

		Ok(bytes_copied)
	}
}

/// Strategy for transferring a file to/from another device
pub struct RemoteTransferStrategy;

impl RemoteTransferStrategy {
	/// Detect the transfer direction based on source and destination paths.
	/// Returns Push if source is local and destination is remote.
	/// Returns Pull if source is remote and destination is local.
	fn detect_direction(
		source: &SdPath,
		destination: &SdPath,
	) -> crate::service::network::protocol::TransferDirection {
		use crate::service::network::protocol::TransferDirection;

		let source_is_local = source.is_local();
		let dest_is_local = destination.is_local();

		match (source_is_local, dest_is_local) {
			(true, false) => TransferDirection::Push,
			(false, true) => TransferDirection::Pull,
			(true, true) => {
				// Both local - this shouldn't use RemoteTransferStrategy
				// Default to Push to match existing behavior
				debug!("Both source and destination are local - defaulting to Push");
				TransferDirection::Push
			}
			(false, false) => {
				// Both remote - not supported yet (would require relay)
				// Default to Push for now
				debug!("Both source and destination are remote - defaulting to Push");
				TransferDirection::Push
			}
		}
	}

	/// Execute a PUSH operation (local -> remote)
	async fn execute_push<'a>(
		&self,
		ctx: &JobContext<'a>,
		source: &SdPath,
		destination: &SdPath,
		_verify_checksum: bool,
		replace: bool,
		progress_callback: Option<&ProgressCallback<'a>>,
	) -> Result<u64> {
		let dest_device_slug = destination.device_slug().ok_or_else(|| {
			anyhow::anyhow!("Destination must have a device slug for cross-device transfer")
		})?;

		let library = ctx.library();
		let dest_device_id = library
			.resolve_device_slug(dest_device_slug)
			.ok_or_else(|| anyhow::anyhow!(
				"Could not resolve destination device slug '{}' to UUID in library {}. Device may not be registered in this library.",
				dest_device_slug,
				library.id()
			))?;

		debug!(
			"RemoteTransferStrategy PUSH: {} -> device:{} ({})",
			source, dest_device_slug, dest_device_id
		);

		let networking = ctx
			.networking_service()
			.ok_or_else(|| anyhow::anyhow!("Networking service not available"))?;

		let local_path = source
			.as_local_path()
			.ok_or_else(|| anyhow::anyhow!("Source must be local path for PUSH operation"))?;

		let metadata = tokio::fs::metadata(local_path).await?;
		let file_size = metadata.len();

		let checksum = calculate_file_checksum(local_path)
			.await
			.map(Some)
			.map_err(|e| anyhow::anyhow!("Failed to calculate checksum: {}", e))?;

		info!(
			"Initiating PUSH transfer: {} ({} bytes) -> device:{} ({})",
			local_path.display(),
			file_size,
			dest_device_slug,
			dest_device_id
		);

		ctx.log(format!(
			"Initiating PUSH transfer: {} ({} bytes) -> device:{} ({})",
			local_path.display(),
			file_size,
			dest_device_slug,
			dest_device_id
		));

		let file_metadata = crate::service::network::protocol::FileMetadata {
			name: local_path
				.file_name()
				.unwrap_or_default()
				.to_string_lossy()
				.to_string(),
			size: file_size,
			modified: metadata.modified().ok(),
			is_directory: metadata.is_dir(),
			checksum,
			mime_type: None,
		};

		let networking_guard = &*networking;
		let protocol_registry = networking_guard.protocol_registry();
		let registry_guard = protocol_registry.read().await;

		let file_transfer_handler = registry_guard
			.get_handler("file_transfer")
			.ok_or_else(|| anyhow::anyhow!("File transfer protocol not registered"))?;

		let file_transfer_protocol = file_transfer_handler
			.as_any()
			.downcast_ref::<crate::service::network::protocol::FileTransferProtocolHandler>()
			.ok_or_else(|| anyhow::anyhow!("Invalid file transfer protocol handler"))?;

		let transfer_id = file_transfer_protocol
			.initiate_transfer(
				dest_device_id,
				local_path.to_path_buf(),
				crate::service::network::protocol::TransferMode::TrustedCopy,
			)
			.await?;

		debug!("PUSH transfer initiated with ID: {}", transfer_id);
		ctx.log(format!("PUSH transfer initiated with ID: {}", transfer_id));

		let result = stream_file_data(
			local_path,
			transfer_id,
			file_transfer_protocol,
			file_size,
			dest_device_id,
			destination
				.path()
				.map(|p| p.to_string_lossy().to_string())
				.unwrap_or_default(),
			file_metadata,
			replace,
			ctx,
			progress_callback,
		)
		.await;

		match result {
			Ok(()) => {
				info!("PUSH transfer completed: {} bytes", file_size);
				ctx.log(format!(
					"PUSH transfer completed successfully: {} bytes",
					file_size
				));
				Ok(file_size)
			}
			Err(e) => {
				error!("PUSH transfer failed: {}", e);
				ctx.log(format!("PUSH transfer FAILED: {}", e));
				Err(e)
			}
		}
	}

	/// Execute a PULL operation (remote -> local)
	async fn execute_pull<'a>(
		&self,
		ctx: &JobContext<'a>,
		source: &SdPath,
		destination: &SdPath,
		verify_checksum: bool,
		placing: &mut Placing,
		progress_callback: Option<&ProgressCallback<'a>>,
	) -> Result<u64> {
		let (source_device_slug, source_path) = source
			.as_physical()
			.ok_or_else(|| anyhow::anyhow!("Source must be a physical path for PULL operation"))?;

		let local_dest_path = destination
			.as_local_path()
			.ok_or_else(|| anyhow::anyhow!("Destination must be local path for PULL operation"))?;

		let library = ctx.library();
		let source_device_id = library
			.resolve_device_slug(source_device_slug)
			.ok_or_else(|| anyhow::anyhow!(
				"Could not resolve source device slug '{}' to UUID in library {}. Device may not be registered in this library.",
				source_device_slug,
				library.id()
			))?;

		debug!(
			"RemoteTransferStrategy PULL: device:{} ({}) -> {}",
			source_device_slug,
			source_device_id,
			local_dest_path.display()
		);

		info!(
			"Initiating PULL transfer: device:{}:{} -> {}",
			source_device_slug,
			source_path.display(),
			local_dest_path.display()
		);

		ctx.log(format!(
			"Initiating PULL transfer: device:{}:{} -> {}",
			source_device_slug,
			source_path.display(),
			local_dest_path.display()
		));

		let networking = ctx
			.networking_service()
			.ok_or_else(|| anyhow::anyhow!("Networking service not available"))?;

		let networking_guard = &*networking;

		// Resolve device slug to node_id for network routing
		let device_registry = networking_guard.device_registry();
		let registry = device_registry.read().await;
		let (node_id, lease) = registry.lease_for_device(source_device_id).ok_or_else(|| {
			anyhow::anyhow!(
				"Could not find node_id for device {} (slug: {}). Device may be offline.",
				source_device_id,
				source_device_slug
			)
		})?;
		drop(registry);

		let endpoint = networking_guard
			.endpoint()
			.ok_or_else(|| anyhow::anyhow!("Networking endpoint not available"))?;

		ctx.log(format!(
			"Opening PULL connection to node {} (device {})",
			node_id, source_device_id
		));

		// Connect to remote device
		let node_addr = iroh::EndpointAddr::new(node_id);
		let connection = endpoint
			.connect(node_addr, b"spacedrive/filetransfer/1")
			.await
			.map_err(|e| anyhow::anyhow!("Failed to connect to device: {}", e))?;

		let (send_stream, recv_stream) = connection
			.open_bi()
			.await
			.map_err(|e| anyhow::anyhow!("Failed to open bidirectional stream: {}", e))?;
		let mut send_stream = lease.guard(send_stream);
		let mut recv_stream = lease.guard(recv_stream);

		// Send PullRequest
		let transfer_id = uuid::Uuid::new_v4();
		let current_device_id = crate::device::get_current_device_id();
		// Normalize path separators to forward slashes for cross-platform transmission.
		// The receiving device may use a different OS separator (Windows \ vs Unix /).
		let normalized_source_path =
			PathBuf::from(source_path.to_string_lossy().replace('\\', "/"));
		let pull_request =
			crate::service::network::protocol::file_transfer::FileTransferMessage::PullRequest {
				transfer_id,
				source_path: normalized_source_path,
				requested_by: current_device_id,
			};

		let request_data = rmp_serde::to_vec(&pull_request)?;

		ctx.log(format!(
			"Sending PullRequest {} for path: {}",
			transfer_id,
			source_path.display()
		));

		use tokio::io::{AsyncReadExt, AsyncWriteExt};

		send_stream.write_u8(0).await?;
		send_stream
			.write_all(&(request_data.len() as u32).to_be_bytes())
			.await?;
		send_stream.write_all(&request_data).await?;
		send_stream.flush().await?;

		// Receive PullResponse
		let mut msg_type = [0u8; 1];
		recv_stream.read_exact(&mut msg_type).await?;

		let msg_buf = read_transfer_message(&mut recv_stream).await?;

		let response: crate::service::network::protocol::file_transfer::FileTransferMessage =
			rmp_serde::from_slice(&msg_buf)?;

		let file_metadata = match response {
			crate::service::network::protocol::file_transfer::FileTransferMessage::PullResponse {
				accepted: true,
				file_metadata: Some(metadata),
				..
			} => {
				ctx.log(format!(
					"PullRequest accepted: {} bytes",
					metadata.size
				));
				metadata
			}
			crate::service::network::protocol::file_transfer::FileTransferMessage::PullResponse {
				accepted: false,
				error,
				..
			} => {
				let err_msg = error.unwrap_or_else(|| "Unknown error".to_string());
				return Err(anyhow::anyhow!("Pull request rejected: {}", err_msg));
			}
			crate::service::network::protocol::file_transfer::FileTransferMessage::TransferError {
				message,
				..
			} => {
				return Err(anyhow::anyhow!("Pull request rejected: {}", message));
			}
			_ => {
				return Err(anyhow::anyhow!(
					"Unexpected response to pull request"
				));
			}
		};

		let file_size = file_metadata.size;

		// Ensure parent directory exists
		if let Some(parent) = local_dest_path.parent() {
			fs::create_dir_all(parent).await?;
		}

		// Determine final file path
		let final_dest_path =
			if local_dest_path.is_dir() || local_dest_path.to_string_lossy().ends_with('/') {
				// Destination is a directory - append source filename
				let dir_path = local_dest_path.to_path_buf();
				fs::create_dir_all(&dir_path).await?;

				// Sanitize remote filename to prevent path traversal attacks
				let safe_name = std::path::Path::new(&file_metadata.name)
					.file_name()
					.map(|n| n.to_string_lossy().to_string())
					.unwrap_or_else(|| "unnamed_file".to_string());

				dir_path.join(&safe_name)
			} else {
				local_dest_path.to_path_buf()
			};

		// Bytes land in a partial beside the destination, renamed into place
		// only after the size and hash check out. Dropping it on any early
		// return removes it and leaves the destination as it was.
		let staged = {
			let protocol_registry = networking_guard.protocol_registry();
			let registry_guard = protocol_registry.read().await;
			let handler = registry_guard
				.get_handler("file_transfer")
				.ok_or_else(|| anyhow::anyhow!("File transfer protocol not registered"))?;
			let file_transfer = handler
				.as_any()
				.downcast_ref::<crate::service::network::protocol::FileTransferProtocolHandler>()
				.ok_or_else(|| anyhow::anyhow!("Invalid file transfer protocol handler"))?;
			file_transfer.stage_receive(&final_dest_path).await?
		};
		let mut file = fs::OpenOptions::new()
			.write(true)
			.open(staged.path())
			.await?;
		let mut hasher = if verify_checksum {
			Some(blake3::Hasher::new())
		} else {
			None
		};
		let mut received_hash = None;
		let mut total_bytes_received = 0u64;

		ctx.log(format!(
			"Receiving file chunks to: {}",
			final_dest_path.display()
		));

		// Track whether we received a proper TransferComplete message
		let mut transfer_completed = false;

		// Receive file chunks
		loop {
			let mut msg_type = [0u8; 1];
			match recv_stream.read_exact(&mut msg_type).await {
				Ok(_) => {}
				Err(e) => {
					// Check if this is an expected EOF (connection closed cleanly)
					if e.kind() == std::io::ErrorKind::UnexpectedEof
						|| e.to_string().contains("closed")
					{
						// Connection closed - will check transfer_completed below
						break;
					}
					return Err(anyhow::anyhow!("Failed to read message type: {}", e));
				}
			}

			let msg_buf = read_transfer_message(&mut recv_stream).await?;

			let msg: crate::service::network::protocol::file_transfer::FileTransferMessage =
				rmp_serde::from_slice(&msg_buf)?;

			match msg {
				crate::service::network::protocol::file_transfer::FileTransferMessage::FileChunk {
					chunk_index,
					data,
					chunk_checksum,
					..
				} => {
					// Verify chunk checksum
					let calculated = blake3::hash(&data);
					if calculated.as_bytes() != &chunk_checksum {
						return Err(anyhow::anyhow!(
							"Chunk {} checksum mismatch",
							chunk_index
						));
					}

					// Write chunk
					file.write_all(&data).await?;
					if let Some(h) = &mut hasher {
						h.update(&data);
					}
					total_bytes_received += data.len() as u64;

					// Progress callback
					if let Some(cb) = progress_callback {
						cb(total_bytes_received, file_size);
					}

					if chunk_index % 100 == 0 {
						ctx.log(format!(
							"PULL progress: chunk {}, {} / {} bytes",
							chunk_index, total_bytes_received, file_size
						));
					}
				}
				crate::service::network::protocol::file_transfer::FileTransferMessage::TransferComplete {
					final_checksum,
					total_bytes,
					..
				} => {
					// Verify byte count first
					if total_bytes != total_bytes_received {
						return Err(anyhow::anyhow!(
							"Byte count mismatch: expected {}, got {}",
							total_bytes,
							total_bytes_received
						));
					}

					// Verify final checksum if enabled
					if verify_checksum {
						if let Some(h) = hasher.take() {
							let calculated = h.finalize();
							received_hash = Some(calculated);
							let calculated_hex = calculated.to_hex().to_string();

							if final_checksum.is_empty() {
								// Warn when checksum verification enabled but no checksum provided
								ctx.log("Warning: checksum verification enabled but remote did not provide checksum".to_string());
							} else if calculated_hex != final_checksum {
								error!(
									"Final checksum mismatch: expected {}, got {}",
									final_checksum, calculated_hex
								);
								return Err(anyhow::anyhow!("Final checksum mismatch"));
							}
						}
					}

					transfer_completed = true;
					ctx.log(format!(
						"PULL transfer completed: {} bytes received",
						total_bytes_received
					));
					break;
				}
				crate::service::network::protocol::file_transfer::FileTransferMessage::TransferError {
					message,
					..
				} => {
					return Err(anyhow::anyhow!("Transfer error: {}", message));
				}
				_ => {
					debug!("Received unexpected message during PULL transfer");
				}
			}
		}

		// Verify transfer completed properly
		if !transfer_completed {
			return Err(anyhow::anyhow!(
				"Transfer interrupted: received {} of {} bytes before connection closed",
				total_bytes_received,
				file_size
			));
		}

		file.flush().await?;
		if let Some(expected) = received_hash {
			file.sync_all().await?;
			verify_written(ctx, source_path, staged.path(), expected).await?;
		}
		drop(file);
		staged.place(ctx, placing, &final_dest_path).await?;

		info!(
			"PULL transfer completed: {} bytes from device:{} to {}",
			total_bytes_received,
			source_device_slug,
			final_dest_path.display()
		);

		ctx.log(format!(
			"PULL transfer completed successfully: {} bytes from device:{} to {}",
			total_bytes_received,
			source_device_slug,
			final_dest_path.display()
		));

		// Signal file completion to aggregator
		if let Some(callback) = progress_callback {
			callback(total_bytes_received, u64::MAX);
		}

		Ok(total_bytes_received)
	}
}

#[async_trait]
impl CopyStrategy for RemoteTransferStrategy {
	async fn execute<'a>(
		&self,
		ctx: &JobContext<'a>,
		source: &SdPath,
		destination: &SdPath,
		verify_checksum: bool,
		placing: &mut Placing,
		progress_callback: Option<&ProgressCallback<'a>>,
	) -> Result<u64> {
		use crate::service::network::protocol::TransferDirection;

		let direction = Self::detect_direction(source, destination);

		debug!(
			"RemoteTransferStrategy: {} -> {} (direction: {:?})",
			source, destination, direction
		);

		match direction {
			TransferDirection::Push => {
				self.execute_push(
					ctx,
					source,
					destination,
					verify_checksum,
					placing.replaces(),
					progress_callback,
				)
				.await
			}
			TransferDirection::Pull => {
				self.execute_pull(
					ctx,
					source,
					destination,
					verify_checksum,
					placing,
					progress_callback,
				)
				.await
			}
		}
	}
}

/// What the streaming copy does with an item.
enum Kind {
	Folder,
	File(u64),
	Link,
}

/// A move takes every link as a link. A copy follows a link and takes what it
/// points at, or the link itself when its target cannot be reached.
async fn kind_of(path: &Path, moving: bool) -> Result<Kind, std::io::Error> {
	let mut metadata = fs::symlink_metadata(path).await?;
	if metadata.is_symlink() {
		match fs::metadata(path).await {
			Ok(target) if !moving => metadata = target,
			_ => return Ok(Kind::Link),
		}
	}
	if metadata.is_dir() {
		Ok(Kind::Folder)
	} else if metadata.is_file() {
		Ok(Kind::File(metadata.len()))
	} else {
		Err(special_file())
	}
}

/// How many files and links are at `path`, and their bytes. For progress and
/// counts only: what cannot be read inside a folder is not counted.
pub(super) async fn measure(path: &Path, moving: bool) -> Result<(usize, u64), std::io::Error> {
	let (mut count, mut bytes) = (0, 0);
	let mut stack = vec![(path.to_path_buf(), kind_of(path, moving).await?)];
	while let Some((path, kind)) = stack.pop() {
		match kind {
			Kind::File(size) => {
				count += 1;
				bytes += size;
			}
			Kind::Link => count += 1,
			Kind::Folder => {
				let Ok(mut entries) = fs::read_dir(&path).await else {
					continue;
				};
				while let Ok(Some(entry)) = entries.next_entry().await {
					let path = entry.path();
					if let Ok(kind) = kind_of(&path, moving).await {
						stack.push((path, kind));
					}
				}
			}
		}
	}
	Ok((count, bytes))
}

/// Copy a single file with streaming and progress tracking
async fn copy_single_file<'a>(
	source: &Path,
	destination: &Path,
	volume_info: Option<(&crate::volume::Volume, &crate::volume::Volume)>,
	ctx: &JobContext<'a>,
	verify_checksum: bool,
	file_size: u64,
	placing: &mut Placing,
	progress_callback: Option<&ProgressCallback<'a>>,
) -> Result<u64, std::io::Error> {
	let result = copy_single_file_with_offset(
		source,
		destination,
		volume_info,
		ctx,
		verify_checksum,
		file_size,
		placing,
		progress_callback,
		0,
	)
	.await?;

	// Signal completion so aggregator knows the file is done.
	if let Some(callback) = progress_callback {
		callback(result, u64::MAX);
	}

	Ok(result)
}

/// Copy a single file with streaming and progress tracking, with byte offset for cumulative progress
async fn copy_single_file_with_offset<'a>(
	source: &Path,
	destination: &Path,
	volume_info: Option<(&crate::volume::Volume, &crate::volume::Volume)>,
	ctx: &JobContext<'a>,
	verify_checksum: bool,
	file_size: u64,
	placing: &mut Placing,
	progress_callback: Option<&ProgressCallback<'a>>,
	byte_offset: u64,
) -> Result<u64, std::io::Error> {
	if let Some(parent) = destination.parent() {
		fs::create_dir_all(parent).await?;
	}

	// Taken before the first read, so a later change shows.
	let was = if placing.is_move() {
		Some(Stamp::read(source).await?)
	} else {
		None
	};
	let partial = partial_path(destination);
	let result = stream_into(
		source,
		&partial,
		volume_info,
		ctx,
		verify_checksum,
		file_size,
		progress_callback,
	)
	.await;
	let placed = match result {
		Ok(total_copied) => placing
			.put(ctx, &partial, destination, Some(source))
			.await
			.map(|at| (total_copied, at)),
		Err(error) => Err(error),
	};
	match placed {
		Ok((total_copied, at)) => {
			if let Some(was) = was {
				placing.carried(source, was, at);
			}
			Ok(total_copied)
		}
		Err(error) => {
			let _ = fs::remove_file(&partial).await;
			Err(error)
		}
	}
}

/// Where a copy writes before it is complete: a hidden sibling of the
/// destination, renamed into place only once every byte has landed.
///
/// A process killed mid-copy then leaves a partial file under a name no one
/// mistakes for the destination, so a resumed or repeated copy never skips a
/// truncated file as one that is already there. The name is random and short
/// rather than derived from the destination's, so it never collides with a
/// file someone keeps beside it, which the caller enforces by creating it
/// exclusively, and it stays within filename limits whatever the
/// destination is called.
pub(crate) fn partial_path(destination: &Path) -> PathBuf {
	destination.with_file_name(format!(".sd-{}.sdpart", uuid::Uuid::new_v4().simple()))
}

/// Stream one file's bytes to `destination`, verifying and setting the
/// source's permissions on the way.
async fn stream_into<'a>(
	source: &Path,
	destination: &Path,
	volume_info: Option<(&crate::volume::Volume, &crate::volume::Volume)>,
	ctx: &JobContext<'a>,
	verify_checksum: bool,
	file_size: u64,
	progress_callback: Option<&ProgressCallback<'a>>,
) -> Result<u64, std::io::Error> {
	before_reading(source);
	let mut source_file = fs::File::open(source).await?;
	let mut dest_file = fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.open(destination)
		.await?;

	// Use smaller of source/dest optimal sizes to avoid overwhelming slower device.
	let chunk_size = if let Some((source_vol, dest_vol)) = volume_info {
		source_vol
			.optimal_chunk_size()
			.min(dest_vol.optimal_chunk_size())
	} else {
		64 * 1024
	};

	let mut buffer = vec![0u8; chunk_size];
	let mut total_copied = 0u64;
	let mut last_progress_update = std::time::Instant::now();

	let mut source_hasher = if verify_checksum {
		Some(blake3::Hasher::new())
	} else {
		None
	};

	loop {
		if let Err(_) = ctx.check_interrupt().await {
			return Err(cancelled());
		}

		let bytes_read = source_file.read(&mut buffer).await?;
		if bytes_read == 0 {
			break;
		}

		let chunk = &buffer[..bytes_read];
		dest_file.write_all(chunk).await?;
		total_copied += bytes_read as u64;

		if let Some(hasher) = &mut source_hasher {
			hasher.update(chunk);
		}

		// Throttle progress updates to 50ms intervals for UI smoothness without overhead.
		if last_progress_update.elapsed() >= std::time::Duration::from_millis(50) {
			if let Some(callback) = progress_callback {
				callback(total_copied, file_size);

				if total_copied % (100 * 1024 * 1024) < bytes_read as u64 {
					ctx.log(format!(
						"Strategy progress callback: {} / {} bytes",
						total_copied, file_size
					));
				}
			}
			last_progress_update = std::time::Instant::now();

			// Yield to scheduler so progress reporting and cancellation checks can run.
			tokio::task::yield_now().await;
		}
	}

	dest_file.flush().await?;
	dest_file.sync_all().await?;

	if let Some(hasher) = source_hasher {
		drop(dest_file);
		verify_written(ctx, source, destination, hasher.finalize()).await?;
	}

	if let Some(callback) = progress_callback {
		callback(file_size, u64::MAX);
		ctx.log(format!(
			"Strategy final progress: {} / {} bytes (100%)",
			total_copied, file_size
		));
	}

	let source_metadata = fs::metadata(source).await?;
	let dest_file = fs::File::open(destination).await?;

	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt;
		let permissions = std::fs::Permissions::from_mode(source_metadata.permissions().mode());
		dest_file.set_permissions(permissions).await?;
	}

	Ok(total_copied)
}

/// Copy file with streaming and progress tracking for cross-volume operations
async fn copy_file_streaming<'a>(
	source: &Path,
	destination: &Path,
	volume_info: Option<(&crate::volume::Volume, &crate::volume::Volume)>,
	ctx: &JobContext<'a>,
	verify_checksum: bool,
	placing: &mut Placing,
	progress_callback: Option<&ProgressCallback<'a>>,
) -> Result<u64, std::io::Error> {
	if let Some(parent) = destination.parent() {
		fs::create_dir_all(parent).await?;
	}

	let metadata = fs::metadata(source).await?;
	if metadata.is_dir() {
		return copy_folder(
			source,
			destination,
			volume_info,
			ctx,
			verify_checksum,
			placing,
			progress_callback,
		)
		.await;
	}
	if !metadata.is_file() {
		return Err(special_file());
	}

	let file_size = metadata.len();
	copy_single_file(
		source,
		destination,
		volume_info,
		ctx,
		verify_checksum,
		file_size,
		placing,
		progress_callback,
	)
	.await
}

/// A pause or a cancel, told apart from a system call that was interrupted by
/// the [`JobError`] it carries.
fn cancelled() -> std::io::Error {
	std::io::Error::new(std::io::ErrorKind::Interrupted, JobError::Interrupted)
}

fn is_cancelled(error: &std::io::Error) -> bool {
	error
		.get_ref()
		.and_then(|inner| inner.downcast_ref::<JobError>())
		.is_some_and(JobError::is_interrupted)
}

/// Whether a strategy stopped because the job was paused or cancelled. The
/// check that saw the request also consumed it, so nothing else will.
pub(crate) fn was_interrupted(error: &anyhow::Error) -> bool {
	error
		.downcast_ref::<JobError>()
		.is_some_and(JobError::is_interrupted)
		|| error
			.downcast_ref::<std::io::Error>()
			.is_some_and(is_cancelled)
}

/// A folder copied in part: what landed, and each item left out with why.
#[derive(Debug)]
pub(super) struct CopiedInPart {
	pub(super) copied: usize,
	pub(super) bytes: u64,
	pub(super) left: Vec<(PathBuf, std::io::Error)>,
	message: String,
}

impl CopiedInPart {
	pub(super) fn of(error: &anyhow::Error) -> Option<&Self> {
		error
			.downcast_ref::<std::io::Error>()?
			.get_ref()?
			.downcast_ref()
	}
}

impl std::fmt::Display for CopiedInPart {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(&self.message)
	}
}

impl std::error::Error for CopiedInPart {}

/// Copy a folder and everything in it. An item that cannot be copied does not
/// stop the rest, but the folder then fails with an error naming it: a move
/// removes its source on success, and the source holds the only copy of what
/// was left out.
async fn copy_folder<'a>(
	source: &Path,
	destination: &Path,
	volume_info: Option<(&crate::volume::Volume, &crate::volume::Volume)>,
	ctx: &JobContext<'a>,
	verify_checksum: bool,
	placing: &mut Placing,
	progress_callback: Option<&ProgressCallback<'a>>,
) -> Result<u64, std::io::Error> {
	let moving = placing.is_move();
	let destination = placing.folder(ctx, destination).await?;
	let mut left: Vec<(PathBuf, std::io::Error)> = Vec::new();

	// Make the folders and list the rest first, to avoid holding directory
	// handles during the copy.
	let mut items = Vec::new();
	let mut folders = vec![(source.to_path_buf(), destination)];
	while let Some((from, to)) = folders.pop() {
		if ctx.check_interrupt().await.is_err() {
			return Err(cancelled());
		}
		if let Err(error) = fs::create_dir_all(&to).await {
			left.push((from, error));
			continue;
		}
		let mut entries = match fs::read_dir(&from).await {
			Ok(entries) => entries,
			Err(error) => {
				left.push((from, error));
				continue;
			}
		};
		loop {
			let entry = match entries.next_entry().await {
				Ok(Some(entry)) => entry,
				Ok(None) => break,
				Err(error) => {
					left.push((from.clone(), error));
					break;
				}
			};
			let (path, at) = (entry.path(), to.join(entry.file_name()));
			match kind_of(&path, moving).await {
				Ok(Kind::Folder) => folders.push((path, at)),
				Ok(Kind::File(size)) => items.push((path, at, Some(size))),
				Ok(Kind::Link) => items.push((path, at, None)),
				Err(error) => left.push((path, error)),
			}
		}
		placing.carried(&from, Stamp::Folder, to);
	}

	let mut copied_count = 0;
	let mut total_size = 0u64;
	for (from, to, size) in items {
		if ctx.check_interrupt().await.is_err() {
			return Err(cancelled());
		}
		let copied = match size {
			Some(size) => {
				copy_single_file_with_offset(
					&from,
					&to,
					volume_info,
					ctx,
					verify_checksum,
					size,
					placing,
					progress_callback,
					0,
				)
				.await
			}
			None => copy_link(ctx, placing, &from, &to).await.map(|()| 0),
		};
		match copied {
			Ok(bytes) => {
				copied_count += 1;
				total_size += bytes;
				// Signal file completion with u64::MAX so aggregator advances to next file.
				if let Some(callback) = progress_callback {
					callback(bytes, u64::MAX);
				}
			}
			Err(error) if is_cancelled(&error) => return Err(error),
			Err(error) => left.push((from, error)),
		}
	}

	if left.is_empty() {
		return Ok(total_size);
	}
	for (path, error) in &left {
		ctx.log(format!("Not copied: {}: {error}", path.display()));
	}
	Err(std::io::Error::other(CopiedInPart {
		message: not_copied(source, &left),
		copied: copied_count,
		bytes: total_size,
		left,
	}))
}

/// Names what was left out of a folder. The job log has the whole list.
fn not_copied(source: &Path, left: &[(PathBuf, std::io::Error)]) -> String {
	const NAMED: usize = 20;

	let mut names: Vec<String> = left
		.iter()
		.take(NAMED)
		.map(|(path, error)| {
			let name = match path.strip_prefix(source) {
				Ok(name) if !name.as_os_str().is_empty() => name,
				_ => path,
			};
			format!("{} ({error})", name.display())
		})
		.collect();
	if left.len() > NAMED {
		names.push(format!("and {} more", left.len() - NAMED));
	}
	format!(
		"{} of its items could not be copied: {}",
		left.len(),
		names.join(", ")
	)
}

/// Write a link like `from` at `to`, never reading what it points at.
async fn copy_link(
	ctx: &JobContext<'_>,
	placing: &mut Placing,
	from: &Path,
	to: &Path,
) -> Result<(), std::io::Error> {
	let was = Stamp::read(from).await?;
	let partial = partial_path(to);
	link::recreate(from, &partial).await?;
	match placing.put(ctx, &partial, to, Some(from)).await {
		Ok(at) => {
			placing.carried(from, was, at);
			Ok(())
		}
		Err(error) => {
			let _ = link::remove(&partial).await;
			Err(error)
		}
	}
}

/// Read a fast copy and its source in full and compare them.
async fn verify_copy(ctx: &JobContext<'_>, source: &Path, copy: &Path) -> std::io::Result<()> {
	// Unlike a streamed copy, this one has not been flushed yet. Windows
	// flushes only through a handle that can write, which a read-only copy
	// refuses.
	#[cfg(unix)]
	match fs::File::open(copy).await?.sync_all().await {
		Err(error) if error.kind() != std::io::ErrorKind::Unsupported => return Err(error),
		_ => {}
	}
	let expected = read_back(ctx, source).await?;
	verify_written(ctx, source, copy, expected).await
}

/// Read the finished copy of `source` back and compare it with the hash of
/// what was meant to be written.
async fn verify_written(
	ctx: &JobContext<'_>,
	source: &Path,
	copy: &Path,
	expected: blake3::Hash,
) -> std::io::Result<()> {
	before_verifying(source)?;
	let found = read_back(ctx, copy).await?;
	if found != expected {
		return Err(std::io::Error::new(
			std::io::ErrorKind::InvalidData,
			format!(
				"Checksum verification failed: source={}, copy={}",
				expected.to_hex(),
				found.to_hex()
			),
		));
	}
	ctx.log(format!(
		"Checksum verification passed for {}: {}",
		copy.display(),
		expected.to_hex()
	));
	Ok(())
}

/// The hash of every byte of a file. The system is asked not to answer from
/// its cache but may still do so, and a drive has a cache of its own, so this
/// shows what the system holds for the file rather than what is on the medium.
async fn read_back(ctx: &JobContext<'_>, path: &Path) -> std::io::Result<blake3::Hash> {
	let mut file = fs::File::open(path).await?;
	avoid_cache(&file);
	let mut hasher = blake3::Hasher::new();
	let mut buffer = vec![0u8; 1024 * 1024];
	loop {
		if ctx.check_interrupt().await.is_err() {
			return Err(cancelled());
		}
		let read = file.read(&mut buffer).await?;
		if read == 0 {
			return Ok(hasher.finalize());
		}
		hasher.update(&buffer[..read]);
	}
}

/// Best effort: a refusal only means the cache may answer.
fn avoid_cache(file: &fs::File) {
	#[cfg(target_vendor = "apple")]
	{
		use std::os::fd::AsRawFd;
		// SAFETY: the descriptor is open for as long as `file` is borrowed.
		unsafe { libc::fcntl(file.as_raw_fd(), libc::F_NOCACHE, 1) };
	}
	#[cfg(target_os = "linux")]
	{
		use std::os::fd::AsRawFd;
		// SAFETY: as above. A length of zero means the whole file.
		unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
	}
	#[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
	let _ = file;
}

/// Calculate file checksum for integrity verification
async fn calculate_file_checksum(path: &Path) -> Result<String> {
	crate::domain::content_identity::ContentHashGenerator::generate_content_hash(path)
		.await
		.map_err(|e| anyhow::anyhow!("Failed to generate content hash: {}", e))
}

/// Stream file data in chunks to the remote device using a persistent connection
async fn stream_file_data<'a>(
	file_path: &Path,
	transfer_id: uuid::Uuid,
	file_transfer_protocol: &crate::service::network::protocol::FileTransferProtocolHandler,
	total_size: u64,
	destination_device_id: uuid::Uuid,
	destination_path: String,
	file_metadata: crate::service::network::protocol::FileMetadata,
	replace: bool,
	ctx: &JobContext<'a>,
	progress_callback: Option<&ProgressCallback<'a>>,
) -> Result<()> {
	use blake3::Hasher;
	use tokio::io::{AsyncReadExt, AsyncWriteExt};

	debug!(
		"Streaming {} bytes to device {}",
		total_size, destination_device_id
	);

	let networking = ctx
		.networking_service()
		.ok_or_else(|| anyhow::anyhow!("Networking service not available"))?;

	let networking_guard = &*networking;

	// Map device UUID to Iroh node_id for network routing.
	let device_registry = networking_guard.device_registry();
	let registry = device_registry.read().await;
	let (node_id, lease) = registry
		.lease_for_device(destination_device_id)
		.ok_or_else(|| {
			anyhow::anyhow!(
				"Could not find node_id for device {}",
				destination_device_id
			)
		})?;
	drop(registry);

	let endpoint = networking_guard
		.endpoint()
		.ok_or_else(|| anyhow::anyhow!("Networking endpoint not available"))?;

	ctx.log(format!(
		"Opening persistent connection to node {} (device {}) for file transfer",
		node_id, destination_device_id
	));

	let node_addr = iroh::EndpointAddr::new(node_id);
	let connection = endpoint
		.connect(node_addr, b"spacedrive/filetransfer/1")
		.await
		.map_err(|e| anyhow::anyhow!("Failed to connect to device: {}", e))?;

	// Bidirectional stream allows receiving acknowledgment after transfer completion.
	let (send_stream, recv_stream) = connection
		.open_bi()
		.await
		.map_err(|e| anyhow::anyhow!("Failed to open stream: {}", e))?;
	let mut send_stream = lease.guard(send_stream);
	let mut recv_stream = lease.guard(recv_stream);

	let chunk_size = 64 * 1024u32;
	let total_chunks = ((total_size + chunk_size as u64 - 1) / chunk_size as u64) as u32;

	let transfer_request =
		crate::service::network::protocol::file_transfer::FileTransferMessage::TransferRequest {
			transfer_id,
			file_metadata,
			transfer_mode: crate::service::network::protocol::TransferMode::TrustedCopy,
			chunk_size,
			total_chunks,
			destination_path: destination_path.clone(),
		};

	// The receiver replaces what is at the destination only when told to.
	// One that predates the message passes over it and replaces, as before.
	if replace {
		let policy =
			crate::service::network::protocol::file_transfer::FileTransferMessage::TransferPolicy {
				transfer_id,
				replace: true,
			};
		send_transfer_message(
			&mut send_stream,
			&mut recv_stream,
			&rmp_serde::to_vec(&policy)?,
		)
		.await?;
	}

	let request_data = rmp_serde::to_vec(&transfer_request)?;

	ctx.log(format!(
		"Sending TransferRequest for {} bytes ({} chunks) to destination: {}",
		total_size, total_chunks, destination_path
	));

	send_transfer_message(&mut send_stream, &mut recv_stream, &request_data).await?;

	ctx.log("TransferRequest sent, now sending file chunks".to_string());

	let mut file = tokio::fs::File::open(file_path).await?;

	let chunk_size = 64 * 1024u64; // 64KB chunks
	let total_chunks = (total_size + chunk_size - 1) / chunk_size;
	let mut buffer = vec![0u8; chunk_size as usize];
	let mut chunk_index = 0u32;
	let mut bytes_transferred = 0u64;
	let mut file_hasher = blake3::Hasher::new();

	ctx.log(format!(
		"Starting to stream {} chunks ({} bytes) to device {}",
		total_chunks, total_size, destination_device_id
	));

	loop {
		ctx.check_interrupt().await?;

		let bytes_read = file.read(&mut buffer).await?;
		if bytes_read == 0 {
			break;
		}

		// Checksum before encryption so receiver can verify decrypted data.
		let chunk_data = &buffer[..bytes_read];
		let chunk_checksum = blake3::hash(chunk_data);
		file_hasher.update(chunk_data);

		// Skip encryption - Iroh already provides E2E encryption for the connection
		let encrypted_data = chunk_data.to_vec();
		let nonce = [0u8; 12]; // Dummy nonce since we're not encrypting

		let chunk_message =
			crate::service::network::protocol::file_transfer::FileTransferMessage::FileChunk {
				transfer_id,
				chunk_index,
				data: encrypted_data,
				nonce,
				chunk_checksum: *chunk_checksum.as_bytes(),
			};

		let message_data = rmp_serde::to_vec(&chunk_message)?;

		send_transfer_message(&mut send_stream, &mut recv_stream, &message_data).await?;

		file_transfer_protocol.record_chunk_received(
			&transfer_id,
			chunk_index,
			bytes_read as u64,
		)?;

		bytes_transferred += bytes_read as u64;
		if let Some(callback) = progress_callback {
			callback(bytes_transferred, total_size);
		}

		chunk_index += 1;

		if chunk_index == 1 || chunk_index % 100 == 0 || chunk_index == total_chunks as u32 {
			ctx.log(format!(
				"Sent chunk {}/{} ({} bytes total)",
				chunk_index, total_chunks, bytes_transferred
			));
		}

		tokio::task::yield_now().await;
	}

	ctx.log(format!(
		"All {} chunks sent, sending completion message",
		chunk_index
	));

	// Full blake3 of the sent bytes; the receiver hashes the landed file the same way.
	let final_checksum = file_hasher.finalize().to_hex().to_string();
	let completion_message =
		crate::service::network::protocol::file_transfer::FileTransferMessage::TransferComplete {
			transfer_id,
			final_checksum,
			total_bytes: bytes_transferred,
		};

	let completion_data = rmp_serde::to_vec(&completion_message)?;

	send_transfer_message(&mut send_stream, &mut recv_stream, &completion_data).await?;

	ctx.log(format!(
		"Completion message sent, waiting for final acknowledgment from receiver"
	));

	send_stream
		.get_mut()
		.finish()
		.map_err(|e| anyhow::anyhow!("Failed to finish stream: {}", e))?;

	ctx.log("Waiting for TransferFinalAck from receiver...".to_string());

	let mut msg_type = [0u8; 1];
	recv_stream.read_exact(&mut msg_type).await?;

	if msg_type[0] != 0 {
		return Err(anyhow::anyhow!("Unexpected response type: {}", msg_type[0]));
	}

	let msg_buf = read_transfer_message(&mut recv_stream).await?;

	let ack_message: crate::service::network::protocol::file_transfer::FileTransferMessage =
		rmp_serde::from_slice(&msg_buf)?;

	match ack_message {
		crate::service::network::protocol::file_transfer::FileTransferMessage::TransferFinalAck { transfer_id: ack_id } => {
			if ack_id != transfer_id {
				return Err(anyhow::anyhow!("Received ack for wrong transfer: expected {}, got {}", transfer_id, ack_id));
			}
			ctx.log("Received TransferFinalAck from receiver - transfer confirmed!".to_string());
		}
		crate::service::network::protocol::file_transfer::FileTransferMessage::TransferError { message, .. } => {
			return Err(anyhow::anyhow!("Transfer rejected: {}", message));
		}
		_ => {
			return Err(anyhow::anyhow!("Expected TransferFinalAck, got different message type"));
		}
	}

	// Only mark completed after receiver confirms to detect network failures.
	file_transfer_protocol.update_session_state(
		&transfer_id,
		crate::service::network::protocol::file_transfer::TransferState::Completed,
	)?;

	ctx.log(format!(
		"File streaming completed and acknowledged: {} chunks, {} bytes sent to device {}",
		chunk_index, bytes_transferred, destination_device_id
	));

	// Signal file completion to aggregator
	if let Some(callback) = progress_callback {
		callback(bytes_transferred, u64::MAX);
	}

	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::service::network::protocol::FileTransferMessage;
	use crate::service::network::utils::framing::testing::{
		claim, frame, oversized, RecordedReader, LENGTH_ONLY,
	};

	#[tokio::test]
	async fn a_transfer_message_past_the_limit_is_refused() {
		for len in oversized(MAX_TRANSFER_MESSAGE_SIZE) {
			let mut reader = RecordedReader::new(claim(len));
			let error = read_transfer_message(&mut reader).await.unwrap_err();
			assert!(error.to_string().contains("exceeds the limit"));
			assert_eq!(reader.reads(), LENGTH_ONLY);
		}
	}

	#[tokio::test]
	async fn a_refused_push_reports_the_reason() {
		let refusal = rmp_serde::to_vec(&FileTransferMessage::TransferError {
			transfer_id: uuid::Uuid::nil(),
			error_type:
				crate::service::network::protocol::file_transfer::TransferErrorType::AccessDenied,
			message: "device not paired".to_string(),
			recoverable: false,
		})
		.unwrap();
		let mut answer = vec![0u8];
		answer.extend(frame(&refusal));
		// The other side has stopped reading.
		let (mut send, _) = tokio::io::duplex(16);
		let error = send_transfer_message(&mut send, &mut answer.as_slice(), b"chunk")
			.await
			.unwrap_err();
		assert_eq!(error.to_string(), "Transfer rejected: device not paired");
	}

	#[tokio::test]
	async fn the_largest_chunk_is_read() {
		// 0xff takes two bytes in MessagePack, the most any byte does.
		let chunk = rmp_serde::to_vec(&FileTransferMessage::FileChunk {
			transfer_id: uuid::Uuid::new_v4(),
			chunk_index: u32::MAX,
			data: vec![0xff; 64 * 1024],
			nonce: [0xff; 12],
			chunk_checksum: [0xff; 32],
		})
		.unwrap();
		assert!(chunk.len() > 128 * 1024);
		let mut reader = RecordedReader::new(frame(&chunk));
		assert_eq!(read_transfer_message(&mut reader).await.unwrap(), chunk);
	}
}
