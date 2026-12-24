//! How gpui really spaces the paints of several windows, for SD-147.
//!
//! Opens N windows over a large listing, calls `refresh_windows` the way a
//! thumbnail landing does, and timestamps every window root's `render`
//! (what `sd_native_thumbs::begin_paint` hooks) and every cell a list draws
//! (what `ThumbProvider::thumb` is called from), on the main thread with
//! `Instant::now()`. It then prints, per refresh: the time between one
//! window's last cell and the next window's first, which is the gap the old
//! 4 ms `FRAME_GAP` logic saw between frames; how long one window's cells
//! take to draw and their longest pause, which decide whether a single
//! paint splits; and whether any window's cells ever interleaved with
//! another's.
//!
//! ```text
//! cargo run --release -p sd-native-thumbs --example paint_spacing -- \
//!     [windows=4] [refreshes=200] [period_ms=50] [rows=20000] [weight=0]
//! ```
//!
//! `weight` adds that many text labels to every cell, to stand in for a
//! heavier window: the gap between windows is what gpui does after one
//! window's last cell, so it grows with the window's paint cost.
//!
//! Needs a display. Windows are cascaded so none is hidden: macOS stops
//! painting fully occluded windows.

#![allow(clippy::print_stdout)]

use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
	div, point, prelude::*, px, rgb, size, uniform_list, App, Bounds, Context, Window,
	WindowBounds, WindowOptions,
};
use gpui_platform::application;

use sd_native_model::{Row, Thumbs};
use sd_native_services::memory::{self, MemoryClient};
use sd_native_services::wire::{ContentKind, EntryKind, SdPath};

/// Cells in a grid line, as the explorer's default.
const COLUMNS: usize = 7;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
	/// `refresh_windows` was called, as a landing does.
	Refresh,
	/// A window root rendered: `begin_paint` goes here.
	Paint,
	/// A cell was drawn: `thumb` goes here.
	Cell,
}

static LOG: Mutex<Vec<(Mark, usize, Instant)>> = Mutex::new(Vec::new());

fn mark(kind: Mark, window: usize) {
	let at = Instant::now();
	let mut log = LOG.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	log.push((kind, window, at));
}

struct Listing {
	window: usize,
	rows: Arc<Vec<Row>>,
	weight: usize,
}

impl Render for Listing {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		// What the window root does, so the provider counts this window's
		// frames; the measurement below checks it counted them right.
		sd_native_thumbs::begin_paint(window, cx);
		mark(Mark::Paint, self.window);
		let (index, rows, weight) = (self.window, self.rows.clone(), self.weight);
		let provider = Thumbs::get(cx);
		let lines = rows.len().div_ceil(COLUMNS);
		div().size_full().flex().bg(rgb(0x1c1d25)).child(
			uniform_list("grid", lines, move |range: Range<usize>, _, _| {
				range
					.map(|line| {
						div().flex().h(px(120.0)).children(
							(line * COLUMNS..(line + 1) * COLUMNS).map(|cell| {
								mark(Mark::Cell, index);
								if let (Some(provider), Some(row)) = (&provider, rows.get(cell)) {
									provider.thumb(row, 0);
								}
								div()
									.w(px(120.0))
									.flex()
									.flex_col()
									.items_center()
									.gap(px(4.0))
									.child(div().size(px(72.0)).bg(rgb(0x2e2f38)))
									.child(
										div()
											.text_xs()
											.text_color(rgb(0xdcdde6))
											.child(format!("IMG_{cell:06}.jpg")),
									)
									.children((0..weight).map(|label| {
										div()
											.text_xs()
											.text_color(rgb(0x8d8e99))
											.child(format!("label {label} of {cell}"))
									}))
							}),
						)
					})
					.collect()
			})
			.flex_1()
			.h_full(),
		)
	}
}

fn main() {
	let args: Vec<usize> = std::env::args()
		.skip(1)
		.filter_map(|arg| arg.parse().ok())
		.collect();
	let windows = args.first().copied().unwrap_or(4).max(1);
	let refreshes = args.get(1).copied().unwrap_or(200);
	let period = Duration::from_millis(args.get(2).copied().unwrap_or(50) as u64);
	let count = args.get(3).copied().unwrap_or(20_000);
	let weight = args.get(4).copied().unwrap_or(0);

	application().run(move |cx: &mut App| {
		sd_native_thumbs::install(Arc::new(MemoryClient::default()), cx);
		let dir = memory::local("/photos");
		let rows: Arc<Vec<Row>> = Arc::new(
			(0..count)
				.map(|index| {
					let mut file = memory::file(&dir, &index.to_string(), EntryKind::File);
					file.content_kind = ContentKind::Image;
					let mut row = Row::from(&file);
					row.sd_path = SdPath::Physical {
						device_slug: "here".into(),
						path: PathBuf::from(format!("/photos/{index}")),
					};
					row
				})
				.collect(),
		);
		for window in 0..windows {
			let origin = point(
				px(30.0 + 50.0 * window as f32),
				px(40.0 + 30.0 * window as f32),
			);
			let options = WindowOptions {
				window_bounds: Some(WindowBounds::Windowed(Bounds::new(
					origin,
					size(px(900.0), px(700.0)),
				))),
				..Default::default()
			};
			let rows = rows.clone();
			let opened = cx.open_window(options, move |_, cx| {
				cx.new(|_| Listing {
					window,
					rows,
					weight,
				})
			});
			if let Err(error) = opened {
				println!("could not open window {window}: {error}");
				cx.quit();
				return;
			}
		}
		cx.activate(true);
		cx.spawn(async move |cx| {
			// Let every window paint once, then refresh them all, repeatedly.
			cx.background_executor().timer(Duration::from_secs(1)).await;
			for _ in 0..refreshes {
				cx.update(|cx| {
					mark(Mark::Refresh, 0);
					cx.refresh_windows();
				});
				cx.background_executor().timer(period).await;
			}
			cx.background_executor()
				.timer(Duration::from_millis(300))
				.await;
			cx.update(|cx| {
				report(windows, period, weight);
				check_frames(cx);
				cx.quit();
			});
		})
		.detach();
	});
}

