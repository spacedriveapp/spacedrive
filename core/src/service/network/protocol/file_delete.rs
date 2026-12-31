//! File delete protocol for cross-device deletion operations

use crate::{
	ops::files::delete::{
		strategy::{DeleteStrategy, FileDeleteMessage, LocalDeleteStrategy},
		DeleteMode,
	},
	service::network::{utils::framing, NetworkingError, Result},
};
use async_trait::async_trait;
use iroh::EndpointId;
use std::sync::Arc;
use uuid::Uuid;

/// Largest delete request. One message names every path, and this holds tens
/// of thousands of them.
const MAX_REQUEST_SIZE: usize = 16 * 1024 * 1024;

/// File delete protocol handler
pub struct FileDeleteProtocolHandler {
	/// Optional context for accessing job system
	context: Option<Arc<crate::context::CoreContext>>,
	/// Allowed paths for file deletions (for testing and static config)
	allowed_paths: std::sync::Arc<std::sync::RwLock<Vec<std::path::PathBuf>>>,
}

impl FileDeleteProtocolHandler {
	/// Create a new file delete protocol handler
	pub fn new() -> Self {
		Self {
			context: None,
			allowed_paths: Default::default(),
		}
	}

	/// Create handler with context
	pub fn with_context(context: Arc<crate::context::CoreContext>) -> Self {
		Self {
			context: Some(context),
			allowed_paths: Default::default(),
		}
	}

	/// Set context after creation
	pub fn set_context(&mut self, context: Arc<crate::context::CoreContext>) {
		self.context = Some(context);
	}

	/// Set the allowed paths for file deletions (for testing).
	pub fn set_allowed_paths(&self, paths: Vec<std::path::PathBuf>) {
		let mut allowed = self.allowed_paths.write().unwrap();
		*allowed = paths;
	}

	/// Handle delete request from remote device
	async fn handle_delete_request(
		&self,
		_from_device: Uuid,
		request: FileDeleteMessage,
	) -> Result<FileDeleteMessage> {
		if let FileDeleteMessage::Request {
			paths,
			mode,
			request_id,
		} = request
		{
			// Get context to create a temporary job context
			let context = self.context.as_ref().ok_or_else(|| {
				NetworkingError::Protocol("Context not available for deletion".to_string())
			})?;

			// Create local delete strategy
			let strategy = LocalDeleteStrategy;

			// Execute deletion using the strategy
			// Note: We're creating a minimal job context for this operation
			// In a full implementation, this might integrate with the job system
			let results = match self
				.execute_deletion_with_strategy(&strategy, &paths, mode.clone(), context)
				.await
			{
				Ok(results) => results,
				Err(e) => {
					return Ok(FileDeleteMessage::Response {
						request_id,
						results: paths
							.iter()
							.map(|path| crate::ops::files::delete::strategy::DeleteResult {
								path: path.clone(),
								success: false,
								bytes_freed: 0,
								error: Some(format!("Strategy execution failed: {}", e)),
								effect: None,
							})
							.collect(),
					});
				}
			};

			Ok(FileDeleteMessage::Response {
				request_id,
				results,
			})
		} else {
			Err(NetworkingError::Protocol(
				"Invalid delete request message".to_string(),
			))
		}
	}

