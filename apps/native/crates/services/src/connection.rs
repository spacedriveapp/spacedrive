//! # Connection
//!
//! The app's link to its daemon. [`Connection::launch`] runs the launcher and
//! then follows the daemon on a runtime of its own, on its own thread, so the
//! window opens at once and the main thread never waits on a socket. It
//! publishes three watched values (the [`ConnectionState`] the shell shows,
//! the library list, and whether it is reconnecting after losing the daemon)
//! and pumps the app's one event subscription into an [`EventsBus`]. Nothing
//! here talks to gpui.
//!
//! When the daemon comes back after being lost, the bus gets
//! [`crate::events_bus::Signal::Resync`] so every window refetches. A library
//! event reloads the library list at once instead of at the next poll.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{watch, Notify};
use tracing::{info, warn};
use uuid::Uuid;

use sd_client::SubscriptionBroker;

use crate::client::{
	Client, Clients, ExplorerClient, FileOpsClient, LiveClient, SearchClient, SidebarClient,
	TagsClient, ThumbsClient,
};
use crate::events_bus::{EventSource, EventsBus, EVENT_TYPES};
use crate::launcher::{self, Failure, LiveHost, Outcome, Owned, Phase, Target};
use crate::wire::LibraryInfo;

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

/// The sending side of a connection, owned by its thread.
struct Link {
	state: watch::Sender<ConnectionState>,
	libraries: watch::Sender<Vec<LibraryInfo>>,
	reconnecting: watch::Sender<bool>,
	bus: EventsBus,
	wake: Arc<Notify>,
	subscriptions: Arc<AtomicUsize>,
}

/// A running connection. Dropping it stops the follower.
pub struct Connection {
	state: watch::Receiver<ConnectionState>,
	libraries: watch::Receiver<Vec<LibraryInfo>>,
	reconnecting: watch::Receiver<bool>,
	clients: Clients,
	bus: EventsBus,
	wake: Arc<Notify>,
	subscriptions: Arc<AtomicUsize>,
	owned: Owned,
}

impl Connection {
	/// Find or start the daemon `target` names, then follow it.
	pub fn launch(target: Target) -> Self {
		let (socket_addr, data_dir) = (target.socket_addr(), target.data_dir());
		let client = Arc::new(LiveClient::new(socket_addr.clone(), data_dir.clone()));
		let owned = Owned::default();
		let started = owned.clone();
		let follower = client.clone();
		Connection::spawn(Clients::from_one(client), owned, move |link| async move {
			let host = LiveHost::new(target, started);
			let phases = link.state.clone();
			let report = move |phase: Phase| {
				phases.send_replace(phase.into());
			};
			match launcher::launch(&host, &report).await {
				Outcome::Failed(failure) => {
					link.state.send_replace(ConnectionState::Failed(failure));
					return;
				}
				Outcome::Started | Outcome::Attached => {}
			}
			let source = subscribe(&link, socket_addr, data_dir);
			drive(follower.as_ref(), Some(source), &link, FOLLOW_POLL).await;
		})
	}

	/// Follow a daemon that is already running, without the launcher. The
	/// preview harness uses this against its own daemon.
	pub fn attach(socket_addr: String, data_dir: PathBuf) -> Self {
		let client = Arc::new(LiveClient::new(socket_addr.clone(), data_dir.clone()));
		let follower = client.clone();
		Connection::spawn(
			Clients::from_one(client),
			Owned::default(),
			move |link| async move {
				let source = subscribe(&link, socket_addr, data_dir);
				drive(follower.as_ref(), Some(source), &link, FOLLOW_POLL).await;
			},
		)
	}

	/// Follow `client`, reading events from `source`, polling every `every`.
	/// Tests use this with the in-memory client and a channel.
	pub fn with_client<C, S>(client: Arc<C>, source: S, every: Duration) -> Self
	where
		C: Client
			+ ExplorerClient
			+ FileOpsClient
			+ SidebarClient
			+ TagsClient
			+ SearchClient
			+ ThumbsClient,
		S: EventSource + Send + 'static,
	{
		let follower = client.clone();
		Connection::spawn(
			Clients::from_one(client),
			Owned::default(),
			move |link| async move {
				link.subscriptions.fetch_add(1, Ordering::Relaxed);
				drive(follower.as_ref(), Some(source), &link, every).await;
			},
		)
	}

