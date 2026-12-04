//! # Shell
//!
//! The window frame every surface lives in: the title bar and the content
//! pane. Until a surface exists the pane shows the daemon's state, and once
//! connected, the library the app is on. The shell only composes; a surface
//! gets its own folder beside this one and renders into the pane.

mod status;
mod titlebar;

#[cfg(feature = "preview")]
pub mod scenes;

use gpui::{
	div, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
	IntoElement, ParentElement as _, Render, Styled as _, Window,
};

use sd_native_services::ConnectionState;
use sd_native_theme::ActiveTheme as _;

pub struct Shell {
	connection: Entity<ConnectionState>,
	focus: FocusHandle,
}

impl Shell {
	pub fn new(connection: Entity<ConnectionState>, cx: &mut Context<Self>) -> Self {
		cx.observe(&connection, |_, _, cx| cx.notify()).detach();
		Shell {
			connection,
			focus: cx.focus_handle(),
		}
	}

	/// A shell over `connection`, as its own entity.
	pub fn build(connection: Entity<ConnectionState>, cx: &mut App) -> Entity<Shell> {
		cx.new(|cx| Shell::new(connection, cx))
	}

	pub fn connection(&self) -> &Entity<ConnectionState> {
		&self.connection
	}
}

impl Focusable for Shell {
	fn focus_handle(&self, _cx: &App) -> FocusHandle {
		self.focus.clone()
	}
}

impl Render for Shell {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let state = self.connection.read(cx).clone();
		let theme = cx.theme();
		div()
			.track_focus(&self.focus)
			.size_full()
			.flex()
			.flex_col()
			.bg(theme.app)
			.text_color(theme.ink)
			.text_size(theme.text_sm)
			.child(titlebar::render(&state, cx))
			.child(
				div()
					.flex_1()
					.flex()
					.items_center()
					.justify_center()
					.child(status::render(&state)),
			)
	}
}