	/// Execute deletion with strategy (simplified without full job context)
	async fn execute_deletion_with_strategy(
		&self,
		strategy: &LocalDeleteStrategy,
		paths: &[crate::domain::addressing::SdPath],
		mode: DeleteMode,
		context: &crate::context::CoreContext,
	) -> anyhow::Result<Vec<crate::ops::files::delete::strategy::DeleteResult>> {
		let _ = strategy;
		let mut results = Vec::new();

		for path in paths {
			let local_path = path
				.as_local_path()
				.ok_or_else(|| anyhow::anyhow!("Path is not local"))?;

			// Validate path is within allowed roots
			if !self.is_path_allowed(local_path) {
				tracing::warn!(
					path = %local_path.display(),
					"Delete request rejected: path outside allowed roots"
				);
				results.push(crate::ops::files::delete::strategy::DeleteResult {
					path: path.clone(),
					success: false,
					bytes_freed: 0,
					error: Some("Path not within allowed roots".to_string()),
					effect: None,
				});
				continue;
			}

			// Get file size before deletion
			let size = tokio::fs::metadata(local_path)
				.await
				.map(|m| {
					if m.is_file() {
						m.len()
					} else {
						0 // Directory size calculation would be more complex
					}
				})
				.unwrap_or(0);

			// Perform deletion based on mode. A remote request runs outside
			// any job, so what it did is answered rather than journaled here.
			let result = match mode {
				DeleteMode::Trash => crate::ops::files::trash::trash(
					local_path,
					Some(&context.volume_manager),
					crate::infra::job::types::JobId::new(),
				)
				.await
				.map(|to| {
					crate::infra::job::journal::Effect::trashed(local_path.to_path_buf(), to, None)
				}),
				DeleteMode::Permanent => LocalDeleteStrategy
					.permanent_delete(local_path)
					.await
					.map(|()| {
						crate::infra::job::journal::Effect::removed(local_path.to_path_buf())
					}),
				DeleteMode::Secure => {
					LocalDeleteStrategy
						.secure_delete(local_path)
						.await
						.map(|()| {
							crate::infra::job::journal::Effect::removed(local_path.to_path_buf())
						})
				}
			};

			results.push(match result {
				Ok(effect) => crate::ops::files::delete::strategy::DeleteResult {
					path: path.clone(),
					success: true,
					bytes_freed: size,
					error: None,
					effect: Some(effect),
				},
				Err(error) => crate::ops::files::delete::strategy::DeleteResult {
					path: path.clone(),
					success: false,
					bytes_freed: 0,
					error: Some(error.to_string()),
					effect: None,
				},
			});
		}

		Ok(results)
	}

	/// Check if a path is within the allowed roots (every registered source root).
	/// Uses canonicalization to prevent traversal attacks.
	fn is_path_allowed(&self, path: &std::path::Path) -> bool {
		// Canonicalize the target path to resolve symlinks and `..`
		let canonical_path = match path.canonicalize() {
			Ok(p) => p,
			Err(_) => return false, // Path doesn't exist - can't delete anyway
		};

		// Get allowed paths from all libraries via CoreContext
		let allowed_paths = self.get_all_allowed_paths();

		if allowed_paths.is_empty() {
			tracing::warn!("No allowed paths configured for file delete - denying access");
			return false;
		}

		// Check if canonicalized path starts with any allowed path
		for allowed in allowed_paths {
			if let Ok(canonical_allowed) = allowed.canonicalize() {
				if canonical_path.starts_with(&canonical_allowed) {
					return true;
				}
			}
		}

		false
	}

	/// Get all allowed paths by combining static allowed_paths with every source root.
	fn get_all_allowed_paths(&self) -> Vec<std::path::PathBuf> {
		let mut paths = Vec::new();

		// Add statically configured allowed paths
		{
			let allowed = self.allowed_paths.read().unwrap();
			paths.extend(allowed.clone());
		}

		// Source roots, for the reason the transfer handler gives.
		if let Some(ctx) = &self.context {
			paths.extend(
				ctx.volume_index()
					.sources()
					.into_iter()
					.map(|source| source.root),
			);
		}

		paths
	}
}

impl Default for FileDeleteProtocolHandler {
	fn default() -> Self {
		Self::new()
	}
}

#[async_trait]
impl super::ProtocolHandler for FileDeleteProtocolHandler {
	fn protocol_name(&self) -> &str {
		"file_delete"
	}

	fn as_any(&self) -> &dyn std::any::Any {
		self
	}

	async fn handle_stream(
		&self,
		mut send: Box<dyn tokio::io::AsyncWrite + Send + Unpin>,
		mut recv: Box<dyn tokio::io::AsyncRead + Send + Unpin>,
		_remote_node_id: EndpointId,
	) {
		use tokio::io::AsyncWriteExt;

		// Simple request-response over streams
		loop {
			// Read message length (4 bytes)
			let Ok(msg_len) = framing::read_length(&mut recv).await else {
				break; // Connection closed
			};

			// Read message
			let msg_buf = match framing::read_payload(&mut recv, msg_len, MAX_REQUEST_SIZE).await {
				Ok(data) => data,
				Err(e) => {
					tracing::warn!("Failed to read delete message: {}", e);
					break;
				}
			};

			// Deserialize and handle
			match rmp_serde::from_slice::<FileDeleteMessage>(&msg_buf) {
				Ok(message) => {
					// Get device ID (simplified - in production would resolve from node_id)
					let device_id = Uuid::nil();

					// Handle the delete request
					let response = match self.handle_delete_request(device_id, message).await {
						Ok(resp) => resp,
						Err(e) => {
							eprintln!("Failed to handle delete request: {}", e);
							continue;
						}
					};

					// Serialize response
					match rmp_serde::to_vec(&response) {
						Ok(response_data) => {
							// Send response
							let len = response_data.len() as u32;
							if send.write_all(&len.to_be_bytes()).await.is_err() {
								break;
							}
							if send.write_all(&response_data).await.is_err() {
								break;
							}
							let _ = send.flush().await;
						}
						Err(e) => {
							eprintln!("Failed to serialize delete response: {}", e);
							break;
						}
					}
				}
				Err(e) => {
					eprintln!("Failed to deserialize delete message: {}", e);
					break;
				}
			}
		}
	}

