//! One folder drawn as a list and a grid through the real thumbnail
//! provider, for checking thumbnails against a live daemon before the
//! explorer views (W1-3, W1-4) land.
//!
//! ```text
//! cargo run -p sd-native-thumbs --example thumbs_demo -- \
//!     <socket addr> <instance data dir> <device slug> <folder> [--png <out.png>]
//! ```
//!
//! Both views are uniform lists, so only the rows on screen ask for tiles,
//! with the next rows as the prefetch margin. With `--png` the window is
//! drawn headless and saved once every visible tile has landed; the
//! provider logs the cache size as tiles land.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
	div, img, prelude::*, px, rgb, size, uniform_list, AnyElement, App, Bounds, Context, Entity,
	HeadlessAppContext, ObjectFit, ScrollStrategy, UniformListScrollHandle, Window, WindowBounds,
	WindowOptions,
};
use gpui_platform::application;

use sd_native_model::{Row, ThemeMode, ThumbEpoch, ThumbProvider, Thumbs};
use sd_native_services::wire::{DirectoryListingInput, DirectorySortBy, SdPath};
use sd_native_services::{Client as _, ExplorerClient as _, LiveClient};
use sd_native_theme::Assets;

/// React's default grid card: `max(gridSize * 0.6, 60)` at gridSize 120.
const CARD: f32 = 72.0;
const CELL: f32 = 120.0;
const COLUMNS: usize = 7;
/// List rows draw a 20 px icon (TableRow.tsx:249@723724b).
const LIST_ICON: f32 = 20.0;
const LIST_ROW: f32 = 28.0;
/// Rows past the viewport asked for as prefetch.
const MARGIN: usize = 2;

struct Demo {
	rows: Arc<Vec<Row>>,
	provider: Arc<dyn ThumbProvider>,
	grid_scroll: UniformListScrollHandle,
}

fn thumb(provider: &dyn ThumbProvider, row: &Row, edge: f32) -> AnyElement {
	let frame = div().size(px(edge)).flex().items_center().justify_center();
	match provider.thumb(row, (edge * 2.0) as u32) {
		Some(image) => frame
			.child(
				img(image)
					.size_full()
					.object_fit(ObjectFit::Contain)
					.rounded(px((edge * 0.08).clamp(2.0, 8.0))),
			)
			.into_any_element(),
		None => frame
			.child(img(provider.row_icon(row, ThemeMode::Dark)).size_full())
			.into_any_element(),
	}
}

fn prefetch(provider: &dyn ThumbProvider, rows: &[Row], after: usize, count: usize) {
	let end = (after + count).min(rows.len());
	if after < end {
		provider.prefetch(&rows[after..end]);
	}
}

impl Render for Demo {
	fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
		let (rows, provider) = (self.rows.clone(), self.provider.clone());
		let list = uniform_list("list", rows.len(), move |range: Range<usize>, _, _| {
			prefetch(&*provider, &rows, range.end, MARGIN * 4);
			range
				.map(|ix| {
					let row = &rows[ix];
					div()
						.flex()
						.items_center()
						.gap(px(8.0))
						.h(px(LIST_ROW))
						.px(px(10.0))
						.child(thumb(&*provider, row, LIST_ICON))
						.child(
							div()
								.text_sm()
								.text_color(rgb(0xdcdde6))
								.child(row.name.clone()),
						)
				})
				.collect()
		})
		.w(px(320.0))
		.h_full();

		let (rows, provider) = (self.rows.clone(), self.provider.clone());
		let lines = rows.len().div_ceil(COLUMNS);
		let grid = uniform_list("grid", lines, move |range: Range<usize>, _, _| {
			prefetch(&*provider, &rows, range.end * COLUMNS, MARGIN * COLUMNS);
			range
				.map(|line| {
					let start = line * COLUMNS;
					let end = (start + COLUMNS).min(rows.len());
					div()
						.flex()
						.h(px(CELL))
						.children(rows[start..end].iter().map(|row| {
							div()
								.w(px(CELL))
								.flex()
								.flex_col()
								.items_center()
								.gap(px(4.0))
								.child(thumb(&*provider, row, CARD))
								.child(
									div()
										.text_xs()
										.text_color(rgb(0xdcdde6))
										.child(row.name.clone()),
								)
						}))
				})
				.collect()
		})
		.track_scroll(&self.grid_scroll)
		.flex_1()
		.h_full()
		.p(px(12.0));

		div()
			.size_full()
			.flex()
			.bg(rgb(0x1c1d25))
			.child(list)
			.child(div().w(px(1.0)).h_full().bg(rgb(0x2e2f38)))
			.child(grid)
	}
}

fn build(rows: Arc<Vec<Row>>, cx: &mut App) -> Entity<Demo> {
	let provider = Thumbs::get(cx).expect("installed");
	cx.new(|cx: &mut Context<Demo>| {
		if let Some(changes) = provider.changes() {
			observe(&changes, cx);
		}
		Demo {
			rows,
			provider,
			grid_scroll: UniformListScrollHandle::new(),
		}
	})
}

