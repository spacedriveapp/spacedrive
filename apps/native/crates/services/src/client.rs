//! # Client
//!
//! The one interface between the UI and a daemon. Views and the services
//! that feed them call [`Client`], never sd-client directly, so a unit test
//! can swap in the in-memory client and a surface never learns how the
//! daemon is reached. Add a method here when a surface needs a new read or
//! command, with its mirror in [`crate::wire`].

use std::time::Duration;

use async_trait::async_trait;

use sd_client::CoreClient;

use crate::rpc;
use crate::wire::{LibraryInfo, ListLibrariesInput};

/// How long a ping may take before the daemon counts as not answering.
const PING_LIMIT: Duration = Duration::from_secs(2);

#[async_trait]
pub trait Client: Send + Sync + 'static {
	/// Whether the daemon answers.
	async fn ping(&self) -> bool;
	/// Every library the daemon has open.
	async fn libraries(&self) -> anyhow::Result<Vec<LibraryInfo>>;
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
}

#[async_trait]
impl Client for LiveClient {
	async fn ping(&self) -> bool {
		tokio::time::timeout(PING_LIMIT, sd_client::is_daemon_running(&self.core))
			.await
			.unwrap_or(false)
	}

	async fn libraries(&self) -> anyhow::Result<Vec<LibraryInfo>> {
		rpc::query(
			&self.core,
			&ListLibrariesInput {
				include_stats: false,
			},
			None,
		)
		.await
	}
}
