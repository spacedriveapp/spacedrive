//! Windows. Every window shares the app's one daemon handle and is bound to
//! one library for its life: the library it was opened on, or, when the
//! daemon had none yet, the first one it reports. A window hears the events
//! for its library through the handle's bus, shows Reconnecting while the
//! daemon is lost, and refetches everything on a resync.
//!
//! Closing the last window leaves the app running, as Finder does; clicking
//! the Dock icon then opens a new one.

use std::collections::HashMap;

use gpui::prelude::FluentBuilder as _;
use gpui::{
	div, point, px, size, App, AppContext as _, Bounds, Context, Entity, Focusable as _, Global,
	IntoElement, ParentElement as _, Render, Styled as _, Task, Window, WindowBounds, WindowId,
	WindowOptions,
};
use tracing::info;

use sd_native::appearance;
use sd_native::root::WindowRoot;
use sd_native::shell::Shell;
use sd_native::state::{self, AppState};
use sd_native_model::WindowCx;
use sd_native_services::wire::Event;
use sd_native_services::{ConnectionState, Signal, Uuid};
use sd_native_theme::ActiveTheme as _;

/// How many recent events a window lists.
const RECENT: usize = 5;

/// Which library each open window is bound to.
#[derive(Default)]
struct Registry(HashMap<WindowId, Uuid>);

impl Global for Registry {}

/// The library of the active window, for ⌘N.
pub fn library_of_active(cx: &App) -> Option<Uuid> {
	let id = cx.active_window()?.window_id();
	cx.try_global::<Registry>()?.0.get(&id).copied()
}

/// Forget a closed window.
pub fn forget(id: WindowId, cx: &mut App) {
	cx.default_global::<Registry>().0.remove(&id);
}

/// Open a window bound to `library`, or to the first library once there is
/// one.
pub fn open(library: Option<Uuid>, cx: &mut App) {
	// Each new window steps down and right from the first, as Finder's do.
	let step = px(28.0 * (cx.windows().len() % 8) as f32);
	let centered = Bounds::centered(None, size(px(1280.0), px(860.0)), cx);
	let bounds = Bounds {
		origin: point(centered.origin.x + step, centered.origin.y + step),
		size: centered.size,
	};
	let title = library
		.and_then(|id| AppState::get(cx).handle.library(id))
		.map_or_else(|| "Spacedrive".to_owned(), |library| library.name);
	let options = WindowOptions {
		window_bounds: Some(WindowBounds::Windowed(bounds)),
		titlebar: Some(sd_native_platform::titlebar(title)),
		..Default::default()
	};
	let opened = cx.open_window(options, |window, cx| {
		let view = cx.new(|cx| LibraryWindow::new(library, window, cx));
		let focus = view.read(cx).shell.read(cx).focus_handle(cx);
		window.focus(&focus, cx);
		window
			.observe_window_appearance(|window, cx| {
				appearance::install(appearance::theme_for(window.appearance()), cx);
			})
			.detach();
		WindowRoot::build(view, cx)
	});
	match opened {
		Ok(_) => cx.activate(true),
		Err(error) => tracing::error!(%error, "could not open a window"),
	}
}

pub struct LibraryWindow {
	id: WindowId,
	library: Option<Uuid>,
	shell: Entity<Shell>,
	/// The app's connection state as this window shows it.
	shown: Entity<ConnectionState>,
	/// The latest events for this window's library, newest last.
	recent: Vec<String>,
	_listener: Option<Task<()>>,
	/// Daemon events for the window's [`WindowCx`] readers.
	events: tokio::sync::broadcast::Sender<Event>,
}

impl LibraryWindow {
	fn new(library: Option<Uuid>, window: &mut Window, cx: &mut Context<Self>) -> Self {
		let app = AppState::get(cx).clone();
		let shown = cx.new(|_| ConnectionState::Looking);
		let shell = Shell::build(shown.clone(), cx);
		cx.observe_in(&app.connection, window, |this, _, window, cx| {
			this.sync(window, cx)
		})
		.detach();
		cx.observe_in(&app.libraries, window, |this, _, window, cx| {
			this.sync(window, cx)
		})
		.detach();
		cx.observe(&app.reconnecting, |_, _, cx| cx.notify())
			.detach();
		let mut this = LibraryWindow {
			id: window.window_handle().window_id(),
			library: None,
			shell,
			shown,
			recent: Vec::new(),
			_listener: None,
			events: tokio::sync::broadcast::channel(64).0,
		};
		this.install_context(window, cx);
		if let Some(library) = library {
			this.bind(library, window, cx);
		}
		this.sync(window, cx);
		this
	}