	async fn handle_request(&self, from_device: Uuid, request_data: Vec<u8>) -> Result<Vec<u8>> {
		let message: FileDeleteMessage = rmp_serde::from_slice(&request_data)
			.map_err(|e| NetworkingError::Protocol(format!("Failed to deserialize: {}", e)))?;

		let response = self.handle_delete_request(from_device, message).await?;

		rmp_serde::to_vec(&response)
			.map_err(|e| NetworkingError::Protocol(format!("Failed to serialize: {}", e)))
	}

	async fn handle_response(
		&self,
		_from_device: Uuid,
		_from_node: EndpointId,
		_response_data: Vec<u8>,
	) -> Result<()> {
		// File delete responses are handled by RemoteDeleteStrategy
		Ok(())
	}

	async fn handle_event(&self, _event: super::ProtocolEvent) -> Result<()> {
		// File delete doesn't need special event handling
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::path::PathBuf;

	#[test]
	fn test_is_path_allowed_rejects_paths_outside_allowed_roots() {
		let handler = FileDeleteProtocolHandler::new();

		// Without context, no paths are allowed (fail-safe)
		let outside_path = std::path::Path::new("/etc/passwd");
		assert!(
			!handler.is_path_allowed(outside_path),
			"Paths outside allowed roots must be rejected"
		);

		#[cfg(windows)]
		{
			let system_path = std::path::Path::new("C:\\Windows\\System32\\config\\SAM");
			assert!(
				!handler.is_path_allowed(system_path),
				"System paths must be rejected"
			);
		}
	}

	#[test]
	fn test_is_path_allowed_denies_all_when_no_context() {
		let handler = FileDeleteProtocolHandler::new();

		// Without context, all paths should be denied (fail-safe)
		let any_path = std::env::temp_dir().join("some_file.txt");
		assert!(
			!handler.is_path_allowed(&any_path),
			"When no context is configured, all access should be denied"
		);
	}

	#[test]
	fn test_get_all_allowed_paths_returns_empty_without_context() {
		let handler = FileDeleteProtocolHandler::new();
		let paths = handler.get_all_allowed_paths();
		assert!(
			paths.is_empty(),
			"Without context, allowed paths should be empty"
		);
	}

	#[test]
	fn test_is_path_allowed_accepts_paths_inside_allowed_roots() {
		let handler = FileDeleteProtocolHandler::new();

		// Create a temp directory as the allowed root
		let temp_dir = std::env::temp_dir().join("spacedrive_delete_test_allowed");
		let inner_path = temp_dir.join("subdir").join("file.txt");
		std::fs::create_dir_all(inner_path.parent().unwrap()).ok();
		std::fs::write(&inner_path, "test content").ok();

		handler.set_allowed_paths(vec![temp_dir.clone()]);

		// Test: Path inside allowed root should be ACCEPTED
		assert!(
			handler.is_path_allowed(&inner_path),
			"Paths inside allowed roots should be accepted"
		);

		// Clean up
		std::fs::remove_dir_all(&temp_dir).ok();
	}

	#[tokio::test]
	async fn requests_are_read_up_to_the_limit() {
		use crate::service::network::protocol::ProtocolHandler;
		use crate::service::network::utils::framing::testing::{
			claim, frame, oversized, run_stream, unknown_node, LENGTH_ONLY,
		};

		let handler = FileDeleteProtocolHandler::new();
		let node = unknown_node().await;
		assert_eq!(handler.protocol_name(), "file_delete");
		let largest = frame(&vec![0xc1; MAX_REQUEST_SIZE]);
		let (_, reads) = run_stream(&handler, node, largest).await;
		assert_eq!(reads.bytes, MAX_REQUEST_SIZE + 4);

		for len in oversized(MAX_REQUEST_SIZE) {
			let (reply, reads) = run_stream(&handler, node, claim(len)).await;
			assert!(reply.is_empty());
			assert_eq!(reads, LENGTH_ONLY);
		}
	}
}
