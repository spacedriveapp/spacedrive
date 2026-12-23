//! The gallery's `Button` section: every variant.

use gpui::{div, px, AnyElement, App, IntoElement, ParentElement as _, Styled as _};

use super::Section;
use crate::{Button, ButtonVariant};

pub(super) const SECTION: Section = Section {
	title: "Button",
	body,
};

/// Every variant and its label, in the web component's order.
const VARIANTS: [(ButtonVariant, &str); 3] = [
	(ButtonVariant::Default, "Default"),
	(ButtonVariant::Gray, "Gray"),
	(ButtonVariant::Accent, "Accent"),
];

fn body(_cx: &App) -> AnyElement {
	div()
		.flex()
		.flex_wrap()
		.gap(px(8.0))
		.children(
			VARIANTS
				.iter()
				.map(|(variant, label)| Button::new(*label, *label).variant(*variant)),
		)
		.into_any_element()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_variant_is_shown() {
		// The match has no wildcard, so a new variant stops this compiling
		// until it is listed here and in `VARIANTS`.
		let all = [
			ButtonVariant::Default,
			ButtonVariant::Gray,
			ButtonVariant::Accent,
		];
		for variant in all {
			match variant {
				ButtonVariant::Default | ButtonVariant::Gray | ButtonVariant::Accent => {}
			}
			assert!(VARIANTS.iter().any(|(shown, _)| *shown == variant));
		}
	}
}
