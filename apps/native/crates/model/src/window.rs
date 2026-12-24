//! The per-window context: which clients a window reads through, which
//! library it is on, and the daemon events it hears. gpui globals are per
//! app, so the global is a map from window to context.

use std::collections::HashMap;

use gpui::{App, Global, Window, WindowId};
use tokio::sync::broadcast;
use uuid::Uuid;

use sd_native_services::wire::Event;
use sd_native_services::Clients;

#[derive(Clone)]
pub struct WindowCx {
	pub clients: Clients,
	/// The library the window is on; none until one is open.
	pub library_id: Option<Uuid>,
	/// Daemon events, fanned out to every window.
	pub events: broadcast::Sender<Event>,
}

#[derive(Default)]
struct WindowCxs(HashMap<WindowId, WindowCx>);

impl Global for WindowCxs {}

impl WindowCx {
	/// Make this the context of `window`, replacing any it had.
	pub fn install(self, window: &Window, cx: &mut App) {
		let id = window.window_handle().window_id();
		cx.default_global::<WindowCxs>().0.insert(id, self);
	}

	/// The context of `window`, once installed.
	pub fn get<'a>(window: &Window, cx: &'a App) -> Option<&'a WindowCx> {
		let id = window.window_handle().window_id();
		cx.try_global::<WindowCxs>()?.0.get(&id)
	}

	/// A new receiver for the daemon's events.
	pub fn subscribe(&self) -> broadcast::Receiver<Event> {
		self.events.subscribe()
	}
}

/// Drop a window's context when it closes.
pub(crate) fn init(cx: &mut App) {
	cx.default_global::<WindowCxs>();
	cx.on_window_closed(|cx, id| {
		cx.global_mut::<WindowCxs>().0.remove(&id);
	})
	.detach();
}