	fn spawn<F, Fut>(clients: Clients, owned: Owned, task: F) -> Self
	where
		F: FnOnce(Link) -> Fut + Send + 'static,
		Fut: std::future::Future<Output = ()>,
	{
		let (state_tx, state) = watch::channel(ConnectionState::Looking);
		let (libraries_tx, libraries) = watch::channel(Vec::new());
		let (reconnecting_tx, reconnecting) = watch::channel(false);
		let bus = EventsBus::default();
		let wake = Arc::new(Notify::new());
		let subscriptions = Arc::new(AtomicUsize::new(0));
		run(
			Link {
				state: state_tx,
				libraries: libraries_tx,
				reconnecting: reconnecting_tx,
				bus: bus.clone(),
				wake: wake.clone(),
				subscriptions: subscriptions.clone(),
			},
			task,
		);
		Connection {
			state,
			libraries,
			reconnecting,
			clients,
			bus,
			wake,
			subscriptions,
			owned,
		}
	}

	pub fn state(&self) -> watch::Receiver<ConnectionState> {
		self.state.clone()
	}

	/// Every library the daemon has open, by name. Kept while the daemon is
	/// lost, so windows stay bound.
	pub fn libraries(&self) -> watch::Receiver<Vec<LibraryInfo>> {
		self.libraries.clone()
	}

	/// The ids of [`Self::libraries`], in the same order.
	pub fn library_ids(&self) -> Vec<Uuid> {
		self.libraries
			.borrow()
			.iter()
			.map(|library| library.id)
			.collect()
	}

	/// True from losing a daemon the app was connected to until it answers
	/// again.
	pub fn reconnecting(&self) -> watch::Receiver<bool> {
		self.reconnecting.clone()
	}

	/// The domain clients, shared by every window.
	pub fn clients(&self) -> Clients {
		self.clients.clone()
	}

	pub fn bus(&self) -> &EventsBus {
		&self.bus
	}

	/// How many daemon event subscriptions this connection opened.
	pub fn subscriptions(&self) -> usize {
		self.subscriptions.load(Ordering::Relaxed)
	}

	/// Check the daemon and reload the library list now, not at the next
	/// poll.
	pub fn refetch(&self) {
		self.wake.notify_one();
	}

	/// Stop the daemon if this app started it, including one still starting
	/// or one that never answered. A daemon it found is left running.
	pub fn shut_down(&self) {
		self.owned.shut_down();
	}
}

/// The app's one subscription, through sd-client's broker. It must run on
/// the connection's runtime, which spawns the broker's tasks.
fn subscribe(
	link: &Link,
	socket_addr: String,
	data_dir: PathBuf,
) -> sd_client::BrokerSubscription<Value> {
	let broker = SubscriptionBroker::new(socket_addr, data_dir);
	let source = broker.subscribe(EVENT_TYPES.iter().map(|t| (*t).to_owned()).collect(), None);
	link.subscriptions.fetch_add(1, Ordering::Relaxed);
	info!(
		daemon_connections = broker.connection_count(),
		"subscribed to daemon events"
	);
	source
}

