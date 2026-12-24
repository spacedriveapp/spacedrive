//! Files.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Op, SdPath, Tag};

/// Mirrors `sd_core::domain::File`. Dates are RFC 3339 text as the daemon
/// writes them; a view that needs arithmetic parses them itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct File {
	pub id: Uuid,
	pub sd_path: SdPath,
	pub kind: EntryKind,
	/// With the extension.
	pub name: String,
	/// Without the dot.
	pub extension: Option<String>,
	pub size: u64,
	pub content_identity: Option<ContentIdentity>,
	pub tags: Vec<Tag>,
	pub image_media_data: Option<ImageMediaData>,
	pub video_media_data: Option<VideoMediaData>,
	pub audio_media_data: Option<AudioMediaData>,
	pub created_at: String,
	pub modified_at: String,
	pub accessed_at: Option<String>,
	pub content_kind: ContentKind,
	pub is_local: bool,
	pub duration_seconds: Option<f64>,
	/// A locally readable preview for a file with no sidecar thumbnail yet.
	#[serde(default)]
	pub thumbnail_path: Option<PathBuf>,
}

impl File {
	/// The resource type file rows are announced under.
	pub const RESOURCE_TYPE: &'static str = "file";

	pub fn is_dir(&self) -> bool {
		self.kind == EntryKind::Directory
	}
}

/// Mirrors `sd_core::domain::file::EntryKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryKind {
	File,
	Directory,
	Symlink,
}

/// Mirrors `sd_core::domain::content_identity::ContentKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentKind {
	Unknown,
	Image,
	Video,
	Audio,
	Document,
	Archive,
	Code,
	Text,
	Database,
	Book,
	Font,
	Mesh,
	Config,
	Encrypted,
	Key,
	Executable,
	Binary,
	Spreadsheet,
	Presentation,
	Email,
	Calendar,
	Contact,
	Web,
	Shortcut,
	Package,
	ModelEntry,
	Memory,
}

/// Mirrors `sd_core::domain::content_identity::ContentIdentity`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentIdentity {
	pub uuid: Uuid,
	pub kind: ContentKind,
	pub content_hash: String,
}

/// Mirrors `sd_core::domain::media_data::ImageMediaData`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ImageMediaData {
	pub width: Option<u32>,
	pub height: Option<u32>,
	pub date_taken: Option<String>,
	pub latitude: Option<f64>,
	pub longitude: Option<f64>,
	pub camera_make: Option<String>,
	pub camera_model: Option<String>,
	pub lens_model: Option<String>,
	pub orientation: Option<u8>,
}

/// Mirrors `sd_core::domain::media_data::VideoMediaData`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VideoMediaData {
	pub width: Option<u32>,
	pub height: Option<u32>,
	pub duration_seconds: Option<f64>,
	pub codec: Option<String>,
}

/// Mirrors `sd_core::domain::media_data::AudioMediaData`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioMediaData {
	pub duration_seconds: Option<f64>,
	pub title: Option<String>,
	pub artist: Option<String>,
	pub album: Option<String>,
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
