use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, RwLock};
use uuid::Uuid;

use crate::infra::daemon::auth;
use crate::infra::daemon::event_buffer::EventBuffer;
use crate::infra::daemon::types::{DaemonError, DaemonRequest, DaemonResponse, EventFilter};
use crate::infra::event::log_emitter::{set_global_log_bus, LogMessage};
use crate::infra::event::{Event, EventSubscriber};
use crate::Core;

/// How long a new connection has to present the RPC secret. Every client
/// sends it before anything else, so only a stalled or hostile peer waits.
const AUTH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Connection information for event and log streaming
#[derive(Debug)]
struct Connection {
	id: Uuid,
	response_tx: mpsc::UnboundedSender<DaemonResponse>,
	event_types: Vec<String>,
	filter: Option<EventFilter>,
	log_filter: Option<crate::infra::daemon::types::LogFilter>,
	/// The registered client the connection authenticated as, so revoking
	/// it closes the stream.
	client: Option<Uuid>,
}

/// Minimal JSON-over-TCP RPC server with event streaming support
pub struct RpcServer {
	socket_addr: String,
	core: Arc<Core>,
	shutdown_tx: mpsc::Sender<()>,
	shutdown_rx: mpsc::Receiver<()>,
	/// Active connections for event streaming
	connections: Arc<RwLock<HashMap<Uuid, Connection>>>,
	/// Connection counter for monitoring
	connection_count: Arc<AtomicUsize>,
	/// Maximum number of concurrent connections
	max_connections: usize,
	/// Event buffer for handling subscription race conditions
	event_buffer: Arc<EventBuffer>,
}

impl RpcServer {
	pub fn new(socket_addr: String, core: Arc<Core>) -> Self {
		let (shutdown_tx, shutdown_rx) = mpsc::channel(1);
		Self {
			socket_addr,
			core,
			shutdown_tx,
			shutdown_rx,
			connections: Arc::new(RwLock::new(HashMap::new())),
			connection_count: Arc::new(AtomicUsize::new(0)),
			max_connections: 100, // Reasonable limit for concurrent connections
			event_buffer: Arc::new(EventBuffer::new()),
		}
	}

	pub async fn start(&mut self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
		tracing::info!("Starting RPC server...");
		let listener = TcpListener::bind(&self.socket_addr).await?;
		tracing::info!("RPC server bound to: {}", self.socket_addr);

		// Issued only once the port is ours, so a second daemon started on the
		// same data directory cannot replace the secret of the one serving it.
		let data_dir = self.core.context.data_dir.clone();
		let secret = Arc::new(tokio::task::spawn_blocking(move || auth::issue(&data_dir)).await??);
		tracing::info!(
			path = %auth::secret_path(&self.core.context.data_dir).display(),
			"RPC secret issued"
		);

		// Start event broadcaster
		tracing::info!("Starting event broadcaster...");
		self.start_event_broadcaster().await?;
		tracing::info!("Event broadcaster started successfully");

		loop {
			tokio::select! {
				// Handle new connections
				result = listener.accept() => {
					match result {
						Ok((mut stream, _addr)) => {
							// Check connection limit
							let current_connections = self.connection_count.load(Ordering::Relaxed);
							if current_connections >= self.max_connections {
								tracing::warn!(
									"Connection limit reached ({}), rejecting new connection",
									self.max_connections
								);
								// Close the stream immediately to free the file descriptor
								let _ = stream.shutdown().await;
								continue;
							}

							let core = self.core.clone();
							let shutdown_tx = self.shutdown_tx.clone();
							let connections = self.connections.clone();
							let connection_count = self.connection_count.clone();
							let event_buffer = self.event_buffer.clone();
							let secret = secret.clone();

							// Increment connection counter
							connection_count.fetch_add(1, Ordering::Relaxed);

							// Spawn task for concurrent request handling
							tokio::spawn(async move {
								// Convert errors to strings to ensure Send
								if let Err(e) = Self::handle_connection(stream, core, shutdown_tx, connections, connection_count, event_buffer, secret).await {
									eprintln!("Connection error: {}", e);
								}
							});
						}
						Err(e) => {
							// Handle specific "too many open files" error
							if e.raw_os_error() == Some(24) {
								tracing::error!("Too many open files error (EMFILE) - system file descriptor limit reached");
								tracing::error!("Current connections: {}", self.connection_count.load(Ordering::Relaxed));
								tracing::error!("Consider increasing system limits or reducing concurrent connections");
							} else {
								eprintln!("Accept error: {}", e);
							}
							continue;
						}
					}
				}

				// Handle shutdown signal
				_ = self.shutdown_rx.recv() => {
					eprintln!("Shutdown signal received, stopping RPC server");

					// Perform graceful shutdown of the core
					tracing::info!("Performing graceful core shutdown...");
					if let Err(e) = self.core.shutdown().await {
						tracing::error!("Error during core shutdown: {}", e);
					}

					break;
				}
			}
		}

		Ok(())
	}

	/// Start the event broadcaster that forwards core events to subscribed connections
	async fn start_event_broadcaster(
		&self,
	) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
		let core = self.core.clone();

		// Make the core's LogBus globally available to the LogEventLayer
		set_global_log_bus(core.logs.clone());
		tracing::info!("Log bus registered for realtime streaming");

		// Start main event broadcaster
		let event_subscriber = core.events.subscribe();
		let connections = self.connections.clone();
		let event_buffer = self.event_buffer.clone();

