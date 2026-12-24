//! The Quick Preview layer, drawn over the whole shell. Empty, and so
//! catches no input, until W1-14 (SD-118).

use gpui::{App, AppContext as _, Context, Entity, IntoElement, Render, Window};

pub struct QuickPreviewLayer;

impl QuickPreviewLayer {
	pub fn build(cx: &mut App) -> Entity<QuickPreviewLayer> {
		cx.new(|_| QuickPreviewLayer)
	}
}

impl Render for QuickPreviewLayer {
	fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
		gpui::Empty
	}
}
