//! # Shell
//!
//! The window frame every surface lives in, React's `ShellLayout` in its
//! inset mode with glass off: the sidebar on the left, and the workspace, an
//! inset rounded panel holding the toolbar and the content pane. Until a
//! surface exists the pane shows the daemon's state, and once connected, the
//! library the app is on. The shell only composes: each wave-1 surface is a
//! crate with its own view, mounted here at a fixed point (the sidebar
//! column, the top bar, the explorer pane, the inspector beside it, and the
//! Quick Preview layer over everything). Until a surface lands its view is
//! empty, and the status beside it stays in place.

pub mod layout;
mod status;

#[cfg(feature = "preview")]
pub mod scenes;

use gpui::prelude::FluentBuilder as _;
use gpui::{
	div, px, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
	InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _, Window,
};

use sd_native_explorer::actions::QuickPreview;
use sd_native_explorer::search::SearchField;
use sd_native_explorer::ExplorerPane;
use sd_native_inspector::InspectorPanel;
use sd_native_model::{ExplorerMode, ExplorerSession};
use sd_native_quickpreview::{Navigation, PreviewEvent, QuickPreviewLayer};
use sd_native_sidebar::Sidebar;
use sd_native_topbar::TopBar;

use sd_native_services::wire::SdPath;
use sd_native_services::ConnectionState;
use sd_native_theme::ActiveTheme as _;

use layout::{TOOLBAR_HEIGHT, WORKSPACE_BORDER, WORKSPACE_INSET, WORKSPACE_RADIUS};

/// Install every surface's globals and key bindings. Call once at startup,
/// before any window opens.
pub fn register(cx: &mut App) {
	sd_native_model::register(cx);
	sd_native_thumbs::register(cx);
	sd_native_sidebar::register(cx);
	sd_native_topbar::register(cx);
	sd_native_explorer::register(cx);
	sd_native_inspector::register(cx);
	sd_native_quickpreview::register(cx);
}

/// The folder a window opens on until the sidebar and the listing (W1-2)
/// choose it: the user's home folder on this device.
fn start_path() -> SdPath {
	SdPath::Physical {
		device_slug: "local".into(),
		path: std::env::var_os("HOME").map_or_else(|| "/".into(), Into::into),
	}
}

/// The surfaces the shell mounts, one view each.
struct Mounts {
	sidebar: Entity<Sidebar>,
	top_bar: Entity<TopBar>,
	explorer: Entity<ExplorerPane>,
	inspector: Entity<InspectorPanel>,
	quick_preview: Entity<QuickPreviewLayer>,
}

pub struct Shell {
	connection: Entity<ConnectionState>,
	session: Entity<ExplorerSession>,
	mounts: Mounts,
	/// Where the session was when Quick Preview opened.
	previewing: Option<ExplorerMode>,
	/// The inspector width Quick Preview was last told.
	inspector_width: f32,
	focus: FocusHandle,
}

impl Shell {
	pub fn new(connection: Entity<ConnectionState>, cx: &mut Context<Self>) -> Self {
		cx.observe(&connection, |_, _, cx| cx.notify()).detach();
		// The place the pane starts on, until the sidebar and the listing (W1-2)
		// choose it: the user's home folder on this device.
		let session = cx.new(|_| ExplorerSession::new(ExplorerMode::Browse(start_path())));
		let top_bar = TopBar::build(session.clone(), cx);
		// The search field stands where the top bar's search button is.
		let search = SearchField::build(session.clone(), cx);
		top_bar.update(cx, |top_bar, cx| top_bar.set_search_slot(search, cx));
		let mounts = Mounts {
			sidebar: Sidebar::build(cx),
			top_bar,
			explorer: ExplorerPane::build(session.clone(), cx),
			inspector: InspectorPanel::build(cx),
			quick_preview: QuickPreviewLayer::build(cx),
		};
		cx.observe(&session, |_, _, cx| cx.notify()).detach();
		// The inspector shows what the explorer has selected.
		cx.observe(&mounts.explorer, |shell, pane, cx| {
			let rows = pane.read(cx).inspected_rows(cx);
			shell
				.mounts
				.inspector
				.update(cx, |inspector, cx| inspector.set_selection(rows, cx));
		})
		.detach();
		// The top bar draws its button by whether the panel is shown.
		cx.observe(&mounts.inspector, |shell, inspector, cx| {
			let open = inspector.read(cx).is_open();
			shell
				.mounts
				.top_bar
				.update(cx, |bar, cx| bar.set_inspector_visible(open, cx));
			cx.notify();
		})
		.detach();
		// The selection follows Quick Preview as it steps.
		cx.subscribe(
			&mounts.quick_preview,
			|shell, _, event: &PreviewEvent, cx| {
				if let PreviewEvent::Navigated(id) = event {
					shell
						.mounts
						.explorer
						.update(cx, |pane, cx| pane.select_shown(*id, cx));
				}
			},
		)
		.detach();
		mounts.sidebar.update(cx, |sidebar, cx| {
			sidebar.set_session(session.clone(), cx);
			if sd_native_platform::chrome().transparent_titlebar {
				sidebar.set_top_inset(layout::NAV_PADDING_TOP_UNDER_CHROME, cx);
			}
		});
		Shell {
			connection,
			session,
			mounts,
			previewing: None,
			inspector_width: 0.0,
			focus: cx.focus_handle(),
		}
	}

