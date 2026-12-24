//! Tags: listing, creating, and putting them on files.

use async_trait::async_trait;
use uuid::Uuid;

use super::LiveClient;
use crate::wire::{
	ApplyTagsInput, ApplyTagsOutput, CreateTagInput, CreateTagOutput, SearchTagsInput,
	SearchTagsOutput, Tag, TagTargets, UnapplyTagsInput, UnapplyTagsOutput,
};

#[async_trait]
pub trait TagsClient: Send + Sync + 'static {
	/// Tags matching `query`, `tags.search`; an empty query lists every tag.
	async fn search(&self, library: Uuid, query: String) -> anyhow::Result<Vec<Tag>>;
	/// `tags.apply` to files by id.
	async fn apply(
		&self,
		library: Uuid,
		file_ids: Vec<Uuid>,
		tag_ids: Vec<Uuid>,
	) -> anyhow::Result<ApplyTagsOutput>;
	/// `tags.unapply` from files by id.
	async fn unapply(
		&self,
		library: Uuid,
		file_ids: Vec<Uuid>,
		tag_ids: Vec<Uuid>,
	) -> anyhow::Result<UnapplyTagsOutput>;
	/// `tags.create`.
	async fn create(&self, library: Uuid, input: CreateTagInput)
		-> anyhow::Result<CreateTagOutput>;
}

#[async_trait]
impl TagsClient for LiveClient {
	async fn search(&self, library: Uuid, query: String) -> anyhow::Result<Vec<Tag>> {
		let output: SearchTagsOutput = self
			.query(&SearchTagsInput { query, limit: None }, Some(library))
			.await?;
		Ok(output.tags)
	}

	async fn apply(
		&self,
		library: Uuid,
		file_ids: Vec<Uuid>,
		tag_ids: Vec<Uuid>,
	) -> anyhow::Result<ApplyTagsOutput> {
		let input = ApplyTagsInput {
			targets: TagTargets::File(file_ids),
			tag_ids,
		};
		self.action(&input, Some(library)).await
	}

	async fn unapply(
		&self,
		library: Uuid,
		file_ids: Vec<Uuid>,
		tag_ids: Vec<Uuid>,
	) -> anyhow::Result<UnapplyTagsOutput> {
		let input = UnapplyTagsInput {
			targets: TagTargets::File(file_ids),
			tag_ids,
		};
		self.action(&input, Some(library)).await
	}

	async fn create(
		&self,
		library: Uuid,
		input: CreateTagInput,
	) -> anyhow::Result<CreateTagOutput> {
		self.action(&input, Some(library)).await
	}
}
