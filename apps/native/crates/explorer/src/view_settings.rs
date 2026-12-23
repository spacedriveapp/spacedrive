//! The grid's view settings and their controls, React's `ViewSettings.tsx`
//! (`routes/explorer/ViewSettings.tsx:56-105@723724b`): item size 80 to 400
//! in steps of 10, gap 1 to 32 in steps of 1, and Show File Size. The item
//! size also follows a trackpad pinch, with no anchor solve yet (wave 2).
//!
//! The item size lives on the [`ExplorerSession`] (`grid_size`); the gap and
//! Show File Size live here until the session carries them (W1-2, SD-120).
//!
//! [`ExplorerSession`]: sd_native_model::ExplorerSession

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
	canvas, div, prelude::FluentBuilder as _, px, App, Bounds, ElementId, FontWeight,
	InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
	ParentElement as _, Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _,
	Styled as _, Window,
};

use sd_native_theme::ActiveTheme as _;

/// React's `gridSize` bounds and step.
pub const ITEM_SIZE_MIN: f32 = 80.0;
pub const ITEM_SIZE_MAX: f32 = 400.0;
pub const ITEM_SIZE_STEP: f32 = 10.0;
/// React's `gapSize` bounds, step and default (`TabManagerContext.tsx:111`).
pub const GAP_MIN: f32 = 1.0;
pub const GAP_MAX: f32 = 32.0;
pub const GAP_STEP: f32 = 1.0;
pub const DEFAULT_GAP: f32 = 16.0;

/// The grid's settings that the session does not carry yet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridSettings {
	pub gap: f32,
	/// React's default is on (`viewPreferences.ts:22-56`).
	pub show_file_size: bool,
}

impl Default for GridSettings {
	fn default() -> Self {
		GridSettings {
			gap: DEFAULT_GAP,
			show_file_size: true,
		}
	}
}

/// `value` clamped to `min..=max` and rounded to the nearest `step` from
/// `min`, as an `<input type="range">` does.
pub fn snap(value: f32, min: f32, max: f32, step: f32) -> f32 {
	let steps = ((value.clamp(min, max) - min) / step).round();
	(min + steps * step).min(max)
}

pub fn snap_item_size(value: f32) -> f32 {
	snap(value, ITEM_SIZE_MIN, ITEM_SIZE_MAX, ITEM_SIZE_STEP)
}

pub fn snap_gap(value: f32) -> f32 {
	snap(value, GAP_MIN, GAP_MAX, GAP_STEP)
}

/// A pinch in progress: the unsnapped size it has reached, so small deltas
/// add up instead of each rounding away.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pinch {
	raw: f32,
}

impl Pinch {
	pub fn start(item_size: f32) -> Self {
		Pinch { raw: item_size }
	}

	/// Apply one pinch event's zoom delta (0.1 is 10% larger) and return the
	/// snapped size to show.
	pub fn apply(&mut self, delta: f32) -> f32 {
		self.raw = (self.raw * (1.0 + delta)).clamp(ITEM_SIZE_MIN, ITEM_SIZE_MAX);
		snap_item_size(self.raw)
	}
}

/// Where along a track `x` falls, as a value in `min..=max` snapped to `step`.
pub fn value_at(x: Pixels, track: Bounds<Pixels>, min: f32, max: f32, step: f32) -> f32 {
	let width = f32::from(track.size.width).max(1.0);
	let fraction = ((f32::from(x) - f32::from(track.origin.x)) / width).clamp(0.0, 1.0);
	snap(min + fraction * (max - min), min, max, step)
}

type OnChange = Rc<dyn Fn(f32, &mut Window, &mut App)>;
type OnSettings = Rc<dyn Fn(GridSettings, &mut Window, &mut App)>;

/// One slider row: label and `<value>px` above a 4px `app-line` track with a
/// 14px `accent` thumb (explorer.md, View Settings).
#[derive(IntoElement)]
pub struct SliderRow {
	id: ElementId,
	label: SharedString,
	value: f32,
	min: f32,
	max: f32,
	step: f32,
	on_change: OnChange,
}

