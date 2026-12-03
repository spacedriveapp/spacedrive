use serde::{Deserialize, Serialize};

use crate::log::LogMessage;

/// Action/Query envelopes for JSON-based RPC.
///
/// `P` is the path type an event subscription can scope to. Core sets it to
/// its `SdPath`; a client that never scopes by path keeps the JSON default.
#[derive(Debug, Serialize, Deserialize)]
pub enum DaemonRequest<P = serde_json::Value> {
	Ping,
	Action {
		method: String,
		library_id: Option<uuid::Uuid>,
		payload: serde_json::Value,
		/// A paired device to run this on, by name, slug, or id. Absent or
		/// matching this device means local execution; anything else is
		/// forwarded over the remote-ops protocol. A forwarded request's
		/// `library_id` names a library on the target, so clients targeting
		/// a device usually leave it `None` and let the target resolve its
		/// own open library.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		device: Option<String>,
	},
	Query {
		method: String,
		library_id: Option<uuid::Uuid>,
		payload: serde_json::Value,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		device: Option<String>,
	},
	/// Subscribe to real-time events
	Subscribe {
		/// Event types to subscribe to (empty = all events)
		event_types: Vec<String>,
		/// Optional filter for specific library/job/etc
		filter: Option<EventFilter<P>>,
	},
	/// Unsubscribe from events
	Unsubscribe,
	/// Subscribe to real-time log messages (separate from event bus)
	SubscribeLogs {
		/// Optional filter for specific job/library
		filter: Option<LogFilter>,
		/// A paired device whose logs to stream instead of this device's.
		/// The filter is applied on the serving side.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		device: Option<String>,
	},
	/// Unsubscribe from logs
	UnsubscribeLogs,
	Shutdown,
}

/// Filter criteria for event subscriptions
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventFilter<P = serde_json::Value> {
	/// Filter by library ID
	pub library_id: Option<uuid::Uuid>,
	/// Filter by job ID
	pub job_id: Option<String>,
	/// Filter by device ID
	pub device_id: Option<uuid::Uuid>,
	/// Filter by resource type (e.g., "file", "volume")
	pub resource_type: Option<String>,
	/// Filter by path scope (only for resource events)
	pub path_scope: Option<P>,
	/// Whether to include descendants (recursive) or only exact path matches (direct children)
	/// Default: false (exact match only for directory listings)
	pub include_descendants: Option<bool>,
}

/// Filter criteria for log subscriptions
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogFilter {
	/// Filter by library ID
	pub library_id: Option<uuid::Uuid>,
	/// Filter by job ID
	pub job_id: Option<String>,
	/// Filter by log level (e.g., "INFO", "WARN", "ERROR")
	pub level: Option<String>,
	/// Filter by target/component (e.g., "sd_core::ops")
	pub target: Option<String>,
}

impl LogFilter {
	/// Whether a log message passes this filter. Every set field must match.
	pub fn matches(&self, msg: &LogMessage) -> bool {
		if let Some(ref job_id) = self.job_id {
			if msg.job_id.as_ref() != Some(job_id) {
				return false;
			}
		}
		if let Some(ref library_id) = self.library_id {
			if msg.library_id.as_ref() != Some(library_id) {
				return false;
			}
		}
		if let Some(ref level) = self.level {
			if !msg.level.eq_ignore_ascii_case(level) {
				return false;
			}
		}
		if let Some(ref target) = self.target {
			if !msg.target.contains(target) {
				return false;
			}
		}
		true
	}
}

/// Comprehensive daemon error types
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DaemonError {
	// Connection and I/O errors
	ConnectionFailed(String),
	ReadError(String),
	WriteError(String),

	// Request processing errors
	RequestTooLarge(String),
	InvalidRequest(String),
	SerializationError(String),
	DeserializationError(String),

	// Handler and operation errors
	HandlerNotFound(String),
	OperationFailed(String),
	CoreUnavailable(String),

	// Validation errors
	ValidationError(String),
	SecurityError(String),

	// Internal errors
	InternalError(String),
}

impl std::fmt::Display for DaemonError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			DaemonError::ConnectionFailed(msg) => write!(f, "Connection failed: {}", msg),
			DaemonError::ReadError(msg) => write!(f, "Read error: {}", msg),
			DaemonError::WriteError(msg) => write!(f, "Write error: {}", msg),
			DaemonError::RequestTooLarge(msg) => write!(f, "Request too large: {}", msg),
			DaemonError::InvalidRequest(msg) => write!(f, "Invalid request: {}", msg),
			DaemonError::SerializationError(msg) => write!(f, "Serialization error: {}", msg),
			DaemonError::DeserializationError(msg) => write!(f, "Deserialization error: {}", msg),
			DaemonError::HandlerNotFound(method) => write!(f, "Handler not found: {}", method),
			DaemonError::OperationFailed(msg) => write!(f, "Operation failed: {}", msg),
			DaemonError::CoreUnavailable(msg) => write!(f, "Core unavailable: {}", msg),
			DaemonError::ValidationError(msg) => write!(f, "Validation error: {}", msg),
			DaemonError::SecurityError(msg) => write!(f, "Security error: {}", msg),
			DaemonError::InternalError(msg) => write!(f, "Internal error: {}", msg),
		}
	}
}

impl std::error::Error for DaemonError {}

/// `E` is the event body. Core sets it to its `Event`; a client that does
/// not link core decodes events into its own type or keeps them as JSON.
#[derive(Debug, Serialize, Deserialize)]
pub enum DaemonResponse<E = serde_json::Value> {
	Pong,
	Ok(Vec<u8>),
	/// JSON response for external clients (converted from bincode)
	JsonOk(serde_json::Value),
	Error(DaemonError),
	/// Real-time event from the core event bus
	Event(E),
	/// Subscription acknowledgment
	Subscribed,
	/// Unsubscription acknowledgment
	Unsubscribed,
	/// Real-time log message from the log bus
	LogMessage(LogMessage),
	/// Log subscription acknowledgment
	LogsSubscribed,
	/// Log unsubscription acknowledgment
	LogsUnsubscribed,
}
