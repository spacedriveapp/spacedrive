//! Search and media listings.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{File, Op, SdPath};

/// The part of `sd_core::ops::search::FileSearchInput` a follower repeats
/// as a media listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSearchInput {
	pub query: String,
	pub scope: SearchScope,
	pub filters: SearchFilters,
}

/// Mirrors `sd_core::ops::search::SearchScope`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchScope {
	Library,
	Path { path: SdPath },
}

/// `sd_core::ops::search::SearchFilters`, carried as the daemon wrote it.
/// This app passes a search's filters on without reading them, and the
/// default, no filters, is an empty object.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SearchFilters(pub serde_json::Map<String, serde_json::Value>);

/// Mirrors `sd_core::ops::search::media::MediaSearchInput`.
#[derive(Debug, Clone, Serialize)]
pub struct MediaSearchInput {
	pub query: String,
	pub scope: SearchScope,
	pub filters: SearchFilters,
	pub after: Option<MediaCursor>,
	pub limit: u32,
}

impl Op for MediaSearchInput {
	const METHOD: &'static str = "query:search.media";
}

/// Mirrors `sd_core::ops::search::media::MediaCursor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCursor {
	pub source: Uuid,
	pub directory: String,
	pub name: String,
}

/// Mirrors `sd_core::ops::search::media::MediaSearchOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct MediaSearchOutput {
	pub files: Vec<File>,
	pub next: Option<MediaCursor>,
	pub covered: bool,
}