/// Run `task` on a runtime on its own thread.
fn run<F, Fut>(link: Link, task: F)
where
	F: FnOnce(Link) -> Fut + Send + 'static,
	Fut: std::future::Future<Output = ()>,
{
	let spawned = std::thread::Builder::new()
		.name("sd-native-connection".into())
		.spawn(move || {
			let runtime = tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build();
			match runtime {
				Ok(runtime) => runtime.block_on(task(link)),
				Err(error) => {
					link.state.send_replace(ConnectionState::Failed(Failure {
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

/// Follow the daemon and pump `source` into the bus until nobody reads the
/// state. A source that ends leaves the follower running.
async fn drive<S: EventSource>(
	client: &dyn Client,
	mut source: Option<S>,
	link: &Link,
	every: Duration,
) {
	let pumping = async {
		if let Some(source) = source.as_mut() {
			while let Some(event) = source.next().await {
				if link.bus.publish(&event) {
					link.wake.notify_one();
				}
			}
		}
		std::future::pending::<()>().await
	};
	tokio::select! {
		() = follow(client, link, every) => {}
		() = pumping => {}
	}
}

/// Publish the daemon's state every `every`, or when woken, until nobody
/// reads it.
///
/// The library shown is the first by name. A daemon that answers but whose
/// library list fails or stalls counts as still looking, which covers one
/// still opening its libraries.
async fn follow(client: &dyn Client, link: &Link, every: Duration) {
	let mut connected = false;
	let mut lost = false;
	while !link.state.is_closed() {
		let (next, libraries) = if client.ping().await {
			let libraries = tokio::time::timeout(LIBRARIES_LIMIT, client.libraries())
				.await
				.unwrap_or_else(|_| Err(anyhow::anyhow!("no answer in {LIBRARIES_LIMIT:?}")));
			match libraries {
				Ok(mut libraries) => {
					libraries.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
					let library = libraries.first().map(|library| library.name.clone());
					(ConnectionState::Ready { library }, Some(libraries))
				}
				Err(error) => {
					warn!(error = %format!("{error:#}"), "the daemon answers but its libraries did not load");
					(ConnectionState::Looking, None)
				}
			}
		} else {
			(ConnectionState::Looking, None)
		};

		if let Some(libraries) = libraries {
			link.libraries.send_if_modified(|current| {
				let changed = !same_libraries(current, &libraries);
				*current = libraries;
				changed
			});
		}
		let ready = matches!(next, ConnectionState::Ready { .. });
		link.state.send_if_modified(|state| {
			let changed = *state != next;
			*state = next;
			changed
		});
		if ready {
			if lost {
				lost = false;
				info!("the daemon is back; every window refetches");
				link.reconnecting.send_replace(false);
				link.bus.resync();
			}
			connected = true;
		} else if connected && !lost {
			lost = true;
			warn!("lost the daemon; reconnecting");
			link.reconnecting.send_replace(true);
		}

		tokio::select! {
			() = tokio::time::sleep(every) => {}
			() = link.wake.notified() => {}
		}
	}
}

fn same_libraries(a: &[LibraryInfo], b: &[LibraryInfo]) -> bool {
	a.len() == b.len()
		&& a.iter()
			.zip(b)
			.all(|(a, b)| a.id == b.id && a.name == b.name)
}

#[cfg(test)]
mod tests {
	use tokio::sync::mpsc;

	use super::*;
	use crate::memory::MemoryClient;

	fn library(name: &str) -> LibraryInfo {
		LibraryInfo {
			id: Uuid::new_v4(),
			name: name.into(),
		}
	}

	fn link() -> (
		Link,
		watch::Receiver<ConnectionState>,
		watch::Receiver<bool>,
	) {
		let (state, state_rx) = watch::channel(ConnectionState::Looking);
		let (reconnecting, reconnecting_rx) = watch::channel(false);
		let link = Link {
			state,
			libraries: watch::channel(Vec::new()).0,
			reconnecting,
			bus: EventsBus::default(),
			wake: Arc::new(Notify::new()),
			subscriptions: Arc::new(AtomicUsize::new(0)),
		};
		(link, state_rx, reconnecting_rx)
	}

	async fn next(rx: &mut watch::Receiver<ConnectionState>) -> ConnectionState {
		rx.changed().await.expect("the follower stopped");
		rx.borrow_and_update().clone()
	}

	#[tokio::test(start_paused = true)]
	async fn follows_the_daemon_and_names_the_first_library() {
		let client = Arc::new(MemoryClient::online(vec![library("Work"), library("Demo")]));
		let (link, mut rx, _reconnecting) = link();
		let follower = {
			let client = client.clone();
			tokio::spawn(async move { follow(client.as_ref(), &link, FOLLOW_POLL).await })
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
		let (link, mut rx, _reconnecting) = link();
		let follower = {
			let client = client.clone();
			tokio::spawn(async move { follow(client.as_ref(), &link, FOLLOW_POLL).await })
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

	#[tokio::test(start_paused = true)]
	async fn losing_the_daemon_reconnects_and_resyncs() {
		let demo = library("Demo");
		let client = Arc::new(MemoryClient::online(vec![demo.clone()]));
		let (link, mut rx, mut reconnecting) = link();
		let mut window = link.bus.window(demo.id);
		let follower = {
			let client = client.clone();
			tokio::spawn(async move { follow(client.as_ref(), &link, FOLLOW_POLL).await })
		};
		next(&mut rx).await;
		assert!(!*reconnecting.borrow());

		client.set_online(false);
		reconnecting.changed().await.expect("follower");
		assert!(*reconnecting.borrow_and_update());

		client.set_online(true);
		reconnecting.changed().await.expect("follower");
		assert!(!*reconnecting.borrow_and_update());
		assert_eq!(window.recv().await, Some(crate::events_bus::Signal::Resync));

		drop(rx);
		follower.abort();
	}

	#[tokio::test]
	async fn a_library_event_reloads_the_list_before_the_next_poll() {
		let demo = library("Demo");
		let client = Arc::new(MemoryClient::online(vec![demo.clone()]));
		let (tx, source) = mpsc::unbounded_channel();
		// An hour between polls: only the event can reload the list in time.
		let connection = Connection::with_client(client.clone(), source, Duration::from_secs(3600));
		let mut libraries = connection.libraries();
		tokio::time::timeout(Duration::from_secs(5), libraries.wait_for(|l| l.len() == 1))
			.await
			.expect("first load")
			.expect("follower");

		let work = library("Work");
		client.set_libraries(vec![demo.clone(), work.clone()]);
		tx.send(serde_json::json!({"LibraryCreated": {"id": work.id.to_string(), "name": "Work"}}))
			.expect("source");
		tokio::time::timeout(Duration::from_secs(5), libraries.wait_for(|l| l.len() == 2))
			.await
			.expect("the event reloads the list")
			.expect("follower");
		assert_eq!(connection.library_ids(), vec![demo.id, work.id]);
	}
}
