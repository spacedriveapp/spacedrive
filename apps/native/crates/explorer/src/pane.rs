//! The explorer pane the shell mounts over its content area, and the focus
//! target the explorer's key bindings apply in. Empty until the list (W1-3)
//! and grid (W1-4) views land.

use gpui::{
	div, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
	IntoElement, Render, Styled as _, Window,
};

use crate::KEY_CONTEXT;

pub struct ExplorerPane {
	focus: FocusHandle,
}

impl ExplorerPane {
	pub fn build(cx: &mut App) -> Entity<ExplorerPane> {
		cx.new(|cx| ExplorerPane {
			focus: cx.focus_handle(),
		})
	}
}

impl Focusable for ExplorerPane {
	fn focus_handle(&self, _cx: &App) -> FocusHandle {
		self.focus.clone()
	}
}

impl Render for ExplorerPane {
	fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
		div()
			.key_context(KEY_CONTEXT)
			.track_focus(&self.focus)
			.size_full()
			.flex()
			.flex_col()
	}
}