		tokio::spawn(Self::forward_events(
			event_subscriber,
			connections,
			event_buffer,
		));

		// Spawn periodic cleanup task for event buffer
		let buffer_clone = self.event_buffer.clone();
		tokio::spawn(async move {
			let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
			loop {
				interval.tick().await;
				buffer_clone.cleanup_expired().await;
			}
		});

		// Note: Log messages are NOT broadcast as events anymore
		// They use a separate dedicated LogBus (core.logs)
		// Clients subscribe to logs separately, not through the event bus

		Ok(())
	}

	/// Forward core events to every subscribed connection until the bus closes.
	///
	/// The core bus holds 1024 events, and a burst such as a reconcile's
	/// removals can outrun this task. A lag only skips events: ending the loop
	/// on one stopped every client's live updates, silently, until the daemon
	/// restarted. A client that missed changes cannot know which, so each
	/// connection that takes `Refresh` is told to refetch.
	async fn forward_events(
		mut subscriber: EventSubscriber,
		connections: Arc<RwLock<HashMap<Uuid, Connection>>>,
		event_buffer: Arc<EventBuffer>,
	) {
		loop {
			let event = match subscriber.recv().await {
				Ok(event) => event,
				Err(broadcast::error::RecvError::Lagged(skipped)) => {
					tracing::warn!(
						skipped,
						"Event broadcaster lagged, telling clients to refetch"
					);
					for connection in connections.read().await.values() {
						let takes_refresh = connection.event_types.is_empty()
							|| connection.event_types.iter().any(|kind| kind == "Refresh");
						if takes_refresh {
							let _ = connection
								.response_tx
								.send(DaemonResponse::Event(Event::Refresh));
						}
					}
					continue;
				}
				Err(broadcast::error::RecvError::Closed) => break,
			};

			if let Event::ClientRevoked { client_id, .. } = &event {
				let mut connections = connections.write().await;
				connections.retain(|_, connection| {
					if connection.client != Some(*client_id) {
						return true;
					}
					// The connection's loop closes after writing an error.
					let _ = connection.response_tx.send(DaemonResponse::Error(
						DaemonError::SecurityError(
							"client_revoked: this client was revoked".into(),
						),
					));
					false
				});
			}

			// Add to buffer before broadcasting (for subscription race condition handling)
			event_buffer.add_event(event.clone()).await;

			let connections_read = connections.read().await;

			// Broadcast event to all subscribed connections
			for connection in connections_read.values() {
				let should_forward = client_may_see(&event, connection.client)
					&& Self::should_forward_event(
						&event,
						&connection.event_types,
						&connection.filter,
					);

				if should_forward {
					// Ignore errors if connection is closed
					let _ = connection
						.response_tx
						.send(DaemonResponse::Event(event.clone()));
				}
			}
		}
	}

	/// Execute a JSON operation using the registry handlers
	///
	/// Made public for reuse in embedded implementations (iOS, etc.)
	pub async fn execute_json_operation(
		method: &str,
		library_id: Option<uuid::Uuid>,
		json_payload: serde_json::Value,
		core: &Arc<crate::Core>,
	) -> Result<serde_json::Value, String> {
		execute_json_operation_with_context(
			method,
			library_id,
			json_payload,
			&core.context,
			crate::infra::api::Caller::Local,
			None,
		)
		.await
	}

	/// Check if an event should be forwarded to a connection based on filters
	fn should_forward_event(
		event: &Event,
		event_types: &[String],
		filter: &Option<EventFilter>,
	) -> bool {
		// If event_types is empty, forward all events
		// Otherwise, treat event_types as an INCLUSION list (only forward these)
		if !event_types.is_empty() {
			let event_type = event.variant_name();

			if !event_types.contains(&event_type.to_string()) {
				return false;
			}
		}

		// Refresh speaks for every resource and path, so no filter narrows it.
		if matches!(event, Event::Refresh) {
			return true;
		}

		// Apply additional filters if specified
		if let Some(filter) = filter {
			// Filter by resource type
			if let Some(filter_resource_type) = &filter.resource_type {
				if let Some(event_resource_type) = event.resource_type() {
					if event_resource_type != filter_resource_type {
						return false;
					}
				} else {
					return false;
				}
			}

			// Filter by path scope (for resource events)
			if let Some(path_scope) = &filter.path_scope {
				let include_descendants = filter.include_descendants.unwrap_or(false);
				if !event.affects_path(path_scope, include_descendants) {
					return false;
				}
			}

			match event {
				Event::JobProgress { job_id, .. }
				| Event::JobStarted { job_id, .. }
				| Event::JobCompleted { job_id, .. }
				| Event::JobFailed { job_id, .. }
				| Event::JobCancelled { job_id, .. } => {
					if let Some(filter_job_id) = &filter.job_id {
						return job_id == filter_job_id;
					}
				}
				Event::LibraryCreated { id, .. }
				| Event::LibraryOpened { id, .. }
				| Event::LibraryClosed { id, .. } => {
					if let Some(filter_library_id) = &filter.library_id {
						return id == filter_library_id;
					}
				}
				_ => {}
			}
		}

		true
	}

	/// Handle individual client connection concurrently
	async fn handle_connection(
		stream: tokio::net::TcpStream,
		core: Arc<Core>,
		shutdown_tx: mpsc::Sender<()>,
		connections: Arc<RwLock<HashMap<Uuid, Connection>>>,
		connection_count: Arc<AtomicUsize>,
		event_buffer: Arc<EventBuffer>,
		secret: Arc<auth::RpcSecret>,
	) -> Result<(), String> {
		let connection_id = Uuid::new_v4();
		let (reader, mut writer) = stream.into_split();
		let mut buf_reader = BufReader::new(reader);
		let mut line = String::new();

		let authenticated = tokio::time::timeout(AUTH_TIMEOUT, async {
			(&mut buf_reader)
				.take(auth::MAX_AUTH_LINE)
				.read_line(&mut line)
				.await
		})
		.await;
		let presented = matches!(authenticated, Ok(Ok(_)))
			.then(|| secret.authenticate(&line))
			.flatten();
		let client: Result<Option<crate::ops::clients::ClientIdentity>, ()> = match presented {
			Some(auth::Authenticated {
				client_credential: Some(credential),
			}) => {
				let known = if crate::ops::clients::enabled(&core.context).await {
					crate::ops::clients::store::authenticate(&core.context, &credential).await
				} else {
					None
				};
				// An unknown, revoked or disabled credential gets the same
				// refusal as a wrong secret, so a caller learns nothing more.
				known.map(Some).ok_or(())
			}
			Some(_) => Ok(None),
			None => Err(()),
		};
		let Ok(client) = client else {
			connection_count.fetch_sub(1, Ordering::Relaxed);
			tracing::warn!("Refused an RPC connection that did not present the daemon's secret or a live client credential");
			let refusal = DaemonResponse::Error(DaemonError::SecurityError(
				"missing or wrong RPC secret or client credential: send the contents of rpc.secret from the daemon's data directory as the first line".into(),
			));
			if let Ok(json) = serde_json::to_string(&refusal) {
				let _ = writer.write_all((json + "\n").as_bytes()).await;
				let _ = writer.flush().await;
			}
			return Ok(());
		};
		line.clear();

		// Channel for sending events/logs to this connection
		let (response_tx, mut response_rx) = mpsc::unbounded_channel::<DaemonResponse>();

		loop {
			tokio::select! {
				// Handle incoming requests from client
				result = buf_reader.read_line(&mut line) => {
					match result {
						Ok(0) => {
							// EOF - client closed connection
							break;
						}
						Ok(_) => {
							// Parse request
							match serde_json::from_str::<DaemonRequest>(&line.trim()) {
								Ok(request) => {
									let response = Self::process_request(
										request,
										&core,
										&shutdown_tx,
										&connections,
										connection_id,
										&response_tx,
										&event_buffer,
										&client,
									).await;

									// What to do with the connection once the answer is
									// out, read before encoding takes the response.
									let close_after = match &response {
										DaemonResponse::Subscribed | DaemonResponse::LogsSubscribed => {
											// Keep connection open for streaming
											false
										}
										DaemonResponse::Unsubscribed | DaemonResponse::LogsUnsubscribed => {
											// Close connection after unsubscribe
											true
										}
										DaemonResponse::Event(_) | DaemonResponse::LogMessage(_) => {
											// This shouldn't happen in request processing
											false
										}
										_ => {
											// Regular request-response, close connection
											true
										}
									};

									// Send response
									let response_line = match encode_line(response).await {
										Ok(line) => line,
										Err(e) => {
											// Leave through the cleanup below: the socket closes and
											// the client sees EOF.
											tracing::error!(error = %e, "Failed to encode a response");
											break;
										}
									};

									if let Err(_) = writer.write_all(&response_line).await {
										break; // Connection closed
									}
									// Flush to ensure response is sent immediately
									if let Err(_) = writer.flush().await {
										break; // Connection closed
									}

									if close_after {
										break;
									}
								}
								Err(e) => {
									// A malformed line can carry a token, a password or a file's
									// contents, and serde's message quotes values it rejects, so
									// only the shape of the failure reaches the log.
									tracing::error!(
										kind = ?e.classify(),
										line = e.line(),
										column = e.column(),
										bytes = line.len(),
										"Failed to parse daemon request"
									);
									// Send error response
									let error_response = DaemonResponse::Error(DaemonError::SerializationError(e.to_string()));
									let response_json = serde_json::to_string(&error_response)
										.map_err(|e| DaemonError::SerializationError(e.to_string()).to_string())?;
									if let Err(_) = writer.write_all((response_json + "\n").as_bytes()).await {
										break; // Connection closed
									}
									break; // Close connection after error
								}
							}
							line.clear();
						}
						Err(_) => break, // Connection error
					}
				}

				// Handle outgoing responses (events/logs) to client
				Some(response) = response_rx.recv() => {
					// Streams carry events and logs; an error on one, such as a
					// revoked client, ends it.
					let ends_stream = matches!(response, DaemonResponse::Error(_));
					let response_line = match encode_line(response).await {
						Ok(line) => line,
						Err(e) => {
							// Leave through the cleanup below: the socket closes and
							// the client sees EOF.
							tracing::error!(error = %e, "Failed to encode a stream message");
							break;
						}
					};

					if let Err(_) = writer.write_all(&response_line).await {
						break; // Connection closed
					}
					if let Err(_) = writer.flush().await {
						break; // Connection closed
					}
					if ends_stream {
						break;
					}
				}
			}
		}

		// Clean up connection
		connections.write().await.remove(&connection_id);

		// Decrement connection counter
		connection_count.fetch_sub(1, Ordering::Relaxed);

		Ok(())
	}

	/// Process a parsed daemon request
	async fn process_request(
		request: DaemonRequest,
		core: &Arc<Core>,
		shutdown_tx: &mpsc::Sender<()>,
		connections: &Arc<RwLock<HashMap<Uuid, Connection>>>,
		connection_id: Uuid,
		response_tx: &mpsc::UnboundedSender<DaemonResponse>,
		event_buffer: &Arc<EventBuffer>,
		client: &Option<crate::ops::clients::ClientIdentity>,
	) -> DaemonResponse {
		if let Some(client) = client {
			if let Some(refusal) = client_request_refusal(&request) {
				tracing::warn!(client = %client.id, "{refusal}");
				return DaemonResponse::Error(DaemonError::SecurityError(format!(
					"forbidden: {refusal}"
				)));
			}
		}
		match request {
			DaemonRequest::Ping => DaemonResponse::Pong,

			DaemonRequest::Action {
				method,
				library_id,
				payload,
				device,
			} => {
				match execute_targeted_operation(device, &method, library_id, payload, core, client)
					.await
				{
					Ok(json_result) => DaemonResponse::JsonOk(json_result),
					Err(e) => DaemonResponse::Error(DaemonError::OperationFailed(
						crate::common::redact::redact_secrets(&e).into_owned(),
					)),
				}
			}

			DaemonRequest::Query {
				method,
				library_id,
				payload,
				device,
			} => {
				match execute_targeted_operation(device, &method, library_id, payload, core, client)
					.await
				{
					Ok(json_result) => DaemonResponse::JsonOk(json_result),
					Err(e) => DaemonResponse::Error(DaemonError::OperationFailed(
						crate::common::redact::redact_secrets(&e).into_owned(),
					)),
				}
			}

			DaemonRequest::Subscribe {
				event_types,
				filter,
			} => {
				// Step 1: Get buffered events BEFORE registering connection
				// This prevents race between replay and live events
				let client_id = client.as_ref().map(|client| client.id);
				let matching_events: Vec<_> = event_buffer
					.get_matching_events(&event_types, &filter)
					.await
					.into_iter()
					.filter(|event| client_may_see(event, client_id))
					.collect();

				// Step 2: Register connection for event streaming (starts receiving live events)
				let connection = Connection {
					id: connection_id,
					response_tx: response_tx.clone(),
					event_types: event_types.clone(),
					filter: filter.clone(),
					log_filter: None,
					client: client_id,
				};

				connections.write().await.insert(connection_id, connection);

				// Step 3: Send buffered events in chronological order
				// This ensures no gaps between buffered and live events
				for event in matching_events {
					let _ = response_tx.send(DaemonResponse::Event((*event).clone()));
				}

				DaemonResponse::Subscribed
			}

			DaemonRequest::Unsubscribe => {
				// Remove connection from event streaming
				connections.write().await.remove(&connection_id);
				DaemonResponse::Unsubscribed
			}

			DaemonRequest::SubscribeLogs { filter, device } => {
				// A device-targeted subscription streams the paired device's
				// log bus through this connection instead of the local one.
				if let Some(target) = device {
					let device_id = match resolve_paired_device(&target, core).await {
						Ok(Some(id)) => Some(id),
						Ok(None) => None, // The target is this device.
						Err(e) => {
							return DaemonResponse::Error(DaemonError::OperationFailed(
								crate::common::redact::redact_secrets(&e).into_owned(),
							));
						}
					};
					if let Some(device_id) = device_id {
						let context = core.context.clone();
						let tx = response_tx.clone();
						let mut stream =
							match crate::service::network::protocol::remote_ops::subscribe_logs(
								&context, device_id, filter,
							)
							.await
							{
								Ok(stream) => stream,
								Err(e) => {
									return DaemonResponse::Error(DaemonError::OperationFailed(
										format!("remote log subscription failed: {e}"),
									));
								}
							};
						tokio::spawn(async move {
							let error = loop {
								match stream.next().await {
									Ok(log_msg) => {
										if tx.send(DaemonResponse::LogMessage(log_msg)).is_err() {
											return; // Connection closed
										}
									}
									Err(e) => break e.to_string(),
								}
							};
							let _ = tx.send(DaemonResponse::Error(DaemonError::OperationFailed(
								crate::service::network::protocol::remote_ops::forwarded_error(
									&target, "logs", &error,
								),
							)));
						});
						return DaemonResponse::LogsSubscribed;
					}
				}

				// Start log streaming for this connection
				let mut log_subscriber = core.logs.subscribe();
				let tx = response_tx.clone();
				let filter_clone = filter.clone();

				// Spawn task to forward log messages
				tokio::spawn(async move {
					loop {
						let log_msg = match log_subscriber.recv().await {
							Ok(log_msg) => log_msg,
							// A follower that fell behind misses lines, not the rest of the stream.
							Err(broadcast::error::RecvError::Lagged(_)) => continue,
							Err(broadcast::error::RecvError::Closed) => break,
						};
						if filter_clone.as_ref().is_some_and(|f| !f.matches(&log_msg)) {
							continue;
						}

						// Send log message to client
						if tx.send(DaemonResponse::LogMessage(log_msg)).is_err() {
							break; // Connection closed
						}
					}
				});

				DaemonResponse::LogsSubscribed
			}

			DaemonRequest::UnsubscribeLogs => {
				// Log subscription cleanup happens automatically when connection closes
				DaemonResponse::LogsUnsubscribed
			}

			DaemonRequest::Shutdown => {
				// Signal shutdown to main loop
				let _ = shutdown_tx.send(()).await;
				DaemonResponse::Ok(Vec::new())
			}
		}
	}

	/// Get current connection statistics
	pub fn get_connection_stats(&self) -> (usize, usize) {
		let current = self.connection_count.load(Ordering::Relaxed);
		let max = self.max_connections;
		(current, max)
	}
}

