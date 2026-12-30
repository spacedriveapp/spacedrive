//! Sources.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Op;

/// Mirrors `sd_core::ops::sources::list::ListSourcesInput`. Answers
/// `Vec<SourceInfo>`.
#[derive(Debug, Clone, Serialize)]
pub struct ListSourcesInput {
	pub data_type: Option<String>,
	pub include_hidden: bool,
}

impl Op for ListSourcesInput {
	const METHOD: &'static str = "query:sources.list";
}

/// Mirrors `sd_core::ops::sources::list::SourceInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceInfo {
	pub id: Uuid,
	pub name: String,
	pub data_type: String,
	pub adapter_id: Option<String>,
	pub item_count: i64,
	pub status: String,
	pub root: Option<String>,
	pub volume_uuid: Option<Uuid>,
	pub attached: bool,
	/// The paired device a replica came from; none for this library's own
	/// source. `root` is a path on that device. Required, so an answer
	/// without it fails to decode instead of reading as a source on this
	/// device.
	#[serde(deserialize_with = "Option::deserialize")]
	pub device_id: Option<Uuid>,
}
