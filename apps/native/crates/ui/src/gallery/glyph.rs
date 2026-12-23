//! The gallery's `Glyph` section: every bundled icon with its name.

use gpui::{div, px, AnyElement, App, IntoElement, ParentElement as _, Styled as _};

use sd_native_theme::{ActiveTheme as _, Icon};

use super::Section;
use crate::Glyph;

pub(super) const SECTION: Section = Section {
	title: "Glyph",
	body,
};

fn body(cx: &App) -> AnyElement {
	let theme = cx.theme();
	div()
		.flex()
		.flex_wrap()
		.gap(px(12.0))
		.children(Icon::ALL.iter().map(|icon| {
			div()
				.flex()
				.items_center()
				.gap(px(6.0))
				.text_size(theme.text_xs)
				.text_color(theme.ink_dull)
				.child(Glyph::new(*icon).size(px(16.0)))
				.child(format!("{icon:?}"))
		}))
		.into_any_element()
}