/// One response as the bytes written to the socket: its JSON and the newline
/// that ends the line.
///
/// Encoding is CPU work that grows with the response, and a listing of a
/// million rows takes seconds. Run on a tokio worker it keeps that worker
/// from polling anything else for the whole encode, including tasks that were
/// just woken onto it, such as another client's connection after a lock
/// release (SD-42). The responses that carry a payload are encoded on the
/// blocking pool instead, and the response is dropped there too, because
/// freeing a large JSON tree is also seconds of work. A reply that is a
/// fixed few bytes stays inline: it costs less than the hand-off.
async fn encode_line(response: DaemonResponse) -> Result<Vec<u8>, String> {
	fn encode(response: &DaemonResponse) -> Result<Vec<u8>, String> {
		let mut line = serde_json::to_vec(response)
			.map_err(|e| DaemonError::SerializationError(e.to_string()).to_string())?;
		line.push(b'\n');
		Ok(line)
	}

	match response {
		DaemonResponse::JsonOk(_) | DaemonResponse::Ok(_) | DaemonResponse::Event(_) => {
			tokio::task::spawn_blocking(move || encode(&response))
				.await
				.map_err(|e| DaemonError::SerializationError(e.to_string()).to_string())?
		}
		_ => encode(&response),
	}
}

/// Why a registered client may not send `request`, if it may not.
///
/// Logs and shutdown belong to the owner: daemon logs can carry paths from
/// any library or a paired device, and a client must not stop the daemon.
/// A client also has no long-lived log stream for revocation to close.
fn client_request_refusal(request: &DaemonRequest) -> Option<&'static str> {
	match request {
		DaemonRequest::Shutdown => Some("a registered client cannot shut down the daemon"),
		DaemonRequest::SubscribeLogs { .. } => Some("a registered client cannot read daemon logs"),
		DaemonRequest::Ping
		| DaemonRequest::Action { .. }
		| DaemonRequest::Query { .. }
		| DaemonRequest::Subscribe { .. }
		| DaemonRequest::Unsubscribe
		| DaemonRequest::UnsubscribeLogs => None,
	}
}

