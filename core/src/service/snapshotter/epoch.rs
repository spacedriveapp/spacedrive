//! The authority epoch a snapshot is written under.
//!
//! The scheduler never decides authority. It asks an [`EpochSource`] before
//! every capture and lets the store refuse a head written under an epoch
//! that has moved on.

use std::sync::Arc;

use async_trait::async_trait;
use uuid::Uuid;

use crate::context::CoreContext;

#[async_trait]
pub trait EpochSource: Send + Sync {
	async fn current(&self) -> Result<u64, String>;
}

/// An epoch that never changes, for entries outside any space and tests.
pub struct FixedEpoch(pub u64);

#[async_trait]
impl EpochSource for FixedEpoch {
	async fn current(&self) -> Result<u64, String> {
		Ok(self.0)
	}
}

/// The stored authority epoch of a space, read fresh on every call so an
/// advance made on this device is seen by the next capture.
pub struct SpaceEpoch {
	context: Arc<CoreContext>,
	library: Uuid,
	space: Uuid,
}

impl SpaceEpoch {
	pub fn new(context: Arc<CoreContext>, library: Uuid, space: Uuid) -> Self {
		Self {
			context,
			library,
			space,
		}
	}
}

#[async_trait]
impl EpochSource for SpaceEpoch {
	async fn current(&self) -> Result<u64, String> {
		let library = self
			.context
			.get_library(self.library)
			.await
			.ok_or_else(|| format!("library {} is not open", self.library))?;
		let space = crate::ops::spaces::store::find(&library, &self.context, self.space).await?;
		Ok(space.authority_epoch)
	}
}
