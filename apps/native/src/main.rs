//! The `spacedrive-native` binary: one window over the shell.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{px, size, App, Bounds, Focusable as _, Menu, MenuItem, WindowBounds, WindowOptions};
use gpui_platform::application;
use tracing_subscriber::EnvFilter;

use sd_native::actions::{self, CloseWindow, Quit};
use sd_native::root::WindowRoot;
use sd_native::shell::{self, Shell};
use sd_native::{appearance, state};
use sd_native_model::WindowCx;
use sd_native_services::{Client as _, Clients, Connection, ConnectionState, LiveClient, Target};
use sd_native_theme::Assets;

mod gallery_window;

fn main() {
	tracing_subscriber::fmt()
		.with_env_filter(
			EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
		)
		.with_writer(std::io::stderr)
		.init();

	// The gallery needs no daemon, so it returns before the launcher starts.
	if gallery_window::Mode::from_args(std::env::args().skip(1)) == gallery_window::Mode::Gallery {
		application().with_assets(Assets).run(gallery_window::open);
		return;
	}

	// The launcher runs on its own thread from here, so a packaged build
	// starts its daemon even when no window can open, and the window opens
	// without waiting on it.
	let target = Target::resolve();
	let client = Arc::new(LiveClient::new(target.socket_addr(), target.data_dir()));
	let connection = Connection::launch(target);

	application().with_assets(Assets).run(move |cx: &mut App| {
		gpui_component::init(cx);
		appearance::install(appearance::theme_for(cx.window_appearance()), cx);
		cx.bind_keys(actions::key_bindings());
		shell::register(cx);
		cx.on_action(|_: &Quit, cx| cx.quit());
		cx.on_action(|_: &CloseWindow, cx| {
			if let Some(window) = cx.active_window() {
				let _ = window.update(cx, |_, window, _| window.remove_window());
			}
		});
		cx.set_menus([Menu::new("Spacedrive").items([MenuItem::action("Quit Spacedrive", Quit)])]);

		let state = state::mirror(connection.state(), cx);
		cx.on_app_quit(move |_| {
			connection.shut_down();
			async {}
		})
		.detach();

		// The window is the whole app. Closing it quits, so the next launch
		// from the Apps menu opens a window instead of finding a process
		// with none.
		cx.on_window_closed(|cx, _| {
			if cx.windows().is_empty() {
				cx.quit();
			}
		})
		.detach();

		let bounds = Bounds::centered(None, size(px(1280.0), px(860.0)), cx);
		let options = WindowOptions {
			window_bounds: Some(WindowBounds::Windowed(bounds)),
			titlebar: Some(sd_native_platform::titlebar("Spacedrive")),
			..Default::default()
		};
		let opened = cx.open_window(options, |window, cx| {
			install_window_cx(window, client.clone(), state.clone(), cx);
			let shell = Shell::build(state, cx);
			let focus = shell.read(cx).focus_handle(cx);
			window.focus(&focus, cx);
			window
				.observe_window_appearance(|window, cx| {
					appearance::install(appearance::theme_for(window.appearance()), cx);
				})
				.detach();
			WindowRoot::build(shell, cx)
		});
		if let Err(error) = opened {
			tracing::error!(%error, "could not open the window");
			cx.quit();
			return;
		}
		cx.activate(true);
	});
}

/// Give `window` the clients it reads through. The library is unknown until
/// the connection reports one, so the window starts with none and gains the
/// first library the daemon lists. W1-1 (SD-111) replaces this with the
/// process-wide daemon handle.
fn install_window_cx(
	window: &mut gpui::Window,
	client: Arc<LiveClient>,
	state: gpui::Entity<ConnectionState>,
	cx: &mut App,
) {
	let events = tokio::sync::broadcast::channel(64).0;
	let lookup = client.clone();
	let context = Rc::new(move |library_id| WindowCx {
		clients: Clients::from_one(client.clone()),
		library_id,
		events: events.clone(),
	});
	context(None).install(window, cx);
	let handle = window.window_handle();
	let looking = Rc::new(Cell::new(false));
	let bind = {
		let client = lookup;
		move |state: &gpui::Entity<ConnectionState>, cx: &mut App| {
			let ready = matches!(state.read(cx), ConnectionState::Ready { library: Some(_) });
			if !ready || looking.replace(true) {
				return;
			}
			let (client, looking, context) = (client.clone(), looking.clone(), context.clone());
			cx.spawn(async move |cx| {
				let libraries = sd_native_sidebar::spawn_on_runtime({
					let client = client.clone();
					async move { client.libraries().await }
				})
				.await;
				match libraries.ok().and_then(Result::ok).and_then(|libraries| {
					libraries
						.into_iter()
						.min_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)))
				}) {
					Some(library) => {
						let _ = handle.update(cx, |_, window, cx| {
							context(Some(library.id)).install(window, cx);
							window.refresh();
						});
					}
					// Look again on the next state change.
					None => looking.set(false),
				}
			})
			.detach();
		}
	};
	// Observers fire on changes only, so a daemon already ready when the
	// window opens is bound here.
	bind(&state, cx);
	cx.observe(&state, move |state, cx| bind(&state, cx))
		.detach();
}
