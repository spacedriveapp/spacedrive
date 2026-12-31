//! Sync protocol messages (Leaderless Hybrid Model)
//!
//! Defines message types for peer-to-peer sync communication:
//! - State-based messages for device-owned data
//! - Log-based messages with HLC for shared resources

use crate::infra::sync::{SharedChangeEntry, HLC};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Largest message a device sends unasked, or as a request. Broadcasts are the
/// largest: one shared row, or a batch of at most 200 volume rows that take
/// about 1 KiB each.
pub const MAX_REQUEST_SIZE: usize = 16 * 1024 * 1024;

/// Largest answer to a sync request. A first backfill gets up to 100,000 rows
/// of each shared model in one message, plus up to 25,000 log entries. The
/// audit log is the model that grows that far, at about 500 bytes a row, so
/// this leaves several times the room a full one needs.
pub const MAX_RESPONSE_SIZE: usize = 512 * 1024 * 1024;

fn default_true() -> bool {
	true
}

/// Sync protocol messages for leaderless hybrid sync
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SyncMessage {
	// === STATE-BASED MESSAGES (Device-Owned Data) ===
	/// Broadcast single state change (e.g. a volume)
	StateChange {
		library_id: Uuid,
		model_type: String,
		record_uuid: Uuid,
		device_id: Uuid, // Owner device
		data: serde_json::Value,
		timestamp: DateTime<Utc>,
	},

	/// Broadcast batch of state changes (efficiency)
	StateBatch {
		library_id: Uuid,
		model_type: String,
		device_id: Uuid,
		records: Vec<StateRecord>,
	},

	/// Request state from peer
	StateRequest {
		library_id: Uuid,
		model_types: Vec<String>,     // e.g., ["volume", "device"]
		device_id: Option<Uuid>,      // Specific device or all
		since: Option<DateTime<Utc>>, // Incremental sync
		checkpoint: Option<String>,   // For resumability
		batch_size: usize,
	},

	/// Response with state
	StateResponse {
		library_id: Uuid,
		model_type: String,
		device_id: Uuid,
		records: Vec<StateRecord>,
		/// Root UUIDs of deleted trees (cascade on receiver)
		#[serde(default)]
		deleted_uuids: Vec<Uuid>,
		checkpoint: Option<String>,
		has_more: bool,
	},

	// === LOG-BASED MESSAGES (Shared Resources) ===
	/// Broadcast shared resource change (with HLC)
	SharedChange {
		library_id: Uuid,
		entry: SharedChangeEntry,
	},

	/// Broadcast batch of shared changes
	SharedChangeBatch {
		library_id: Uuid,
		entries: Vec<SharedChangeEntry>,
	},

	/// Request shared changes since HLC
	SharedChangeRequest {
		library_id: Uuid,
		since_hlc: Option<HLC>,
		limit: usize,
		/// Whether the responder should add its full shared-state snapshot
		/// when `since_hlc` is `None`. Only a device doing its first backfill
		/// wants the snapshot; a device that already holds state asks for the
		/// peer's log alone, because applying a snapshot overwrites rows.
		/// Defaults to true so a peer running an older build behaves as before.
		#[serde(default = "default_true")]
		include_snapshot: bool,
	},

	/// Response with shared changes
	SharedChangeResponse {
		library_id: Uuid,
		entries: Vec<SharedChangeEntry>,
		current_state: Option<serde_json::Value>, // Fallback if logs pruned
		has_more: bool,
	},

	/// Acknowledge shared changes (for pruning)
	AckSharedChanges {
		library_id: Uuid,
		from_device: Uuid,
		up_to_hlc: HLC,
	},

	// === GENERAL ===
	/// Peer status heartbeat
	Heartbeat {
		library_id: Uuid,
		device_id: Uuid,
		timestamp: DateTime<Utc>,
		state_watermark: Option<DateTime<Utc>>, // Last state sync
		shared_watermark: Option<HLC>,          // Last shared change
	},

	/// Request peer's watermarks for reconnection sync
	WatermarkExchangeRequest {
		library_id: Uuid,
		device_id: Uuid, // Requesting device
		my_state_watermark: Option<DateTime<Utc>>,
		my_shared_watermark: Option<HLC>,
	},

	/// Response with peer's watermarks
	WatermarkExchangeResponse {
		library_id: Uuid,
		device_id: Uuid, // Responding device
		state_watermark: Option<DateTime<Utc>>,
		shared_watermark: Option<HLC>,
		needs_state_catchup: bool,  // If true, peer needs our state
		needs_shared_catchup: bool, // If true, peer needs our shared changes
	},

	/// Request event log from peer
	EventLogRequest {
		library_id: Uuid,
		requesting_device: Uuid,
		since: Option<DateTime<Utc>>,
		event_types: Option<Vec<String>>,
		correlation_id: Option<Uuid>,
		limit: u32,
	},

	/// Response with event log
	EventLogResponse {
		library_id: Uuid,
		responding_device: Uuid,
		events: Vec<serde_json::Value>, // Serialized SyncEventLog
	},

	/// Error response
	Error { library_id: Uuid, message: String },
}

