//! The real [`Host`]: pings over sd-client and starts the bundled daemon
//! with its stderr captured to a file.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use tracing::{info, warn};

use sd_client::{is_daemon_running, spawn_daemon, CoreClient, DaemonRequest, SpawnedDaemon};

use super::{Host, Started, Target, START_LIMIT};

/// How long one ping may take. The client has no read timeout, so a daemon
/// that accepts and never answers would otherwise hold the launch.
const PING_LIMIT: Duration = Duration::from_secs(2);

/// How long quitting waits for the daemon to take its shutdown request.
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(2);

/// The host a running app launches with.
pub struct LiveHost {
	client: CoreClient,
	target: Target,
}

impl LiveHost {
	pub fn new(target: Target) -> Self {
		let client = CoreClient::new(target.socket_addr(), target.data_dir());
		LiveHost { client, target }
	}

	/// A handle that stops the daemon this host started.
	pub fn owned(&self) -> OwnedDaemon {
		OwnedDaemon {
			client: self.client.clone(),
		}
	}

	fn stderr_log(&self) -> PathBuf {
		self.target.stderr_log()
	}
}

#[async_trait]
impl Host for LiveHost {
	async fn answers(&self) -> bool {
		tokio::time::timeout(PING_LIMIT, is_daemon_running(&self.client))
			.await
			.unwrap_or(false)
	}

	fn can_start(&self) -> bool {
		self.target.launch().is_some()
	}

	async fn start(&self) -> anyhow::Result<Started> {
		let launch = self
			.target
			.launch()
			.ok_or_else(|| anyhow::anyhow!("this build has no daemon to start"))?;
		let spawned = spawn_daemon(&self.client, launch, &self.stderr_log(), START_LIMIT).await?;
		info!(?spawned, dir = %self.target.base_dir.display(), "started the bundled daemon");
		Ok(match spawned {
			SpawnedDaemon::Ready { .. } => Started::Ready,
			SpawnedDaemon::Exited { status, .. } => Started::Exited(status.to_string()),
			SpawnedDaemon::Unresponsive { .. } => Started::Unresponsive,
		})
	}

	fn stderr(&self) -> String {
		std::fs::read(self.stderr_log())
			.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
			.unwrap_or_default()
	}

	fn addr(&self) -> String {
		self.target.socket_addr()
	}
}

/// A daemon this app started, which it asks to shut down when it quits.
#[derive(Clone)]
pub struct OwnedDaemon {
	client: CoreClient,
}

impl OwnedDaemon {
	/// Ask the daemon to shut down. Its core saves state and pauses running
	/// jobs after the reply, so the app does not wait for it to finish.
	///
	/// The request runs on its own thread under a deadline, so a daemon that
	/// is already shutting down cannot hold the quit.
	pub fn shut_down(&self) {
		let client = self.client.clone();
		let (done, finished) = std::sync::mpsc::channel();
		std::thread::spawn(move || {
			let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build()
			else {
				return;
			};
			let sent = runtime.block_on(async {
				tokio::time::timeout(
					SHUTDOWN_DEADLINE,
					client.send_raw_request(&DaemonRequest::Shutdown),
				)
				.await
			});
			match sent {
				Ok(Err(error)) => warn!(%error, "could not ask the bundled daemon to shut down"),
				Err(_) => warn!("the bundled daemon did not answer the shutdown request"),
				Ok(Ok(_)) => {}
			}
			let _ = done.send(());
		});
		let _ = finished.recv_timeout(SHUTDOWN_DEADLINE);
	}
}