fn observe(changes: &Entity<ThumbEpoch>, cx: &mut Context<Demo>) {
	cx.observe(changes, |_, _, cx| cx.notify()).detach();
}

fn main() {
	tracing_subscriber::fmt()
		.with_env_filter(
			tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
		)
		.with_writer(std::io::stderr)
		.init();
	let args: Vec<String> = std::env::args().skip(1).collect();
	let [addr, data_dir, slug, folder, rest @ ..] = args.as_slice() else {
		tracing::error!("usage: thumbs_demo <addr> <data dir> <device slug> <folder> [--png out]");
		return;
	};
	let png = match rest {
		[flag, out] if flag == "--png" => Some(PathBuf::from(out)),
		_ => None,
	};
	let client = Arc::new(LiveClient::new(addr.clone(), PathBuf::from(data_dir)));
	let path = SdPath::Physical {
		device_slug: slug.clone(),
		path: PathBuf::from(folder),
	};
	let rows = Arc::new(list_folder(client.clone(), path));
	tracing::info!(rows = rows.len(), "listed");

	match png {
		Some(out) => headless(client, rows, &out),
		None => application().with_assets(Assets).run(move |cx: &mut App| {
			sd_native_thumbs::install(client, cx);
			let bounds = Bounds::new(gpui::point(px(0.0), px(40.0)), size(px(1280.0), px(800.0)));
			cx.open_window(
				WindowOptions {
					window_bounds: Some(WindowBounds::Windowed(bounds)),
					..Default::default()
				},
				move |_, cx| build(rows, cx),
			)
			.expect("window");
			cx.activate(true);
		}),
	}
}

/// Every row of `path`, read on a runtime of its own.
fn list_folder(client: Arc<LiveClient>, path: SdPath) -> Vec<Row> {
	std::thread::spawn(move || {
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.expect("runtime");
		runtime.block_on(async move {
			let library = client.libraries().await.expect("libraries")[0].id;
			let mut rows = Vec::new();
			let mut after = None;
			loop {
				let page = client
					.directory_listing(
						library,
						DirectoryListingInput {
							path: path.clone(),
							limit: Some(1000),
							include_hidden: Some(false),
							sort_by: DirectorySortBy::Name,
							folders_first: Some(true),
							overlay: None,
							offset: None,
							after: after.clone(),
						},
					)
					.await
					.expect("listing");
				rows.extend(page.files.iter().map(Row::from));
				if !page.has_more || page.next.is_none() {
					break;
				}
				after = page.next;
			}
			rows
		})
	})
	.join()
	.expect("listing thread")
}

/// Draw headless until the visible tiles have landed, then save a PNG.
fn headless(client: Arc<LiveClient>, rows: Arc<Vec<Row>>, out: &std::path::Path) {
	let text_system = gpui_platform::current_platform(true).text_system();
	let mut cx = HeadlessAppContext::with_platform(
		text_system,
		Arc::new(Assets),
		gpui_platform::current_headless_renderer,
	);
	cx.update(|cx| sd_native_thumbs::install(client, cx));
	let window = cx
		.open_window(size(px(1280.0), px(800.0)), |_, cx| build(rows.clone(), cx))
		.expect("window");
	let demo = window.entity(&cx).expect("demo");
	let window: gpui::AnyWindowHandle = window.into();
	let provider = cx.update(|cx| Thumbs::get(cx).expect("installed"));
	// The grid shows about six lines; the list about 28 rows.
	let visible = (6 * COLUMNS).min(rows.len());
	let deadline = Instant::now() + Duration::from_secs(90);
	loop {
		cx.run_until_parked();
		cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
			.expect("draw");
		let landed = rows[..visible]
			.iter()
			.filter(|row| provider.thumb(row, 0).is_some())
			.count();
		if landed == visible || Instant::now() > deadline {
			tracing::info!(landed, visible, "captured");
			break;
		}
		std::thread::sleep(Duration::from_millis(100));
	}
	cx.run_until_parked();
	cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
		.expect("draw");
	let image = cx.capture_screenshot(window).expect("read the frame back");
	image.save(out).expect("save png");
	tracing::info!(path = %out.display(), "saved");

	// Scroll the grid to the end, a few lines at a time, waiting at each stop
	// for its tiles, and log what the cache and the process hold.
	let lines = rows.len().div_ceil(COLUMNS);
	for line in (0..lines).step_by(3) {
		cx.update(|cx| {
			demo.read(cx)
				.grid_scroll
				.scroll_to_item(line, ScrollStrategy::Top);
		});
		let start = line * COLUMNS;
		let end = ((line + 6) * COLUMNS).min(rows.len());
		let stop = Instant::now() + Duration::from_secs(30);
		loop {
			cx.run_until_parked();
			cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
				.expect("draw");
			let landed = rows[start..end]
				.iter()
				.all(|row| provider.thumb(row, 0).is_some());
			if landed || Instant::now() > stop {
				break;
			}
			std::thread::sleep(Duration::from_millis(50));
		}
	}
	tracing::info!(rows = rows.len(), "scrolled to the end");
	// Dropping the headless app deadlocks against foreign wakers, as the
	// preview harness notes; the process exits next.
	std::mem::forget(cx);
}
