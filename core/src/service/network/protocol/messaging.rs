//! Basic messaging protocol handler

use super::{library_messages::LibraryMessage, ProtocolEvent, ProtocolHandler};
use crate::service::network::{utils, NetworkingError, Result};
use async_trait::async_trait;
use iroh::{endpoint::Connection, Endpoint, EndpointAddr, EndpointId};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;
use uuid::Uuid;

/// Largest message exchanged with a paired device. The largest are library
/// lists at a few hundred bytes per library; this holds over a thousand.
const MAX_MESSAGE_SIZE: usize = 1024 * 1024;

/// Largest message from a node that is not a paired device. Pings, their answers
/// and goodbyes take a few hundred bytes. Library messages need a paired device.
const MAX_UNPAIRED_MESSAGE_SIZE: usize = 64 * 1024;

/// Basic messaging protocol handler
pub struct MessagingProtocolHandler {
	/// Optional context for accessing libraries
	context: Option<Arc<crate::context::CoreContext>>,

	/// Device registry for node_id → device_id mapping
	device_registry: Arc<RwLock<crate::service::network::device::DeviceRegistry>>,

	/// Endpoint for creating and managing connections
	endpoint: Option<Endpoint>,

	/// Cached connections to remote nodes (keyed by EndpointId and ALPN)
	connections: Arc<RwLock<HashMap<(EndpointId, Vec<u8>), Connection>>>,

	/// Event loop handle so connections this handler dials are served too
	command_sender: Option<
		tokio::sync::mpsc::UnboundedSender<
			crate::service::network::core::event_loop::EventLoopCommand,
		>,
	>,
}

/// Basic message types
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Message {
	/// Ping message for connection testing
	Ping {
		timestamp: chrono::DateTime<chrono::Utc>,
		payload: Option<Vec<u8>>,
	},
	/// Pong response
	Pong {
		timestamp: chrono::DateTime<chrono::Utc>,
		original_timestamp: chrono::DateTime<chrono::Utc>,
	},
	/// Generic data message
	Data {
		message_id: Uuid,
		content_type: String,
		payload: Vec<u8>,
	},
	/// Acknowledgment message
	Ack {
		message_id: Uuid,
		success: bool,
		error: Option<String>,
	},
	/// Graceful disconnect notification
	Goodbye {
		reason: String,
		timestamp: chrono::DateTime<chrono::Utc>,
	},
	/// Library-related message
	Library(LibraryMessage),
}

/// Read the answer to a ping. False when it is anything but a pong.
pub(crate) async fn read_pong<R>(recv: &mut R) -> bool
where
	R: tokio::io::AsyncRead + Unpin,
{
	match utils::framing::read_message(recv, MAX_MESSAGE_SIZE).await {
		Ok(data) => matches!(serde_json::from_slice(&data), Ok(Message::Pong { .. })),
		Err(e) => {
			tracing::debug!("Failed to read ping response: {}", e);
			false
		}
	}
}

/// Read the answer to a library message.
async fn read_response<R>(recv: &mut R) -> Result<Vec<u8>>
where
	R: tokio::io::AsyncRead + Unpin,
{
	utils::framing::read_message(recv, MAX_MESSAGE_SIZE)
		.await
		.map_err(|e| NetworkingError::Transport(format!("Failed to read response: {}", e)))
}

impl MessagingProtocolHandler {
	/// Create a new messaging protocol handler with shared connection cache
	///
	/// Uses the same connection cache as other protocols (pairing, sync, file transfer)
	/// to follow Iroh best practice of one persistent connection per device pair
	pub fn new(
		device_registry: Arc<RwLock<crate::service::network::device::DeviceRegistry>>,
		endpoint: Option<Endpoint>,
		active_connections: Arc<RwLock<HashMap<(EndpointId, Vec<u8>), Connection>>>,
		command_sender: Option<
			tokio::sync::mpsc::UnboundedSender<
				crate::service::network::core::event_loop::EventLoopCommand,
			>,
		>,
	) -> Self {
		Self {
			context: None,
			device_registry,
			endpoint,
			connections: active_connections,
			command_sender,
		}
	}

	/// Set context after creation
	pub fn set_context(&mut self, context: Arc<crate::context::CoreContext>) {
		self.context = Some(context);
	}

