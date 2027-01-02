//! The top bar view: 48px over the top of the workspace and the window's drag
//! area, React's `TopBar` (`packages/interface/src/TopBar/TopBar.tsx`) with the
//! explorer's items (`routes/explorer/ExplorerView.tsx:258-417`): back and
//! forward, the path pill, then search, the view mode, sort and the inspector
//! toggle. It works on the pane's [`ExplorerSession`].

use gpui::{
	div, px, AnyElement, AnyView, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter,
	FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render,
	SharedString, StatefulInteractiveElement as _, Styled as _, Window, WindowControlArea,
};

use sd_native_model::{ExplorerMode, ExplorerSession, ViewMode};
use sd_native_services::wire::DirectorySortBy;
use sd_native_theme::{ActiveTheme as _, Icon};
use sd_native_ui::{Button, ButtonRounding, ButtonSize, ButtonVariant, Glyph};

use crate::breadcrumb::{self, Segment};
use crate::overflow::{self, Item, Priority};

/// `SHELL_TOOLBAR_HEIGHT = 48` (`contexts/ShellGeometryContext.tsx:6`).
pub const HEIGHT: Pixels = px(48.0);

/// What the shell lays out beside the bar, so the bar knows how much room it
/// has: the sidebar column (220), the workspace's right inset and its two
/// borders. The shell mounts the bar over the workspace.
pub const SHELL_CHROME: Pixels = px(220.0 + 10.0 + 2.0);

/// `px-3` (`TopBar.tsx:44`).
const PADDING_X: Pixels = px(12.0);
/// `gap-3` between the three sections (`TopBar.tsx:44`).
const SECTION_GAP: Pixels = px(12.0);
/// The gap between items in a section, `useOverflowCalculation.ts` `GAP`.
const ITEM_GAP: Pixels = px(overflow::GAP);
/// One icon button: `CircleButton`.
const BUTTON: f32 = 32.0;
/// The path pill: `h-8 rounded-full px-3 gap-1.5` (`PathBar.tsx:860-866`).
const PILL_HEIGHT: Pixels = px(32.0);

/// The inspector's toggle, named and not imported: one feature crate never
/// depends on another.
const TOGGLE_INSPECTOR: &str = "native_inspector::ToggleInspector";

/// What the bar asks of the rest of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopBarEvent {
	/// The search button was pressed. W1-11 fills the slot.
	SearchRequested,
}

pub struct TopBar {
	session: Entity<ExplorerSession>,
	/// `inspectorVisible`, visible by default (`context.tsx`). Command-I
	/// toggles the panel too, which only whoever holds the panel sees; it
	/// keeps this right through [`TopBar::set_inspector_visible`].
	inspector_visible: bool,
	/// The pointer is over the path pill, which then shows its breadcrumbs.
	path_hovered: bool,
	/// Room beside the bar inside the window.
	reserved: Pixels,
	/// What stands where the search button does, once the window has a
	/// search field to put there (W1-11).
	search_slot: Option<AnyView>,
}

impl EventEmitter<TopBarEvent> for TopBar {}

impl TopBar {
	/// The bar the shell mounts, over `session`.
	pub fn build(session: Entity<ExplorerSession>, cx: &mut App) -> Entity<TopBar> {
		cx.new(|cx| TopBar::new(session, SHELL_CHROME, cx))
	}

	/// A bar with `reserved` of the window's width spoken for by other chrome.
	pub fn new(session: Entity<ExplorerSession>, reserved: Pixels, cx: &mut Context<Self>) -> Self {
		cx.observe(&session, |_, _, cx| cx.notify()).detach();
		TopBar {
			session,
			inspector_visible: true,
			path_hovered: false,
			reserved,
			search_slot: None,
		}
	}

	/// Put `view`, the search field, in the search button's place.
	pub fn set_search_slot(&mut self, view: impl Into<AnyView>, cx: &mut Context<Self>) {
		self.search_slot = Some(view.into());
		cx.notify();
	}

	pub fn inspector_visible(&self) -> bool {
		self.inspector_visible
	}

	/// Whether the panel is shown, which is how the button is drawn.
	pub fn set_inspector_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
		if self.inspector_visible != visible {
			self.inspector_visible = visible;
			cx.notify();
		}
	}

	/// Dispatch the inspector's own toggle, the action Command-I runs.
	fn toggle_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		// Only a build without the inspector lacks the action.
		if let Ok(action) = cx.build_action(TOGGLE_INSPECTOR, None) {
			window.dispatch_action(action, cx);
			self.set_inspector_visible(!self.inspector_visible, cx);
		}
	}

	fn go_up(&mut self, cx: &mut Context<Self>) {
		self.session.update(cx, |session, cx| session.go_up(cx));
	}

	fn navigate_to(&mut self, segment: &Segment, cx: &mut Context<Self>) {
		let mode = ExplorerMode::Browse(segment.path.clone());
		self.session
			.update(cx, |session, cx| session.navigate(mode, cx));
	}
}

