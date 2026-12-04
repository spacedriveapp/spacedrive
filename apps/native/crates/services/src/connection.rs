//! # Connection
//!
//! The app's link to its daemon, as one watched state. [`Connection::launch`]
//! runs the launcher and then follows the daemon on a runtime of its own, on
//! its own thread, so the window opens at once and the main thread never
//! waits on a socket. The shell reads the state; nothing else here talks to
//! gpui.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tracing::warn;

use crate::client::{Client, LiveClient};
use crate::launcher::{self, Failure, LiveHost, Outcome, Owned, Phase, Target};

/// How often a connected app checks the daemon and its libraries.
pub const FOLLOW_POLL: Duration = Duration::from_secs(2);

/// How long the library list may take. A daemon that answers pings and then
/// stalls must not stop the follower from noticing.
const LIBRARIES_LIMIT: Duration = Duration::from_secs(5);

/// What the shell shows about the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
	/// Asking whether a daemon answers, at launch or after losing it.
	Looking,
	/// No daemon answers and this build has none to start.
	Waiting { addr: String },
	/// The bundled daemon is starting.
	Starting,
	/// Connected. `library` is the library the app shows, `None` when the
	/// daemon has none open.
	Ready { library: Option<String> },
	/// The bundled daemon could not start. Terminal until the app restarts.
	Failed(Failure),
}

impl From<Phase> for ConnectionState {
	fn from(phase: Phase) -> Self {
		match phase {
			Phase::Looking => ConnectionState::Looking,
			Phase::Waiting { addr } => ConnectionState::Waiting { addr },
			Phase::Starting => ConnectionState::Starting,
		}
	}
}

/// A running connection. Dropping every receiver of its state stops it.
pub struct Connection {
	state: watch::Receiver<ConnectionState>,
	owned: Owned,
}

impl Connection {
	/// Find or start the daemon `target` names, then follow it.
	pub fn launch(target: Target) -> Self {
		let (tx, state) = watch::channel(ConnectionState::Looking);
		let owned: Owned = Arc::new(Mutex::new(None));
		let started = owned.clone();
		run(tx, move |tx| async move {
			let client = LiveClient::new(target.socket_addr(), target.data_dir());
			let host = LiveHost::new(target, started);
			let phases = tx.clone();
			let report = move |phase: Phase| {
				phases.send_replace(phase.into());
			};
			match launcher::launch(&host, &report).await {
				Outcome::Failed(failure) => {
					tx.send_replace(ConnectionState::Failed(failure));
					return;
				}
				Outcome::Started | Outcome::Attached => {}
			}
			follow(&client, &tx, FOLLOW_POLL).await;
		});
		Connection { state, owned }
	}

	/// Follow a daemon that is already running, without the launcher. The
	/// preview harness uses this against its own daemon.
	pub fn attach(socket_addr: String, data_dir: PathBuf) -> Self {
		let (tx, state) = watch::channel(ConnectionState::Looking);
		run(tx, move |tx| async move {
			let client = LiveClient::new(socket_addr, data_dir);
			follow(&client, &tx, FOLLOW_POLL).await;
		});
		Connection {
			state,
			owned: Arc::default(),
		}
	}

	pub fn state(&self) -> watch::Receiver<ConnectionState> {
		self.state.clone()
	}

	/// Stop the daemon if this app started it, including one still starting
	/// or one that never answered. A daemon it found is left running.
	pub fn shut_down(&self) {
		let owned = self.owned.lock().unwrap_or_else(|p| p.into_inner()).take();
		if let Some(daemon) = owned {
			daemon.shut_down();
		}
	}
}

/// Run `task` on a runtime on its own thread.
fn run<F, Fut>(tx: watch::Sender<ConnectionState>, task: F)
where
	F: FnOnce(watch::Sender<ConnectionState>) -> Fut + Send + 'static,
	Fut: std::future::Future<Output = ()>,
{
	let spawned = std::thread::Builder::new()
		.name("sd-native-connection".into())
		.spawn(move || {
			let runtime = tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build();
			match runtime {
				Ok(runtime) => runtime.block_on(task(tx)),
				Err(error) => {
					tx.send_replace(ConnectionState::Failed(Failure {
						reason: format!("Could not start the connection runtime: {error}"),
						log_tail: Vec::new(),
					}));
				}
			}
		});
	if let Err(error) = spawned {
		warn!(%error, "could not start the connection thread");
	}
}

/// Publish the daemon's state every `every` until nobody reads it.
///
/// The library shown is the first by name. A daemon that answers but whose
/// library list fails or stalls counts as still looking, which covers one still opening
/// its libraries.
pub async fn follow(client: &dyn Client, tx: &watch::Sender<ConnectionState>, every: Duration) {
	while !tx.is_closed() {
		let next = if client.ping().await {
			let libraries = tokio::time::timeout(LIBRARIES_LIMIT, client.libraries())
				.await
				.unwrap_or_else(|_| Err(anyhow::anyhow!("no answer in {LIBRARIES_LIMIT:?}")));
			match libraries {
				Ok(mut libraries) => {
					libraries.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
					ConnectionState::Ready {
						library: libraries.into_iter().next().map(|library| library.name),
					}
				}
				Err(error) => {
					warn!(error = %format!("{error:#}"), "the daemon answers but its libraries did not load");
					ConnectionState::Looking
				}
			}
		} else {
			ConnectionState::Looking
		};
		tx.send_if_modified(|state| {
			let changed = *state != next;
			*state = next;
			changed
		});
		tokio::time::sleep(every).await;
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use uuid::Uuid;

	use super::*;
	use crate::memory::MemoryClient;
	use crate::wire::LibraryInfo;

	fn library(name: &str) -> LibraryInfo {
		LibraryInfo {
			id: Uuid::new_v4(),
			name: name.into(),
		}
	}

	async fn next(rx: &mut watch::Receiver<ConnectionState>) -> ConnectionState {
		rx.changed().await.expect("the follower stopped");
		rx.borrow_and_update().clone()
	}

	#[tokio::test(start_paused = true)]
	async fn follows_the_daemon_and_names_the_first_library() {
		let client = Arc::new(MemoryClient::online(vec![library("Work"), library("Demo")]));
		let (tx, mut rx) = watch::channel(ConnectionState::Looking);
		let follower = {
			let client = client.clone();
			tokio::spawn(async move { follow(client.as_ref(), &tx, FOLLOW_POLL).await })
		};

		assert_eq!(
			next(&mut rx).await,
			ConnectionState::Ready {
				library: Some("Demo".into())
			}
		);

		client.set_online(false);
		assert_eq!(next(&mut rx).await, ConnectionState::Looking);

		client.set_libraries(Vec::new());
		client.set_online(true);
		assert_eq!(
			next(&mut rx).await,
			ConnectionState::Ready { library: None }
		);

		drop(rx);
		follower
			.await
			.expect("the follower ends once nobody reads it");
	}

	#[tokio::test(start_paused = true)]
	async fn a_stalled_library_list_counts_as_lost() {
		let client = Arc::new(MemoryClient::online(vec![library("Demo")]));
		let (tx, mut rx) = watch::channel(ConnectionState::Looking);
		let follower = {
			let client = client.clone();
			tokio::spawn(async move { follow(client.as_ref(), &tx, FOLLOW_POLL).await })
		};
		assert_eq!(
			next(&mut rx).await,
			ConnectionState::Ready {
				library: Some("Demo".into())
			}
		);

		client.set_stalled(true);
		assert_eq!(next(&mut rx).await, ConnectionState::Looking);

		drop(rx);
		follower.abort();
	}
}
