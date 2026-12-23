//! # Daemon handle
//!
//! The one handle on the daemon that every window shares. It owns the
//! [`Connection`] (one launcher, one follower, one event subscription) and
//! gives each window what it needs for the library it is bound to: the
//! domain clients and a [`WindowEvents`] filtered to that library. Cloning
//! shares the handle; nothing here opens a second connection.

use std::sync::Arc;

use tokio::sync::watch;
use uuid::Uuid;

use crate::client::Clients;
use crate::connection::{Connection, ConnectionState};
use crate::events_bus::{EventsBus, WindowEvents};
use crate::wire::LibraryInfo;

#[derive(Clone)]
pub struct DaemonHandle {
	connection: Arc<Connection>,
}

impl DaemonHandle {
	pub fn new(connection: Connection) -> Self {
		DaemonHandle {
			connection: Arc::new(connection),
		}
	}

	pub fn connection(&self) -> &Connection {
		&self.connection
	}

	pub fn state(&self) -> watch::Receiver<ConnectionState> {
		self.connection.state()
	}

	pub fn libraries(&self) -> watch::Receiver<Vec<LibraryInfo>> {
		self.connection.libraries()
	}

	pub fn reconnecting(&self) -> watch::Receiver<bool> {
		self.connection.reconnecting()
	}

	pub fn clients(&self) -> Clients {
		self.connection.clients()
	}

	pub fn bus(&self) -> &EventsBus {
		self.connection.bus()
	}

	/// The events for a window bound to `library`.
	pub fn window_events(&self, library: Uuid) -> WindowEvents {
		self.connection.bus().window(library)
	}

	/// The library a new window opens on when none is named: the first by
	/// name, `None` while the daemon has none.
	pub fn default_library(&self) -> Option<LibraryInfo> {
		self.connection.libraries().borrow().first().cloned()
	}

	/// The library with this id, if the daemon has it open.
	pub fn library(&self, id: Uuid) -> Option<LibraryInfo> {
		self.connection
			.libraries()
			.borrow()
			.iter()
			.find(|library| library.id == id)
			.cloned()
	}

	/// Whether two handles share one connection.
	pub fn same(&self, other: &DaemonHandle) -> bool {
		Arc::ptr_eq(&self.connection, &other.connection)
	}

	pub fn shut_down(&self) {
		self.connection.shut_down();
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use serde_json::json;
	use tokio::sync::mpsc;

	use super::*;
	use crate::events_bus::Signal;
	use crate::memory::MemoryClient;

	fn library(name: &str, id: u128) -> LibraryInfo {
		LibraryInfo {
			id: Uuid::from_u128(id),
			name: name.into(),
		}
	}

	#[tokio::test]
	async fn windows_share_one_subscription_and_hear_events_for_their_library() {
		let (a, b) = (library("Alpha", 1), library("Beta", 2));
		let client = std::sync::Arc::new(MemoryClient::online(vec![b.clone(), a.clone()]));
		let (tx, source) = mpsc::unbounded_channel();
		let handle = DaemonHandle::new(Connection::with_client(
			client,
			source,
			Duration::from_millis(50),
		));
		let mut libraries = handle.libraries();
		tokio::time::timeout(Duration::from_secs(5), libraries.wait_for(|l| l.len() == 2))
			.await
			.expect("libraries load")
			.expect("follower");
		assert_eq!(handle.default_library().map(|l| l.id), Some(a.id));

		let second = handle.clone();
		assert!(handle.same(&second));
		let mut first_window = handle.window_events(a.id);
		let mut second_window = second.window_events(a.id);
		let mut beta_window = second.window_events(b.id);
		assert_eq!(handle.connection().subscriptions(), 1);

		let created = json!({"ResourceChanged": {"resource_type": "file", "resource": {"name": "scratch.txt"}}});
		tx.send(created).expect("source");
		for window in [&mut first_window, &mut second_window, &mut beta_window] {
			let signal = tokio::time::timeout(Duration::from_secs(5), window.recv())
				.await
				.expect("delivered")
				.expect("bus");
			assert_eq!(signal.resource_name().as_deref(), Some("scratch.txt"));
		}

		tx.send(json!({"LibraryClosed": {"id": b.id.to_string(), "name": "Beta"}}))
			.expect("source");
		let signal = tokio::time::timeout(Duration::from_secs(5), beta_window.recv())
			.await
			.expect("delivered")
			.expect("bus");
		assert_eq!(
			signal,
			Signal::Library {
				kind: "LibraryClosed".into()
			}
		);
		assert!(first_window.recv_now().is_none());
	}
}