	async fn handle_ping(
		&self,
		_from_device: Uuid,
		timestamp: chrono::DateTime<chrono::Utc>,
		_payload: Option<Vec<u8>>,
	) -> Result<Vec<u8>> {
		let response = Message::Pong {
			timestamp: chrono::Utc::now(),
			original_timestamp: timestamp,
		};

		serde_json::to_vec(&response).map_err(|e| NetworkingError::Serialization(e))
	}

	async fn handle_pong(
		&self,
		_from_device: Uuid,
		_timestamp: chrono::DateTime<chrono::Utc>,
		original_timestamp: chrono::DateTime<chrono::Utc>,
	) -> Result<Vec<u8>> {
		let now = chrono::Utc::now();
		let rtt = now.signed_duration_since(original_timestamp);

		println!("Ping RTT: {}ms", rtt.num_milliseconds());

		// Return empty response for pong
		Ok(Vec::new())
	}

	async fn handle_data(
		&self,
		from_device: Uuid,
		message_id: Uuid,
		content_type: String,
		payload: Vec<u8>,
	) -> Result<Vec<u8>> {
		// Process the data message
		println!(
			"Received data message from {}: {} ({} bytes)",
			from_device,
			content_type,
			payload.len()
		);

		// Send acknowledgment
		let response = Message::Ack {
			message_id,
			success: true,
			error: None,
		};

		serde_json::to_vec(&response).map_err(|e| NetworkingError::Serialization(e))
	}

	async fn handle_ack(
		&self,
		_from_device: Uuid,
		message_id: Uuid,
		success: bool,
		error: Option<String>,
	) -> Result<Vec<u8>> {
		if success {
			println!("Message {} acknowledged successfully", message_id);
		} else {
			println!("Message {} failed: {:?}", message_id, error);
		}

		// Return empty response for ack
		Ok(Vec::new())
	}

