//! Where rows sit on screen. The list and grid views implement
//! [`ViewGeometry`]; keyboard navigation and the marquee read it, so neither
//! knows which view is showing.

use gpui::{Bounds, Pixels, Point};

pub trait ViewGeometry {
	/// Rows per line: 1 for the list, the column count for the grid.
	fn cols(&self) -> usize;
	/// The row under `point`, in the view's content coordinates.
	fn index_at(&self, point: Point<Pixels>) -> Option<usize>;
	/// Every row `rect` touches, in index order. A grid rectangle covers a
	/// block of columns, so the indices need not be contiguous.
	fn rect_range(&self, rect: Bounds<Pixels>) -> Vec<usize>;
	/// Scroll so row `index` is in view.
	fn scroll_to(&self, index: usize);
}

#[cfg(test)]
mod tests {
	use gpui::{point, px, size};

	use super::*;

	/// A fixed grid of 100px cells, to show the contract's shape.
	struct Cells {
		cols: usize,
		len: usize,
	}

	impl ViewGeometry for Cells {
		fn cols(&self) -> usize {
			self.cols
		}

		fn index_at(&self, at: Point<Pixels>) -> Option<usize> {
			let (col, row) = ((at.x / px(100.0)) as usize, (at.y / px(100.0)) as usize);
			let index = row * self.cols + col;
			(col < self.cols && index < self.len).then_some(index)
		}

		fn rect_range(&self, rect: Bounds<Pixels>) -> Vec<usize> {
			(0..self.len)
				.filter(|index| {
					let cell = Bounds::new(
						point(
							px(100.0) * (index % self.cols) as f32,
							px(100.0) * (index / self.cols) as f32,
						),
						size(px(100.0), px(100.0)),
					);
					cell.intersects(&rect)
				})
				.collect()
		}

		fn scroll_to(&self, _index: usize) {}
	}

	#[test]
	fn a_grid_rectangle_skips_columns() {
		let cells = Cells { cols: 3, len: 9 };
		assert_eq!(cells.index_at(point(px(150.0), px(150.0))), Some(4));
		assert_eq!(cells.index_at(point(px(350.0), px(0.0))), None);
		let rect = Bounds::new(point(px(150.0), px(50.0)), size(px(100.0), px(100.0)));
		assert_eq!(cells.rect_range(rect), vec![1, 2, 4, 5]);
	}
}
