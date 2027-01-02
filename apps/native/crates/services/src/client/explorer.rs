//! Reading folders and files.

use std::path::PathBuf;

use async_trait::async_trait;
use uuid::Uuid;

use super::LiveClient;
use crate::wire::{
	DirectoryListingInput, DirectoryListingOutput, File, FileByIdQuery, LocalPathInput,
	LocalPathOutput, SdPath, SetNavigationFocusInput,
};

#[async_trait]
pub trait ExplorerClient: Send + Sync + 'static {
	/// One page of a folder, `files.directory_listing`.
	async fn directory_listing(
		&self,
		library: Uuid,
		input: DirectoryListingInput,
	) -> anyhow::Result<DirectoryListingOutput>;
	/// A file by its id, `files.by_id`; `None` when the library has none.
	async fn by_id(&self, library: Uuid, file_id: Uuid) -> anyhow::Result<Option<File>>;
	/// Where a path lives on this machine's disk, `files.local_path`.
	async fn local_path(&self, path: SdPath) -> anyhow::Result<PathBuf>;
	/// Publish where a window is (`navigation.set_focus`). A client with
	/// nowhere to publish does nothing.
	async fn set_focus(&self, _input: SetNavigationFocusInput) -> anyhow::Result<()> {
		Ok(())
	}
}

#[async_trait]
impl ExplorerClient for LiveClient {
	async fn directory_listing(
		&self,
		library: Uuid,
		input: DirectoryListingInput,
	) -> anyhow::Result<DirectoryListingOutput> {
		self.query(&input, Some(library)).await
	}

	async fn by_id(&self, library: Uuid, file_id: Uuid) -> anyhow::Result<Option<File>> {
		self.query(&FileByIdQuery { file_id }, Some(library)).await
	}

	async fn local_path(&self, path: SdPath) -> anyhow::Result<PathBuf> {
		let output: LocalPathOutput = self.query(&LocalPathInput { path }, None).await?;
		Ok(output.path)
	}

	async fn set_focus(&self, input: SetNavigationFocusInput) -> anyhow::Result<()> {
		let _: serde_json::Value = self.action(&input, None).await?;
		Ok(())
	}
}
