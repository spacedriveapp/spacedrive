//! Windows. Every window shares the app's one daemon handle and is bound to
//! one library for its life: the library it was opened on, or, when the
//! daemon had none yet, the first one it reports. A window hears the events
//! for its library through the handle's bus and passes them on to its
//! [`WindowCx`] readers, shows Reconnecting while the daemon is lost, and
//! refetches everything on a resync. When the daemon says its library closed
//! or was deleted, the window lets go of it and stays empty. A library that
//! is only missing from the list (a restarted daemon answering none yet)
//! leaves the window empty until it comes back.
//!
//! Closing the last window leaves the app running, as Finder does; clicking
//! the Dock icon then opens a new one.

use std::collections::HashMap;

use gpui::prelude::FluentBuilder as _;
use gpui::{
	div, point, px, size, AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity,
	Focusable as _, Global, IntoElement, ParentElement as _, Render, Styled as _, Task, Window,
	WindowBounds, WindowId, WindowOptions,
};
use tracing::info;

use sd_native::appearance;
use sd_native::root::WindowRoot;
use sd_native::shell::Shell;
use sd_native::state::{self, AppState};
use sd_native_model::session::SessionLink;
use sd_native_model::WindowCx;
use sd_native_services::wire::Event;
use sd_native_services::{ConnectionState, Signal, Uuid};
use sd_native_theme::ActiveTheme as _;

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
	handle: AnyWindowHandle,
	library: Option<Uuid>,
	/// The library the installed [`WindowCx`] carries: the bound one, or none
	/// while the daemon is ready without it.
	installed: Option<Uuid>,
	/// The daemon said this window's library closed or was deleted. The
	/// window stays library-less rather than taking another library's place.
	closed: bool,
	shell: Entity<Shell>,
	/// The app's connection state as this window shows it.
	shown: Entity<ConnectionState>,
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
			handle: window.window_handle(),
			library: None,
			installed: None,
			closed: false,
			shell,
			shown,
			_listener: None,
			events: tokio::sync::broadcast::channel(64).0,
		};
		this.install_context(None, window, cx);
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
		self.install_context(Some(library), window, cx);
		window.refresh();
	}

	/// The window's library was closed: stop hearing its events and hand the
	/// readers a context without it, so they stop querying it.
	fn unbind(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		info!(library = ?self.library, "the window's library closed");
		self.library = None;
		self.closed = true;
		self._listener = None;
		cx.default_global::<Registry>().0.remove(&self.id);
		// Sync installs the library-less context and shows the window empty
		// even while the list still has the library. `closed` keeps it from
		// binding again.
		self.sync(window, cx);
	}

	/// Give the window's readers (sidebar, inspector, Quick Look) the
	/// handle's clients and `library`, and connect the explorer to it.
	fn install_context(&mut self, library: Option<Uuid>, window: &Window, cx: &mut App) {
		self.installed = library;
		WindowCx {
			clients: AppState::get(cx).handle.clients(),
			library_id: library,
			events: self.events.clone(),
		}
		.install(window, cx);
		let link = WindowCx::get(window, cx)
			.and_then(|window_cx| SessionLink::from_window(window_cx, None));
		let session = self.shell.read(cx).session().clone();
		session.update(cx, |session, cx| match link {
			Some(link) => session.connect(link, cx),
			None => session.disconnect(cx),
		});
	}

	/// Follow the app's connection and library list.
	fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let app = AppState::get(cx).clone();
		if self.library.is_none() && !self.closed {
			if let Some(library) = app.handle.default_library() {
				self.bind(library.id, window, cx);
			}
		}
		let connection = app.connection.read(cx).clone();
		let name = self
			.library
			.and_then(|id| app.handle.library(id))
			.map(|library| library.name);
		// Bound to a library the daemon does not list. Without word that it
		// closed, the window shows no library and keeps its binding, so it
		// takes the library back when the list has it again.
		let ready = matches!(connection, ConnectionState::Ready { .. });
		let missing = ready && self.library.is_some() && name.is_none();
		let context = if missing { None } else { self.library };
		if context != self.installed {
			self.install_context(context, window, cx);
			window.refresh();
		}
		let next = if (self.closed || missing) && ready {
			ConnectionState::Ready { library: None }
		} else {
			state::bound(&connection, name.as_deref())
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
		// Hand it to the readers of this window's context, the sidebar among
		// them. Nobody listening is fine.
		if let Some(event) = signal.wire_event() {
			let _ = self.events.send(event);
		}
		match &signal {
			Signal::Resource { .. } => {}
			Signal::Library { kind } => {
				// The bus hands a window only its own library's events.
				if kind == "LibraryClosed" || kind == "LibraryDeleted" {
					self.release(cx);
				}
				handle.connection().refetch();
			}
			Signal::Resync => {
				// The listing hears it as a `Refresh` and reads itself again.
				handle.connection().refetch();
				info!(library = ?self.library, "window refetched after a resync");
			}
		}
		cx.notify();
	}

	/// Unbind once this update is done: the listener calling in is the task
	/// `unbind` drops, and unbinding needs the window.
	fn release(&self, cx: &mut Context<Self>) {
		let this = cx.entity().downgrade();
		let handle = self.handle;
		cx.defer(move |cx| {
			let _ = handle.update(cx, |_, window, cx| {
				this.update(cx, |this, cx| {
					if !this.closed {
						this.unbind(window, cx);
					}
				})
			});
		});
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
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;
	use std::time::{Duration, Instant};

	use gpui::{TestAppContext, WindowHandle};
	use sd_native_services::memory::MemoryClient;
	use sd_native_services::wire::LibraryInfo;
	use sd_native_services::{Connection, DaemonHandle};
	use serde_json::{json, Value};
	use tokio::sync::mpsc;

	use super::*;

	const ALPHA: Uuid = Uuid::from_u128(1);
	const BETA: Uuid = Uuid::from_u128(2);

	fn library(name: &str, id: Uuid) -> LibraryInfo {
		LibraryInfo {
			id,
			name: name.into(),
		}
	}

	/// A window bound to `bound` over a daemon that has Alpha and Beta open.
	/// `send` plays the daemon's event stream.
	struct Fixture {
		memory: Arc<MemoryClient>,
		send: mpsc::UnboundedSender<Value>,
		window: WindowHandle<LibraryWindow>,
	}

	fn fixture(bound: Uuid, cx: &mut TestAppContext) -> Fixture {
		let memory = Arc::new(MemoryClient::online(vec![
			library("Alpha", ALPHA),
			library("Beta", BETA),
		]));
		let (send, source) = mpsc::unbounded_channel();
		let handle = DaemonHandle::new(Connection::with_client(
			memory.clone(),
			source,
			Duration::from_millis(20),
		));
		// The daemon answers on its own thread; the window needs its libraries.
		let limit = Instant::now() + Duration::from_secs(5);
		while handle.libraries().borrow().len() < 2 || handle.default_library().is_none() {
			assert!(Instant::now() < limit, "the daemon did not answer");
			std::thread::sleep(Duration::from_millis(5));
		}
		cx.executor().allow_parking();
		cx.update(|cx| {
			gpui_component::init(cx);
			appearance::install(sd_native_theme::ThemeName::Dark, cx);
			AppState::install(handle, cx);
		});
		let window = cx.add_window(|window, cx| LibraryWindow::new(Some(bound), window, cx));
		Fixture {
			memory,
			send,
			window,
		}
	}

	/// The library the window's installed context is on.
	fn installed(window: &WindowHandle<LibraryWindow>, cx: &mut TestAppContext) -> Option<Uuid> {
		window
			.update(cx, |_, window, cx| {
				WindowCx::get(window, cx).expect("a context").library_id
			})
			.expect("the window is open")
	}

	/// Whether the window's explorer is connected and listing.
	fn listing(window: &WindowHandle<LibraryWindow>, cx: &mut TestAppContext) -> bool {
		window
			.update(cx, |this, _, cx| {
				let session = this.shell.read(cx).session().clone();
				let listing = session.read(cx).source().is_some();
				listing
			})
			.expect("the window is open")
	}

	/// Let the app and the daemon's thread run until `done`.
	fn settle(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
		let limit = Instant::now() + Duration::from_secs(5);
		while !done(cx) {
			assert!(Instant::now() < limit, "the window did not settle");
			std::thread::sleep(Duration::from_millis(5));
			cx.run_until_parked();
		}
	}

	/// A window on a folder with three rows, focused and listed.
	fn browsing(
		cx: &mut TestAppContext,
	) -> (
		Arc<MemoryClient>,
		gpui::VisualTestContext,
		Entity<LibraryWindow>,
	) {
		use sd_native_services::memory::file;
		use sd_native_services::wire::{EntryKind, SdPath};

		let home = SdPath::Physical {
			device_slug: "local".into(),
			path: std::env::var_os("HOME").map_or_else(|| "/".into(), Into::into),
		};
		let Fixture { memory, window, .. } = fixture(ALPHA, cx);
		memory.set_folder(
			home.clone(),
			vec![
				file(&home, "a.txt", EntryKind::File),
				file(&home, "b.txt", EntryKind::File),
				file(&home, "c.txt", EntryKind::File),
			],
		);
		// Not `shell::register`: its thumbnail provider would call a daemon
		// on this machine.
		cx.update(|cx| {
			sd_native_model::register(cx);
			sd_native_explorer::register(cx);
			sd_native_inspector::register(cx);
			sd_native_quickpreview::register(cx);
		});
		let view = window.root(cx).expect("the window is open");
		let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
		vcx.update(|window, cx| {
			window.activate_window();
			let session = view.read(cx).shell.read(cx).session().clone();
			// The folder was filled after the window first listed it.
			session.update(cx, |session, cx| session.set_show_hidden(true, cx));
			window.refresh();
		});
		let shown = view.clone();
		settle_window(&mut vcx, move |cx| {
			let session = shown.read(cx).shell.read(cx).session().clone();
			let source = session.read(cx).source().cloned();
			source.is_some_and(|source| {
				use sd_native_model::RowSource as _;
				source.read(cx).len() == 3
			})
		});
		(memory, vcx, view)
	}

	fn settle_window(cx: &mut gpui::VisualTestContext, mut done: impl FnMut(&App) -> bool) {
		let limit = Instant::now() + Duration::from_secs(5);
		loop {
			// Reloads after a file action wait on timers.
			cx.executor().advance_clock(Duration::from_millis(100));
			cx.run_until_parked();
			if cx.update(|_, cx| done(cx)) {
				break;
			}
			assert!(Instant::now() < limit, "the window did not settle");
			std::thread::sleep(Duration::from_millis(5));
		}
	}

	fn inspected(view: &Entity<LibraryWindow>, cx: &mut gpui::VisualTestContext) -> usize {
		use sd_native_inspector::content::Variant;
		cx.update(|_, cx| {
			let shell = view.read(cx).shell.read(cx);
			match shell.inspector_panel().read(cx).variant() {
				Variant::Empty => 0,
				Variant::File => 1,
				_ => 2,
			}
		})
	}

	fn previewing(
		view: &Entity<LibraryWindow>,
		cx: &mut gpui::VisualTestContext,
	) -> Option<String> {
		cx.update(|_, cx| {
			let shell = view.read(cx).shell.read(cx);
			let current = shell.preview_layer().read(cx).current();
			current.map(|row| row.name.to_string())
		})
	}

	#[gpui::test]
	fn keys_select_preview_and_escape_clears(cx: &mut TestAppContext) {
		let (_memory, mut cx, view) = browsing(cx);
		assert_eq!(inspected(&view, &mut cx), 0);
		cx.simulate_keystrokes("right");
		assert_eq!(inspected(&view, &mut cx), 1);

		cx.simulate_keystrokes("space");
		assert_eq!(previewing(&view, &mut cx).as_deref(), Some("a.txt"));
		cx.simulate_keystrokes("right space");
		assert_eq!(previewing(&view, &mut cx), None);

		// The selection followed the preview to the second file.
		cx.simulate_keystrokes("space");
		assert_eq!(previewing(&view, &mut cx).as_deref(), Some("b.txt"));
		cx.simulate_keystrokes("escape");
		assert_eq!(previewing(&view, &mut cx), None);

		cx.simulate_keystrokes("shift-right");
		assert_eq!(inspected(&view, &mut cx), 2);
		// No search is open, so Escape goes on to clear the selection.
		cx.simulate_keystrokes("escape");
		assert_eq!(inspected(&view, &mut cx), 0);

		cx.simulate_keystrokes("secondary-a");
		assert_eq!(inspected(&view, &mut cx), 2);
	}

	#[gpui::test]
	fn space_in_a_rename_field_opens_no_preview(cx: &mut TestAppContext) {
		let (_memory, mut cx, view) = browsing(cx);
		cx.simulate_keystrokes("right enter");
		cx.simulate_input("my");
		cx.simulate_keystrokes("space");
		assert_eq!(previewing(&view, &mut cx), None);
		cx.simulate_input("file");
		cx.simulate_keystrokes("enter");
		let shown = view.clone();
		settle_window(&mut cx, move |cx| {
			listed(&shown, cx).contains(&"my file.txt".to_owned())
		});
	}

	fn listed(view: &Entity<LibraryWindow>, cx: &App) -> Vec<String> {
		use sd_native_model::RowSource as _;
		let session = view.read(cx).shell.read(cx).session().clone();
		let Some(source) = session.read(cx).source().cloned() else {
			return Vec::new();
		};
		let source = source.read(cx);
		(0..source.len())
			.filter_map(|index| source.row(index).map(|row| row.name.to_string()))
			.collect()
	}

	#[gpui::test]
	fn an_empty_folder_offers_new_folder(cx: &mut TestAppContext) {
		use sd_native_model::ExplorerMode;
		use sd_native_services::wire::SdPath;

		let (memory, mut cx, view) = browsing(cx);
		let empty = SdPath::Physical {
			device_slug: "local".into(),
			path: std::env::var_os("HOME")
				.map_or_else(|| std::path::PathBuf::from("/"), Into::into)
				.join("empty"),
		};
		memory.set_folder(empty.clone(), Vec::new());
		cx.update(|_, cx| {
			let session = view.read(cx).shell.read(cx).session().clone();
			session.update(cx, |session, cx| {
				session.navigate(ExplorerMode::Browse(empty.clone()), cx)
			});
		});
		let shown = view.clone();
		settle_window(&mut cx, move |cx| {
			let session = shown.read(cx).shell.read(cx).session().clone();
			let source = session.read(cx).source().cloned();
			source.is_some_and(|source| source.read(cx).listing().answered())
		});
		let size = cx.update(|window, _| window.viewport_size());
		let middle = gpui::point(size.width / 2.0, size.height / 2.0);
		cx.simulate_mouse_down(middle, gpui::MouseButton::Right, Default::default());
		cx.run_until_parked();
		cx.simulate_keystrokes("end enter");
		let shown = view.clone();
		settle_window(&mut cx, move |cx| listed(&shown, cx) == ["Untitled Folder"]);
		// Its rename field opens and takes the typed name.
		for _ in 0..5 {
			cx.executor().advance_clock(Duration::from_millis(100));
			cx.run_until_parked();
		}
		cx.simulate_input("Photos");
		cx.simulate_keystrokes("enter");
		let shown = view.clone();
		settle_window(&mut cx, move |cx| listed(&shown, cx) == ["Photos"]);
	}

	#[gpui::test]
	fn command_i_and_the_top_bar_button_agree(cx: &mut TestAppContext) {
		let (_memory, mut cx, view) = browsing(cx);
		let shown = |cx: &mut gpui::VisualTestContext| {
			cx.update(|_, cx| {
				let shell = view.read(cx).shell.read(cx);
				(
					shell.inspector_panel().read(cx).is_open(),
					shell.toolbar().read(cx).inspector_visible(),
				)
			})
		};
		assert_eq!(shown(&mut cx), (true, true));
		cx.simulate_keystrokes("secondary-i");
		cx.run_until_parked();
		assert_eq!(shown(&mut cx), (false, false));
	}

	#[gpui::test]
	fn a_drag_selects_a_box_and_keeps_it(cx: &mut TestAppContext) {
		let (_memory, mut cx, view) = browsing(cx);
		let size = cx.update(|window, _| window.viewport_size());
		// From the empty space under the first line of cells up across it.
		let from = gpui::point(size.width - px(300.0), size.height - px(40.0));
		let to = gpui::point(px(240.0), px(70.0));
		cx.simulate_mouse_down(from, gpui::MouseButton::Left, Default::default());
		cx.simulate_mouse_move(to, gpui::MouseButton::Left, Default::default());
		cx.run_until_parked();
		cx.simulate_mouse_up(to, gpui::MouseButton::Left, Default::default());
		cx.run_until_parked();
		assert_eq!(
			inspected(&view, &mut cx),
			2,
			"the release kept the box's rows"
		);
	}

	#[gpui::test]
	fn search_results_select_and_preview_but_change_nothing(cx: &mut TestAppContext) {
		let (memory, mut cx, view) = browsing(cx);
		cx.simulate_keystrokes("right");
		cx.update(|_, cx| {
			let session = view.read(cx).shell.read(cx).session().clone();
			session.update(cx, |session, cx| session.search("txt".into(), true, cx));
		});
		cx.run_until_parked();
		let shown = view.clone();
		settle_window(&mut cx, move |cx| {
			use sd_native_model::RowSource as _;
			let session = shown.read(cx).shell.read(cx).session().clone();
			let results = session.read(cx).search_source().cloned();
			results.is_some_and(|results| results.read(cx).len() == 3)
		});
		assert_eq!(
			inspected(&view, &mut cx),
			0,
			"the folder's selection is hidden"
		);
		cx.simulate_keystrokes("right");
		assert_eq!(inspected(&view, &mut cx), 1);
		cx.simulate_keystrokes("secondary-backspace space");
		assert!(memory.trash().is_empty());
		assert!(previewing(&view, &mut cx).is_some());
	}

	#[gpui::test]
	fn bus_signals_reach_the_windows_context_events(cx: &mut TestAppContext) {
		let Fixture { send, window, .. } = fixture(ALPHA, cx);
		let mut events = window
			.update(cx, |_, window, cx| {
				WindowCx::get(window, cx).expect("a context").subscribe()
			})
			.expect("the window is open");

		// A resource change reaches the readers as the daemon's event.
		send.send(
			json!({"ResourceChanged": {"resource_type": "tag", "resource": {"name": "Red"}}}),
		)
		.expect("the bus");
		let mut heard = Vec::new();
		settle(cx, |_| {
			heard.extend(events.try_recv());
			!heard.is_empty()
		});
		assert!(matches!(
			&heard[0],
			Event::ResourceChanged { resource_type, .. } if resource_type == "tag"
		));

		// A resync, which the connection sends when the daemon comes back,
		// reaches them as a refresh.
		send.send(json!("Refresh")).expect("the bus");
		let mut heard = Vec::new();
		settle(cx, |_| {
			heard.extend(events.try_recv());
			!heard.is_empty()
		});
		assert!(matches!(heard[0], Event::Refresh));
	}

	#[gpui::test]
	fn a_closed_library_leaves_the_windows_context(cx: &mut TestAppContext) {
		let Fixture {
			memory,
			send,
			window,
		} = fixture(BETA, cx);
		assert_eq!(installed(&window, cx), Some(BETA));
		assert_eq!(
			window
				.update(cx, |this, _, _| this.library)
				.expect("the window is open"),
			Some(BETA)
		);

		// The daemon closes Beta.
		memory.set_libraries(vec![library("Alpha", ALPHA)]);
		send.send(json!({"LibraryClosed": {"id": BETA.to_string(), "name": "Beta"}}))
			.expect("the bus");
		// Wait on the close signal itself: the list alone can empty the
		// context before the signal is handled.
		settle(cx, |cx| {
			window
				.update(cx, |this, _, cx| {
					this.closed && *this.shown.read(cx) == ConnectionState::Ready { library: None }
				})
				.expect("the window is open")
		});

		// It stays library-less: it does not take Alpha's place, and the
		// Libraries menu no longer finds it on Beta.
		cx.run_until_parked();
		assert_eq!(installed(&window, cx), None);
		assert!(!listing(&window, cx), "the explorer disconnected");
		let (library, shown, registered) = window
			.update(cx, |this, _, cx| {
				(
					this.library,
					this.shown.read(cx).clone(),
					cx.default_global::<Registry>().0.contains_key(&this.id),
				)
			})
			.expect("the window is open");
		assert_eq!(library, None);
		assert_eq!(shown, ConnectionState::Ready { library: None });
		assert!(!registered);
	}

	/// The daemon's word that the library closed is final: the window stays
	/// empty whatever the list does next.
	#[gpui::test]
	fn a_close_signal_leaves_the_window_closed(cx: &mut TestAppContext) {
		let Fixture {
			memory,
			send,
			window,
		} = fixture(BETA, cx);
		assert_eq!(installed(&window, cx), Some(BETA));

		// The daemon says Beta closed while the list still has it.
		send.send(json!({"LibraryClosed": {"id": BETA.to_string(), "name": "Beta"}}))
			.expect("the bus");
		let mut shown = None;
		settle(cx, |cx| {
			window
				.update(cx, |this, _, cx| {
					shown = Some(this.shown.read(cx).clone());
					this.closed
				})
				.expect("the window is open")
		});
		// Read in the same update that saw the close: the window shows no
		// library, not Beta, though the list still has Beta.
		assert_eq!(shown, Some(ConnectionState::Ready { library: None }));

		// The list changes, Beta back in it among others: the window takes
		// none of them.
		memory.set_libraries(vec![
			library("Alpha", ALPHA),
			library("Beta", BETA),
			library("Gamma", Uuid::from_u128(3)),
		]);
		settle(cx, |cx| {
			window
				.update(cx, |_, _, cx| {
					AppState::get(cx).handle.libraries().borrow().len() == 3
				})
				.expect("the window is open")
		});
		cx.run_until_parked();
		let (library, closed) = window
			.update(cx, |this, _, _| (this.library, this.closed))
			.expect("the window is open");
		assert_eq!(library, None);
		assert!(closed);
		assert_eq!(installed(&window, cx), None);
	}

	/// A library only missing from the list, as when a restarted daemon
	/// answers none yet, empties the window until it is listed again.
	#[gpui::test]
	fn a_missing_library_comes_back_to_its_window(cx: &mut TestAppContext) {
		let Fixture { memory, window, .. } = fixture(BETA, cx);
		assert_eq!(installed(&window, cx), Some(BETA));

		assert!(listing(&window, cx), "a bound window lists");
		memory.set_libraries(Vec::new());
		settle(cx, |cx| installed(&window, cx).is_none());
		assert!(!listing(&window, cx), "the explorer disconnected");
		let (bound, closed, shown) = window
			.update(cx, |this, _, cx| {
				(this.library, this.closed, this.shown.read(cx).clone())
			})
			.expect("the window is open");
		assert_eq!(bound, Some(BETA), "the window keeps its binding");
		assert!(!closed);
		assert_eq!(shown, ConnectionState::Ready { library: None });

		// Alpha lists first, but the window waits for its own library.
		memory.set_libraries(vec![library("Alpha", ALPHA), library("Beta", BETA)]);
		settle(cx, |cx| installed(&window, cx) == Some(BETA));
		assert!(listing(&window, cx), "the explorer reconnected");
		let shown = window
			.update(cx, |this, _, cx| this.shown.read(cx).clone())
			.expect("the window is open");
		assert_eq!(
			shown,
			ConnectionState::Ready {
				library: Some("Beta".into())
			}
		);
	}
}