/// The next sort in the cycle that stands in for the sort menu until W1-8.
pub fn next_sort(sort: DirectorySortBy) -> DirectorySortBy {
	match sort {
		DirectorySortBy::Name => DirectorySortBy::Modified,
		DirectorySortBy::Modified => DirectorySortBy::Size,
		DirectorySortBy::Size => DirectorySortBy::Type,
		DirectorySortBy::Type => DirectorySortBy::DateTaken,
		DirectorySortBy::DateTaken => DirectorySortBy::Name,
	}
}

pub fn sort_label(sort: DirectorySortBy) -> &'static str {
	match sort {
		DirectorySortBy::Name => "Name",
		DirectorySortBy::Modified => "Modified",
		DirectorySortBy::Size => "Size",
		DirectorySortBy::Type => "Type",
		DirectorySortBy::DateTaken => "Date Taken",
	}
}

/// The other view mode.
pub fn toggled(mode: ViewMode) -> ViewMode {
	match mode {
		ViewMode::List => ViewMode::Grid,
		ViewMode::Grid => ViewMode::List,
	}
}

fn view_icon(mode: ViewMode) -> Icon {
	match mode {
		ViewMode::List => Icon::Rows,
		ViewMode::Grid => Icon::SquaresFour,
	}
}

/// The room a button with a label takes: icon, padding and about 7px a letter.
fn labeled_width(label: &str) -> f32 {
	BUTTON + 8.0 + label.chars().count() as f32 * 7.0
}

impl Render for TopBar {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let session = self.session.read(cx);
		let can_back = session.can_go_back();
		let can_forward = session.can_go_forward();
		let can_up = session.can_go_up();
		let view_mode = session.view_mode;
		let sort = session.sort;
		let segments = session.path().map(breadcrumb::segments).unwrap_or_default();

		let bar_width = f32::from((window.viewport_size().width - self.reserved).max(px(0.0)));
		let available = overflow::side_width(bar_width);
		let path_width = if self.path_hovered {
			breadcrumb::breadcrumbs_width(&segments)
		} else {
			breadcrumb::collapsed_width(&segments)
		};

		// Priorities as ExplorerView registers them (`ExplorerView.tsx:258-417`).
		let mut left_items = vec![Item {
			id: "navigation",
			width: BUTTON * 3.0,
			priority: Priority::High,
		}];
		if !segments.is_empty() {
			left_items.push(Item {
				id: "path-bar",
				width: path_width,
				priority: Priority::High,
			});
		}
		let right_items = [
			Item {
				id: "search",
				width: BUTTON,
				priority: Priority::High,
			},
			Item {
				id: "view-mode",
				width: BUTTON,
				priority: Priority::Normal,
			},
			Item {
				id: "sort",
				width: labeled_width(sort_label(sort)),
				priority: Priority::Low,
			},
			Item {
				id: "inspector-toggle",
				width: BUTTON,
				priority: Priority::High,
			},
		];
		let left_visible = overflow::visible(&left_items, available);
		let right_visible = overflow::visible(&right_items, available);

		let mut left: Vec<AnyElement> = Vec::new();
		for id in left_visible {
			match id {
				"navigation" => left.push(self.navigation(can_back, can_forward, can_up, cx)),
				"path-bar" => left.push(self.path_bar(&segments, path_width, cx)),
				_ => {}
			}
		}
		let mut right: Vec<AnyElement> = Vec::new();
		for id in right_visible {
			match id {
				"search" => right.push(self.search_button(cx)),
				"view-mode" => right.push(self.view_mode_button(view_mode, cx)),
				"sort" => right.push(self.sort_button(sort, cx)),
				"inspector-toggle" => right.push(self.inspector_button(cx)),
				_ => {}
			}
		}

		// `absolute top-0 h-12` (`TopBar.tsx:35`). The drag area sits behind
		// the items, so buttons still click (R-SHL-5).
		div()
			.absolute()
			.top_0()
			.left_0()
			.right_0()
			.h(HEIGHT)
			.child(
				div()
					.absolute()
					.inset_0()
					.window_control_area(WindowControlArea::Drag),
			)
			.child(
				// `relative flex h-full items-center gap-3 overflow-hidden px-3`.
				div()
					.relative()
					.size_full()
					.flex()
					.items_center()
					.gap(SECTION_GAP)
					.px(PADDING_X)
					.overflow_hidden()
					.child(section(left))
					.child(div().flex_1())
					.child(section(right)),
			)
	}
}