/// Whether a connection authenticated as `client` may receive `event`.
///
/// The event bus describes every library, so a client's subscription only
/// carries events about that client and the refetch signal.
fn client_may_see(event: &Event, client: Option<Uuid>) -> bool {
	let Some(client) = client else {
		return true;
	};
	match event {
		Event::Refresh => true,
		Event::ClientRegistered { client_id, .. }
		| Event::ClientConsentRequested { client_id, .. }
		| Event::ClientRevoked { client_id, .. } => *client_id == client,
		_ => false,
	}
}

/// Execute a JSON operation against the registries with only a core context.
/// The daemon socket, embedded hosts, and the remote-ops protocol all funnel
/// through here, so an operation behaves identically however it arrived.
///
/// `client` is the registered client the connection authenticated as.
/// [`crate::ops::clients::gate::admit`] decides first whether it, or a
/// connection with none, may call `method`.
///
/// `caller` says who sent it. Every handler gets a session carrying it, and
/// the handler runs inside [`Caller::scope`] so code with no session, such as
/// a library action's body, attributes its effects to the same caller.
pub async fn execute_json_operation_with_context(
	method: &str,
	library_id: Option<uuid::Uuid>,
	mut json_payload: serde_json::Value,
	context: &Arc<crate::context::CoreContext>,
	caller: crate::infra::api::Caller,
	client: Option<crate::ops::clients::ClientIdentity>,
) -> Result<serde_json::Value, String> {
	crate::ops::clients::gate::admit(method, client.as_ref())?;
	// A client works in the library it registered in unless it names one.
	let library_id = library_id.or(client.as_ref().map(|client| client.library_id));
	tracing::debug!(
		"[RPC Operation]: method={}, library_id={:?}, caller={:?}",
		method,
		library_id,
		caller
	);
	// A peer's paths were renamed before they were checked. Renaming them here
	// would let one past that check.
	if caller == crate::infra::api::Caller::Local {
		if let Some(id) = library_id {
			if let Some(library) = context.get_library(id).await {
				library.name_this_device(&mut json_payload).await;
			}
		}
	}
	let device_id = context
		.device_manager
		.device_id()
		.map_err(|e| e.to_string())?;
	let base_session =
		crate::infra::api::SessionContext::for_caller(device_id, caller).with_client(client);
	caller
		.scope(dispatch_json_operation(
			method,
			library_id,
			json_payload,
			context,
			base_session,
		))
		.await
}

