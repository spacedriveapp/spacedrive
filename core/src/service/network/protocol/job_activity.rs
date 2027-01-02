//! Job activity protocol for sharing job status across devices

use super::{ProtocolEvent, ProtocolHandler};
use crate::context::CoreContext;
use crate::service::network::protocol::peer_paths::Shown;
use crate::{
	infra::{
		event::{Event, EventBus},
		job::{generic_progress::GenericProgress, output::JobOutput, types::JobStatus},
	},
	service::network::{
		device::DeviceRegistry,
		utils::{self, get_or_create_connection},
		NetworkingError, Result,
	},
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use iroh::{endpoint::Connection, Endpoint, EndpointId};
use serde::{Deserialize, Serialize};
use std::{
	collections::HashMap,
	sync::Arc,
	time::{Duration, Instant},
};
use tokio::{
	io::AsyncWriteExt,
	sync::{broadcast, Mutex, RwLock},
};
use tracing::{debug, error, info, warn};
use uuid::Uuid;

pub use super::super::core::JOB_ACTIVITY_ALPN;

/// Largest request a subscriber may send. `Subscribe` carries one optional
/// UUID and encodes to well under 100 bytes.
const MAX_REQUEST_SIZE: usize = 4 * 1024;

/// Largest event either side handles. Most take under a few KiB; a completed
/// merge or archive lists an outcome per file. An event past this is sent
/// without those details.
pub const MAX_EVENT_SIZE: usize = 16 * 1024 * 1024;

/// Messages exchanged in the job activity protocol
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum JobActivityMessage {
	/// Subscribe to job events from this device
	Subscribe {
		/// Optional: filter by library_id
		library_id: Option<Uuid>,
	},

	/// Unsubscribe from job events
	Unsubscribe,

	/// Job event notification (one-way broadcast)
	JobEvent {
		/// ID of the library this job belongs to
		library_id: Uuid,

		/// Device ID that's running the job
		device_id: Uuid,

		/// Event payload
		event: RemoteJobEvent,
	},
}

/// Remote job events that can be broadcast to other devices
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RemoteJobEvent {
	JobQueued {
		job_id: String,
		job_type: String,
		timestamp: DateTime<Utc>,
	},
	JobStarted {
		job_id: String,
		job_type: String,
		timestamp: DateTime<Utc>,
	},
	JobProgress {
		job_id: String,
		job_type: String,
		progress: f64,
		message: Option<String>,
		generic_progress: Option<GenericProgress>,
		timestamp: DateTime<Utc>,
	},
	JobCompleted {
		job_id: String,
		job_type: String,
		output: JobOutput,
		timestamp: DateTime<Utc>,
	},
	JobFailed {
		job_id: String,
		job_type: String,
		error: String,
		timestamp: DateTime<Utc>,
	},
	JobCancelled {
		job_id: String,
		job_type: String,
		timestamp: DateTime<Utc>,
	},
	JobPaused {
		job_id: String,
		timestamp: DateTime<Utc>,
	},
	JobResumed {
		job_id: String,
		timestamp: DateTime<Utc>,
	},
}

/// Subscription information for a remote device
struct Subscription {
	node_id: EndpointId,
	event_tx: tokio::sync::mpsc::UnboundedSender<JobActivityMessage>,
	library_filter: Option<Uuid>,
	last_activity: DateTime<Utc>,
}

/// Progress throttle to limit network traffic
struct ProgressThrottle {
	last_sent: HashMap<String, Instant>,
	min_interval: Duration,
}

impl ProgressThrottle {
	fn new(min_interval: Duration) -> Self {
		Self {
			last_sent: HashMap::new(),
			min_interval,
		}
	}

	fn should_send(&mut self, job_id: &str) -> bool {
		let now = Instant::now();

		if let Some(last) = self.last_sent.get(job_id) {
			if now.duration_since(*last) < self.min_interval {
				return false;
			}
		}

		self.last_sent.insert(job_id.to_string(), now);
		true
	}

	fn cleanup(&mut self, job_id: &str) {
		self.last_sent.remove(job_id);
	}
}

/// Protocol handler for job activity sharing
pub struct JobActivityProtocolHandler {
	/// Event bus for subscribing to job events
	event_bus: Arc<EventBus>,

	/// Device registry for node_id → device_id mapping
	device_registry: Arc<RwLock<DeviceRegistry>>,

	/// Endpoint for creating connections
	endpoint: Option<Endpoint>,

	/// Active subscriptions: device_id → subscription info
	subscriptions: Arc<RwLock<HashMap<Uuid, Subscription>>>,

	/// Cached connections (shared with NetworkingService)
	connections: Arc<RwLock<HashMap<(EndpointId, Vec<u8>), Connection>>>,

	/// Local device ID
	device_id: Uuid,

	/// Library ID for filtering (optional)
	library_id: Option<Uuid>,

	/// Progress throttle for network efficiency
	throttle: Arc<Mutex<ProgressThrottle>>,

	/// The core whose own folders a job's details must not name.
	context: Arc<std::sync::OnceLock<std::sync::Weak<CoreContext>>>,
}

impl JobActivityProtocolHandler {
	/// Create a new job activity protocol handler
	pub fn new(
		event_bus: Arc<EventBus>,
		device_registry: Arc<RwLock<DeviceRegistry>>,
		endpoint: Option<Endpoint>,
		connections: Arc<RwLock<HashMap<(EndpointId, Vec<u8>), Connection>>>,
		device_id: Uuid,
		library_id: Option<Uuid>,
	) -> Self {
		let handler = Self {
			event_bus,
			device_registry,
			endpoint,
			subscriptions: Arc::new(RwLock::new(HashMap::new())),
			connections,
			device_id,
			library_id,
			throttle: Arc::new(Mutex::new(ProgressThrottle::new(Duration::from_millis(
				500,
			)))),
			context: Arc::default(),
		};

		// Start listening to event bus for job events
		handler.start_event_listener();

		handler
	}

	/// Keep the names of `context`'s own folders out of what is sent.
	pub fn shown_by(self, context: &Arc<CoreContext>) -> Self {
		// Set once, by whoever built the handler.
		let _ = self.context.set(Arc::downgrade(context));
		self
	}

	/// Start listening to the event bus and broadcasting job events
	fn start_event_listener(&self) {
		let event_bus = self.event_bus.clone();
		let subscriptions = self.subscriptions.clone();
		let device_id = self.device_id;
		let library_id = self.library_id;
		let throttle = self.throttle.clone();
		let context = self.context.clone();

		tokio::spawn(async move {
			let mut subscriber = event_bus.subscribe();

			loop {
				match subscriber.recv().await {
					Ok(event) => {
						// Only broadcast job events
						if !Self::is_job_event(&event) {
							continue;
						}

						// Convert to remote job event
						let remote_event =
							match Self::convert_event(&event, &mut *throttle.lock().await) {
								Some(e) => e,
								None => continue,
							};

						let remote_event = match context.get() {
							Some(context) => match context.upgrade() {
								Some(context) => {
									let shown = Shown::of(&context).await;
									Self::shown(&shown, remote_event)
								}
								None => break,
							},
							None => remote_event,
						};

						// Broadcast to all subscribed devices
						let message = JobActivityMessage::JobEvent {
							library_id: library_id.unwrap_or_default(),
							device_id,
							event: remote_event.clone(),
						};

						Self::broadcast_to_subscribers(subscriptions.clone(), library_id, message)
							.await;

						// Cleanup throttle for completed/failed/cancelled jobs
						if matches!(
							remote_event,
							RemoteJobEvent::JobCompleted { .. }
								| RemoteJobEvent::JobFailed { .. }
								| RemoteJobEvent::JobCancelled { .. }
						) {
							if let RemoteJobEvent::JobCompleted { job_id, .. }
							| RemoteJobEvent::JobFailed { job_id, .. }
							| RemoteJobEvent::JobCancelled { job_id, .. } = remote_event
							{
								throttle.lock().await.cleanup(&job_id);
							}
						}
					}
					Err(e) => {
						error!("Job activity event listener error: {}", e);
						break;
					}
				}
			}
		});
	}

	/// Check if an event is a job event
	fn is_job_event(event: &Event) -> bool {
		matches!(
			event,
			Event::JobQueued { .. }
				| Event::JobStarted { .. }
				| Event::JobProgress { .. }
				| Event::JobCompleted { .. }
				| Event::JobFailed { .. }
				| Event::JobCancelled { .. }
				| Event::JobPaused { .. }
				| Event::JobResumed { .. }
		)
	}

	/// Convert a local Event to a RemoteJobEvent with throttling
	fn convert_event(event: &Event, throttle: &mut ProgressThrottle) -> Option<RemoteJobEvent> {
		match event {
			Event::JobQueued {
				job_id, job_type, ..
			} => Some(RemoteJobEvent::JobQueued {
				job_id: job_id.clone(),
				job_type: job_type.clone(),
				timestamp: Utc::now(),
			}),
			Event::JobStarted {
				job_id, job_type, ..
			} => Some(RemoteJobEvent::JobStarted {
				job_id: job_id.clone(),
				job_type: job_type.clone(),
				timestamp: Utc::now(),
			}),
			Event::JobProgress {
				job_id,
				job_type,
				progress,
				message,
				generic_progress,
				..
			} => {
				// Apply throttling for progress events
				if !throttle.should_send(job_id) {
					return None;
				}

				Some(RemoteJobEvent::JobProgress {
					job_id: job_id.clone(),
					job_type: job_type.clone(),
					progress: *progress,
					message: message.clone(),
					generic_progress: generic_progress.clone(),
					timestamp: Utc::now(),
				})
			}
			Event::JobCompleted {
				job_id,
				job_type,
				output,
				..
			} => Some(RemoteJobEvent::JobCompleted {
				job_id: job_id.clone(),
				job_type: job_type.clone(),
				output: output.clone(),
				timestamp: Utc::now(),
			}),
			Event::JobFailed {
				job_id,
				job_type,
				error,
				..
			} => Some(RemoteJobEvent::JobFailed {
				job_id: job_id.clone(),
				job_type: job_type.clone(),
				error: error.clone(),
				timestamp: Utc::now(),
			}),
			Event::JobCancelled {
				job_id, job_type, ..
			} => Some(RemoteJobEvent::JobCancelled {
				job_id: job_id.clone(),
				job_type: job_type.clone(),
				timestamp: Utc::now(),
			}),
			Event::JobPaused { job_id, .. } => Some(RemoteJobEvent::JobPaused {
				job_id: job_id.clone(),
				timestamp: Utc::now(),
			}),
			Event::JobResumed { job_id, .. } => Some(RemoteJobEvent::JobResumed {
				job_id: job_id.clone(),
				timestamp: Utc::now(),
			}),
			_ => None,
		}
	}

	/// The event as a paired device is shown it: without the details that
	/// name Spacedrive's own folders or what is in them.
	fn shown(shown: &Shown, mut event: RemoteJobEvent) -> RemoteJobEvent {
		let names = |value: &dyn Fn() -> serde_json::Result<String>| {
			value().map_or(true, |text| shown.mentions(&text))
		};
		match &mut event {
			RemoteJobEvent::JobProgress {
				message,
				generic_progress,
				..
			} => {
				if message.as_deref().is_some_and(|m| shown.mentions(m)) {
					*message = None;
				}
				let closed = generic_progress.as_ref().is_some_and(|progress| {
					let current = progress.current_path.as_ref();
					names(&|| serde_json::to_string(progress))
						|| current
							.and_then(|path| path.as_local_path())
							.is_some_and(|path| shown.hides(path, path.is_dir()))
				});
				if closed {
					*generic_progress = None;
				}
			}
			RemoteJobEvent::JobCompleted { output, .. } => {
				if names(&|| serde_json::to_string(output)) {
					*output = JobOutput::Success;
				}
			}
			RemoteJobEvent::JobFailed { error, .. } => {
				if shown.mentions(error) {
					*error = "the job failed; see the device it ran on".to_string();
				}
			}
			_ => {}
		}
		event
	}

	/// Broadcast a message to all subscribed devices
	async fn broadcast_to_subscribers(
		subscriptions: Arc<RwLock<HashMap<Uuid, Subscription>>>,
		library_filter: Option<Uuid>,
		message: JobActivityMessage,
	) {
		let subs = subscriptions.read().await;

		for (device_id, subscription) in subs.iter() {
			// Apply library filter if subscription has one
			if let (Some(sub_lib), JobActivityMessage::JobEvent { library_id, .. }) =
				(subscription.library_filter, &message)
			{
				if sub_lib != *library_id {
					continue;
				}
			}

			// Send to the channel (will be sent over stream by handle_stream)
			if subscription.event_tx.send(message.clone()).is_err() {
				debug!("Failed to send to device {} (channel closed)", device_id);
			}
		}
	}

	/// Encode an event to fit `max` bytes, leaving out its details if it must.
	/// The subscriber still learns how the job ended.
	fn encode_event(
		message: &JobActivityMessage,
		max: usize,
	) -> std::result::Result<Vec<u8>, rmp_serde::encode::Error> {
		// Named encoding: JobOutput is adjacently tagged, and serde's
		// tagged enums only deserialize from self-describing maps. The
		// compact array encoding sends completion events the receiver
		// cannot read.
		let data = rmp_serde::to_vec_named(message)?;
		if data.len() <= max {
			return Ok(data);
		}
		warn!(
			"Job event of {} bytes exceeds the limit of {} bytes, sending it without details",
			data.len(),
			max
		);
		let mut brief = message.clone();
		if let JobActivityMessage::JobEvent { event, .. } = &mut brief {
			match event {
				RemoteJobEvent::JobProgress {
					message,
					generic_progress,
					..
				} => {
					*message = None;
					*generic_progress = None;
				}
				RemoteJobEvent::JobCompleted { output, .. } => *output = JobOutput::Success,
				RemoteJobEvent::JobFailed { error, .. } => {
					*error = error.chars().take(1024).collect()
				}
				_ => {}
			}
		}
		rmp_serde::to_vec_named(&brief)
	}

	/// Handle device disconnection
	pub async fn handle_device_disconnect(&self, device_id: Uuid) {
		let mut subs = self.subscriptions.write().await;
		if subs.remove(&device_id).is_some() {
			info!("Removed subscription for device {}", device_id);
		}
	}
}

#[async_trait]
impl ProtocolHandler for JobActivityProtocolHandler {
	fn protocol_name(&self) -> &str {
		"job_activity"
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
		// Only paired devices may subscribe. Returning drops both halves, which
		// closes the stream before anything on it has been read.
		let lease = {
			let registry = self.device_registry.read().await;
			registry.lease_for_node(remote_node_id)
		};
		let Some(lease) = lease else {
			warn!(
				"Job activity refused: node {} is not a paired device",
				remote_node_id
			);
			return;
		};
		let device_id = lease.device_id();
		let mut send = lease.guard(send);
		let mut recv = lease.guard(recv);

		// Create channel for receiving events to send
		let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();

		// Read length-prefixed message to get subscription request
		let msg_buf = match utils::framing::read_message(&mut recv, MAX_REQUEST_SIZE).await {
			Ok(data) => data,
			Err(e) => {
				warn!("Failed to read request from device {}: {}", device_id, e);
				return;
			}
		};

		// Deserialize subscribe message
		let message: JobActivityMessage = match rmp_serde::from_slice(&msg_buf) {
			Ok(m) => m,
			Err(e) => {
				error!("Failed to deserialize: {}", e);
				return;
			}
		};

		let library_filter = match message {
			JobActivityMessage::Subscribe { library_id } => {
				info!(
					"Device {} subscribed (library: {:?})",
					device_id, library_id
				);

				library_id
			}
			_ => {
				error!("Expected Subscribe message");
				return;
			}
		};

		// Store subscription
		let subscription = Subscription {
			node_id: remote_node_id,
			event_tx,
			library_filter,
			last_activity: Utc::now(),
		};

		self.subscriptions
			.write()
			.await
			.insert(device_id, subscription);

		// Loop: receive events from channel and write to stream
		let ended = lease.ended();
		tokio::pin!(ended);
		loop {
			let message = tokio::select! {
				biased;
				_ = &mut ended => break,
				message = event_rx.recv() => match message {
					Some(message) => message,
					None => break,
				},
			};
			let data = match Self::encode_event(&message, MAX_EVENT_SIZE) {
				Ok(d) => d,
				Err(e) => {
					error!("Failed to serialize: {}", e);
					continue;
				}
			};

			// Length-prefixed framing
			let len = (data.len() as u32).to_be_bytes();
			if send.write_all(&len).await.is_err()
				|| send.write_all(&data).await.is_err()
				|| send.flush().await.is_err()
			{
				error!("Failed to send to device {}", device_id);
				break;
			}
		}

		// Clean up on disconnect, unless the device has subscribed again since.
		drop(event_rx);
		let mut subscriptions = self.subscriptions.write().await;
		if subscriptions
			.get(&device_id)
			.is_some_and(|current| current.event_tx.is_closed())
		{
			subscriptions.remove(&device_id);
		}
		drop(subscriptions);
		info!("Device {} unsubscribed (stream closed)", device_id);
	}

	async fn handle_request(&self, _: Uuid, _: Vec<u8>) -> Result<Vec<u8>> {
		Ok(Vec::new())
	}

	async fn handle_response(&self, _: Uuid, _: EndpointId, _: Vec<u8>) -> Result<()> {
		Ok(())
	}

	async fn handle_event(&self, _: ProtocolEvent) -> Result<()> {
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A job's error or progress message that names one of Spacedrive's own
	/// folders reaches a paired device without the name.
	#[test]
	fn job_details_naming_own_folders_are_not_sent() {
		let shown = Shown::none();
		let sent = |event| JobActivityProtocolHandler::shown(&shown, event);
		let failed = |error: &str| RemoteJobEvent::JobFailed {
			job_id: "job".to_string(),
			job_type: "file_copy".to_string(),
			error: error.to_string(),
			timestamp: Utc::now(),
		};
		let progress = |message: &str| RemoteJobEvent::JobProgress {
			job_id: "job".to_string(),
			job_type: "file_copy".to_string(),
			progress: 0.5,
			message: Some(message.to_string()),
			generic_progress: None,
			timestamp: Utc::now(),
		};
		let RemoteJobEvent::JobFailed { error, .. } =
			sent(failed("cannot read /a/Old.sdlibrary/name"))
		else {
			panic!("another event");
		};
		assert!(!error.contains("Old"), "{error}");
		let RemoteJobEvent::JobFailed { error, .. } = sent(failed("disk full")) else {
			panic!("another event");
		};
		assert_eq!(error, "disk full");
		let RemoteJobEvent::JobProgress { message, .. } =
			sent(progress("reading /d/.spacedrive/sources/one"))
		else {
			panic!("another event");
		};
		assert_eq!(message, None);
		let RemoteJobEvent::JobProgress { message, .. } = sent(progress("reading /d/photos"))
		else {
			panic!("another event");
		};
		assert_eq!(message.as_deref(), Some("reading /d/photos"));
	}
	use crate::service::network::utils::framing::testing::{
		claim, frame, oversized, pair, pairing_node, registry, run_stream, unknown_node, Reads,
		LENGTH_ONLY,
	};

	fn handler(registry: Arc<RwLock<DeviceRegistry>>) -> JobActivityProtocolHandler {
		JobActivityProtocolHandler::new(
			Arc::new(EventBus::default()),
			registry,
			None,
			Default::default(),
			Uuid::new_v4(),
			None,
		)
	}

	fn completed(output: JobOutput) -> JobActivityMessage {
		JobActivityMessage::JobEvent {
			library_id: Uuid::nil(),
			device_id: Uuid::nil(),
			event: RemoteJobEvent::JobCompleted {
				job_id: "job".to_string(),
				job_type: "merge".to_string(),
				output,
				timestamp: Utc::now(),
			},
		}
	}

	#[tokio::test]
	async fn a_node_that_is_not_paired_is_not_read() {
		let (registry, _dir) = registry();
		let nodes = [unknown_node().await, pairing_node(&registry).await];
		let handler = handler(registry);
		for node in nodes {
			let (reply, reads) = run_stream(&handler, node, claim(100)).await;
			assert!(reply.is_empty());
			assert_eq!(reads, Reads::default());
		}
	}

	#[tokio::test]
	async fn a_request_past_the_limit_is_refused() {
		let (registry, _dir) = registry();
		let (_, node) = pair(&registry).await;
		let handler = handler(registry);
		for len in oversized(MAX_REQUEST_SIZE) {
			let (reply, reads) = run_stream(&handler, node, claim(len)).await;
			assert!(reply.is_empty());
			assert_eq!(reads, LENGTH_ONLY);
		}
	}

	#[tokio::test]
	async fn a_paired_device_subscribes_and_receives_events() {
		let (registry, _dir) = registry();
		let (device_id, node) = pair(&registry).await;
		let handler = handler(registry);
		let request = rmp_serde::to_vec_named(&JobActivityMessage::Subscribe {
			library_id: Some(Uuid::nil()),
		})
		.unwrap();
		let (near, mut far) = tokio::io::duplex(64 * 1024);
		let script = async {
			while handler.subscriptions.read().await.is_empty() {
				tokio::task::yield_now().await;
			}
			JobActivityProtocolHandler::broadcast_to_subscribers(
				handler.subscriptions.clone(),
				None,
				completed(JobOutput::Success),
			)
			.await;
			let data = utils::framing::read_message(&mut far, MAX_EVENT_SIZE)
				.await
				.unwrap();
			handler.handle_device_disconnect(device_id).await;
			data
		};
		let (_, data) = tokio::join!(
			handler.handle_stream(
				Box::new(near),
				Box::new(std::io::Cursor::new(frame(&request))),
				node
			),
			script,
		);
		assert!(matches!(
			rmp_serde::from_slice(&data).unwrap(),
			JobActivityMessage::JobEvent { .. }
		));
	}

	#[test]
	fn an_event_past_the_limit_is_sent_without_details() {
		let message = completed(JobOutput::Custom(serde_json::json!("x".repeat(4096))));
		let whole = JobActivityProtocolHandler::encode_event(&message, 8192).unwrap();
		assert!(whole.len() > 4096);
		let brief = JobActivityProtocolHandler::encode_event(&message, 4096).unwrap();
		assert!(brief.len() <= 4096);
		let JobActivityMessage::JobEvent { event, .. } = rmp_serde::from_slice(&brief).unwrap()
		else {
			panic!("not an event");
		};
		assert!(matches!(
			event,
			RemoteJobEvent::JobCompleted {
				output: JobOutput::Success,
				..
			}
		));
	}
}
