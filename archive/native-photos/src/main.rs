//! The `spacedrive-native` binary: opens the Photos window (see the crate
//! docs in `lib.rs`).

mod bundle;

use gpui::{
	point, px, size, App, AppContext as _, Bounds, TitlebarOptions, WindowBounds, WindowOptions,
};
use gpui_component::Root;
use gpui_platform::application;

use sd_native::data;
use sd_native::grid::{self, GridView};
use sd_native::photos::{bind_keys, Photos};
use sd_native::quick_look::QuickLook;
use sd_native::source::{EmptySource, SyntheticSource, TileSource};
use sd_native::theme::Theme;

fn main() {
	tracing_subscriber::fmt()
		.with_writer(std::io::stderr)
		.init();
	let (cells, bench) = grid::config_from_env();
	let target = bundle::Target::resolve();
	let started_daemon = target.ensure_daemon();
	let data = data::spawn(
		target.instance,
		target.base_dir,
		data::focus_group_from_env(),
	);

	application().run(move |cx: &mut App| {
		gpui_component::init(cx);
		Theme::init(cx);
		bind_keys(cx);

		if let Some(daemon) = started_daemon {
			cx.on_app_quit(move |_| {
				daemon.shut_down();
				async {}
			})
			.detach();
		}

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
			titlebar: Some(TitlebarOptions {
				title: Some("Photos".into()),
				appears_transparent: true,
				traffic_light_position: Some(point(px(12.0), px(12.0))),
			}),
			..Default::default()
		};

		cx.open_window(options, |window, cx| {
			let source: Box<dyn TileSource> = match cells {
				Some(cells) => Box::new(SyntheticSource::new(cells)),
				None => Box::new(EmptySource),
			};
			let grid = cx.new(|cx| GridView::new(source, bench, cx));
			let quick_look = QuickLook::attach(window);
			let photos = cx.new(|cx| Photos::new(grid, data.clone(), quick_look, bench, cx));
			// Keys reach the window through the focused view, and nothing
			// else in it takes focus.
			let focus = photos.read(cx).focus_handle().clone();
			window.focus(&focus, cx);
			cx.new(|cx| Root::new(photos, window, cx))
		})
		.expect("failed to open window");
		cx.activate(true);
	});
}