fn section(items: Vec<AnyElement>) -> impl IntoElement {
	div()
		.flex()
		.flex_none()
		.items_center()
		.gap(ITEM_GAP)
		.children(items)
}

impl TopBar {
	/// Back and forward, each disabled at the end of its history (R-NAV-8),
	/// and up, disabled where there is no parent.
	fn navigation(
		&self,
		can_back: bool,
		can_forward: bool,
		can_up: bool,
		cx: &mut Context<Self>,
	) -> AnyElement {
		let back = self.session.clone();
		let forward = self.session.clone();
		div()
			.flex()
			.items_center()
			.child(
				Button::icon_only("back", Icon::ArrowLeft)
					.size(ButtonSize::Icon)
					.rounding(ButtonRounding::Left)
					.disabled(!can_back)
					.on_click(move |_, _, cx| back.update(cx, |session, cx| session.go_back(cx))),
			)
			.child(
				Button::icon_only("forward", Icon::ArrowRight)
					.size(ButtonSize::Icon)
					.rounding(ButtonRounding::None)
					.disabled(!can_forward)
					.on_click(move |_, _, cx| {
						forward.update(cx, |session, cx| session.go_forward(cx))
					}),
			)
			.child(
				Button::icon_only("up", Icon::ArrowUp)
					.size(ButtonSize::Icon)
					.rounding(ButtonRounding::Right)
					.disabled(!can_up)
					.on_click(cx.listener(|this, _, _, cx| this.go_up(cx))),
			)
			.into_any_element()
	}

	/// The pill: the folder's name until the pointer is over it, then the
	/// clickable breadcrumbs from the root (R-NAV-9; editing comes later).
	fn path_bar(&self, segments: &[Segment], width: f32, cx: &mut Context<Self>) -> AnyElement {
		let theme = cx.theme();
		let last = segments.len().saturating_sub(1);
		let mut pill = div()
			.id("path-bar")
			.h(PILL_HEIGHT)
			.w(px(width))
			.flex()
			.flex_none()
			.items_center()
			.gap(px(6.0))
			.px(px(12.0))
			.overflow_hidden()
			.rounded_full()
			.border_1()
			.border_color(theme.app_line.opacity(0.5))
			.bg(theme.app_overlay.opacity(0.8))
			.text_size(theme.text_xs)
			.font_weight(FontWeight::MEDIUM)
			.on_hover(cx.listener(|this, hovered: &bool, _, cx| {
				if this.path_hovered != *hovered {
					this.path_hovered = *hovered;
					cx.notify();
				}
			}))
			.child(
				Glyph::new(Icon::HardDrives)
					.size(px(20.0))
					.color(theme.ink_dull.opacity(0.6)),
			);

		if self.path_hovered {
			for (index, segment) in segments.iter().enumerate() {
				if index > 0 {
					pill = pill.child(
						Glyph::new(Icon::CaretRight)
							.size(px(12.0))
							.color(theme.sidebar_ink_dull.opacity(0.5)),
					);
				}
				let name = SharedString::from(segment.name.clone());
				let crumb = div().id(("crumb", index)).whitespace_nowrap();
				pill = pill.child(if index == last {
					crumb.text_color(theme.sidebar_ink).child(name)
				} else {
					let target = segment.clone();
					let hover = theme.sidebar_ink;
					crumb
						.text_color(theme.sidebar_ink_dull)
						.cursor_pointer()
						.hover(move |style| style.text_color(hover))
						.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
							this.navigate_to(&target, cx)
						}))
						.child(name)
				});
			}
		} else {
			pill = pill.child(
				div()
					.whitespace_nowrap()
					.text_color(theme.sidebar_ink)
					.child(SharedString::from(
						breadcrumb::current_dir(segments).to_owned(),
					)),
			);
		}
		pill.into_any_element()
	}

	/// The slot W1-11 fills with the search field.
	fn search_button(&self, cx: &mut Context<Self>) -> AnyElement {
		if let Some(slot) = &self.search_slot {
			return slot.clone().into_any_element();
		}
		Button::icon_only("search", Icon::MagnifyingGlass)
			.size(ButtonSize::Icon)
			.rounding(ButtonRounding::Full)
			.on_click(cx.listener(|_, _, _, cx| cx.emit(TopBarEvent::SearchRequested)))
			.into_any_element()
	}

	/// Switches between list and grid.
	fn view_mode_button(&self, mode: ViewMode, _cx: &mut Context<Self>) -> AnyElement {
		let session = self.session.clone();
		Button::icon_only("view-mode", view_icon(mode))
			.size(ButtonSize::Icon)
			.rounding(ButtonRounding::Full)
			.on_click(move |_, _, cx| {
				session.update(cx, |session, cx| {
					session.view_mode = toggled(session.view_mode);
					cx.notify();
				})
			})
			.into_any_element()
	}

	/// Cycles the sort until the menu layer (W1-8) gives it a dropdown.
	fn sort_button(&self, sort: DirectorySortBy, _cx: &mut Context<Self>) -> AnyElement {
		let session = self.session.clone();
		Button::new("sort", sort_label(sort))
			.icon(Icon::SortAscending)
			.size(ButtonSize::Sm)
			.rounding(ButtonRounding::Full)
			.on_click(move |_, _, cx| {
				session.update(cx, |session, cx| {
					session.sort = next_sort(session.sort);
					cx.notify();
				})
			})
			.into_any_element()
	}

	/// React marks it `active` while the inspector is hidden.
	fn inspector_button(&self, cx: &mut Context<Self>) -> AnyElement {
		let variant = if self.inspector_visible {
			ButtonVariant::Default
		} else {
			ButtonVariant::Gray
		};
		Button::icon_only("inspector-toggle", Icon::Info)
			.size(ButtonSize::Icon)
			.rounding(ButtonRounding::Full)
			.variant(variant)
			.on_click(cx.listener(|this, _, window, cx| this.toggle_inspector(window, cx)))
			.into_any_element()
	}
}

