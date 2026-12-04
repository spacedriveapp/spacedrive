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
