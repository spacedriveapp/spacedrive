//! A window to try Quick Preview on a real folder, until the explorer lands.
//!
//! `cargo run -p sd-native-quickpreview --example demo -- <folder> [--select <file>] [--open]`
//!
//! It lists the folder's files like a bare explorer: click or Up and Down to select, Space to
//! preview the selection. Inside the preview, Left and Right step through the listing, `=`, `-`
//! and `0` zoom an image, and Space or Escape closes. `--open` previews the selection at launch.
//! `--shots <dir>` instead renders a scripted session headless, keystroke by keystroke, to PNGs.
//! Local paths are answered by the in-memory client, which returns a physical path as it is.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
	actions, div, px, size, App, Bounds, Context, Entity, FocusHandle, Focusable, KeyBinding,
	Window, WindowBounds, WindowOptions,
};
use gpui::{AnyWindowHandle, HeadlessAppContext, Keystroke};
use gpui_platform::application;

use sd_native_model::{Row, RowSource, Selection, VecRowSource, WindowCx};
use sd_native_quickpreview::{PreviewEvent, QuickPreviewLayer};
use sd_native_services::memory::MemoryClient;
use sd_native_services::wire::{ContentKind, SdPath};
use sd_native_services::Clients;
use sd_native_theme::{ActiveTheme as _, Assets, Theme};

actions!(demo, [TogglePreview, SelectPrevious, SelectNext]);

const CONTEXT: &str = "Demo";

struct Demo {
	source: VecRowSource,
	selection: Selection,
	layer: Entity<QuickPreviewLayer>,
	focus: FocusHandle,
}

fn kind_for(extension: &str) -> ContentKind {
	match extension.to_ascii_lowercase().as_str() {
		"png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => ContentKind::Image,
		"txt" | "md" | "log" => ContentKind::Text,
		"rs" | "c" | "js" | "py" | "sh" => ContentKind::Code,
		"toml" | "json" | "yaml" | "yml" => ContentKind::Config,
		"mp4" | "mov" | "mkv" => ContentKind::Video,
		"mp3" | "wav" | "flac" => ContentKind::Audio,
		"pdf" => ContentKind::Document,
		_ => ContentKind::Unknown,
	}
}

fn rows_of(folder: &Path) -> Vec<Row> {
	let mut entries: Vec<_> = std::fs::read_dir(folder)
		.map(|entries| entries.flatten().collect())
		.unwrap_or_default();
	entries.sort_by_key(|entry| entry.file_name());
	entries
		.into_iter()
		.filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
		.enumerate()
		.map(|(index, entry)| {
			let path = entry.path();
			let metadata = entry.metadata().ok();
			let ext = path
				.extension()
				.map(|ext| ext.to_string_lossy().into_owned());
			Row {
				id: uuid_of(index),
				sd_path: SdPath::Physical {
					device_slug: "laptop".into(),
					path: path.clone(),
				},
				name: entry.file_name().to_string_lossy().into_owned().into(),
				kind: ext.as_deref().map(kind_for).unwrap_or(ContentKind::Unknown),
				ext: ext.map(Into::into),
				is_dir: metadata.as_ref().is_some_and(|m| m.is_dir()),
				size: metadata.as_ref().map_or(0, |m| m.len()),
				modified: "2026-01-01T00:00:00Z".into(),
				tags: Vec::new(),
			}
		})
		.collect()
}

fn uuid_of(index: usize) -> sd_native_model::RowId {
	sd_native_model::RowId::from_u128(index as u128 + 1)
}

impl Demo {
	fn select_by(&mut self, delta: isize, cx: &mut Context<Self>) {
		let current = self
			.selection
			.focus
			.and_then(|id| self.source.locate(id))
			.map_or(0, |index| index as isize);
		let next = (current + delta).clamp(0, self.source.len() as isize - 1) as usize;
		if let Some(row) = self.source.row(next) {
			self.selection.select_only(row.id);
			cx.notify();
		}
	}
}