	async fn handle_library_message(
		&self,
		_from_device: Uuid,
		library_msg: LibraryMessage,
	) -> Result<Vec<u8>> {
		use super::library_messages::{DeviceRecord, LibraryDiscoveryInfo, LibraryMessage};

		match library_msg {
			LibraryMessage::DiscoveryRequest { request_id } => {
				// Get context to access libraries
				let context = self.context.as_ref().ok_or_else(|| {
					NetworkingError::Protocol(
						"Context not available for library operations".to_string(),
					)
				})?;

				let library_manager = context.libraries().await;
				let libraries = library_manager.list().await;

				// Convert to discovery info
				let mut library_infos = Vec::new();
				for library in libraries {
					let library_id = library.id();
					let name = library.name().await;
					let config_guard = library.config().await;

					// Library totals come from the source rows the stores keep
					// current; the retired entry table would count nothing.
					let db = library.db();
					use crate::infra::db::entities;
					use sea_orm::{EntityTrait, PaginatorTrait};

					let (file_count, total_size_bytes) =
						crate::library::Library::calculate_file_statistics_static(db.conn())
							.await
							.unwrap_or((0, 0));

					let source_count = match entities::source::Entity::find().count(db.conn()).await
					{
						Ok(count) => count,
						Err(_) => 0,
					};

					let device_count = match entities::device::Entity::find().count(db.conn()).await
					{
						Ok(count) => count,
						Err(_) => 0,
					};

					library_infos.push(LibraryDiscoveryInfo {
						id: library_id,
						name,
						description: config_guard.description.clone(),
						created_at: config_guard.created_at,
						total_entries: file_count,
						total_sources: source_count,
						total_size_bytes,
						device_count,
					});
				}

				let response = Message::Library(LibraryMessage::DiscoveryResponse {
					request_id,
					libraries: library_infos,
				});

				serde_json::to_vec(&response).map_err(|e| NetworkingError::Serialization(e))
			}

			LibraryMessage::RegisterDeviceRequest {
				request_id,
				library_id,
				device_id,
				device_name,
				device_slug,
				os_name,
				os_version,
				hardware_model,
				cpu_model,
				cpu_architecture,
				cpu_cores_physical,
				cpu_cores_logical,
				cpu_frequency_mhz,
				memory_total_bytes,
				form_factor,
				manufacturer,
				gpu_models,
				boot_disk_type,
				boot_disk_capacity_bytes,
				swap_total_bytes,
				needs_initial_state,
			} => {
				// Get context
				let context = self.context.as_ref().ok_or_else(|| {
					NetworkingError::Protocol(
						"Context not available for library operations".to_string(),
					)
				})?;

				let library_manager = context.libraries().await;

				// Determine which library to register device in
				let libraries = if let Some(lib_id) = library_id {
					// Specific library
					vec![library_manager.get_library(lib_id).await.ok_or_else(|| {
						NetworkingError::Protocol(format!("Library not found: {}", lib_id))
					})?]
				} else {
					// All libraries
					library_manager.list().await
				};

				// Register device in each library
				use crate::infra::db::entities;
				use chrono::Utc;
				use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

				let mut success = true;
				let mut error_msg = None;

				for library in &libraries {
					// A joiner backfills from whoever accepts it. A copy that has
					// not finished its own first backfill has nothing to give and
					// would hand the joiner a half-built snapshot.
					if needs_initial_state {
						let pending = match library.sync_service() {
							Some(sync) => sync.peer_sync().initial_backfill_pending().await,
							None => {
								crate::infra::sync::SyncStateStore::initial_backfill_pending_at(
									library.path(),
								)
								.await
								.map_err(|e| anyhow::anyhow!("{}", e))
							}
						};
						match pending {
							Ok(true) => {
								success = false;
								error_msg = Some(format!(
									"Library {} on this device is still waiting for its own first backfill; join from a member that holds the library's state",
									library.id()
								));
								break;
							}
							Ok(false) => {}
							Err(e) => {
								success = false;
								error_msg = Some(format!("Failed to read sync state: {}", e));
								break;
							}
						}
					}

					let db = library.db();

					// Check if device already exists
					let existing = entities::device::Entity::find()
						.filter(entities::device::Column::Uuid.eq(device_id))
						.one(db.conn())
						.await;

					match existing {
						Ok(Some(existing_device)) => {
							// Device exists (from pre-registration) - update with full hardware
							let mut device_model: entities::device::ActiveModel =
								existing_device.into();

							// Update all fields with data from message
							device_model.name = Set(device_name.clone());
							device_model.slug = Set(device_slug.clone());
							device_model.os = Set(os_name.clone());
							device_model.os_version = Set(os_version.clone());
							device_model.hardware_model = Set(hardware_model.clone());
							device_model.cpu_model = Set(cpu_model.clone());
							device_model.cpu_architecture = Set(cpu_architecture.clone());
							device_model.cpu_cores_physical = Set(cpu_cores_physical);
							device_model.cpu_cores_logical = Set(cpu_cores_logical);
							device_model.cpu_frequency_mhz = Set(cpu_frequency_mhz);
							device_model.memory_total_bytes = Set(memory_total_bytes);
							device_model.form_factor = Set(form_factor.clone());
							device_model.manufacturer = Set(manufacturer.clone());
							device_model.gpu_models =
								Set(gpu_models.clone().map(|g| serde_json::json!(g)));
							device_model.boot_disk_type = Set(boot_disk_type.clone());
							device_model.boot_disk_capacity_bytes = Set(boot_disk_capacity_bytes);
							device_model.swap_total_bytes = Set(swap_total_bytes);
							device_model.is_online = Set(false);
							device_model.last_seen_at = Set(Utc::now());
							device_model.updated_at = Set(Utc::now());

							if let Err(e) = device_model.update(db.conn()).await {
								success = false;
								error_msg = Some(format!("Failed to update device: {}", e));
								break;
							}

							tracing::info!(
								"Updated existing device {} in library {} with full hardware specs",
								device_id,
								library.id()
							);
						}
						Ok(None) => {
							// Get existing slugs for collision detection
							let existing_slugs: Vec<String> =
								match entities::device::Entity::find().all(db.conn()).await {
									Ok(devices) => devices.iter().map(|d| d.slug.clone()).collect(),
									Err(e) => {
										success = false;
										error_msg = Some(format!("Database error: {}", e));
										break;
									}
								};

							// Check if the device's slug conflicts and rename if needed
							let unique_slug = crate::library::Library::ensure_unique_slug(
								&device_slug,
								&existing_slugs,
							);

							if unique_slug != device_slug {
								tracing::info!(
									"Device slug collision in library {}. Registering device as '{}' instead of '{}'",
									library.id(),
									unique_slug,
									device_slug
								);
							}

							// Register remote device with full hardware specs
							let device_model = entities::device::ActiveModel {
								id: sea_orm::ActiveValue::NotSet,
								uuid: Set(device_id),
								name: Set(device_name.clone()),
								slug: Set(unique_slug),
								os: Set(os_name.clone()),
								os_version: Set(os_version.clone()),
								hardware_model: Set(hardware_model.clone()),
								cpu_model: Set(cpu_model.clone()),
								cpu_architecture: Set(cpu_architecture.clone()),
								cpu_cores_physical: Set(cpu_cores_physical),
								cpu_cores_logical: Set(cpu_cores_logical),
								cpu_frequency_mhz: Set(cpu_frequency_mhz),
								memory_total_bytes: Set(memory_total_bytes),
								form_factor: Set(form_factor.clone()),
								manufacturer: Set(manufacturer.clone()),
								gpu_models: Set(gpu_models.clone().map(|g| serde_json::json!(g))),
								boot_disk_type: Set(boot_disk_type.clone()),
								boot_disk_capacity_bytes: Set(boot_disk_capacity_bytes),
								swap_total_bytes: Set(swap_total_bytes),
								network_addresses: Set(serde_json::json!([])),
								is_online: Set(false),
								last_seen_at: Set(Utc::now()),
								capabilities: Set(serde_json::json!({
									"indexing": true,
									"p2p": true,
									"volume_detection": true
								})),
								created_at: Set(Utc::now()),
								sync_enabled: Set(true),
								updated_at: Set(Utc::now()),
							};

							if let Err(e) = device_model.insert(db.conn()).await {
								success = false;
								error_msg = Some(format!("Failed to register device: {}", e));
								break;
							}

							tracing::info!(
								"Registered device {} in library {} with full hardware specs",
								device_id,
								library.id()
							);
						}
						Err(e) => {
							success = false;
							error_msg = Some(format!("Database error: {}", e));
							break;
						}
					}
				}

				// Our own record rides back in the response so the requester's
				// device table is complete when its command returns. A library
				// slug only exists for one library; a register-everywhere request
				// gets the global slug.
				let device = if success {
					match context.device_manager.to_device() {
						Ok(our_device) => {
							let slug = library_id
								.and_then(|lib_id| {
									context.device_manager.slug_for_library(lib_id).ok()
								})
								.unwrap_or_else(|| our_device.slug.clone());
							Some(DeviceRecord::from_device(our_device, slug))
						}
						Err(e) => {
							tracing::warn!(
								"Failed to describe local device for registration response: {}",
								e
							);
							None
						}
					}
				} else {
					None
				};

				// Send response confirming registration
				let response = Message::Library(LibraryMessage::RegisterDeviceResponse {
					request_id,
					success,
					message: error_msg.clone(),
					device,
				});

				serde_json::to_vec(&response).map_err(|e| NetworkingError::Serialization(e))
			}

			LibraryMessage::DiscoveryResponse { .. }
			| LibraryMessage::RegisterDeviceResponse { .. } => {
				// These are responses, not requests
				Ok(Vec::new())
			}

			LibraryMessage::CreateSharedLibraryRequest {
				request_id,
				library_id,
				library_name,
				description,
				requesting_device_id,
				requesting_device_name,
				requesting_device_slug,
				requesting_device_os,
				requesting_device_os_version,
				requesting_device_hardware_model,
				requesting_device_cpu_model,
				requesting_device_cpu_architecture,
				requesting_device_cpu_cores_physical,
				requesting_device_cpu_cores_logical,
				requesting_device_cpu_frequency_mhz,
				requesting_device_memory_total_bytes,
				requesting_device_form_factor,
				requesting_device_manufacturer,
				requesting_device_gpu_models,
				requesting_device_boot_disk_type,
				requesting_device_boot_disk_capacity_bytes,
				requesting_device_swap_total_bytes,
			} => {
				tracing::info!(
					"Received CreateSharedLibraryRequest: {} ({}) from device {} (slug: {})",
					library_name,
					library_id,
					requesting_device_id,
					requesting_device_slug
				);

				let context = self.context.as_ref().ok_or_else(|| {
					NetworkingError::Protocol("Context not available".to_string())
				})?;

				let library_manager = context.libraries().await;

				// Check if library already exists
				if let Some(existing_library) = library_manager.get_library(library_id).await {
					tracing::info!("Library {} already exists, returning success", library_id);

					// Get this device's slug in the library
					let device_slug = context.device_manager.slug_for_library(library_id).ok();

					let response = Message::Library(LibraryMessage::CreateSharedLibraryResponse {
						request_id,
						success: true,
						message: Some("Library already exists".to_string()),
						device_slug,
					});
					return serde_json::to_vec(&response)
						.map_err(|e| NetworkingError::Serialization(e));
				}

				// Create library with specific UUID
				// Pre-register the requesting device with full hardware specs
				match library_manager
					.create_library_with_id_and_initial_device(
						library_id,
						library_name.clone(),
						description,
						requesting_device_id,
						requesting_device_name,
						requesting_device_slug,
						requesting_device_os,
						requesting_device_os_version,
						requesting_device_hardware_model,
						requesting_device_cpu_model,
						requesting_device_cpu_architecture,
						requesting_device_cpu_cores_physical,
						requesting_device_cpu_cores_logical,
						requesting_device_cpu_frequency_mhz,
						requesting_device_memory_total_bytes,
						requesting_device_form_factor,
						requesting_device_manufacturer,
						requesting_device_gpu_models,
						requesting_device_boot_disk_type,
						requesting_device_boot_disk_capacity_bytes,
						requesting_device_swap_total_bytes,
						context.clone(),
					)
					.await
				{
					Ok(_) => {
						tracing::info!("Successfully created shared library: {}", library_name);

						// Get this device's resolved slug in the new library
						// After ensure_device_registered, this will return the collision-resolved slug
						let device_slug = context.device_manager.slug_for_library(library_id).ok();

						let response =
							Message::Library(LibraryMessage::CreateSharedLibraryResponse {
								request_id,
								success: true,
								message: None,
								device_slug,
							});
						serde_json::to_vec(&response).map_err(|e| NetworkingError::Serialization(e))
					}
					Err(e) => {
						tracing::error!("Failed to create library: {}", e);
						let response =
							Message::Library(LibraryMessage::CreateSharedLibraryResponse {
								request_id,
								success: false,
								message: Some(e.to_string()),
								device_slug: None,
							});
						serde_json::to_vec(&response).map_err(|e| NetworkingError::Serialization(e))
					}
				}
			}

			LibraryMessage::CreateSharedLibraryResponse { .. } => {
				// This is a response, not a request
				Ok(Vec::new())
			}

			LibraryMessage::LibraryStateRequest {
				request_id,
				library_id,
			} => {
				tracing::info!("Received LibraryStateRequest for library {}", library_id);

				let context = self.context.as_ref().ok_or_else(|| {
					NetworkingError::Protocol("Context not available".to_string())
				})?;

				let library_manager = context.libraries().await;
				let library = library_manager
					.get_library(library_id)
					.await
					.ok_or_else(|| {
						NetworkingError::Protocol(format!("Library {} not found", library_id))
					})?;

				let db = library.db();

				// Query all device slugs from this library
				use crate::infra::db::entities;
				use sea_orm::EntityTrait;

				let devices = entities::device::Entity::find()
					.all(db.conn())
					.await
					.map_err(|e| NetworkingError::Protocol(format!("Database error: {}", e)))?;

				let device_slugs: Vec<String> = devices.iter().map(|d| d.slug.clone()).collect();

				tracing::info!(
					"Returning {} device slugs for library {}",
					device_slugs.len(),
					library_id
				);

				let response = Message::Library(LibraryMessage::LibraryStateResponse {
					request_id,
					library_id,
					library_name: library.name().await,
					device_slugs,
					device_count: devices.len(),
				});

				serde_json::to_vec(&response).map_err(|e| NetworkingError::Serialization(e))
			}

			LibraryMessage::LibraryStateResponse { .. } => {
				// This is a response, not a request
				Ok(Vec::new())
			}
		}
	}