async fn dispatch_json_operation(
	method: &str,
	library_id: Option<uuid::Uuid>,
	json_payload: serde_json::Value,
	context: &Arc<crate::context::CoreContext>,
	base_session: crate::infra::api::SessionContext,
) -> Result<serde_json::Value, String> {
	// Preflight: reads over an action's input, answered for a library
	for handlers in [
		&*crate::infra::wire::registry::LIBRARY_VALIDATES,
		&*crate::infra::wire::registry::LIBRARY_PREVIEWS,
	] {
		if let Some(handler) = handlers.get(method) {
			let library_id =
				library_id.ok_or_else(|| "Library ID required for preflight".to_string())?;
			let session = base_session.clone().with_library(library_id);
			return handler(context.clone(), session, json_payload).await;
		}
	}

	// Try library queries first
	if let Some(handler) = crate::infra::wire::registry::LIBRARY_QUERIES.get(method) {
		let library_id =
			library_id.ok_or_else(|| "Library ID required for library query".to_string())?;
		let session = base_session.with_library(library_id);
		return handler(context.clone(), session, json_payload).await;
	}

	// Try core queries
	if let Some(handler) = crate::infra::wire::registry::CORE_QUERIES.get(method) {
		return handler(context.clone(), base_session, json_payload).await;
	}

	// Try library actions
	if let Some(handler) = crate::infra::wire::registry::LIBRARY_ACTIONS.get(method) {
		let library_id =
			library_id.ok_or_else(|| "Library ID required for library action".to_string())?;
		let session = base_session.with_library(library_id);
		return handler(context.clone(), session, json_payload).await;
	}

	// Try core actions
	if let Some(handler) = crate::infra::wire::registry::CORE_ACTIONS.get(method) {
		return handler(context.clone(), base_session, json_payload).await;
	}

	Err(format!("Unknown method: {}", method))
}

