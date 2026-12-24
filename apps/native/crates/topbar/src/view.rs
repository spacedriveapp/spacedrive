//! The top bar view: 48px over the top of the workspace, the window's drag
//! area. Empty until W1-7 (SD-116).

use gpui::{
	div, px, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, Pixels,
	Render, Styled as _, Window, WindowControlArea,
};

/// `SHELL_TOOLBAR_HEIGHT = 48` (`contexts/ShellGeometryContext.tsx:6`).
pub const HEIGHT: Pixels = px(48.0);

pub struct TopBar;

impl TopBar {
	pub fn build(cx: &mut App) -> Entity<TopBar> {
		cx.new(|_| TopBar)
	}
}

impl Render for TopBar {
	fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
		// `absolute top-0 h-12` (`TopBar/TopBar.tsx:35`);
		// `data-tauri-drag-region` is the drag area.
		div()
			.absolute()
			.top_0()
			.left_0()
			.right_0()
			.h(HEIGHT)
			.window_control_area(WindowControlArea::Drag)
	}
}
