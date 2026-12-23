//! Where grid cells sit, as plain arithmetic: React's column math and row
//! pitch (`views/GridView/GridView.tsx:184-237@723724b`), with no gpui state,
//! so keyboard, marquee and tests can read it without a window.
//!
//! Coordinates are the grid's content coordinates: x from the view's left
//! edge, y from the top of the scrolled content.

use gpui::{point, px, size, Bounds, Pixels, Point};

/// Side padding of every row, React's `px-3`; the usable width is the view's
/// width less twice this (`GridView.tsx:187`).
pub const PADDING: f32 = 12.0;
/// The extra space between rows on top of the gap (`GridView.tsx:229`).
pub const ROW_GAP: f32 = 4.0;

/// The card's own padding, `p-1` (`FileCard.tsx:226`).
const CARD_PADDING: f32 = 4.0;
/// The thumb box's padding, `p-2`, on each side (`FileCard.tsx:239`).
const THUMB_PADDING: f32 = 8.0;
/// The card's `gap-2` between thumb box and labels.
const CARD_GAP: f32 = 8.0;
/// The name pill: a 12.8px line plus `py-0.5`.
pub const NAME_LINE: f32 = 22.0;
/// The size line: a 12px line plus `mt-0.5`.
pub const SIZE_LINE: f32 = 18.0;

/// One grid's geometry: the item size and gap from the view settings, the
/// view's width, and how many rows it holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridLayout {
	pub item_size: f32,
	pub gap: f32,
	pub width: f32,
	pub len: usize,
}

impl GridLayout {
	pub fn new(item_size: f32, gap: f32, width: Pixels, len: usize) -> Self {
		GridLayout {
			item_size,
			gap,
			width: f32::from(width),
			len,
		}
	}

	/// The width cells share: the view less its side padding.
	pub fn usable_width(&self) -> f32 {
		(self.width - 2.0 * PADDING).max(0.0)
	}

	/// The largest `n >= 1` with `n * size + (n - 1) * gap <= width`
	/// (R-GRID-1).
	pub fn cols(&self) -> usize {
		let fit = (self.usable_width() + self.gap) / (self.item_size + self.gap);
		(fit.floor() as usize).max(1)
	}

	/// Lines of cards: the row count the list virtualizes.
	pub fn rows(&self) -> usize {
		self.len.div_ceil(self.cols())
	}

	/// The thumbnail's edge, `max(size * 0.6, 60)` (R-GRID-3).
	pub fn thumb_size(&self) -> f32 {
		(self.item_size * 0.6).max(60.0)
	}

	/// The card's height with a one-line name and a size line.
	pub fn card_height(&self) -> f32 {
		2.0 * CARD_PADDING
			+ self.thumb_size()
			+ 2.0 * THUMB_PADDING
			+ CARD_GAP
			+ NAME_LINE
			+ SIZE_LINE
	}

	/// Distance from one row's top to the next. React's pitch is
	/// `size + gap + 4` (R-GRID-2), which a small item size undercuts: at 80
	/// the card is 132px against a 100px pitch and labels run into the next
	/// row (G-GRID-1). The pitch grows to the card's height less its
	/// transparent bottom padding, so the default 120 keeps React's 140.
	pub fn pitch(&self) -> f32 {
		(self.item_size + self.gap + ROW_GAP).max(self.card_height() - CARD_PADDING)
	}

	/// Cells stretch to share the usable width equally (`minmax(0, 1fr)`).
	pub fn cell_width(&self) -> f32 {
		let cols = self.cols() as f32;
		((self.usable_width() - (cols - 1.0) * self.gap) / cols).max(0.0)
	}

	/// A cell's height: the pitch less the space between rows.
	pub fn cell_height(&self) -> f32 {
		self.pitch() - ROW_GAP
	}

	/// The cell of `index`, none past the end.
	pub fn cell_rect(&self, index: usize) -> Option<Bounds<Pixels>> {
		(index < self.len).then(|| self.cell_at(index / self.cols(), index % self.cols()))
	}

	fn cell_at(&self, row: usize, col: usize) -> Bounds<Pixels> {
		Bounds::new(
			point(
				px(PADDING + col as f32 * (self.cell_width() + self.gap)),
				px(row as f32 * self.pitch()),
			),
			size(px(self.cell_width()), px(self.cell_height())),
		)
	}

	/// The row under `at`; none in a gap, the padding or past the end.
	pub fn index_at(&self, at: Point<Pixels>) -> Option<usize> {
		let (x, y) = (f32::from(at.x) - PADDING, f32::from(at.y));
		if x < 0.0 || y < 0.0 {
			return None;
		}
		let stride = self.cell_width() + self.gap;
		let (col, row) = ((x / stride) as usize, (y / self.pitch()) as usize);
		let inside = x - col as f32 * stride < self.cell_width()
			&& y - row as f32 * self.pitch() < self.cell_height();
		let index = row * self.cols() + col;
		(inside && col < self.cols() && index < self.len).then_some(index)
	}