/// Route one operation to the device named in the request envelope.
/// Resolves the target among this device and its paired devices, then
/// executes locally or forwards over the remote-ops protocol.
async fn execute_targeted_operation(
	device: Option<String>,
	method: &str,
	library_id: Option<uuid::Uuid>,
	payload: serde_json::Value,
	core: &Arc<crate::Core>,
	client: &Option<crate::ops::clients::ClientIdentity>,
) -> Result<serde_json::Value, String> {
	let Some(target) = device else {
		return execute_json_operation_with_context(
			method,
			library_id,
			payload,
			&core.context,
			crate::infra::api::Caller::Local,
			client.clone(),
		)
		.await;
	};

	let Some(device_id) = resolve_paired_device(&target, core).await? else {
		return execute_json_operation_with_context(
			method,
			library_id,
			payload,
			&core.context,
			crate::infra::api::Caller::Local,
			client.clone(),
		)
		.await;
	};

	// A client's identity means nothing on another device, so it cannot
	// forward there.
	if let Some(client) = client {
		return Err(format!(
			"forbidden: client {} cannot run operations on another device",
			client.name
		));
	}
	crate::service::network::protocol::remote_ops::call(
		&core.context,
		device_id,
		method,
		library_id,
		payload,
	)
	.await
	.map_err(|e| {
		crate::service::network::protocol::remote_ops::forwarded_error(
			&target,
			method,
			&e.to_string(),
		)
	})
}

