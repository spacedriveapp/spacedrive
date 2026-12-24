//! The gallery's `Popover` section: a panel drawn open, and a live trigger
//! that opens one under it.

use gpui::{div, px, AnyElement, App, IntoElement, ParentElement as _, Styled as _, Window};

use sd_native_theme::ActiveTheme as _;

use super::Section;
use crate::{Button, Popover, PopoverPanel};

pub(super) const SECTION: Section = Section {
	title: "Popover",
	body,
};

fn content(cx: &App) -> AnyElement {
	let theme = cx.theme();
	div()
		.flex()
		.flex_col()
		.gap(px(4.0))
		.p(px(12.0))
		.w(px(220.0))
		.child(div().text_color(theme.ink).child("Popover"))
		.child(
			div()
				.text_size(theme.text_xs)
				.text_color(theme.ink_dull)
				.child("Escape or a click outside closes it."),
		)
		.into_any_element()
}

fn body(cx: &App) -> AnyElement {
	div()
		.flex()
		.flex_wrap()
		.items_start()
		.gap(px(24.0))
		.child(PopoverPanel::new().child(content(cx)))
		.child(Popover::new(
			"popover-live",
			Button::new("popover-trigger", "Open popover"),
			|_: &mut Window, cx: &mut App| content(cx),
		))
		.into_any_element()
}
