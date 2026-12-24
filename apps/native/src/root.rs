//! # Window root
//!
//! The view every app window opens on, in place of gpui-component's `Root`.
//! It sets what the whole window inherits: the rem size, the type, and the
//! theme's background and text color. W1-8 (SD-109) adds the overlay slot
//! for popovers and menus here.

use gpui::{
	div, px, AnyView, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _,
	Render, Styled as _, Window,
};

use sd_native_theme::ActiveTheme as _;

/// The CSS root font size React lays out against: `1rem` is 16px.
const REM: gpui::Pixels = px(16.0);

pub struct WindowRoot {
	view: AnyView,
}

impl WindowRoot {
	pub fn build(view: impl Into<AnyView>, cx: &mut App) -> Entity<WindowRoot> {
		let view = view.into();
		cx.new(|_| WindowRoot { view })
	}
}

impl Render for WindowRoot {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		window.set_rem_size(REM);
		// Tell the thumbnail provider which window is painting, so it counts
		// frames per window and a second window cannot unpin this one's rows.
		sd_native_thumbs::begin_paint(window, cx);
		let theme = cx.theme();
		div()
			.relative()
			.size_full()
			.font_family(".SystemUIFont")
			.bg(theme.app)
			.text_color(theme.ink)
			.child(self.view.clone())
	}
}
