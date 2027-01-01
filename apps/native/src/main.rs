//! The `spacedrive-native` binary: windows over the shell, one per library
//! view, all sharing one daemon handle.

use gpui::App;
use gpui_platform::application;
use tracing_subscriber::EnvFilter;

use sd_native::actions::{self, CloseWindow, NewWindow, OpenLibrary, Quit};
use sd_native::appearance;
use sd_native::daemon;
use sd_native::shell;
use sd_native::state::AppState;
use sd_native_services::{Connection, DaemonHandle, Target, Uuid};
use sd_native_theme::Assets;

mod app {
	pub mod menus;
	pub mod windows;
}
mod gallery_window;

use app::{menus, windows};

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
	// without waiting on it. Every window shares this one handle.
	let handle = DaemonHandle::new(Connection::launch(Target::resolve()));

	let application = application().with_assets(Assets);
	// The app outlives its windows, as Finder does; the Dock icon brings one
	// back.
	application.on_reopen(|cx| {
		if cx.windows().is_empty() {
			windows::open(None, cx);
		}
	});
	application.run(move |cx: &mut App| {
		gpui_component::init(cx);
		appearance::install(appearance::theme_for(cx.window_appearance()), cx);
		cx.bind_keys(actions::key_bindings());
		shell::register(cx);
		AppState::install(handle.clone(), cx);
		daemon::install(&handle, cx);
		menus::install(cx);

		cx.on_action(|_: &Quit, cx| cx.quit());
		cx.on_action(|_: &CloseWindow, cx| {
			if let Some(window) = cx.active_window() {
				let _ = window.update(cx, |_, window, _| window.remove_window());
			}
		});
		cx.on_action(|_: &NewWindow, cx| {
			let library = windows::library_of_active(cx)
				.or_else(|| AppState::get(cx).handle.default_library().map(|l| l.id));
			windows::open(library, cx);
		});
		cx.on_action(|action: &OpenLibrary, cx| {
			windows::open(Some(Uuid::from_u128(action.id)), cx);
		});
		cx.on_window_closed(|cx, id| windows::forget(id, cx))
			.detach();

		// Quitting stops a daemon this app started and leaves one it found
		// running.
		cx.on_app_quit(move |_| {
			handle.shut_down();
			async {}
		})
		.detach();

		windows::open(None, cx);
	});
}
