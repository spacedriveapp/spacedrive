//! Sources.

use std::path::PathBuf;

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

/// Mirrors `sd_core::ops::sources::track::action::TrackSourceInput`. Answers
/// [`TrackSourceOutput`] once the source is registered; indexing goes on as a
/// job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrackSourceInput {
	pub path: PathBuf,
	pub name: Option<String>,
	pub overrides: AddOverrides,
}

impl Op for TrackSourceInput {
	const METHOD: &'static str = "action:sources.track.input";
}

impl TrackSourceInput {
	/// Index the folder at `path` with the catalog kept in the library, so
	/// that nothing is written into the folder whatever the library's
	/// default says.
	pub fn in_library(path: PathBuf) -> Self {
		TrackSourceInput {
			path,
			name: None,
			overrides: AddOverrides {
				placement: Some(StorePlacement::InLibrary),
			},
		}
	}
}

/// Mirrors the part of `sd_core::library::config::AddOverrides` this app
/// sets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AddOverrides {
	#[serde(skip_serializing_if = "Option::is_none")]
	pub placement: Option<StorePlacement>,
}

/// Mirrors `sd_core::ops::indexing::sources::StorePlacement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StorePlacement {
	InLibrary,
	OnSource,
}

/// Mirrors the part of `sd_core::ops::sources::track::action::TrackSourceOutput`
/// this app reads.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TrackSourceOutput {
	pub id: Uuid,
	pub name: String,
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A source as the daemon sends it, without its `device_id`.
	fn source() -> serde_json::Value {
		serde_json::json!({
			"id": Uuid::from_u128(1),
			"name": "Photos",
			"data_type": "file",
			"adapter_id": null,
			"item_count": 0,
			"status": "idle",
			"root": "/Users/me/Photos",
			"volume_uuid": null,
			"attached": true,
		})
	}

	#[test]
	fn a_source_without_a_device_id_does_not_decode() {
		let error = serde_json::from_value::<SourceInfo>(source()).unwrap_err();
		assert!(error.to_string().contains("device_id"), "{error}");
	}

	#[test]
	fn a_source_keeps_the_device_id_it_is_sent_with() {
		for device in [Some(Uuid::from_u128(2)), None] {
			let mut json = source();
			json["device_id"] = serde_json::json!(device);
			let source: SourceInfo = serde_json::from_value(json).unwrap();
			assert_eq!(source.device_id, device);
		}
	}
}