	/// Send a library message to a remote node and wait for response
	/// Uses cached connections and creates new streams (Iroh best practice)
	pub async fn send_library_message(
		&self,
		node_id: EndpointId,
		message: LibraryMessage,
	) -> Result<LibraryMessage> {
		use tokio::io::AsyncWriteExt;
		use tokio::time::{timeout, Duration};

		tracing::info!("Sending library message to node {}: {:?}", node_id, message);

		// Everything below stops when the pairing ends.
		let lease = self.device_registry.read().await.lease_for_node(node_id);
		let lease = lease.ok_or_else(|| {
			NetworkingError::Protocol(format!("Node {node_id} is not a paired device"))
		})?;

		// Get or create cached connection
		let endpoint = self.endpoint.as_ref().ok_or_else(|| {
			NetworkingError::ConnectionFailed("No endpoint available".to_string())
		})?;

		let logger: Arc<dyn utils::NetworkLogger> = Arc::new(utils::SilentLogger);
		let dial = utils::get_or_create_connection(
			self.connections.clone(),
			endpoint,
			node_id,
			crate::service::network::core::MESSAGING_ALPN,
			self.command_sender.as_ref(),
			&logger,
		);
		let conn = lease.while_paired(dial).await??;

		// Create new stream on existing connection
		let (send, recv) = lease.while_paired(conn.open_bi()).await?.map_err(|e| {
			NetworkingError::ConnectionFailed(format!("Failed to open stream: {}", e))
		})?;
		let (mut send, mut recv) = (lease.guard(send), lease.guard(recv));

		// Wrap message in envelope
		let envelope = Message::Library(message);
		let msg_data =
			serde_json::to_vec(&envelope).map_err(|e| NetworkingError::Serialization(e))?;

		// Send with length prefix
		let len = msg_data.len() as u32;
		send.write_all(&len.to_be_bytes())
			.await
			.map_err(|e| NetworkingError::Transport(format!("Failed to send length: {}", e)))?;
		send.write_all(&msg_data)
			.await
			.map_err(|e| NetworkingError::Transport(format!("Failed to send data: {}", e)))?;

		// Properly close stream (Iroh best practice)
		send.get_mut()
			.finish()
			.map_err(|e| NetworkingError::Transport(format!("Failed to finish stream: {}", e)))?;

		tracing::debug!("Message sent, waiting for response...");

		// Read response with timeout
		let result = timeout(Duration::from_secs(30), read_response(&mut recv)).await;

		let resp_buf = match result {
			Ok(Ok(buf)) => buf,
			Ok(Err(e)) => return Err(e),
			Err(_) => {
				return Err(NetworkingError::Transport(
					"Request timed out after 30s".to_string(),
				))
			}
		};

		// Deserialize response
		let envelope: Message =
			serde_json::from_slice(&resp_buf).map_err(|e| NetworkingError::Serialization(e))?;

		match envelope {
			Message::Library(lib_msg) => {
				tracing::debug!("Received library message response: {:?}", lib_msg);
				Ok(lib_msg)
			}
			_ => Err(NetworkingError::Protocol(
				"Expected Library message in response".to_string(),
			)),
		}
	}
}

