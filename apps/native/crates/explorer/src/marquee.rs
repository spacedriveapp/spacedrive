//! Drag-to-select over [`crate::ViewGeometry`], React's `DragSelect`
//! (`routes/explorer/views/GridView/DragSelect.tsx:56-169@723724b`, identical
//! in the list view; selection.md Section 3).
//!
//! A press on blank space or on an unselected row arms the marquee; a press
//! on a selected row without Shift, Command or Control does not, so it can
//! become a file drag (R-SEL-13, R-SEL-14). Every move selects the rows the
//! box touches, any overlap counting (R-SEL-15). Without a modifier the box
//! replaces the selection; with Shift or Command (Control on Windows) it adds
//! to it, and rows it sweeps stay selected after the box leaves them, as
//! React's do (R-SEL-16, G-SEL-10, G-SEL-11). Focus and anchor do not move.
//! Near the container's edge the view scrolls 10 px per step (R-SEL-17).
//!
//! Points are in the view's content coordinates, the ones
//! [`ViewGeometry::rect_range`] reads; the caller adds its scroll offset.

use gpui::{div, point, px, rgb, rgba, Bounds, Div, Modifiers, Pixels, Point, Styled as _};
use sd_native_model::{RowSource, Selection};

use crate::ViewGeometry;

/// React's (`react-selecto`) box: `1px solid #4af` (R-SEL-18, G-SEL-8).
pub const BORDER: u32 = 0x44aaff;
/// `rgba(68, 170, 255, 0.5)`.
pub const FILL: u32 = 0x44aaff80;
/// How far one auto-scroll step moves (`DragSelect.tsx:156-164`).
pub const SCROLL_STEP: Pixels = px(10.0);
/// How close to the edge the pointer must be to scroll. Selecto's threshold
/// is 0, which a native window cannot reach while the pointer is inside it,
/// so a few pixels stand in for it.
pub const SCROLL_EDGE: Pixels = px(8.0);

/// Whether `modifiers` make a marquee additive: Shift, or Command (Control on
/// Windows), as Selecto's `toggleContinueSelect`.
pub fn is_additive(modifiers: &Modifiers) -> bool {
	#[cfg(target_os = "windows")]
	let toggle = modifiers.control;
	#[cfg(not(target_os = "windows"))]
	let toggle = modifiers.platform;
	modifiers.shift || toggle
}

/// One drag in progress.
#[derive(Clone, Debug, PartialEq)]
pub struct Marquee {
	origin: Point<Pixels>,
	current: Point<Pixels>,
	additive: bool,
	/// Whether the pointer has moved, so a plain click never selects
	/// (`selectByClick: false`).
	moved: bool,
}

impl Marquee {
	/// Arm a marquee for a press at `at`, unless it lands on a selected row
	/// with no modifier held.
	pub fn press(
		at: Point<Pixels>,
		modifiers: &Modifiers,
		geometry: &dyn ViewGeometry,
		source: &dyn RowSource,
		selection: &Selection,
	) -> Option<Marquee> {
		let modified = modifiers.shift || modifiers.platform || modifiers.control;
		let on_selected = geometry
			.index_at(at)
			.and_then(|index| source.row(index))
			.is_some_and(|row| selection.contains(row.id));
		if on_selected && !modified {
			return None;
		}
		Some(Marquee {
			origin: at,
			current: at,
			additive: is_additive(modifiers),
			moved: false,
		})
	}

	/// The box, in content coordinates.
	pub fn rect(&self) -> Bounds<Pixels> {
		let top_left = point(
			self.origin.x.min(self.current.x),
			self.origin.y.min(self.current.y),
		);
		let bottom_right = point(
			self.origin.x.max(self.current.x),
			self.origin.y.max(self.current.y),
		);
		Bounds::from_corners(top_left, bottom_right)
	}

	pub fn is_additive(&self) -> bool {
		self.additive
	}

	/// Whether the pointer has moved since the press.
	pub fn has_moved(&self) -> bool {
		self.moved
	}

	/// Move the box's free corner to `to` and select what it touches.
	pub fn drag_to(
		&mut self,
		to: Point<Pixels>,
		geometry: &dyn ViewGeometry,
		source: &dyn RowSource,
		selection: &mut Selection,
	) {
		if to != self.origin {
			self.moved = true;
		}
		self.current = to;
		if !self.moved {
			return;
		}
		let hits = geometry
			.rect_range(self.rect())
			.into_iter()
			.filter_map(|index| source.row(index).map(|row| row.id));
		if self.additive {
			selection.add_ids(hits);
		} else {
			selection.select_ids(hits);
		}
	}

	/// The box drawn over the view, offset by `scroll` (the content point
	/// shown at the view's top left). Lay it out in an absolutely positioned
	/// layer over the view.
	pub fn render(&self, scroll: Point<Pixels>) -> Div {
		let rect = self.rect();
		div()
			.absolute()
			.left(rect.origin.x - scroll.x)
			.top(rect.origin.y - scroll.y)
			.w(rect.size.width)
			.h(rect.size.height)
			.border_1()
			.border_color(rgb(BORDER))
			.bg(rgba(FILL))
	}
}