/// Single state record in batches
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateRecord {
	pub uuid: Uuid,
	pub data: serde_json::Value,
	pub timestamp: DateTime<Utc>,
}

impl SyncMessage {
	/// Get the library ID this message pertains to
	pub fn library_id(&self) -> Uuid {
		match self {
			SyncMessage::StateChange { library_id, .. }
			| SyncMessage::StateBatch { library_id, .. }
			| SyncMessage::StateRequest { library_id, .. }
			| SyncMessage::StateResponse { library_id, .. }
			| SyncMessage::SharedChange { library_id, .. }
			| SyncMessage::SharedChangeBatch { library_id, .. }
			| SyncMessage::SharedChangeRequest { library_id, .. }
			| SyncMessage::SharedChangeResponse { library_id, .. }
			| SyncMessage::AckSharedChanges { library_id, .. }
			| SyncMessage::Heartbeat { library_id, .. }
			| SyncMessage::WatermarkExchangeRequest { library_id, .. }
			| SyncMessage::WatermarkExchangeResponse { library_id, .. }
			| SyncMessage::EventLogRequest { library_id, .. }
			| SyncMessage::EventLogResponse { library_id, .. }
			| SyncMessage::Error { library_id, .. } => *library_id,
		}
	}

	/// Encode an answer to fit `max` bytes. One that does not fit becomes an
	/// `Error`, so the peer that asked learns why and backs off.
	pub fn encode_response(&self, max: usize) -> serde_json::Result<Vec<u8>> {
		let data = serde_json::to_vec(self)?;
		if data.len() <= max {
			return Ok(data);
		}
		let message = format!(
			"sync response of {} bytes exceeds the limit of {} bytes",
			data.len(),
			max
		);
		tracing::error!(library_id = %self.library_id(), "{}", message);
		serde_json::to_vec(&SyncMessage::Error {
			library_id: self.library_id(),
			message,
		})
	}

	/// Check if this is a request message (expects a response)
	pub fn is_request(&self) -> bool {
		matches!(
			self,
			SyncMessage::StateRequest { .. }
				| SyncMessage::SharedChangeRequest { .. }
				| SyncMessage::Heartbeat { .. }
				| SyncMessage::WatermarkExchangeRequest { .. }
		)
	}

	/// Check if this is a notification (no response expected)
	pub fn is_notification(&self) -> bool {
		matches!(
			self,
			SyncMessage::StateChange { .. }
				| SyncMessage::StateBatch { .. }
				| SyncMessage::SharedChange { .. }
				| SyncMessage::SharedChangeBatch { .. }
				| SyncMessage::AckSharedChanges { .. }
		)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn test_sync_message_library_id() {
		let library_id = Uuid::new_v4();

		let msg = SyncMessage::StateChange {
			library_id,
			model_type: "volume".to_string(),
			record_uuid: Uuid::new_v4(),
			device_id: Uuid::new_v4(),
			data: serde_json::json!({}),
			timestamp: Utc::now(),
		};

		assert_eq!(msg.library_id(), library_id);
	}

	#[test]
	fn test_sync_message_types() {
		let library_id = Uuid::new_v4();

		let request = SyncMessage::StateRequest {
			library_id,
			model_types: vec!["volume".to_string()],
			device_id: None,
			since: None,
			checkpoint: None,
			batch_size: 1000,
		};
		assert!(request.is_request());
		assert!(!request.is_notification());

		let change = SyncMessage::StateChange {
			library_id,
			model_type: "volume".to_string(),
			record_uuid: Uuid::new_v4(),
			device_id: Uuid::new_v4(),
			data: serde_json::json!({}),
			timestamp: Utc::now(),
		};
		assert!(!change.is_request());
		assert!(change.is_notification());
	}

	#[test]
	fn an_answer_past_the_limit_becomes_an_error() {
		let library_id = Uuid::new_v4();
		let answer = SyncMessage::SharedChangeResponse {
			library_id,
			entries: Vec::new(),
			current_state: Some(serde_json::json!("x".repeat(4096))),
			has_more: false,
		};
		let whole = serde_json::to_vec(&answer).unwrap();
		assert_eq!(answer.encode_response(whole.len()).unwrap(), whole);

		let refused = answer.encode_response(whole.len() - 1).unwrap();
		match serde_json::from_slice(&refused).unwrap() {
			SyncMessage::Error {
				library_id: id,
				message,
			} => {
				assert_eq!(id, library_id);
				assert!(message.contains("exceeds the limit"));
			}
			other => panic!("unexpected {other:?}"),
		}
	}
}