#[async_trait]
impl ProtocolHandler for MessagingProtocolHandler {
	fn protocol_name(&self) -> &str {
		"messaging"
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
		use tokio::io::AsyncWriteExt;

		// Simple request-response messaging over streams
		loop {
			// Read message length (4 bytes)
			let Ok(msg_len) = utils::framing::read_length(&mut recv).await else {
				break; // Connection closed
			};

			// Nodes that are not paired here may still ping, for one when
			// only the other side has finished pairing.
			let paired = {
				let registry = self.device_registry.read().await;
				registry.get_paired_device_by_node(remote_node_id).is_some()
			};
			let max = if paired {
				MAX_MESSAGE_SIZE
			} else {
				MAX_UNPAIRED_MESSAGE_SIZE
			};

			// Read message
			let msg_buf = match utils::framing::read_payload(&mut recv, msg_len, max).await {
				Ok(data) => data,
				Err(e) => {
					tracing::warn!("Failed to read message from node {}: {}", remote_node_id, e);
					break;
				}
			};

			// Deserialize and handle
			match serde_json::from_slice::<Message>(&msg_buf) {
				Ok(message) => {
					// Process message based on type
					let response = match &message {
						Message::Ping { timestamp, payload } => {
							let pong = Message::Pong {
								timestamp: chrono::Utc::now(),
								original_timestamp: *timestamp,
							};
							serde_json::to_vec(&pong).unwrap_or_default()
						}
						Message::Data { message_id, .. } => {
							let ack = Message::Ack {
								message_id: *message_id,
								success: true,
								error: None,
							};
							serde_json::to_vec(&ack).unwrap_or_default()
						}
						Message::Library(lib_msg) => {
							let lease = {
								let registry = self.device_registry.read().await;
								registry.lease_for_node(remote_node_id)
							};

							let resp = match lease {
								Some(lease) => {
									let handled = self
										.handle_library_message(lease.device_id(), lib_msg.clone())
										.await;
									if !lease.is_active() {
										break;
									}
									match handled {
										Ok(resp) => resp,
										Err(e) => {
											tracing::error!(
												"Failed to handle library message: {}",
												e
											);
											Vec::new()
										}
									}
								}
								None => {
									tracing::warn!(
										"Library message refused: node {} is not a paired device",
										remote_node_id
									);
									break;
								}
							};
							resp
						}
						Message::Goodbye { reason, .. } => {
							// Received graceful disconnect from remote device
							eprintln!("Remote device disconnecting gracefully: {}", reason);
							// Close the stream by breaking the loop
							break;
						}
						_ => Vec::new(), // No response for Pong/Ack
					};

					// Send response if any
					if !response.is_empty() {
						let len = response.len() as u32;
						if send.write_all(&len.to_be_bytes()).await.is_err() {
							break;
						}
						if send.write_all(&response).await.is_err() {
							break;
						}
						let _ = send.flush().await;
					}
				}
				Err(e) => {
					eprintln!("Failed to deserialize message: {}", e);
					break;
				}
			}
		}
	}