impl SliderRow {
	pub fn new(
		id: impl Into<ElementId>,
		label: impl Into<SharedString>,
		value: f32,
		(min, max, step): (f32, f32, f32),
		on_change: impl Fn(f32, &mut Window, &mut App) + 'static,
	) -> Self {
		SliderRow {
			id: id.into(),
			label: label.into(),
			value,
			min,
			max,
			step,
			on_change: Rc::new(on_change),
		}
	}
}

const THUMB: f32 = 14.0;

impl RenderOnce for SliderRow {
	fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
		let theme = cx.theme();
		let SliderRow {
			id,
			label,
			value,
			min,
			max,
			step,
			on_change,
		} = self;
		// The track's bounds from the last paint, for mapping the pointer.
		let track: Rc<Cell<Bounds<Pixels>>> = Rc::default();
		let fraction = ((value - min) / (max - min)).clamp(0.0, 1.0);

		let down = {
			let (track, on_change) = (track.clone(), on_change.clone());
			move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
				on_change(
					value_at(event.position.x, track.get(), min, max, step),
					window,
					cx,
				);
			}
		};
		let drag = {
			let (track, on_change) = (track.clone(), on_change.clone());
			move |event: &MouseMoveEvent, window: &mut Window, cx: &mut App| {
				if event.pressed_button == Some(MouseButton::Left) {
					on_change(
						value_at(event.position.x, track.get(), min, max, step),
						window,
						cx,
					);
				}
			}
		};

		div()
			.flex()
			.flex_col()
			.gap_2()
			.child(
				div()
					.flex()
					.items_center()
					.justify_between()
					.text_size(theme.text_xs)
					.child(div().text_color(theme.sidebar_ink_dull).child(label))
					.child(
						div()
							.text_color(theme.sidebar_ink)
							.font_weight(FontWeight::MEDIUM)
							.child(format!("{}px", value as i32)),
					),
			)
			.child(
				div()
					.id(id)
					.relative()
					.h(px(THUMB))
					.flex()
					.items_center()
					.cursor_pointer()
					.on_mouse_down(MouseButton::Left, down)
					.on_mouse_move(drag)
					.child(
						div()
							.w_full()
							.h(px(4.0))
							.rounded(theme.radius_lg)
							.bg(theme.app_line)
							.child(
								canvas(move |bounds, _, _| track.set(bounds), |_, _, _, _| {})
									.size_full(),
							),
					)
					.child(
						// The thumb's center travels the track, inset by its
						// radius at either end as a range input's does.
						div()
							.absolute()
							.top_0()
							.left(gpui::relative(fraction))
							.ml(px(-THUMB * fraction))
							.size(px(THUMB))
							.rounded_full()
							.bg(theme.accent),
					),
			)
	}
}

/// A switch row: label and a 36 by 20 pill, `accent` on, `app-line` off.
#[derive(IntoElement)]
pub struct ToggleRow {
	id: ElementId,
	label: SharedString,
	value: bool,
	on_toggle: OnChange,
}

impl ToggleRow {
	pub fn new(
		id: impl Into<ElementId>,
		label: impl Into<SharedString>,
		value: bool,
		on_toggle: impl Fn(f32, &mut Window, &mut App) + 'static,
	) -> Self {
		ToggleRow {
			id: id.into(),
			label: label.into(),
			value,
			on_toggle: Rc::new(on_toggle),
		}
	}
}

impl RenderOnce for ToggleRow {
	fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
		let theme = cx.theme();
		let on_toggle = self.on_toggle.clone();
		let next = if self.value { 0.0 } else { 1.0 };
		div()
			.flex()
			.items_center()
			.justify_between()
			.pt_1()
			.child(
				div()
					.text_size(theme.text_xs)
					.text_color(theme.sidebar_ink_dull)
					.child(self.label),
			)
			.child(
				div()
					.id(self.id)
					.relative()
					.w(px(36.0))
					.h(px(20.0))
					.rounded_full()
					.cursor_pointer()
					.bg(if self.value {
						theme.accent
					} else {
						theme.app_line
					})
					.on_click(move |_, window, cx| on_toggle(next, window, cx))
					.child(
						div()
							.absolute()
							.top(px(2.0))
							.left(px(2.0))
							.when(self.value, |thumb| thumb.left(px(18.0)))
							.size(px(16.0))
							.rounded_full()
							.bg(theme.white),
					),
			)
	}
}