	fn quick_preview(&mut self, _: &QuickPreview, window: &mut Window, cx: &mut Context<Self>) {
		let nav = self
			.mounts
			.explorer
			.read(cx)
			.preview_rows(cx)
			.and_then(|(rows, index)| Navigation::new(rows, index));
		let Some(nav) = nav else {
			// A rename field still gets its space.
			cx.propagate();
			return;
		};
		self.previewing = Some(self.session.read(cx).mode().clone());
		self.mounts
			.quick_preview
			.update(cx, |layer, cx| layer.open(nav, window, cx));
	}

	/// A shell over `connection`, as its own entity.
	pub fn build(connection: Entity<ConnectionState>, cx: &mut App) -> Entity<Shell> {
		cx.new(|cx| Shell::new(connection, cx))
	}

	/// What the window's explorer browses. The window connects it to its
	/// library.
	pub fn session(&self) -> &Entity<ExplorerSession> {
		&self.session
	}

	/// For the window's tests.
	pub fn inspector_panel(&self) -> &Entity<InspectorPanel> {
		&self.mounts.inspector
	}

	/// For the window's tests.
	pub fn toolbar(&self) -> &Entity<TopBar> {
		&self.mounts.top_bar
	}

	/// For the window's tests.
	pub fn preview_layer(&self) -> &Entity<QuickPreviewLayer> {
		&self.mounts.quick_preview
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
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		// Quick Preview does not outlive the listing it opened on.
		if self
			.previewing
			.as_ref()
			.is_some_and(|mode| mode != self.session.read(cx).mode())
		{
			self.previewing = None;
			self.mounts
				.quick_preview
				.update(cx, |layer, cx| layer.close(window, cx));
		}
		let width = if self.mounts.inspector.read(cx).is_open() {
			sd_native_inspector::view::WIDTH
		} else {
			0.0
		};
		if width != self.inspector_width {
			self.inspector_width = width;
			self.mounts
				.quick_preview
				.update(cx, |layer, cx| layer.set_inspector_width(px(width), cx));
		}
		let state = self.connection.read(cx).clone();
		let theme = cx.theme();
		// `text-sidebar-ink relative flex h-screen flex-col overflow-hidden`,
		// `bg-sidebar` when inset (`ShellLayout.tsx:111-112`), then `flex
		// min-h-0 flex-1 overflow-hidden` (`ShellLayout.tsx:116`).
		div()
			.track_focus(&self.focus)
			.on_action(cx.listener(Self::quick_preview))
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
					.child(self.mounts.sidebar.clone())
					.child(workspace(&state, &self.session, &self.mounts, cx)),
			)
			.child(self.mounts.quick_preview.clone())
	}
}

/// `flex min-h-0 min-w-0 flex-1`, and when inset `border-app-line bg-app
/// relative my-[10px] mr-[10px] overflow-hidden rounded-2xl border`
/// (`ShellLayout.tsx:143-145`). The sidebar is always shown here, so
/// `ml-[10px]` (`ShellLayout.tsx:146`) never applies.
fn workspace(
	state: &ConnectionState,
	session: &Entity<ExplorerSession>,
	mounts: &Mounts,
	cx: &App,
) -> impl IntoElement {
	let theme = cx.theme();
	// The pane once the window is on a library, and the daemon's state until
	// then. Never both.
	let listing = {
		let session = session.read(cx);
		session.source().is_some() || session.is_searching()
	};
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
		.child(mounts.top_bar.clone())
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
						.relative()
						.flex_1()
						.min_h_0()
						.flex()
						.child(
							div()
								.relative()
								.flex_1()
								.min_w_0()
								.flex()
								.items_center()
								.justify_center()
								.map(|content| {
									if listing {
										content.child(
											div()
												.absolute()
												.inset_0()
												.child(mounts.explorer.clone()),
										)
									} else {
										content.child(status::render(state))
									}
								}),
						)
						.child(mounts.inspector.clone()),
				),
		)
}