	/// Every row whose cell `rect` touches, in index order.
	pub fn rect_range(&self, rect: Bounds<Pixels>) -> Vec<usize> {
		let rows = self.rows();
		if rows == 0 {
			return Vec::new();
		}
		let top = f32::from(rect.origin.y).max(0.0);
		let bottom = f32::from(rect.bottom());
		if bottom <= 0.0 {
			return Vec::new();
		}
		let first = ((top / self.pitch()) as usize).min(rows - 1);
		let last = ((bottom / self.pitch()) as usize).min(rows - 1);
		let cols = self.cols();
		(first..=last)
			.flat_map(|row| (0..cols).map(move |col| (row, col)))
			.filter(|&(row, col)| {
				row * cols + col < self.len && self.cell_at(row, col).intersects(&rect)
			})
			.map(|(row, col)| row * cols + col)
			.collect()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn layout(item_size: f32, gap: f32, width: f32, len: usize) -> GridLayout {
		GridLayout::new(item_size, gap, px(width), len)
	}

	#[test]
	fn columns_follow_react() {
		// The reference page's example: W = 976, so the view is 1000 wide.
		assert_eq!(layout(120.0, 16.0, 1000.0, 10).cols(), 7);
		// Exactly fits: 4 * 100 + 3 * 10 = 430.
		assert_eq!(layout(100.0, 10.0, 454.0, 10).cols(), 4);
		assert_eq!(layout(100.0, 10.0, 453.0, 10).cols(), 3);
		// Never fewer than one, even unmeasured.
		assert_eq!(layout(400.0, 32.0, 100.0, 10).cols(), 1);
		assert_eq!(layout(120.0, 16.0, 0.0, 10).cols(), 1);
	}

	#[test]
	fn rows_round_up() {
		assert_eq!(layout(120.0, 16.0, 1000.0, 0).rows(), 0);
		assert_eq!(layout(120.0, 16.0, 1000.0, 7).rows(), 1);
		assert_eq!(layout(120.0, 16.0, 1000.0, 8).rows(), 2);
		assert_eq!(layout(120.0, 16.0, 1000.0, 100_000).rows(), 14_286);
	}

	#[test]
	fn pitch_is_react_unless_the_card_is_taller() {
		let default = layout(120.0, 16.0, 1000.0, 1);
		assert_eq!(default.thumb_size(), 72.0);
		assert_eq!(default.card_height(), 144.0);
		assert_eq!(default.pitch(), 140.0);
		// G-GRID-1: at 80 the thumb clamps to 60 and the card wins.
		let small = layout(80.0, 16.0, 1000.0, 1);
		assert_eq!(small.thumb_size(), 60.0);
		assert_eq!(small.pitch(), 128.0);
		assert_eq!(layout(400.0, 32.0, 1000.0, 1).pitch(), 436.0);
	}

	#[test]
	fn cells_stretch_to_the_width() {
		let grid = layout(120.0, 16.0, 1000.0, 20);
		let width = grid.cell_width();
		assert!((width * 7.0 + 16.0 * 6.0 - 976.0).abs() < 0.01);
		let first = grid.cell_rect(0).unwrap();
		assert_eq!(first.origin, point(px(12.0), px(0.0)));
		let eighth = grid.cell_rect(8).unwrap();
		assert_eq!(eighth.origin.y, px(140.0));
		assert!((f32::from(eighth.origin.x) - (12.0 + width + 16.0)).abs() < 0.01);
		assert_eq!(grid.cell_rect(20), None);
	}

	#[test]
	fn index_at_hits_cells_only() {
		let grid = layout(100.0, 10.0, 454.0, 10);
		// Cells are 100 wide at x = 12, 122, 232, 342; 124 tall, rows 128 apart.
		assert_eq!(grid.index_at(point(px(13.0), px(1.0))), Some(0));
		assert_eq!(grid.index_at(point(px(130.0), px(140.0))), Some(5));
		// The gap between columns, the side padding, the row gap.
		assert_eq!(grid.index_at(point(px(115.0), px(10.0))), None);
		assert_eq!(grid.index_at(point(px(5.0), px(10.0))), None);
		assert_eq!(grid.index_at(point(px(20.0), px(126.0))), None);
		// Past the last row in a partial row, and past the right edge.
		assert_eq!(grid.index_at(point(px(240.0), px(270.0))), None);
		assert_eq!(grid.index_at(point(px(450.0), px(10.0))), None);
		assert_eq!(grid.index_at(point(px(20.0), px(-1.0))), None);
	}

	#[test]
	fn rect_range_covers_a_block() {
		let grid = layout(100.0, 10.0, 454.0, 10);
		// From the middle of cell 1 to the middle of cell 6: columns 1-2.
		let rect = Bounds::new(point(px(150.0), px(50.0)), size(px(130.0), px(150.0)));
		assert_eq!(grid.rect_range(rect), vec![1, 2, 5, 6]);
		// A rectangle inside a gap touches nothing.
		let gap = Bounds::new(point(px(113.0), px(10.0)), size(px(8.0), px(20.0)));
		assert!(grid.rect_range(gap).is_empty());
		// Past the end stops at the last row; above the content is empty.
		let all = Bounds::new(point(px(0.0), px(-50.0)), size(px(454.0), px(10_000.0)));
		assert_eq!(grid.rect_range(all), (0..10).collect::<Vec<_>>());
		let above = Bounds::new(point(px(0.0), px(-50.0)), size(px(454.0), px(40.0)));
		assert!(grid.rect_range(above).is_empty());
		assert!(layout(100.0, 10.0, 454.0, 0).rect_range(all).is_empty());
	}

	#[test]
	fn index_at_and_cell_rect_agree() {
		let grid = layout(130.0, 7.0, 1111.0, 1000);
		for index in [0, 1, 7, 8, 99, 500, 999] {
			let cell = grid.cell_rect(index).unwrap();
			assert_eq!(grid.index_at(cell.center()), Some(index));
			assert_eq!(grid.rect_range(cell), vec![index]);
		}
	}
}
