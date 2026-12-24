//! # Gallery
//!
//! Every UI kit component in every variant, composed once. A component lands
//! here the day it lands in the kit: it adds its own file in this folder and
//! one line, kept sorted, to the `mod` list and to [`SECTIONS`], so two
//! components never edit the same lines. The `ui-gallery` scene renders it
//! for the PR gallery, and `spacedrive-native --gallery` opens it live.

mod button;
mod dialog;
mod glyph;
mod input;
mod menu;
mod notice;
mod popover;
mod toast;

use gpui::{
	div, px, AnyElement, App, Context, FontWeight, InteractiveElement as _, IntoElement,
	ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
};

use sd_native_theme::ActiveTheme as _;

/// One component's part of the gallery: a title and every variant.
pub struct Section {
	pub title: &'static str,
	pub body: fn(&App) -> AnyElement,
}

/// Every section, one line each, sorted by file name.
pub const SECTIONS: &[Section] = &[
	button::SECTION,
	dialog::SECTION,
	glyph::SECTION,
	input::SECTION,
	menu::SECTION,
	notice::SECTION,
	popover::SECTION,
	toast::SECTION,
];

/// The gallery view. It fills its parent and scrolls when the sections are
/// taller than it.
pub struct Gallery;

impl Render for Gallery {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		div()
			.id("gallery")
			.size_full()
			.overflow_y_scroll()
			.bg(theme.app)
			.text_color(theme.ink)
			.child(
				div()
					.flex()
					.flex_col()
					.gap(px(20.0))
					.p(px(24.0))
					.children(SECTIONS.iter().map(|section| render_section(section, cx))),
			)
	}
}

fn render_section(section: &Section, cx: &App) -> impl IntoElement {
	let theme = cx.theme();
	div()
		.flex()
		.flex_col()
		.gap(px(10.0))
		.child(
			div()
				.text_size(theme.text_xs)
				.font_weight(FontWeight::SEMIBOLD)
				.text_color(theme.ink_faint)
				.child(SharedString::from(section.title.to_uppercase())),
		)
		.child((section.body)(cx))
}

/// The gallery's scenes, for the preview harness.
#[cfg(feature = "preview")]
pub fn scenes() -> Vec<crate::scene::Scene> {
	use gpui::AppContext as _;

	use crate::scene::{Built, Scene};

	vec![Scene {
		name: "ui-gallery",
		description: "Every UI kit component and variant",
		needs_daemon: false,
		build: |_, _, cx| Built::still(cx.new(|_| Gallery)),
	}]
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn sections_are_registered() {
		assert!(!SECTIONS.is_empty());
	}

	#[test]
	fn section_titles_are_sorted_and_unique() {
		for pair in SECTIONS.windows(2) {
			assert!(
				pair[0].title < pair[1].title,
				"{} must sort before {}",
				pair[0].title,
				pair[1].title
			);
		}
	}
}
