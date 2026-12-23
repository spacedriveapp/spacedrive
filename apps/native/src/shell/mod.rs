//! # Shell
//!
//! The window frame every surface lives in, React's `ShellLayout` in its
//! inset mode with glass off: the sidebar on the left, and the workspace, an
//! inset rounded panel holding the toolbar and the content pane. Until a
//! surface exists the pane shows the daemon's state, and once connected, the
//! library the app is on. The shell only composes; a surface gets its own
//! folder beside this one and renders into the pane.

pub mod layout;
mod sidebar;
mod status;
mod toolbar;

#[cfg(feature = "preview")]
pub mod scenes;

use gpui::{
	div, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
	IntoElement, ParentElement as _, Render, Styled as _, Window,
};

use sd_native_services::ConnectionState;
use sd_native_theme::ActiveTheme as _;

use layout::{TOOLBAR_HEIGHT, WORKSPACE_BORDER, WORKSPACE_INSET, WORKSPACE_RADIUS};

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
		// `text-sidebar-ink relative flex h-screen flex-col overflow-hidden`,
		// `bg-sidebar` when inset (`ShellLayout.tsx:111-112`), then `flex
		// min-h-0 flex-1 overflow-hidden` (`ShellLayout.tsx:116`).
		div()
			.track_focus(&self.focus)
			.relative()
			.size_full()
			.flex()
			.flex_col()
			.overflow_hidden()
			.bg(theme.sidebar)
			.text_color(theme.sidebar_ink)
			.text_size(theme.text_sm)
			.child(
				div()
					.flex_1()
					.min_h_0()
					.flex()
					.overflow_hidden()
					.child(sidebar::render(cx))
					.child(workspace(&state, cx)),
			)
	}
}

/// `flex min-h-0 min-w-0 flex-1`, and when inset `border-app-line bg-app
/// relative my-[10px] mr-[10px] overflow-hidden rounded-2xl border`
/// (`ShellLayout.tsx:143-145`). The sidebar is always shown here, so
/// `ml-[10px]` (`ShellLayout.tsx:146`) never applies.
fn workspace(state: &ConnectionState, cx: &App) -> impl IntoElement {
	let theme = cx.theme();
	div()
		.relative()
		.flex_1()
		.min_w_0()
		.min_h_0()
		.flex()
		.my(WORKSPACE_INSET)
		.mr(WORKSPACE_INSET)
		.overflow_hidden()
		.rounded(WORKSPACE_RADIUS)
		.border(WORKSPACE_BORDER)
		.border_color(theme.app_line)
		.bg(theme.app)
		.text_color(theme.ink)
		.child(toolbar::render(state, cx))
		.child(
			// `relative flex min-w-0 flex-1 flex-col overflow-hidden pt-12`
			// (`ShellLayout.tsx:187`).
			div()
				.relative()
				.flex_1()
				.min_w_0()
				.flex()
				.flex_col()
				.overflow_hidden()
				.pt(TOOLBAR_HEIGHT)
				.child(
					div()
						.flex_1()
						.flex()
						.items_center()
						.justify_center()
						.child(status::render(state)),
				),
		)
}