#[cfg(test)]
mod tests {
	use std::cell::Cell;
	use std::rc::Rc;

	use gpui::TestAppContext;
	use sd_native_services::wire::SdPath;

	use super::*;

	gpui::actions!(native_inspector, [ToggleInspector]);

	#[gpui::test]
	fn the_inspector_button_dispatches_the_inspectors_toggle(cx: &mut TestAppContext) {
		let toggles = Rc::new(Cell::new(0));
		cx.update(|cx| {
			cx.set_global(sd_native_theme::Theme::dark());
			let toggles = toggles.clone();
			cx.on_action(move |_: &ToggleInspector, _| toggles.set(toggles.get() + 1));
		});
		let session = cx.new(|_| ExplorerSession::new(browse("/a/b")));
		let (bar, cx) = cx.add_window_view(|_, cx| TopBar::new(session, SHELL_CHROME, cx));
		bar.update_in(cx, |bar, window, cx| bar.toggle_inspector(window, cx));
		cx.run_until_parked();
		assert_eq!(toggles.get(), 1);
	}

	#[gpui::test]
	fn up_goes_to_the_parent_and_stops_at_the_root(cx: &mut TestAppContext) {
		cx.update(|cx| cx.set_global(sd_native_theme::Theme::dark()));
		let session = cx.new(|_| ExplorerSession::new(browse("/a")));
		let (bar, cx) = cx.add_window_view(|_, cx| TopBar::new(session.clone(), SHELL_CHROME, cx));
		bar.update(cx, |bar, cx| bar.go_up(cx));
		session.read_with(cx, |session, _| {
			let ExplorerMode::Browse(root) = browse("/") else {
				unreachable!("browse() browses");
			};
			assert_eq!(session.path(), Some(&root));
			assert!(!session.can_go_up());
		});
	}

	fn browse(path: &str) -> ExplorerMode {
		ExplorerMode::Browse(SdPath::Physical {
			device_slug: "local".into(),
			path: path.into(),
		})
	}

	#[test]
	fn sort_cycles_through_every_key() {
		let mut sort = DirectorySortBy::Name;
		let mut seen = vec![sort];
		for _ in 0..4 {
			sort = next_sort(sort);
			seen.push(sort);
		}
		assert_eq!(
			seen,
			[
				DirectorySortBy::Name,
				DirectorySortBy::Modified,
				DirectorySortBy::Size,
				DirectorySortBy::Type,
				DirectorySortBy::DateTaken,
			]
		);
		assert_eq!(next_sort(sort), DirectorySortBy::Name);
	}

	#[test]
	fn view_mode_toggles_back_and_forth() {
		assert_eq!(toggled(ViewMode::Grid), ViewMode::List);
		assert_eq!(toggled(toggled(ViewMode::Grid)), ViewMode::Grid);
	}
}