impl Focusable for Demo {
	fn focus_handle(&self, _cx: &App) -> FocusHandle {
		self.focus.clone()
	}
}

impl Render for Demo {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		let (app, ink, selected, sidebar) =
			(theme.app, theme.ink, theme.app_selected, theme.sidebar);
		let rows: Vec<_> = (0..self.source.len())
			.filter_map(|index| self.source.row(index).cloned())
			.collect();
		div()
			.key_context(CONTEXT)
			.track_focus(&self.focus)
			.on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.select_by(-1, cx)))
			.on_action(cx.listener(|this, _: &SelectNext, _, cx| this.select_by(1, cx)))
			.on_action(cx.listener(|this, _: &TogglePreview, window, cx| {
				let (source, selection) = (&this.source, &this.selection);
				this.layer.update(cx, |layer, cx| {
					layer.open_selection(source, selection, window, cx)
				});
			}))
			.relative()
			.size_full()
			.flex()
			.bg(sidebar)
			.text_color(ink)
			.child(div().w(px(220.0)).flex_none())
			.child(
				div()
					.flex_1()
					.my(px(10.0))
					.mr(px(10.0))
					.rounded(px(16.0))
					.bg(app)
					.p(px(12.0))
					.flex()
					.flex_col()
					.children(rows.into_iter().map(|row| {
						let id = row.id;
						div()
							.id(("row", row.id.as_u128() as usize))
							.px(px(8.0))
							.py(px(4.0))
							.rounded(px(6.0))
							.when(self.selection.contains(id), |line| line.bg(selected))
							.on_click(cx.listener(move |this, _, _, cx| {
								this.selection.select_only(id);
								cx.notify();
							}))
							.child(row.name)
					})),
			)
			.child(self.layer.clone())
	}
}

/// Everything an app needs before a window opens.
fn setup(cx: &mut App) {
	Theme::init(cx);
	sd_native_model::register(cx);
	sd_native_quickpreview::register(cx);
	cx.bind_keys([
		KeyBinding::new("space", TogglePreview, Some(CONTEXT)),
		KeyBinding::new("up", SelectPrevious, Some(CONTEXT)),
		KeyBinding::new("down", SelectNext, Some(CONTEXT)),
	]);
}

/// The demo view over `folder`, with `select` selected, previewing it already when `open`.
fn build(
	folder: &Path,
	select: Option<&str>,
	open: bool,
	window: &mut Window,
	cx: &mut App,
) -> Entity<Demo> {
	WindowCx {
		clients: Clients::from_one(Arc::new(MemoryClient::online(Vec::new()))),
		library_id: None,
		events: tokio::sync::broadcast::channel(8).0,
	}
	.install(window, cx);
	let layer = QuickPreviewLayer::build(cx);
	let demo = cx.new(|cx| {
		let source = VecRowSource::new(rows_of(folder));
		let mut selection = Selection::default();
		let chosen = select
			.and_then(|name| {
				(0..source.len()).find(|&i| source.row(i).is_some_and(|r| r.name == name))
			})
			.unwrap_or(0);
		if let Some(row) = source.row(chosen) {
			selection.select_only(row.id);
		}
		cx.subscribe(&layer, |this: &mut Demo, _, event: &PreviewEvent, cx| {
			if let PreviewEvent::Navigated(id) = event {
				this.selection.select_only(*id);
				cx.notify();
			}
		})
		.detach();
		Demo {
			source,
			selection,
			layer: layer.clone(),
			focus: cx.focus_handle(),
		}
	});
	let focus = demo.read(cx).focus.clone();
	window.focus(&focus, cx);
	if open {
		let (source, selection) = {
			let demo = demo.read(cx);
			let rows: Vec<Row> = (0..demo.source.len())
				.filter_map(|i| demo.source.row(i).cloned())
				.collect();
			(VecRowSource::new(rows), demo.selection.clone())
		};
		layer.update(cx, |layer, cx| {
			layer.open_selection(&source, &selection, window, cx)
		});
	}
	demo
}