	/// Bind this window to `library` and start hearing its events.
	fn bind(&mut self, library: Uuid, window: &mut Window, cx: &mut Context<Self>) {
		let handle = AppState::get(cx).handle.clone();
		self.library = Some(library);
		cx.default_global::<Registry>().0.insert(self.id, library);
		self._listener = Some(state::listen(
			handle.window_events(library),
			cx,
			|this, signal, cx| this.on_signal(signal, cx),
		));
		self.install_context(window, cx);
		window.refresh();
	}

	/// Give the window's readers (sidebar, inspector, Quick Look) the
	/// handle's clients and this window's library.
	fn install_context(&self, window: &Window, cx: &mut App) {
		WindowCx {
			clients: AppState::get(cx).handle.clients(),
			library_id: self.library,
			events: self.events.clone(),
		}
		.install(window, cx);
	}

	/// Follow the app's connection and library list.
	fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let app = AppState::get(cx).clone();
		if self.library.is_none() {
			if let Some(library) = app.handle.default_library() {
				self.bind(library.id, window, cx);
			}
		}
		let name = self
			.library
			.and_then(|id| app.handle.library(id))
			.map(|library| library.name);
		let connection = app.connection.read(cx).clone();
		let next = match (&connection, self.library, &name) {
			// Bound to a library the daemon no longer has open.
			(ConnectionState::Ready { .. }, Some(_), None) => {
				ConnectionState::Ready { library: None }
			}
			_ => state::bound(&connection, name.as_deref()),
		};
		self.shown.update(cx, |shown, cx| {
			if *shown != next {
				*shown = next;
				cx.notify();
			}
		});
		window.set_window_title(name.as_deref().unwrap_or("Spacedrive"));
		cx.notify();
	}

	fn on_signal(&mut self, signal: Signal, cx: &mut Context<Self>) {
		let handle = AppState::get(cx).handle.clone();
		let line = match &signal {
			Signal::Resource { resource_type, .. } => match signal.resource_name() {
				Some(name) => format!("{resource_type} changed: {name}"),
				None => format!("{resource_type} changed"),
			},
			Signal::Library { kind } => {
				handle.connection().refetch();
				kind.clone()
			}
			Signal::Resync => {
				// A full refetch: drop what the window holds and reload. Each
				// surface reloads its own data here as it lands.
				self.recent.clear();
				handle.connection().refetch();
				info!(library = ?self.library, "window refetched after a resync");
				"Refetched everything".to_owned()
			}
		};
		self.recent.push(line);
		let excess = self.recent.len().saturating_sub(RECENT);
		self.recent.drain(..excess);
		cx.notify();
	}
}

impl Render for LibraryWindow {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let reconnecting = *AppState::get(cx).reconnecting.read(cx);
		let theme = cx.theme();
		div()
			.relative()
			.size_full()
			.child(self.shell.clone())
			.when(reconnecting, |root| {
				root.child(
					div()
						.absolute()
						.top(px(18.0))
						.left_0()
						.right_0()
						.flex()
						.justify_center()
						.child(
							div()
								.px(px(12.0))
								.py(px(6.0))
								.rounded(theme.radius_lg)
								.border_1()
								.border_color(theme.app_line)
								.bg(theme.app_box)
								.text_color(theme.status_warning)
								.text_size(theme.text_sm)
								.child("Reconnecting to Spacedrive…"),
						),
				)
			})
			.when(!self.recent.is_empty(), |root| {
				root.child(
					div()
						.absolute()
						.bottom(px(22.0))
						.right(px(22.0))
						.flex()
						.flex_col()
						.gap(px(2.0))
						.px(px(10.0))
						.py(px(8.0))
						.rounded(theme.radius_lg)
						.border_1()
						.border_color(theme.app_line)
						.bg(theme.app_box)
						.text_color(theme.ink_dull)
						.text_size(theme.text_sm)
						.children(self.recent.iter().cloned()),
				)
			})
	}
}
