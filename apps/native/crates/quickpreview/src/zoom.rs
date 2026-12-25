//! Image zoom and pan, React's `useZoomPan` (`components/QuickPreview/useZoomPan.ts@723724b`):
//! zoom runs from 1x to 5x in steps of 0.1, the wheel changes it by `-deltaY / 500`, and the
//! image pans by dragging, only while it is zoomed.
//!
//! G-QP-7: React adds 0.1 in floating point, so one zoom in and one zoom out leaves 1.0000000000000002
//! and the image stays "zoomed". Here zoom is rounded to hundredths after every change, so it
//! returns to exactly 1x. G-QP-8 (zoom kept across files) is not reproduced either: the layer
//! resets zoom when the file changes.

pub const MIN_ZOOM: f32 = 1.0;
pub const MAX_ZOOM: f32 = 5.0;
pub const ZOOM_STEP: f32 = 0.1;
/// The wheel changes zoom by `-delta / WHEEL_DIVISOR` per event.
pub const WHEEL_DIVISOR: f32 = 500.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Drag {
	/// Where the mouse went down, in window pixels.
	start: (f32, f32),
	/// The pan when it did.
	origin: (f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ZoomPan {
	zoom: f32,
	pan: (f32, f32),
	drag: Option<Drag>,
}

impl Default for ZoomPan {
	fn default() -> Self {
		ZoomPan {
			zoom: MIN_ZOOM,
			pan: (0.0, 0.0),
			drag: None,
		}
	}
}

impl ZoomPan {
	pub fn zoom(&self) -> f32 {
		self.zoom
	}

	/// Pixels the image is moved from center.
	pub fn pan(&self) -> (f32, f32) {
		self.pan
	}

	/// Past 1x: the reset button and percent chip show, and dragging pans.
	pub fn is_zoomed(&self) -> bool {
		self.zoom > MIN_ZOOM
	}

	pub fn is_dragging(&self) -> bool {
		self.drag.is_some()
	}

	/// `round(zoom * 100)`, the chip's number.
	pub fn percent(&self) -> u32 {
		(self.zoom * 100.0).round() as u32
	}

	pub fn reset(&mut self) {
		*self = ZoomPan::default();
	}

	pub fn zoom_in(&mut self) {
		self.set_zoom(self.zoom + ZOOM_STEP);
	}

	pub fn zoom_out(&mut self) {
		self.set_zoom(self.zoom - ZOOM_STEP);
	}

	/// A wheel event with vertical delta `delta_y` pixels.
	pub fn wheel(&mut self, delta_y: f32) {
		self.set_zoom(self.zoom - delta_y / WHEEL_DIVISOR);
	}

	fn set_zoom(&mut self, zoom: f32) {
		let zoom = ((zoom.clamp(MIN_ZOOM, MAX_ZOOM)) * 100.0).round() / 100.0;
		self.zoom = zoom;
		if zoom <= MIN_ZOOM {
			self.pan = (0.0, 0.0);
			self.drag = None;
		}
	}

	/// Mouse down at `at`. Does nothing unless zoomed.
	pub fn begin_drag(&mut self, at: (f32, f32)) {
		if self.is_zoomed() {
			self.drag = Some(Drag {
				start: at,
				origin: self.pan,
			});
		}
	}

	/// Mouse move to `at`. Returns whether the pan changed.
	pub fn drag_to(&mut self, at: (f32, f32)) -> bool {
		let Some(drag) = self.drag else {
			return false;
		};
		self.pan = (
			drag.origin.0 + at.0 - drag.start.0,
			drag.origin.1 + at.1 - drag.start.1,
		);
		true
	}

	pub fn end_drag(&mut self) {
		self.drag = None;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn zoom_in_and_out_returns_to_exactly_one() {
		let mut zoom = ZoomPan::default();
		zoom.zoom_in();
		assert!(zoom.is_zoomed());
		assert_eq!(zoom.percent(), 110);
		zoom.zoom_out();
		assert_eq!(zoom.zoom(), 1.0);
		assert!(!zoom.is_zoomed());
	}

	#[test]
	fn zoom_is_clamped() {
		let mut zoom = ZoomPan::default();
		zoom.zoom_out();
		assert_eq!(zoom.zoom(), MIN_ZOOM);
		for _ in 0..100 {
			zoom.zoom_in();
		}
		assert_eq!(zoom.zoom(), MAX_ZOOM);
		assert_eq!(zoom.percent(), 500);
	}

	#[test]
	fn ten_steps_make_two_hundred_percent() {
		let mut zoom = ZoomPan::default();
		for _ in 0..10 {
			zoom.zoom_in();
		}
		assert_eq!(zoom.percent(), 200);
	}

	#[test]
	fn the_wheel_scrolls_up_to_zoom_in() {
		let mut zoom = ZoomPan::default();
		zoom.wheel(-50.0);
		assert_eq!(zoom.percent(), 110);
		zoom.wheel(25.0);
		assert_eq!(zoom.percent(), 105);
	}

	#[test]
	fn pan_only_when_zoomed() {
		let mut zoom = ZoomPan::default();
		zoom.begin_drag((10.0, 10.0));
		assert!(!zoom.is_dragging());
		assert!(!zoom.drag_to((30.0, 40.0)));
		assert_eq!(zoom.pan(), (0.0, 0.0));

		zoom.zoom_in();
		zoom.begin_drag((10.0, 10.0));
		assert!(zoom.drag_to((30.0, 40.0)));
		assert_eq!(zoom.pan(), (20.0, 30.0));
		zoom.end_drag();
		// A second drag continues from where the first stopped.
		zoom.begin_drag((0.0, 0.0));
		zoom.drag_to((5.0, 5.0));
		assert_eq!(zoom.pan(), (25.0, 35.0));
	}

	#[test]
	fn back_to_one_resets_pan() {
		let mut zoom = ZoomPan::default();
		zoom.zoom_in();
		zoom.begin_drag((0.0, 0.0));
		zoom.drag_to((9.0, 9.0));
		zoom.zoom_out();
		assert_eq!(zoom.pan(), (0.0, 0.0));
		assert!(!zoom.is_dragging());
	}
}
