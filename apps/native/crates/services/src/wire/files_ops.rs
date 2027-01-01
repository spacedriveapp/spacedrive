//! File commands: rename, delete (to the trash or for good), copy and move.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Op, SdPath};

/// Mirrors `sd_core::ops::files::rename::FileRenameInput`. Answers
/// [`JobReceipt`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRenameInput {
	pub target: SdPath,
	/// A file name only, with no separators.
	pub new_name: String,
}

impl Op for FileRenameInput {
	const METHOD: &'static str = "action:files.rename.input";
}

/// Mirrors `sd_core::ops::files::delete::FileDeleteInput`. Answers
/// [`JobReceipt`]. `permanent: false` moves the targets to the trash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDeleteInput {
	pub targets: DeleteTargets,
	pub permanent: bool,
	pub recursive: bool,
}

impl FileDeleteInput {
	/// Move these paths to the trash, folders and all.
	pub fn trash(paths: Vec<SdPath>) -> Self {
		FileDeleteInput {
			targets: DeleteTargets::Paths { paths },
			permanent: false,
			recursive: true,
		}
	}
}

impl Op for FileDeleteInput {
	const METHOD: &'static str = "action:files.delete.input";
}

/// Mirrors `sd_core::ops::files::delete::DeleteTargets`, for the one form
/// this app sends: files named one by one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeleteTargets {
	Paths { paths: Vec<SdPath> },
}

/// Mirrors `sd_core::domain::addressing::SdPathBatch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SdPathBatch {
	pub paths: Vec<SdPath>,
}

/// Mirrors `sd_core::ops::files::copy::FileCopyInput`. Answers
/// [`JobReceipt`]. `move_files: true` makes it a move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCopyInput {
	pub sources: SdPathBatch,
	pub destination: SdPath,
	pub overwrite: bool,
	pub verify_checksum: bool,
	pub preserve_timestamps: bool,
	pub move_files: bool,
	pub copy_method: CopyMethod,
	pub on_conflict: Option<FileConflictResolution>,
}

impl FileCopyInput {
	/// Copy `sources` into `destination` with core's defaults; `move_files`
	/// moves them instead.
	pub fn new(sources: Vec<SdPath>, destination: SdPath, move_files: bool) -> Self {
		FileCopyInput {
			sources: SdPathBatch { paths: sources },
			destination,
			overwrite: false,
			verify_checksum: false,
			preserve_timestamps: true,
			move_files,
			copy_method: CopyMethod::Auto,
			on_conflict: None,
		}
	}
}

impl Op for FileCopyInput {
	const METHOD: &'static str = "action:files.copy.input";
}

/// Mirrors `sd_core::ops::files::copy::CopyMethod`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CopyMethod {
	Auto,
	Atomic,
	Streaming,
}

/// Mirrors `sd_core::ops::files::copy::action::FileConflictResolution`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileConflictResolution {
	Overwrite,
	AutoModifyName,
	Skip,
	Abort,
}

/// Mirrors `sd_core::ops::files::create_folder::input::CreateFolderInput`.
/// Answers [`CreateFolderOutput`]. The folder exists once the answer comes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateFolderInput {
	pub parent: SdPath,
	pub name: String,
	/// Items to move into the new folder; this app sends none.
	#[serde(default)]
	pub items: Vec<SdPath>,
}

impl Op for CreateFolderInput {
	const METHOD: &'static str = "action:files.createFolder.input";
}

/// Mirrors `sd_core::ops::files::create_folder::output::CreateFolderOutput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateFolderOutput {
	pub folder_path: SdPath,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub job_receipt: Option<JobReceipt>,
}

/// Mirrors `sd_core::infra::job::handle::JobReceipt`, what a file command
/// answers once its job is queued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobReceipt {
	pub id: Uuid,
	pub job_name: String,
}