/// How far to scroll the view while the pointer is at `pointer` in a viewport
/// `viewport` (both in window coordinates): one step toward each edge the
/// pointer is at or past, zero otherwise.
pub fn auto_scroll(pointer: Point<Pixels>, viewport: Bounds<Pixels>) -> Point<Pixels> {
	let axis = |at: Pixels, start: Pixels, end: Pixels| {
		if at <= start + SCROLL_EDGE {
			-SCROLL_STEP
		} else if at >= end - SCROLL_EDGE {
			SCROLL_STEP
		} else {
			px(0.0)
		}
	};
	point(
		axis(pointer.x, viewport.left(), viewport.right()),
		axis(pointer.y, viewport.top(), viewport.bottom()),
	)
}

#[cfg(test)]
mod tests {
	use gpui::size;

	use super::*;
	use crate::keyboard::testkit::{grid, list};

	fn at(x: f32, y: f32) -> Point<Pixels> {
		point(px(x), px(y))
	}

	fn shift() -> Modifiers {
		Modifiers {
			shift: true,
			..Modifiers::default()
		}
	}

	#[test]
	fn grid_box_selects_a_block_of_columns() {
		let mut kit = grid(4, 12);
		let mut marquee = Marquee::press(
			at(150.0, 50.0),
			&Modifiers::default(),
			&kit.geometry,
			&kit.source,
			&kit.selection,
		)
		.expect("armed");
		marquee.drag_to(
			at(250.0, 150.0),
			&kit.geometry,
			&kit.source,
			&mut kit.selection,
		);
		assert_eq!(kit.selected(), vec![1, 2, 5, 6]);
		// Live: shrinking the box replaces the selection.
		marquee.drag_to(
			at(160.0, 60.0),
			&kit.geometry,
			&kit.source,
			&mut kit.selection,
		);
		assert_eq!(kit.selected(), vec![1]);
		assert_eq!(kit.selection.focus, None, "a marquee does not move focus");
	}

	#[test]
	fn list_box_selects_the_rows_it_crosses() {
		let mut kit = list(&["a", "b", "c", "d", "e"]);
		let mut marquee = Marquee::press(
			at(400.0, 200.0),
			&Modifiers::default(),
			&kit.geometry,
			&kit.source,
			&kit.selection,
		)
		.expect("blank space arms");
		marquee.drag_to(
			at(300.0, 40.0),
			&kit.geometry,
			&kit.source,
			&mut kit.selection,
		);
		assert_eq!(kit.selected(), vec![1, 2, 3, 4]);
	}

	#[test]
	fn a_click_without_movement_selects_nothing() {
		let mut kit = grid(3, 6);
		kit.press("right");
		let mut marquee = Marquee::press(
			at(250.0, 150.0),
			&Modifiers::default(),
			&kit.geometry,
			&kit.source,
			&kit.selection,
		)
		.expect("unselected row arms");
		marquee.drag_to(
			at(250.0, 150.0),
			&kit.geometry,
			&kit.source,
			&mut kit.selection,
		);
		assert!(!marquee.has_moved());
		assert_eq!(kit.selected(), vec![0]);
	}

	#[test]
	fn pressing_a_selected_row_is_a_file_drag() {
		let mut kit = grid(3, 6);
		kit.press("right");
		let plain = Marquee::press(
			at(50.0, 50.0),
			&Modifiers::default(),
			&kit.geometry,
			&kit.source,
			&kit.selection,
		);
		assert!(plain.is_none());
		let with_shift = Marquee::press(
			at(50.0, 50.0),
			&shift(),
			&kit.geometry,
			&kit.source,
			&kit.selection,
		);
		assert!(with_shift.is_some());
	}

	#[test]
	fn additive_box_keeps_the_selection_and_what_it_swept() {
		let mut kit = grid(4, 8);
		kit.press("end");
		let mut marquee = Marquee::press(
			at(10.0, 10.0),
			&shift(),
			&kit.geometry,
			&kit.source,
			&kit.selection,
		)
		.expect("armed");
		assert!(marquee.is_additive());
		marquee.drag_to(
			at(210.0, 50.0),
			&kit.geometry,
			&kit.source,
			&mut kit.selection,
		);
		assert_eq!(kit.selected(), vec![0, 1, 2, 7]);
		marquee.drag_to(
			at(50.0, 50.0),
			&kit.geometry,
			&kit.source,
			&mut kit.selection,
		);
		assert_eq!(
			kit.selected(),
			vec![0, 1, 2, 7],
			"swept rows stay (G-SEL-10)"
		);
	}

	#[test]
	fn edges_scroll_one_step() {
		let viewport = Bounds::new(at(0.0, 100.0), size(px(400.0), px(300.0)));
		assert_eq!(auto_scroll(at(200.0, 250.0), viewport), at(0.0, 0.0));
		assert_eq!(auto_scroll(at(200.0, 399.0), viewport), at(0.0, 10.0));
		assert_eq!(auto_scroll(at(200.0, 50.0), viewport), at(0.0, -10.0));
		assert_eq!(auto_scroll(at(500.0, 101.0), viewport), at(10.0, -10.0));
	}
}
