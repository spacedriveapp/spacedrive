//! # State
//!
//! The bridge from services to views. A service publishes a tokio watch
//! channel; [`mirror`] turns it into a gpui entity any window can observe, so
//! no view runs its own polling loop and the daemon stays the owner of the
//! state.

use gpui::{App, AppContext as _, Entity};
use tokio::sync::watch;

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
