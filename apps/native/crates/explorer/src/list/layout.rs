//! The list's [`ViewGeometry`]: rows are one per line and 36px tall, so a
//! point or rectangle in content coordinates (y = 0 at the top of the first
//! row, under the header) maps to row indices by division.

use gpui::{Bounds, Pixels, Point, ScrollStrategy, UniformListScrollHandle};

use super::columns::ROW_HEIGHT;
use crate::geometry::ViewGeometry;

#[derive(Clone)]
pub struct ListGeometry {
	len: usize,
	scroll: UniformListScrollHandle,
}

impl ListGeometry {
	pub fn new(len: usize, scroll: UniformListScrollHandle) -> Self {
		ListGeometry { len, scroll }
	}

	/// Where row `index` starts, in content coordinates.
	pub fn row_top(index: usize) -> Pixels {
		ROW_HEIGHT * index as f32
	}

	/// The scrollable height under the header: every row, no gap
	/// (`ListView.tsx:75-82@723724b`).
	pub fn content_height(&self) -> Pixels {
		Self::row_top(self.len)
	}
}

impl ViewGeometry for ListGeometry {
	fn cols(&self) -> usize {
		1
	}

	fn index_at(&self, point: Point<Pixels>) -> Option<usize> {
		if point.x < Pixels::ZERO || point.y < Pixels::ZERO {
			return None;
		}
		let index = (point.y / ROW_HEIGHT) as usize;
		(index < self.len).then_some(index)
	}

	fn rect_range(&self, rect: Bounds<Pixels>) -> Vec<usize> {
		if self.len == 0 || rect.bottom() <= Pixels::ZERO || rect.top() >= self.content_height() {
			return Vec::new();
		}
		let first = (rect.top().max(Pixels::ZERO) / ROW_HEIGHT) as usize;
		// A rectangle that ends exactly on a row boundary does not touch the
		// next row.
		let last = (((rect.bottom() / ROW_HEIGHT).ceil() as usize).max(1) - 1).min(self.len - 1);
		(first..=last).collect()
	}

	fn scroll_to(&self, index: usize) {
		if index < self.len {
			self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
		}
	}
}

#[cfg(test)]
mod tests {
	use gpui::{point, px, size};

	use super::*;

	fn geometry(len: usize) -> ListGeometry {
		ListGeometry::new(len, UniformListScrollHandle::new())
	}

	#[test]
	fn one_row_per_line() {
		assert_eq!(geometry(10).cols(), 1);
	}

	#[test]
	fn a_point_lands_on_the_row_under_it() {
		let list = geometry(100);
		assert_eq!(list.index_at(point(px(10.0), px(0.0))), Some(0));
		assert_eq!(list.index_at(point(px(10.0), px(35.9))), Some(0));
		assert_eq!(list.index_at(point(px(10.0), px(36.0))), Some(1));
		assert_eq!(list.index_at(point(px(500.0), px(3599.0))), Some(99));
		assert_eq!(list.index_at(point(px(10.0), px(3600.0))), None);
		assert_eq!(list.index_at(point(px(10.0), px(-1.0))), None);
		assert_eq!(list.index_at(point(px(-1.0), px(10.0))), None);
		assert_eq!(geometry(0).index_at(point(px(0.0), px(0.0))), None);
	}

	#[test]
	fn a_rectangle_covers_every_row_it_touches() {
		let list = geometry(100);
		let rect = |top: f32, height: f32| {
			Bounds::new(point(px(0.0), px(top)), size(px(100.0), px(height)))
		};
		assert_eq!(list.rect_range(rect(0.0, 1.0)), vec![0]);
		assert_eq!(list.rect_range(rect(30.0, 10.0)), vec![0, 1]);
		assert_eq!(list.rect_range(rect(36.0, 36.0)), vec![1]);
		assert_eq!(list.rect_range(rect(40.0, 100.0)), vec![1, 2, 3]);
		// Hanging off the top or the bottom clamps to the rows that exist.
		assert_eq!(list.rect_range(rect(-50.0, 60.0)), vec![0]);
		assert_eq!(list.rect_range(rect(3590.0, 500.0)), vec![99]);
		assert!(list.rect_range(rect(3600.0, 50.0)).is_empty());
		assert!(list.rect_range(rect(-50.0, 50.0)).is_empty());
		assert!(geometry(0).rect_range(rect(0.0, 50.0)).is_empty());
	}

	#[test]
	fn a_hundred_thousand_rows_are_still_division() {
		let list = geometry(100_000);
		assert_eq!(list.content_height(), px(3_600_000.0));
		assert_eq!(list.index_at(point(px(1.0), px(3_599_999.0))), Some(99_999));
		let rect = Bounds::new(point(px(0.0), px(1_800_000.0)), size(px(10.0), px(720.0)));
		let rows = list.rect_range(rect);
		assert_eq!(rows.len(), 20);
		assert_eq!(rows[0], 50_000);
	}

	#[test]
	fn scrolling_past_the_end_is_ignored() {
		let list = geometry(3);
		list.scroll_to(1);
		list.scroll_to(50);
	}
}