/// A scripted session, rendered headless: each step presses keys through the window's real key
/// dispatch, waits for the preview to load, and writes a PNG.
fn shots(folder: &Path, out: &Path) {
	std::fs::create_dir_all(out).expect("create the output folder");
	let text_system = gpui_platform::current_platform(true).text_system();
	let mut cx = HeadlessAppContext::with_platform(
		text_system,
		Arc::new(Assets),
		gpui_platform::current_headless_renderer,
	);
	cx.update(setup);
	let window = cx
		.open_window(size(px(1280.0), px(800.0)), |window, cx| {
			build(folder, Some("a-sunset.png"), false, window, cx)
		})
		.expect("open the headless window");
	let window: AnyWindowHandle = window.into();

	let settle = |cx: &mut HeadlessAppContext| {
		for _ in 0..30 {
			cx.run_until_parked();
			cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
				.expect("draw");
			std::thread::sleep(std::time::Duration::from_millis(60));
		}
	};
	let press = |cx: &mut HeadlessAppContext, keys: &[&str]| {
		for key in keys {
			let keystroke = Keystroke::parse(key).expect("a keystroke");
			cx.update_window(window, |_, window, cx| {
				window.dispatch_keystroke(keystroke, cx)
			})
			.expect("dispatch");
		}
	};
	let shot = |cx: &mut HeadlessAppContext, name: &str| {
		let image = cx.capture_screenshot(window).expect("read the frame back");
		let path = out.join(format!("{name}.png"));
		image.save(&path).expect("write the PNG");
		let _ = writeln!(std::io::stdout(), "{}", path.display());
	};

	settle(&mut cx);
	shot(&mut cx, "00-listing");
	// Space on an image.
	press(&mut cx, &["space"]);
	settle(&mut cx);
	shot(&mut cx, "01-image");
	// Right steps to the next image, then zoom in ten times.
	press(&mut cx, &["right"]);
	settle(&mut cx);
	shot(&mut cx, "02-image-next");
	press(&mut cx, &["="; 10]);
	settle(&mut cx);
	shot(&mut cx, "03-image-zoom-200");
	press(&mut cx, &["0", "right"]);
	settle(&mut cx);
	shot(&mut cx, "04-text");
	press(&mut cx, &["right"]);
	settle(&mut cx);
	shot(&mut cx, "05-code");
	press(&mut cx, &["right"]);
	settle(&mut cx);
	shot(&mut cx, "06-card");
	// Space closes, and the listing shows the selection followed.
	press(&mut cx, &["space"]);
	settle(&mut cx);
	shot(&mut cx, "07-closed");
	// Dropping the context deadlocks against the test scheduler; the process is about to exit.
	std::mem::forget(cx);
}

fn main() {
	let mut args = std::env::args().skip(1);
	let folder = PathBuf::from(args.next().unwrap_or_else(|| ".".into()));
	let mut select = None;
	let mut open = false;
	let mut shots_dir = None;
	while let Some(arg) = args.next() {
		match arg.as_str() {
			"--select" => select = args.next(),
			"--open" => open = true,
			"--shots" => shots_dir = args.next().map(PathBuf::from),
			_ => {}
		}
	}
	if let Some(out) = shots_dir {
		shots(&folder, &out);
		return;
	}

	application().with_assets(Assets).run(move |cx: &mut App| {
		setup(cx);
		cx.on_window_closed(|cx, _| {
			if cx.windows().is_empty() {
				cx.quit();
			}
		})
		.detach();

		let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
		let options = WindowOptions {
			window_bounds: Some(WindowBounds::Windowed(bounds)),
			..Default::default()
		};
		cx.open_window(options, move |window, cx| {
			build(&folder, select.as_deref(), open, window, cx)
		})
		.expect("open the demo window");
		cx.activate(true);
	});
}