/// The panel's grid section: the `w-64 bg-app-box border-app-line rounded-lg
/// p-3` card with the heading, Grid Size, Gap Size and Show File Size.
#[derive(IntoElement)]
pub struct GridSettingsPanel {
	item_size: f32,
	settings: GridSettings,
	on_item_size: OnChange,
	on_settings: OnSettings,
}

impl GridSettingsPanel {
	pub fn new(
		item_size: f32,
		settings: GridSettings,
		on_item_size: impl Fn(f32, &mut Window, &mut App) + 'static,
		on_settings: impl Fn(GridSettings, &mut Window, &mut App) + 'static,
	) -> Self {
		GridSettingsPanel {
			item_size,
			settings,
			on_item_size: Rc::new(on_item_size),
			on_settings: Rc::new(on_settings),
		}
	}
}

impl RenderOnce for GridSettingsPanel {
	fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
		let theme = cx.theme();
		let settings = self.settings;
		let on_item_size = self.on_item_size.clone();
		let on_gap = self.on_settings.clone();
		let on_size_toggle = self.on_settings.clone();
		div()
			.w(px(256.0))
			.flex()
			.flex_col()
			.gap_4()
			.p_3()
			.rounded(theme.radius_lg)
			.border_1()
			.border_color(theme.app_line)
			.bg(theme.app_box)
			.child(
				div()
					.text_size(theme.text_xs)
					.font_weight(FontWeight::SEMIBOLD)
					.text_color(theme.sidebar_ink)
					.child("VIEW SETTINGS"),
			)
			.child(SliderRow::new(
				"grid-size",
				"Grid Size",
				self.item_size,
				(ITEM_SIZE_MIN, ITEM_SIZE_MAX, ITEM_SIZE_STEP),
				move |value, window, cx| on_item_size(value, window, cx),
			))
			.child(SliderRow::new(
				"gap-size",
				"Gap Size",
				settings.gap,
				(GAP_MIN, GAP_MAX, GAP_STEP),
				move |gap, window, cx| on_gap(GridSettings { gap, ..settings }, window, cx),
			))
			.child(ToggleRow::new(
				"show-file-size",
				"Show File Size",
				settings.show_file_size,
				move |on, window, cx| {
					on_size_toggle(
						GridSettings {
							show_file_size: on > 0.5,
							..settings
						},
						window,
						cx,
					)
				},
			))
	}
}

#[cfg(test)]
mod tests {
	use gpui::{point, size};

	use super::*;

	#[test]
	fn sizes_snap_to_react_steps() {
		assert_eq!(snap_item_size(120.0), 120.0);
		assert_eq!(snap_item_size(124.9), 120.0);
		assert_eq!(snap_item_size(125.0), 130.0);
		assert_eq!(snap_item_size(10.0), 80.0);
		assert_eq!(snap_item_size(9_000.0), 400.0);
		assert_eq!(snap_gap(0.0), 1.0);
		assert_eq!(snap_gap(16.4), 16.0);
		assert_eq!(snap_gap(40.0), 32.0);
	}

	#[test]
	fn a_pinch_accumulates_small_deltas() {
		let mut pinch = Pinch::start(120.0);
		// Each 1% step alone would round back to 120.
		let mut shown = 120.0;
		for _ in 0..10 {
			shown = pinch.apply(0.01);
		}
		assert_eq!(shown, 130.0);
		// Pinching far out stops at the minimum, and back in recovers.
		for _ in 0..100 {
			pinch.apply(-0.1);
		}
		assert_eq!(pinch.apply(0.0), 80.0);
		assert_eq!(pinch.apply(0.5), 120.0);
		for _ in 0..100 {
			pinch.apply(0.5);
		}
		assert_eq!(pinch.apply(0.0), 400.0);
	}

	#[test]
	fn the_track_maps_to_the_range() {
		let track = Bounds::new(point(px(100.0), px(0.0)), size(px(320.0), px(4.0)));
		let at = |x: f32| value_at(px(x), track, ITEM_SIZE_MIN, ITEM_SIZE_MAX, ITEM_SIZE_STEP);
		assert_eq!(at(100.0), 80.0);
		assert_eq!(at(420.0), 400.0);
		assert_eq!(at(140.0), 120.0);
		assert_eq!(at(0.0), 80.0);
		assert_eq!(at(1_000.0), 400.0);
	}
}
