//! Thumbnails.

use async_trait::async_trait;

use super::LiveClient;
use crate::wire::{SdPath, ThumbRequestInput, ThumbRequestOutput};

#[async_trait]
pub trait ThumbsClient: Send + Sync + 'static {
	/// Ask for these paths' thumbnails, `thumbs.request`. The answer names
	/// the cache each path's tiles land in; bakes still running announce
	/// themselves as `thumbnail` events.
	async fn request(&self, paths: Vec<SdPath>) -> anyhow::Result<ThumbRequestOutput>;
}

#[async_trait]
impl ThumbsClient for LiveClient {
	async fn request(&self, paths: Vec<SdPath>) -> anyhow::Result<ThumbRequestOutput> {
		self.action(&ThumbRequestInput { paths }, None).await
	}
}
