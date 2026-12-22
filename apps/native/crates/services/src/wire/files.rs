//! Files.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Op, SdPath, Tag};

/// Mirrors `sd_core::domain::File`.
#[derive(Debug, Clone, Deserialize)]
pub struct File {
	pub id: Uuid,
	pub sd_path: SdPath,
	pub tags: Vec<Tag>,
}

impl File {
	/// The resource type file rows are announced under.
	pub const RESOURCE_TYPE: &'static str = "file";
}

/// Mirrors `sd_core::ops::files::query::FileByIdQuery`. Answers
/// `Option<File>`.
#[derive(Debug, Clone, Serialize)]
pub struct FileByIdQuery {
	pub file_id: Uuid,
}

impl Op for FileByIdQuery {
	const METHOD: &'static str = "query:files.by_id";
}

/// Mirrors `sd_core::ops::files::query::LocalPathInput`.
#[derive(Debug, Clone, Serialize)]
pub struct LocalPathInput {
	pub path: SdPath,
}

impl Op for LocalPathInput {
	const METHOD: &'static str = "query:files.local_path";
}

/// Mirrors `sd_core::ops::files::query::LocalPathOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct LocalPathOutput {
	pub path: PathBuf,
}

/// Mirrors `sd_core::ops::files::query::DirectorySortBy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DirectorySortBy {
	Name,
	Modified,
	Size,
	Type,
	DateTaken,
}

/// Mirrors `sd_core::ops::files::query::DirectoryListingInput`. Pages by
/// `after` (the previous page's `next`) or by `offset`; both absent is the
/// first page.
#[derive(Debug, Clone, Serialize)]
pub struct DirectoryListingInput {
	pub path: SdPath,
	pub limit: Option<u32>,
	pub include_hidden: Option<bool>,
	pub sort_by: DirectorySortBy,
	pub folders_first: Option<bool>,
	pub overlay: Option<Uuid>,
	pub offset: Option<u32>,
	pub after: Option<String>,
}

impl Op for DirectoryListingInput {
	const METHOD: &'static str = "query:files.directory_listing";
}

/// Mirrors `sd_core::ops::files::query::DirectoryListingOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct DirectoryListingOutput {
	pub files: Vec<File>,
	pub total_count: u32,
	pub has_more: bool,
	#[serde(default)]
	pub awaiting_permission: bool,
	#[serde(default)]
	pub next: Option<String>,
}
