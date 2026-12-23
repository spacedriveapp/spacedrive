//! The list's columns, from React's `useTable`
//! (`views/ListView/useTable.tsx:22-80@723724b`), and the width math for
//! resizing them.
//!
//! LIST-2 verdict: the name column fills the window (G-LIST-2). So the name
//! column holds no width of its own: it takes what the other columns leave,
//! never less than its React minimum. The other three keep React's defaults,
//! minimums and maximums, and resize from the boundary on their left edge, so
//! the boundary follows the pointer.

use gpui::{px, Pixels};
use sd_native_services::wire::DirectorySortBy;

/// `ROW_HEIGHT = 36` (`useTable.tsx:22@723724b`).
pub const ROW_HEIGHT: Pixels = px(36.0);
/// `TABLE_PADDING_X = 16` (`useTable.tsx:23@723724b`).
pub const TABLE_PADDING_X: Pixels = px(16.0);
/// `TABLE_HEADER_HEIGHT = 32` (`useTable.tsx:25@723724b`).
pub const HEADER_HEIGHT: Pixels = px(32.0);
/// The 24px of empty space after the last row
/// (`ListView.tsx:75-82@723724b`).
pub const BOTTOM_SPACE: Pixels = px(24.0);
/// The name column's `minSize` (`useTable.tsx:35@723724b`).
pub const NAME_MIN_WIDTH: Pixels = px(200.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
	Name,
	Size,
	Modified,
	Type,
}

impl Column {
	/// Left to right, as React orders them.
	pub const ALL: [Column; 4] = [Column::Name, Column::Size, Column::Modified, Column::Type];

	pub fn label(self) -> &'static str {
		match self {
			Column::Name => "Name",
			Column::Size => "Size",
			Column::Modified => "Modified",
			Column::Type => "Type",
		}
	}

	/// `size`, `minSize` and `maxSize` from `useTable`. The name column has no
	/// width of its own.
	pub fn default_width(self) -> Pixels {
		match self {
			Column::Name => px(300.0),
			Column::Size => px(80.0),
			Column::Modified => px(120.0),
			Column::Type => px(80.0),
		}
	}

	pub fn min_width(self) -> Pixels {
		match self {
			Column::Name => NAME_MIN_WIDTH,
			Column::Size => px(60.0),
			Column::Modified => px(80.0),
			Column::Type => px(60.0),
		}
	}

	pub fn max_width(self) -> Pixels {
		match self {
			Column::Name => px(800.0),
			Column::Size => px(120.0),
			Column::Modified => px(180.0),
			Column::Type => px(120.0),
		}
	}

	/// Whether the column keeps a width of its own. The name column fills.
	pub fn resizable(self) -> bool {
		self != Column::Name
	}

	/// What a click on the header sorts by (`ListView.tsx:148-163@723724b`).
	pub fn sort(self) -> DirectorySortBy {
		match self {
			Column::Name => DirectorySortBy::Name,
			Column::Size => DirectorySortBy::Size,
			Column::Modified => DirectorySortBy::Modified,
			Column::Type => DirectorySortBy::Type,
		}
	}

	/// The column a sort shows in its header, if any.
	pub fn sorted_by(sort: DirectorySortBy) -> Option<Column> {
		Column::ALL.into_iter().find(|column| column.sort() == sort)
	}

	fn index(self) -> usize {
		match self {
			Column::Name => 0,
			Column::Size => 1,
			Column::Modified => 2,
			Column::Type => 3,
		}
	}
}

/// The widths the user has set. Not persisted, as in React (G-LIST-5).
#[derive(Clone, Debug, PartialEq)]
pub struct Columns {
	widths: [Pixels; 4],
}

impl Default for Columns {
	fn default() -> Self {
		Columns {
			widths: Column::ALL.map(Column::default_width),
		}
	}
}

impl Columns {
	pub fn width(&self, column: Column) -> Pixels {
		self.widths[column.index()]
	}

	/// Set a column's width, held between its minimum and maximum.
	pub fn set_width(&mut self, column: Column, width: Pixels) {
		self.widths[column.index()] = clamp(width, column.min_width(), column.max_width());
	}

