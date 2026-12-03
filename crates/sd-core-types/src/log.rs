use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

/// A log message event (separate from main Event enum)
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct LogMessage {
	pub timestamp: chrono::DateTime<chrono::Utc>,
	pub level: String,
	pub target: String,
	pub message: String,
	pub job_id: Option<String>,
	pub library_id: Option<Uuid>,
}
