//! # Gallery
//!
//! Every UI kit component in every variant, composed once. A component lands
//! here the day it lands in the kit; the `ui-gallery` scene renders it, so a
//! change to a component shows in the PR gallery.

use gpui::{
	div, px, App, Context, FontWeight, IntoElement, ParentElement as _, Render, SharedString,
	Styled as _, Window,
};

use sd_native_theme::{ActiveTheme as _, Icon};

use crate::{Button, ButtonVariant, Glyph, Notice, NoticeTone};

pub struct Gallery;

impl Render for Gallery {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		div()
			.size_full()
			.flex()
			.flex_col()
			.gap(px(20.0))
			.p(px(24.0))
			.bg(theme.app)
			.text_color(theme.ink)
			.child(section(
				"Button",
				div()
					.flex()
					.flex_wrap()
					.gap(px(8.0))
					.child(Button::new("default", "Default"))
					.child(Button::new("gray", "Gray").variant(ButtonVariant::Gray))
					.child(Button::new("accent", "Accent").variant(ButtonVariant::Accent)),
				cx,
			))
			.child(section(
				"Glyph",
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
					})),
				cx,
			))
			.child(section(
				"Notice",
				div()
					.flex()
					.flex_wrap()
					.gap(px(24.0))
					.child(
						Notice::new(Icon::CircleNotch, "Quiet")
							.body("Waiting on something that will arrive."),
					)
					.child(
						Notice::new(Icon::WarningCircle, "Error")
							.tone(NoticeTone::Error)
							.body("Something failed; the detail says what.")
							.detail(["first line of output", "last line of output"])
							.child(Button::new("notice-action", "Action")),
					),
				cx,
			))
	}
}

fn section(title: &'static str, body: impl IntoElement, cx: &App) -> impl IntoElement {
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
				.child(SharedString::from(title.to_uppercase())),
		)
		.child(body)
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
