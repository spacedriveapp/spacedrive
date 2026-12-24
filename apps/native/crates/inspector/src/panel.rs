//! The inspector panel. Empty, and so takes no room, until W1-13 (SD-117).

use gpui::{App, AppContext as _, Context, Entity, IntoElement, Render, Window};

pub struct InspectorPanel;

impl InspectorPanel {
	pub fn build(cx: &mut App) -> Entity<InspectorPanel> {
		cx.new(|_| InspectorPanel)
	}
}

impl Render for InspectorPanel {
	fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
		gpui::Empty
	}
}