	async fn handle_request(&self, from_device: Uuid, request_data: Vec<u8>) -> Result<Vec<u8>> {
		let message: Message =
			serde_json::from_slice(&request_data).map_err(|e| NetworkingError::Serialization(e))?;

		match message {
			Message::Ping { timestamp, payload } => {
				self.handle_ping(from_device, timestamp, payload).await
			}
			Message::Pong {
				timestamp,
				original_timestamp,
			} => {
				self.handle_pong(from_device, timestamp, original_timestamp)
					.await
			}
			Message::Data {
				message_id,
				content_type,
				payload,
			} => {
				self.handle_data(from_device, message_id, content_type, payload)
					.await
			}
			Message::Ack {
				message_id,
				success,
				error,
			} => {
				self.handle_ack(from_device, message_id, success, error)
					.await
			}
			Message::Library(lib_msg) => self.handle_library_message(from_device, lib_msg).await,
			Message::Goodbye { reason, .. } => {
				println!(
					"Device {} disconnecting gracefully: {}",
					from_device, reason
				);
				// Return empty response, connection will be closed by the sender
				Ok(Vec::new())
			}
		}
	}

	async fn handle_response(
		&self,
		_from_device: Uuid,
		_from_node: EndpointId,
		_response_data: Vec<u8>,
	) -> Result<()> {
		// Messaging protocol handles responses in handle_request
		Ok(())
	}

