//! File commands. Each queues a job on the daemon and answers its receipt;
//! the job's progress and the changed rows arrive as events.

use async_trait::async_trait;
use uuid::Uuid;

use super::LiveClient;
use crate::wire::{
	CreateFolderInput, CreateFolderOutput, FileCopyInput, FileDeleteInput, FileRenameInput,
	JobReceipt,
};

#[async_trait]
pub trait FileOpsClient: Send + Sync + 'static {
	/// `files.rename`.
	async fn rename(&self, library: Uuid, input: FileRenameInput) -> anyhow::Result<JobReceipt>;
	/// `files.delete`; `permanent: false` moves to the trash.
	async fn delete(&self, library: Uuid, input: FileDeleteInput) -> anyhow::Result<JobReceipt>;
	/// `files.createFolder`.
	async fn create_folder(
		&self,
		library: Uuid,
		input: CreateFolderInput,
	) -> anyhow::Result<CreateFolderOutput>;
	/// `files.copy`; `move_files: true` moves.
	async fn copy(&self, library: Uuid, input: FileCopyInput) -> anyhow::Result<JobReceipt>;
}

#[async_trait]
impl FileOpsClient for LiveClient {
	async fn rename(&self, library: Uuid, input: FileRenameInput) -> anyhow::Result<JobReceipt> {
		self.action(&input, Some(library)).await
	}

	async fn delete(&self, library: Uuid, input: FileDeleteInput) -> anyhow::Result<JobReceipt> {
		self.action(&input, Some(library)).await
	}

	async fn create_folder(
		&self,
		library: Uuid,
		input: CreateFolderInput,
	) -> anyhow::Result<CreateFolderOutput> {
		self.action(&input, Some(library)).await
	}

	async fn copy(&self, library: Uuid, input: FileCopyInput) -> anyhow::Result<JobReceipt> {
		self.action(&input, Some(library)).await
	}
}