/// One window's paint in one refresh.
struct Paint {
	window: usize,
	first: Instant,
	/// Its first and last cell; the paint's own instant when it drew none.
	cells: Option<(Instant, Instant)>,
	/// The longest pause between two of its cells.
	longest_pause: Duration,
}

fn report(windows: usize, period: Duration, weight: usize) {
	let log = LOG.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	let mut epochs: Vec<Vec<Paint>> = Vec::new();
	let mut interleaved = 0;
	let mut extra_paints = 0;
	let mut last_cell: Option<Instant> = None;
	let mut open: Option<usize> = None;
	for (kind, window, at) in log.iter() {
		match kind {
			Mark::Refresh => {
				epochs.push(Vec::new());
				open = None;
			}
			Mark::Paint => {
				open = Some(*window);
				last_cell = None;
				let Some(epoch) = epochs.last_mut() else {
					continue;
				};
				if epoch.iter().any(|paint| paint.window == *window) {
					extra_paints += 1;
				}
				epoch.push(Paint {
					window: *window,
					first: *at,
					cells: None,
					longest_pause: Duration::ZERO,
				});
			}
			Mark::Cell => {
				if open != Some(*window) {
					interleaved += 1;
				}
				let Some(paint) = epochs
					.last_mut()
					.and_then(|epoch| epoch.iter_mut().rev().find(|paint| paint.window == *window))
				else {
					continue;
				};
				if let Some(before) = last_cell {
					paint.longest_pause = paint.longest_pause.max(at.duration_since(before));
				}
				last_cell = Some(*at);
				paint.cells = Some(match paint.cells {
					Some((first, _)) => (first, *at),
					None => (*at, *at),
				});
			}
		}
	}

	let (mut starts, mut gaps, mut spans, mut pauses) =
		(Vec::new(), Vec::new(), Vec::new(), Vec::new());
	let mut painted = 0;
	for epoch in &epochs {
		painted += epoch.len();
		for paint in epoch {
			if let Some((first, last)) = paint.cells {
				spans.push(last.duration_since(first));
				pauses.push(paint.longest_pause);
			}
		}
		for pair in epoch.windows(2) {
			let [before, after] = pair else { continue };
			starts.push(after.first.duration_since(before.first));
			let end = before.cells.map_or(before.first, |(_, last)| last);
			gaps.push(after.first.saturating_duration_since(end));
		}
	}

	println!(
		"{windows} windows, weight {weight}, {} refreshes {} ms apart, {painted} window paints \
		 ({extra_paints} repeat paints in one refresh, {interleaved} cells drawn out of their window's paint)",
		epochs.len(),
		period.as_millis()
	);
	println!(
		"{:<46} {:>7} {:>7} {:>7} {:>7} {:>7} {:>9}",
		"", "n", "min", "p50", "p95", "max", ">=4 ms"
	);
	for (label, values) in [
		("last cell of one window -> next window's paint", gaps),
		("paint -> next window's paint", starts),
		("one window's first -> last cell", spans),
		("longest pause between two cells in a paint", pauses),
	] {
		row(label, values);
	}
}

fn row(label: &str, mut values: Vec<Duration>) {
	if values.is_empty() {
		println!("{label:<46} no samples");
		return;
	}
	values.sort_unstable();
	let at = |fraction: f64| values[((values.len() - 1) as f64 * fraction).round() as usize];
	let ms = |value: Duration| format!("{:.3}", value.as_secs_f64() * 1000.0);
	let over = values
		.iter()
		.filter(|value| **value >= Duration::from_millis(4))
		.count();
	println!(
		"{label:<46} {:>7} {:>7} {:>7} {:>7} {:>7} {:>9}",
		values.len(),
		ms(values[0]),
		ms(at(0.5)),
		ms(at(0.95)),
		ms(values[values.len() - 1]),
		over
	);
}

/// The provider's own frame counts against the paints this example saw: one
/// frame per paint after a window's first, in every window.
fn check_frames(cx: &App) {
	let Some(shared) = sd_native_thumbs::shared(cx) else {
		return;
	};
	let log = LOG.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	let frames = shared.frames();
	let paints = |index: usize| {
		log.iter()
			.filter(|(kind, window, _)| *kind == Mark::Paint && *window == index)
			.count()
	};
	// gpui's window ids rise in the order the windows opened.
	let agree = frames
		.iter()
		.enumerate()
		.all(|(index, (_, frame))| *frame as usize + 1 == paints(index));
	println!(
		"provider frames per window {:?}, paints per window {:?}: {}",
		frames.iter().map(|(_, frame)| *frame).collect::<Vec<_>>(),
		(0..frames.len()).map(paints).collect::<Vec<_>>(),
		if agree {
			"one frame per paint"
		} else {
			"MISMATCH"
		}
	);
}
