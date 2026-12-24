//! # Client
//!
//! The interface between the UI and a daemon. Views and the services that
//! feed them call these traits, never sd-client directly, so a unit test can
//! swap in the in-memory client and a surface never learns how the daemon is
//! reached. [`Client`] answers whether the daemon is there; each domain has
//! its own trait beside it. A surface takes the traits it needs from
//! [`Clients`].
//!
//! Add a method to a domain trait when a surface needs a new read or
//! command, with its mirror in [`crate::wire`]. Each live method is one
//! `rpc::query` or `rpc::action`.

mod explorer;
mod files_ops;
mod search;
mod sidebar;
mod tags;
mod thumbs;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use sd_client::CoreClient;

use crate::rpc;
use crate::wire::{LibraryInfo, ListLibrariesInput, Op};

pub use explorer::ExplorerClient;
pub use files_ops::FileOpsClient;
pub use search::SearchClient;
pub use sidebar::SidebarClient;
pub use tags::TagsClient;
pub use thumbs::ThumbsClient;

/// How long a ping may take before the daemon counts as not answering.
const PING_LIMIT: Duration = Duration::from_secs(2);

#[async_trait]
pub trait Client: Send + Sync + 'static {
	/// Whether the daemon answers.
	async fn ping(&self) -> bool;
	/// Every library the daemon has open.
	async fn libraries(&self) -> anyhow::Result<Vec<LibraryInfo>>;
}

/// Every domain client a surface may read through, each behind its trait.
/// Cloning shares the clients.
#[derive(Clone)]
pub struct Clients {
	pub explorer: Arc<dyn ExplorerClient>,
	pub file_ops: Arc<dyn FileOpsClient>,
	pub sidebar: Arc<dyn SidebarClient>,
	pub tags: Arc<dyn TagsClient>,
	pub search: Arc<dyn SearchClient>,
	pub thumbs: Arc<dyn ThumbsClient>,
}

impl Clients {
	/// Every domain served by one client, as [`LiveClient`] and the
	/// in-memory client both are.
	pub fn from_one<C>(client: Arc<C>) -> Self
	where
		C: ExplorerClient
			+ FileOpsClient
			+ SidebarClient
			+ TagsClient
			+ SearchClient
			+ ThumbsClient,
	{
		Clients {
			explorer: client.clone(),
			file_ops: client.clone(),
			sidebar: client.clone(),
			tags: client.clone(),
			search: client.clone(),
			thumbs: client,
		}
	}
}

/// The daemon over its loopback socket, through sd-client.
#[derive(Clone)]
pub struct LiveClient {
	core: CoreClient,
}

impl LiveClient {
	/// `data_dir` is the instance's own directory, which holds the device
	/// identity the client presents.
	pub fn new(socket_addr: String, data_dir: impl Into<std::path::PathBuf>) -> Self {
		LiveClient {
			core: CoreClient::new(socket_addr, data_dir.into()),
		}
	}

	async fn query<Q: Op + Sync, O: DeserializeOwned>(
		&self,
		input: &Q,
		library_id: Option<Uuid>,
	) -> anyhow::Result<O> {
		rpc::query(&self.core, input, library_id).await
	}

	/// Run an action and decode its answer as `O`.
	async fn action<A: Op + Sync, O: DeserializeOwned>(
		&self,
		input: &A,
		library_id: Option<Uuid>,
	) -> anyhow::Result<O> {
		Ok(serde_json::from_value(
			rpc::action(&self.core, input, library_id).await?,
		)?)
	}
}

#[async_trait]
impl Client for LiveClient {
	async fn ping(&self) -> bool {
		tokio::time::timeout(PING_LIMIT, sd_client::is_daemon_running(&self.core))
			.await
			.unwrap_or(false)
	}

	async fn libraries(&self) -> anyhow::Result<Vec<LibraryInfo>> {
		self.query(
			&ListLibrariesInput {
				include_stats: false,
			},
			None,
		)
		.await
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::wire::{
		CoreStatus, CoreStatusQuery, DirectoryListingInput, DirectorySortBy, SdPath,
	};
	use crate::Target;

	/// Lists the home folder through a running daemon, the one this build
	/// would reach. Run with `cargo test -- --ignored` beside a daemon.
	#[tokio::test]
	#[ignore = "needs a running daemon"]
	async fn lists_home_against_a_running_daemon() {
		let target = Target::resolve();
		let client = LiveClient::new(target.socket_addr(), target.data_dir());
		assert!(client.ping().await, "no daemon answers");
		let library = client
			.libraries()
			.await
			.expect("libraries")
			.into_iter()
			.next()
			.expect("the daemon has a library open");
		let status: CoreStatus = client.query(&CoreStatusQuery, None).await.expect("status");
		let home = std::env::var_os("HOME").expect("HOME is set");
		let listing = client
			.directory_listing(
				library.id,
				DirectoryListingInput {
					path: SdPath::Physical {
						device_slug: status.device_info.slug,
						path: home.into(),
					},
					limit: Some(200),
					include_hidden: Some(false),
					sort_by: DirectorySortBy::Name,
					folders_first: Some(true),
					overlay: None,
					offset: None,
					after: None,
				},
			)
			.await
			.expect("lists ~");
		assert!(!listing.files.is_empty(), "the home folder lists nothing");
	}
}
