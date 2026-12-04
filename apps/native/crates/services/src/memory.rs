//! An in-memory [`Client`] for unit tests. It is compiled only for this
//! crate's tests and for crates that enable `test-support` as a
//! dev-dependency, so it never reaches a build of the app.

use std::sync::Mutex;

use async_trait::async_trait;

use crate::client::Client;
use crate::wire::LibraryInfo;

#[derive(Default)]
pub struct MemoryClient {
	state: Mutex<State>,
}

#[derive(Default)]
struct State {
	online: bool,
	/// Answers pings but never answers the library list.
	stalled: bool,
	libraries: Vec<LibraryInfo>,
}

impl MemoryClient {
	/// A daemon that answers and has these libraries open.
	pub fn online(libraries: Vec<LibraryInfo>) -> Self {
		MemoryClient {
			state: Mutex::new(State {
				online: true,
				stalled: false,
				libraries,
			}),
		}
	}

	pub fn set_online(&self, online: bool) {
		self.lock().online = online;
	}

	pub fn set_stalled(&self, stalled: bool) {
		self.lock().stalled = stalled;
	}

	pub fn set_libraries(&self, libraries: Vec<LibraryInfo>) {
		self.lock().libraries = libraries;
	}

	fn lock(&self) -> std::sync::MutexGuard<'_, State> {
		self.state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
	}
}

#[async_trait]
impl Client for MemoryClient {
	async fn ping(&self) -> bool {
		self.lock().online
	}

	async fn libraries(&self) -> anyhow::Result<Vec<LibraryInfo>> {
		let (stalled, answer) = {
			let state = self.lock();
			let answer = if state.online {
				Ok(state.libraries.clone())
			} else {
				Err(anyhow::anyhow!("the daemon is not answering"))
			};
			(state.stalled, answer)
		};
		if stalled {
			std::future::pending::<()>().await;
		}
		answer
	}
}