	async fn handle_event(&self, _event: ProtocolEvent) -> Result<()> {
		// Basic messaging doesn't need special event handling
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::super::library_messages::LibraryDiscoveryInfo;
	use super::*;
	use crate::service::network::utils::framing::testing::{
		claim, frame, oversized, pair, pairing_node, registry, run_stream, unknown_node,
		RecordedReader, LENGTH_ONLY,
	};

	fn encode(message: &Message) -> Vec<u8> {
		serde_json::to_vec(message).unwrap()
	}

	fn ping() -> Vec<u8> {
		encode(&Message::Ping {
			timestamp: chrono::Utc::now(),
			payload: None,
		})
	}

	fn pong() -> Vec<u8> {
		encode(&Message::Pong {
			timestamp: chrono::Utc::now(),
			original_timestamp: chrono::Utc::now(),
		})
	}

	/// The same JSON, made `len` bytes long with trailing spaces.
	fn padded(mut json: Vec<u8>, len: usize) -> Vec<u8> {
		json.resize(len, b' ');
		json
	}

	#[tokio::test]
	async fn messages_are_read_up_to_the_limit_of_their_sender() {
		let (registry, _dir) = registry();
		let (_, paired) = pair(&registry).await;
		let pairing = pairing_node(&registry).await;
		let handler = MessagingProtocolHandler::new(registry, None, Default::default(), None);
		for (node, max) in [
			(paired, MAX_MESSAGE_SIZE),
			(pairing, MAX_UNPAIRED_MESSAGE_SIZE),
			(unknown_node().await, MAX_UNPAIRED_MESSAGE_SIZE),
		] {
			let (reply, _) = run_stream(&handler, node, frame(&padded(ping(), max))).await;
			assert!(read_pong(&mut reply.as_slice()).await);

			for len in oversized(max) {
				let (reply, reads) = run_stream(&handler, node, claim(len)).await;
				assert!(reply.is_empty());
				assert_eq!(reads, LENGTH_ONLY);
			}
		}
	}

	#[tokio::test]
	async fn a_library_message_needs_a_paired_device() {
		let (registry, _dir) = registry();
		let nodes = [unknown_node().await, pairing_node(&registry).await];
		let handler = MessagingProtocolHandler::new(registry, None, Default::default(), None);
		let mut stream = frame(&encode(&Message::Library(
			LibraryMessage::DiscoveryRequest {
				request_id: Uuid::new_v4(),
			},
		)));
		let first = stream.len();
		stream.extend(frame(&ping()));
		for node in nodes {
			let (reply, reads) = run_stream(&handler, node, stream.clone()).await;
			assert!(reply.is_empty());
			assert_eq!(reads.bytes, first);
		}
	}

	#[tokio::test]
	async fn a_goodbye_ends_the_stream() {
		let (registry, _dir) = registry();
		let (_, node) = pair(&registry).await;
		let handler = MessagingProtocolHandler::new(registry, None, Default::default(), None);
		let goodbye = encode(&Message::Goodbye {
			reason: "Daemon shutting down".to_string(),
			timestamp: chrono::Utc::now(),
		});
		let (_, reads) = run_stream(&handler, node, frame(&goodbye)).await;
		assert_eq!(reads.bytes, goodbye.len() + 4);

		// Older versions send it without a length.
		let (_, reads) = run_stream(&handler, node, goodbye).await;
		assert_eq!(reads, LENGTH_ONLY);
	}

	#[tokio::test]
	async fn a_ping_answer_is_read_up_to_the_limit() {
		let largest = frame(&padded(pong(), MAX_MESSAGE_SIZE));
		assert!(read_pong(&mut largest.as_slice()).await);
		for len in oversized(MAX_MESSAGE_SIZE) {
			let mut reader = RecordedReader::new(claim(len));
			assert!(!read_pong(&mut reader).await);
			assert_eq!(reader.reads(), LENGTH_ONLY);
		}
	}

	#[tokio::test]
	async fn a_library_answer_is_read_up_to_the_limit() {
		let library = LibraryDiscoveryInfo {
			id: Uuid::new_v4(),
			name: "n".repeat(100),
			description: Some("d".repeat(300)),
			created_at: chrono::Utc::now(),
			total_entries: u64::MAX,
			total_sources: u64::MAX,
			total_size_bytes: u64::MAX,
			device_count: u64::MAX,
		};
		let answer = encode(&Message::Library(LibraryMessage::DiscoveryResponse {
			request_id: Uuid::new_v4(),
			libraries: vec![library; 1000],
		}));
		let framed = frame(&answer);
		assert_eq!(read_response(&mut framed.as_slice()).await.unwrap(), answer);

		for len in oversized(MAX_MESSAGE_SIZE) {
			let mut reader = RecordedReader::new(claim(len));
			let error = read_response(&mut reader).await.unwrap_err();
			assert!(error.to_string().contains("exceeds the limit"));
			assert_eq!(reader.reads(), LENGTH_ONLY);
		}
	}
}
