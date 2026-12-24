//! The sidebar view. Empty, and so takes no room, until W1-6 (SD-121); the
//! shell draws its static skeleton beside it until then.

use gpui::{App, AppContext as _, Context, Entity, IntoElement, Render, Window};

pub struct Sidebar;

impl Sidebar {
	pub fn build(cx: &mut App) -> Entity<Sidebar> {
		cx.new(|_| Sidebar)
	}
}

impl Render for Sidebar {
	fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
		gpui::Empty
	}
}