	/// The widths of the columns with a width of their own, plus the
	/// `px-2` (8px) either side of each is already inside them.
	pub fn fixed_width(&self) -> Pixels {
		Column::ALL
			.into_iter()
			.filter(|column| column.resizable())
			.map(|column| self.width(column))
			.fold(px(0.0), |sum, width| sum + width)
	}

	/// The name column's width in a table `table_width` wide: whatever is left
	/// after the side padding and the other columns.
	pub fn name_width(&self, table_width: Pixels) -> Pixels {
		let free = table_width - TABLE_PADDING_X * 2.0 - self.fixed_width();
		if free > NAME_MIN_WIDTH {
			free
		} else {
			NAME_MIN_WIDTH
		}
	}

	/// The width a drag of `column`'s left boundary gives it: the boundary
	/// moved `moved` to the right, so the column loses that much.
	pub fn dragged_width(start: Pixels, moved: Pixels, column: Column) -> Pixels {
		clamp(start - moved, column.min_width(), column.max_width())
	}
}

fn clamp(value: Pixels, min: Pixels, max: Pixels) -> Pixels {
	if value < min {
		min
	} else if value > max {
		max
	} else {
		value
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn defaults_are_reacts() {
		let columns = Columns::default();
		assert_eq!(columns.width(Column::Size), px(80.0));
		assert_eq!(columns.width(Column::Modified), px(120.0));
		assert_eq!(columns.width(Column::Type), px(80.0));
		assert_eq!(columns.fixed_width(), px(280.0));
	}

	#[test]
	fn the_name_column_fills_the_window() {
		let columns = Columns::default();
		// 1000 wide: 32 of padding and 280 of other columns leave 688.
		assert_eq!(columns.name_width(px(1000.0)), px(688.0));
		// It grows with the window.
		assert_eq!(columns.name_width(px(1400.0)), px(1088.0));
	}

	#[test]
	fn the_name_column_never_gets_narrower_than_its_minimum() {
		let columns = Columns::default();
		assert_eq!(columns.name_width(px(400.0)), NAME_MIN_WIDTH);
		assert_eq!(columns.name_width(px(0.0)), NAME_MIN_WIDTH);
	}

	#[test]
	fn widths_hold_between_min_and_max() {
		let mut columns = Columns::default();
		columns.set_width(Column::Size, px(10.0));
		assert_eq!(columns.width(Column::Size), px(60.0));
		columns.set_width(Column::Size, px(500.0));
		assert_eq!(columns.width(Column::Size), px(120.0));
		columns.set_width(Column::Modified, px(150.0));
		assert_eq!(columns.width(Column::Modified), px(150.0));
	}

	#[test]
	fn dragging_a_boundary_left_widens_the_column_on_its_right() {
		let size = Column::Size;
		assert_eq!(Columns::dragged_width(px(80.0), px(-20.0), size), px(100.0));
		assert_eq!(Columns::dragged_width(px(80.0), px(10.0), size), px(70.0));
		assert_eq!(
			Columns::dragged_width(px(80.0), px(-200.0), size),
			px(120.0)
		);
		assert_eq!(Columns::dragged_width(px(80.0), px(200.0), size), px(60.0));
	}

	#[test]
	fn headers_map_to_the_four_sorts() {
		let sorts: Vec<_> = Column::ALL.into_iter().map(Column::sort).collect();
		assert_eq!(
			sorts,
			[
				DirectorySortBy::Name,
				DirectorySortBy::Size,
				DirectorySortBy::Modified,
				DirectorySortBy::Type
			]
		);
		assert_eq!(
			Column::sorted_by(DirectorySortBy::Modified),
			Some(Column::Modified)
		);
		assert_eq!(Column::sorted_by(DirectorySortBy::DateTaken), None);
	}

	#[test]
	fn only_the_name_column_fills() {
		assert!(!Column::Name.resizable());
		assert!(
			Column::Size.resizable() && Column::Modified.resizable() && Column::Type.resizable()
		);
	}
}
