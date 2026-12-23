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

/// Mirrors `sd_core::ops::search::FileSearchInput` whole, as `search.files`
/// takes it. ([`FileSearchInput`] is the part a navigation focus carries.)
/// Answers [`FileSearchOutput`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFilesInput {
	pub query: String,
	pub scope: SearchScope,
	pub mode: SearchMode,
	pub filters: SearchFilters,
	pub sort: SortOptions,
	pub pagination: PaginationOptions,
}

impl SearchFilesInput {
	/// What the explorer's search sends: normal mode, by relevance, the
	/// first thousand results.
	pub fn new(query: impl Into<String>, scope: SearchScope) -> Self {
		SearchFilesInput {
			query: query.into(),
			scope,
			mode: SearchMode::Normal,
			filters: SearchFilters::default(),
			sort: SortOptions {
				field: SortField::Relevance,
				direction: SortDirection::Desc,
			},
			pagination: PaginationOptions {
				limit: 1000,
				offset: 0,
			},
		}
	}
}

impl Op for SearchFilesInput {
	const METHOD: &'static str = "query:search.files";
}

/// Mirrors `sd_core::ops::search::SearchMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchMode {
	Fast,
	Normal,
	Full,
}

/// Mirrors `sd_core::ops::search::SortOptions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortOptions {
	pub field: SortField,
	pub direction: SortDirection,
}

/// Mirrors `sd_core::ops::search::SortField`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortField {
	Relevance,
	Name,
	Size,
	ModifiedAt,
	CreatedAt,
	IndexedAt,
	CapturedAt,
}

/// Mirrors `sd_core::ops::search::SortDirection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortDirection {
	Asc,
	Desc,
}

/// Mirrors `sd_core::ops::search::PaginationOptions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaginationOptions {
	pub limit: u32,
	pub offset: u32,
}

/// Mirrors `sd_core::ops::search::FileSearchOutput`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileSearchOutput {
	pub files: Vec<File>,
	pub total_found: u64,
	/// False when a backend capped its scan, so `total_found` is a floor.
	pub total_is_exact: bool,
	pub search_id: Uuid,
	pub pagination: PaginationInfo,
}

/// Mirrors `sd_core::ops::search::PaginationInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaginationInfo {
	pub current_page: u32,
	pub total_pages: u32,
	pub has_next: bool,
	pub has_previous: bool,
	pub limit: u32,
	pub offset: u32,
}
