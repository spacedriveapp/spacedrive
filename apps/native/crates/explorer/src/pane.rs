//! The explorer pane the shell mounts over its content area, and the focus
//! target the explorer's key bindings apply in. Empty until the list (W1-3)
//! and grid (W1-4) views land.
//!
//! The pane takes focus when it first renders and on every press inside it,
//! so its `Explorer` key context is on the dispatch path (W1-10, SD-114).

use gpui::{
	div, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
	IntoElement, MouseButton, Render, Styled as _, Window,
};

use crate::KEY_CONTEXT;

pub struct ExplorerPane {
	focus: FocusHandle,
	focused_once: bool,
}

impl ExplorerPane {
	pub fn build(cx: &mut App) -> Entity<ExplorerPane> {
		cx.new(|cx| ExplorerPane {
			focus: cx.focus_handle(),
			focused_once: false,
		})
	}
}

impl Focusable for ExplorerPane {
	fn focus_handle(&self, _cx: &App) -> FocusHandle {
		self.focus.clone()
	}
}

impl Render for ExplorerPane {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		if !self.focused_once {
			self.focused_once = true;
			window.focus(&self.focus, cx);
		}
		let focus = self.focus.clone();
		div()
			.key_context(KEY_CONTEXT)
			.track_focus(&self.focus)
			.on_mouse_down(MouseButton::Left, move |_, window, cx| {
				window.focus(&focus, cx);
			})
			.size_full()
			.flex()
			.flex_col()
	}
}