/// Resolve a device target by name, slug, or id. `Ok(None)` means the target
/// is this device and the operation belongs on the local path.
async fn resolve_paired_device(
	target: &str,
	core: &Arc<crate::Core>,
) -> Result<Option<Uuid>, String> {
	let local_id = core
		.context
		.device_manager
		.device_id()
		.map_err(|e| e.to_string())?;
	if Uuid::parse_str(target).is_ok_and(|id| id == local_id) {
		return Ok(None);
	}

	let networking = core
		.context
		.networking
		.read()
		.await
		.clone()
		.ok_or_else(|| "networking is not running, cannot target a device".to_string())?;

	let registry = networking.device_registry();
	let registry = registry.read().await;
	let wanted = target.to_lowercase();
	registry
		.get_all_devices()
		.into_iter()
		.find(|(id, state)| {
			if id.to_string() == wanted {
				return true;
			}
			let info = match state {
				crate::service::network::device::DeviceState::Paired { info, .. }
				| crate::service::network::device::DeviceState::Connected { info, .. }
				| crate::service::network::device::DeviceState::Disconnected { info, .. } => info,
				_ => return false,
			};
			info.device_name.to_lowercase() == wanted || info.device_slug.to_lowercase() == wanted
		})
		.map(|(id, _)| Some(id))
		.ok_or_else(|| format!("no paired device named '{target}'"))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::infra::event::EventBus;

	fn deleted(n: u128) -> Event {
		Event::ResourceDeleted {
			resource_type: "file".to_string(),
			resource_id: Uuid::from_u128(n),
		}
	}

	fn next(rx: &mut mpsc::UnboundedReceiver<DaemonResponse>) -> Option<Event> {
		match rx.try_recv() {
			Ok(DaemonResponse::Event(event)) => Some(event),
			_ => None,
		}
	}

	/// The longest pause in a 5 ms ticker that shares the runtime's only
	/// worker with `work`, which is how long `work` kept the worker from
	/// polling anything else.
	async fn worst_stall<F>(work: F) -> (F::Output, std::time::Duration)
	where
		F: std::future::Future + Send + 'static,
		F::Output: Send + 'static,
	{
		use std::time::{Duration, Instant};

		let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
		let worst = Arc::new(AtomicUsize::new(0));
		let ticker = {
			let (stop, worst) = (stop.clone(), worst.clone());
			tokio::spawn(async move {
				let mut last = Instant::now();
				while !stop.load(Ordering::Relaxed) {
					tokio::time::sleep(Duration::from_millis(5)).await;
					let now = Instant::now();
					worst.fetch_max((now - last).as_micros() as usize, Ordering::Relaxed);
					last = now;
				}
			})
		};
		tokio::time::sleep(Duration::from_millis(50)).await;
		// Spawned, because the test body itself runs outside the worker.
		let output = tokio::spawn(work).await.unwrap();
		stop.store(true, Ordering::Relaxed);
		ticker.await.unwrap();
		(
			output,
			Duration::from_micros(worst.load(Ordering::Relaxed) as u64),
		)
	}

	/// A response of 300k rows, the size where encoding takes seconds.
	fn large_response() -> DaemonResponse {
		let rows: Vec<serde_json::Value> = (0..300_000u64)
			.map(|id| {
				serde_json::json!({
					"id": id,
					"name": format!("file_{id:07}.txt"),
					"path": format!("/Volumes/Data/bench/file_{id:07}.txt"),
					"size": id * 7,
					"tags": [format!("t{}", id % 17), format!("u{}", id % 5)],
				})
			})
			.collect();
		DaemonResponse::JsonOk(serde_json::Value::Array(rows))
	}

	#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
	async fn encoding_a_large_response_leaves_the_worker_free() {
		// Encoding where the connection task used to do it keeps the only
		// worker busy for the whole encode. That is the yardstick: how long
		// the stall is on this machine.
		let (response, offloaded) = (large_response(), large_response());
		let (inline, inline_stall) = worst_stall(async move {
			let mut line = serde_json::to_vec(&response).unwrap();
			line.push(b'\n');
			drop(response);
			line
		})
		.await;
		assert!(
			inline_stall >= std::time::Duration::from_millis(300),
			"the response encodes in {inline_stall:?}, too fast to show a stall; raise the row count"
		);

		let (line, stall) = worst_stall(async move { encode_line(offloaded).await.unwrap() }).await;
		eprintln!("encode held the worker {inline_stall:?} inline, {stall:?} through encode_line");

		assert_eq!(line, inline, "the bytes on the wire do not change");
		assert_eq!(line.last(), Some(&b'\n'));
		let allowed = (inline_stall / 4).max(std::time::Duration::from_millis(100));
		assert!(
			stall <= allowed,
			"encode_line kept the worker for {stall:?}, inline encoding {inline_stall:?}; at most {allowed:?} is allowed"
		);
	}

	/// A message that cannot be encoded must end the connection through the
	/// normal cleanup, not leave its slot counted (SD-49).
	#[cfg(unix)]
	#[tokio::test]
	async fn an_encode_failure_still_releases_the_connection() {
		use std::os::unix::ffi::OsStringExt;
		use tokio::io::AsyncReadExt;

		let temp = tempfile::TempDir::new().unwrap();
		let data_dir = temp.path().join("core");
		let core = Arc::new(Core::new(data_dir.clone()).await.unwrap());
		let secret = auth::issue(&data_dir).unwrap();
		let secret_text = auth::read(&data_dir).await.unwrap();

		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let mut client = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
			.await
			.unwrap();
		let (stream, _) = listener.accept().await.unwrap();

		let connections = Arc::new(RwLock::new(HashMap::new()));
		// The accept loop counts a connection before it hands it over.
		let connection_count = Arc::new(AtomicUsize::new(1));
		let (shutdown_tx, _shutdown_rx) = mpsc::channel(1);
		let handler = tokio::spawn(RpcServer::handle_connection(
			stream,
			core,
			shutdown_tx,
			connections.clone(),
			connection_count.clone(),
			Arc::new(EventBuffer::new()),
			Arc::new(secret),
		));

		let request = r#"{"Subscribe":{"event_types":[],"filter":null}}"#;
		client
			.write_all((auth::auth_line(&secret_text) + request + "\n").as_bytes())
			.await
			.unwrap();
		let mut reader = BufReader::new(client);
		let mut ack = String::new();
		reader.read_line(&mut ack).await.unwrap();
		assert_eq!(ack.trim(), "\"Subscribed\"");
		assert_eq!(connections.read().await.len(), 1);

		// A path that is not UTF-8 cannot be serialized.
		let unencodable = Event::LibraryOpened {
			id: Uuid::nil(),
			name: "x".into(),
			path: std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![0x66, 0xff, 0x6f])),
		};
		assert!(serde_json::to_vec(&unencodable).is_err());
		let tx = connections
			.read()
			.await
			.values()
			.next()
			.unwrap()
			.response_tx
			.clone();
		tx.send(DaemonResponse::Event(unencodable)).unwrap();

		// The client sees EOF and the slot is released.
		let mut rest = Vec::new();
		tokio::time::timeout(
			std::time::Duration::from_secs(5),
			reader.read_to_end(&mut rest),
		)
		.await
		.expect("the connection stayed open")
		.unwrap();
		assert!(rest.is_empty());
		tokio::time::timeout(std::time::Duration::from_secs(5), handler)
			.await
			.expect("the handler did not return")
			.unwrap()
			.unwrap();
		assert_eq!(connection_count.load(Ordering::Relaxed), 0);
		assert!(connections.read().await.is_empty());
	}

	#[tokio::test]
	async fn small_responses_encode_to_one_line_each() {
		for (response, expected) in [
			(DaemonResponse::Pong, "\"Pong\"\n"),
			(DaemonResponse::Subscribed, "\"Subscribed\"\n"),
			(
				DaemonResponse::JsonOk(serde_json::json!({"a": 1})),
				"{\"JsonOk\":{\"a\":1}}\n",
			),
			(
				DaemonResponse::Event(deleted(7)),
				&format!(
					"{{\"Event\":{}}}\n",
					serde_json::to_string(&deleted(7)).unwrap()
				),
			),
		] {
			assert_eq!(encode_line(response).await.unwrap(), expected.as_bytes());
		}
	}

	#[test]
	fn refresh_reaches_a_folder_scoped_subscription() {
		let filter = Some(EventFilter {
			library_id: None,
			job_id: None,
			device_id: None,
			resource_type: Some("file".to_string()),
			path_scope: Some(crate::domain::SdPath::Physical {
				device_slug: "local".to_string(),
				path: "/a".into(),
			}),
			include_descendants: Some(false),
		});
		let event_types = vec!["ResourceDeleted".to_string(), "Refresh".to_string()];

		assert!(RpcServer::should_forward_event(
			&Event::Refresh,
			&event_types,
			&filter
		));
		assert!(!RpcServer::should_forward_event(
			&Event::Refresh,
			&["ResourceDeleted".to_string()],
			&filter
		));
	}

	#[tokio::test]
	async fn a_lagged_broadcaster_keeps_forwarding_and_asks_clients_to_refetch() {
		let bus = EventBus::new(2);
		let subscriber = bus.subscribe();
		let (response_tx, mut response_rx) = mpsc::unbounded_channel();
		let connections = Arc::new(RwLock::new(HashMap::from([(
			Uuid::nil(),
			Connection {
				id: Uuid::nil(),
				response_tx,
				event_types: vec!["ResourceDeleted".to_string(), "Refresh".to_string()],
				filter: None,
				log_filter: None,
				client: None,
			},
		)])));

		// More than the bus holds, before the broadcaster reads any of it.
		for n in 0..5 {
			bus.emit(deleted(n));
		}
		let broadcaster = tokio::spawn(RpcServer::forward_events(
			subscriber,
			connections,
			Arc::new(EventBuffer::new()),
		));
		tokio::time::sleep(std::time::Duration::from_millis(50)).await;

		assert!(matches!(next(&mut response_rx), Some(Event::Refresh)));
		for n in 3..5 {
			assert!(matches!(
				next(&mut response_rx),
				Some(Event::ResourceDeleted { resource_id, .. }) if resource_id == Uuid::from_u128(n)
			));
		}

		bus.emit(deleted(99));
		tokio::time::sleep(std::time::Duration::from_millis(50)).await;
		assert!(matches!(
			next(&mut response_rx),
			Some(Event::ResourceDeleted { resource_id, .. }) if resource_id == Uuid::from_u128(99)
		));

		drop(bus);
		broadcaster.await.unwrap();
	}

	#[tokio::test]
	async fn revoking_a_client_ends_its_streams_only() {
		let bus = EventBus::new(16);
		let subscriber = bus.subscribe();
		let revoked = Uuid::from_u128(1);
		let (revoked_tx, mut revoked_rx) = mpsc::unbounded_channel();
		let (other_tx, mut other_rx) = mpsc::unbounded_channel();
		let connection = |id: u128, response_tx, client| Connection {
			id: Uuid::from_u128(id),
			response_tx,
			event_types: Vec::new(),
			filter: None,
			log_filter: None,
			client,
		};
		let connections = Arc::new(RwLock::new(HashMap::from([
			(
				Uuid::from_u128(10),
				connection(10, revoked_tx, Some(revoked)),
			),
			(Uuid::from_u128(11), connection(11, other_tx, None)),
		])));
		let broadcaster = tokio::spawn(RpcServer::forward_events(
			subscriber,
			connections.clone(),
			Arc::new(EventBuffer::new()),
		));

		bus.emit(Event::ClientRevoked {
			library_id: Uuid::nil(),
			client_id: revoked,
		});
		tokio::time::sleep(std::time::Duration::from_millis(50)).await;

		assert!(matches!(
			revoked_rx.try_recv(),
			Ok(DaemonResponse::Error(DaemonError::SecurityError(_)))
		));
		assert!(!connections.read().await.contains_key(&Uuid::from_u128(10)));
		assert!(connections.read().await.contains_key(&Uuid::from_u128(11)));
		assert!(matches!(
			other_rx.try_recv(),
			Ok(DaemonResponse::Event(Event::ClientRevoked { .. }))
		));

		drop(bus);
		broadcaster.await.unwrap();
	}

	#[test]
	fn a_client_streams_only_its_own_events_and_never_logs() {
		let (mine, theirs) = (Uuid::from_u128(1), Uuid::from_u128(2));
		let revoked = |client_id| Event::ClientRevoked {
			library_id: Uuid::nil(),
			client_id,
		};
		assert!(client_may_see(&revoked(mine), Some(mine)));
		assert!(!client_may_see(&revoked(theirs), Some(mine)));
		assert!(client_may_see(&Event::Refresh, Some(mine)));
		assert!(!client_may_see(&Event::CoreStarted, Some(mine)));
		assert!(client_may_see(&revoked(theirs), None));

		let logs = DaemonRequest::SubscribeLogs {
			filter: None,
			device: None,
		};
		assert!(client_request_refusal(&logs).is_some());
		assert!(client_request_refusal(&DaemonRequest::Shutdown).is_some());
		assert!(client_request_refusal(&DaemonRequest::Ping).is_none());
	}
}
