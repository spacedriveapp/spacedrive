//! # State
//!
//! The bridge from services to views. A service publishes a tokio watch
//! channel; [`mirror`] turns it into a gpui entity any window can observe, so
//! no view runs its own polling loop and the daemon stays the owner of the
//! state. [`AppState`] is the process-wide half: the one daemon handle and
//! the entities every window reads. [`listen`] feeds a window the signals of
//! the library it is bound to.

use gpui::{App, AppContext as _, Context, Entity, Global, Task};
use tokio::sync::watch;

use sd_native_services::wire::LibraryInfo;
use sd_native_services::{ConnectionState, DaemonHandle, Signal, WindowEvents};

/// Mirror `rx` into an entity. The entity notifies its observers on every
/// change, and the task ends when the channel closes or the entity is
/// released.
pub fn mirror<T>(mut rx: watch::Receiver<T>, cx: &mut App) -> Entity<T>
where
	T: Clone + Send + Sync + 'static,
{
	let entity = cx.new(|_| rx.borrow_and_update().clone());
	let weak = entity.downgrade();
	let task = cx.spawn(async move |cx| {
		while rx.changed().await.is_ok() {
			let value = rx.borrow_and_update().clone();
			let updated = weak.update(cx, |state, cx| {
				*state = value;
				cx.notify();
			});
			if updated.is_err() {
				break;
			}
		}
	});
	// Dropping the task drops the receiver, which stops a follower whose
	// state never changes again.
	cx.observe_release(&entity, move |_, _| drop(task)).detach();
	entity
}

/// What every window shares: one daemon handle, and its state, library list
/// and reconnecting flag as entities.
#[derive(Clone)]
pub struct AppState {
	pub handle: DaemonHandle,
	pub connection: Entity<ConnectionState>,
	pub libraries: Entity<Vec<LibraryInfo>>,
	pub reconnecting: Entity<bool>,
}

impl Global for AppState {}

impl AppState {
	/// Make `handle` the app's daemon handle.
	pub fn install(handle: DaemonHandle, cx: &mut App) {
		let state = AppState {
			connection: mirror(handle.state(), cx),
			libraries: mirror(handle.libraries(), cx),
			reconnecting: mirror(handle.reconnecting(), cx),
			handle,
		};
		cx.set_global(state);
	}

	pub fn get(cx: &App) -> &AppState {
		cx.global::<AppState>()
	}

	pub fn try_get(cx: &App) -> Option<&AppState> {
		cx.try_global::<AppState>()
	}
}

/// What a window bound to `library` shows of the app's connection: the
/// daemon's state, naming the window's own library once connected rather
/// than the app's first.
pub fn bound(state: &ConnectionState, library: Option<&str>) -> ConnectionState {
	match (state, library) {
		(ConnectionState::Ready { .. }, Some(name)) => ConnectionState::Ready {
			library: Some(name.to_owned()),
		},
		(other, _) => other.clone(),
	}
}

/// Feed `events` to the view on the main thread until the view or the bus is
/// gone. Drop the task to stop.
pub fn listen<V: 'static>(
	mut events: WindowEvents,
	cx: &mut Context<V>,
	mut on_signal: impl FnMut(&mut V, Signal, &mut Context<V>) + 'static,
) -> Task<()> {
	cx.spawn(async move |this, cx| {
		while let Some(signal) = events.recv().await {
			if this
				.update(cx, |view, cx| on_signal(view, signal, cx))
				.is_err()
			{
				break;
			}
		}
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_bound_window_names_its_own_library() {
		let ready = ConnectionState::Ready {
			library: Some("Alpha".into()),
		};
		assert_eq!(
			bound(&ready, Some("Beta")),
			ConnectionState::Ready {
				library: Some("Beta".into())
			}
		);
		assert_eq!(bound(&ready, None), ready);
		assert_eq!(
			bound(&ConnectionState::Looking, Some("Beta")),
			ConnectionState::Looking
		);
	}
}
