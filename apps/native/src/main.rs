//! The `spacedrive-native` binary: one window over the shell.

use gpui::{px, size, App, Bounds, Focusable as _, Menu, MenuItem, WindowBounds, WindowOptions};
use gpui_platform::application;
use tracing_subscriber::EnvFilter;

use sd_native::actions::{self, CloseWindow, Quit};
use sd_native::root::WindowRoot;
use sd_native::shell::{self, Shell};
use sd_native::{appearance, state};
use sd_native_services::{Connection, Target};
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
	let connection = Connection::launch(Target::resolve());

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
