//! Searching the library.

use async_trait::async_trait;
use uuid::Uuid;

use super::LiveClient;
use crate::wire::{FileSearchOutput, SearchFilesInput};

#[async_trait]
pub trait SearchClient: Send + Sync + 'static {
	/// `search.files`.
	async fn files(
		&self,
		library: Uuid,
		input: SearchFilesInput,
	) -> anyhow::Result<FileSearchOutput>;
}

#[async_trait]
impl SearchClient for LiveClient {
	async fn files(
		&self,
		library: Uuid,
		input: SearchFilesInput,
	) -> anyhow::Result<FileSearchOutput> {
		self.query(&input, Some(library)).await
	}
}
