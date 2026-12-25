//! The drawn menu: a [`MenuDef`] rendered as the web build's menu
//! (`packages/interface/src/contexts/WebContextMenuContext.tsx:53-172@723724b`,
//! R-MENU-2), in the window's [`layer`](crate::layer).
//!
//! - Panel: `bg-menu border border-menu-line rounded-lg py-1 shadow-2xl
//!   min-w-[200px]`.
//! - Row: `mx-1 flex items-center gap-2 rounded-md px-2 py-1 text-sm`,
//!   `menu-ink`, danger in `status-error`, highlighted `bg-menu-hover`,
//!   disabled at half opacity.
//! - Icon: Phosphor bold, 16px. Hint: `text-menu-faint ml-2 text-xs`.
//! - Separator: `bg-menu-line mx-1 my-1 h-px`.
//! - Submenu: a 12px bold `CaretRight` in `menu-faint`; the sub-panel opens
//!   at the row's right edge, `sideOffset` 4, `alignOffset` -4.
//!
//! The web menu has no check row; a check item draws Phosphor's bold
//! `check` in a 16px slot, the `CheckboxItem` indicator of
//! `@spacedrive/primitives`' `ContextMenu`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gpui::prelude::FluentBuilder as _;
use gpui::{
	div, point, px, relative, svg, AnyElement, App, AppContext as _, Bounds, ClickEvent, Context,
	Div, Entity, FocusHandle, Focusable, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
	ParentElement as _, Pixels, Point, Render, SharedString, StatefulInteractiveElement as _,
	Styled as _, Window,
};

use sd_native_theme::{ActiveTheme as _, Assets};

use super::def::{MenuDef, MenuItem};
use super::nav::{MenuKey, MenuNav, MenuOutcome};
use crate::layer::{self, LayerFocus, LayerId, LayerOptions};

/// What a chosen row's id is handed to.
pub type OnSelect = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// `min-w-[200px]`.
pub const MIN_WIDTH: Pixels = px(200.0);
/// `sideOffset` 2 for a menu at the pointer.
pub const POINTER_OFFSET: Pixels = px(2.0);
/// `sideOffset` 4 for a menu under its trigger (DropdownMenu.tsx).
pub const TRIGGER_OFFSET: Pixels = px(4.0);
/// The sub-panel's `sideOffset` 4 and `alignOffset` -4.
fn submenu_offset() -> Point<Pixels> {
	point(px(4.0), px(-4.0))
}

const ICON: Pixels = px(16.0);
const CARET: Pixels = px(12.0);
/// `--text-sm--line-height: calc(1.25 / 0.875)`; SpaceUI keeps the ratio.
const LEADING_SM: f32 = 1.25 / 0.875;
/// `opacity-50`.
const DISABLED_OPACITY: f32 = 0.5;

/// Where a menu opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MenuAnchor {
	/// At a window point, such as the pointer.
	Point(Point<Pixels>),
	/// Under a trigger, aligned to its left edge.
	Below(Bounds<Pixels>),
}

impl From<Point<Pixels>> for MenuAnchor {
	fn from(point: Point<Pixels>) -> Self {
		MenuAnchor::Point(point)
	}
}

impl From<Bounds<Pixels>> for MenuAnchor {
	fn from(bounds: Bounds<Pixels>) -> Self {
		MenuAnchor::Below(bounds)
	}
}

/// Opens `def` in the window's layer and focuses it. `on_select` gets the
/// id of the chosen row, after the menu has closed. `None` when the window
/// hosts no layer slot.
pub fn open_menu(
	window: &mut Window,
	cx: &mut App,
	def: MenuDef,
	anchor: impl Into<MenuAnchor>,
	on_select: impl Fn(&str, &mut Window, &mut App) + 'static,
) -> Option<Entity<MenuView>> {
	open_menu_with(window, cx, def, anchor.into(), Rc::new(on_select))
}

pub(crate) fn open_menu_with(
	window: &mut Window,
	cx: &mut App,
	def: MenuDef,
	anchor: MenuAnchor,
	on_select: OnSelect,
) -> Option<Entity<MenuView>> {
	let view = cx.new(|cx| MenuView::build(def, on_select, Rc::default(), false, cx));
	let options = match anchor {
		MenuAnchor::Point(position) => {
			LayerOptions::at(position).offset(point(px(0.0), POINTER_OFFSET))
		}
		MenuAnchor::Below(trigger) => LayerOptions::at(trigger.bottom_left())
			.offset(point(px(0.0), TRIGGER_OFFSET))
			.trigger(trigger),
	}
	.focus(LayerFocus::Handle(view.read(cx).focus.clone()));
	let id = layer::open(window, cx, view.clone(), options)?;
	view.update(cx, |menu, _| {
		menu.own = Some(id);
		menu.root.set(Some(id));
	});
	Some(view)
}

/// `def` drawn as an open panel with no behavior, `active` highlighted: the
/// gallery's still picture of a menu.
pub(crate) fn menu_panel(def: &MenuDef, active: Option<usize>, cx: &App) -> AnyElement {
	let style = RowStyle::new(def, cx);
	panel(&style)
		.children(
			def.items
				.iter()
				.enumerate()
				.map(|(row, item)| row_element(item, active == Some(row), &style)),
		)
		.into_any_element()
}

struct OpenSubmenu {
	row: usize,
	layer: LayerId,
	view: Entity<MenuView>,
}

/// One drawn menu or submenu.
pub struct MenuView {
	def: MenuDef,
	nav: MenuNav,
	focus: FocusHandle,
	on_select: OnSelect,
	/// The layer of the menu this one belongs to, closed on a choice.
	root: Rc<Cell<Option<LayerId>>>,
	/// This menu's own layer; `None` for a menu drawn in place.
	own: Option<LayerId>,
	is_submenu: bool,
	submenu: Option<OpenSubmenu>,
	/// Each row's bounds last frame, for placing a submenu.
	rows: Rc<RefCell<Vec<Bounds<Pixels>>>>,
}

impl MenuView {
	/// A menu drawn wherever its entity is rendered. [`open_menu`] is the
	/// usual way in.
	pub fn new(
		def: MenuDef,
		on_select: impl Fn(&str, &mut Window, &mut App) + 'static,
		cx: &mut App,
	) -> Self {
		Self::build(def, Rc::new(on_select), Rc::default(), false, cx)
	}

	fn build(
		def: MenuDef,
		on_select: OnSelect,
		root: Rc<Cell<Option<LayerId>>>,
		is_submenu: bool,
		cx: &mut App,
	) -> Self {
		MenuView {
			def,
			nav: MenuNav::default(),
			focus: cx.focus_handle(),
			on_select,
			root,
			own: None,
			is_submenu,
			submenu: None,
			rows: Rc::default(),
		}
	}

	pub fn def(&self) -> &MenuDef {
		&self.def
	}

	pub fn highlighted(&self) -> Option<usize> {
		self.nav.highlighted()
	}

	pub fn set_highlighted(&mut self, row: Option<usize>) {
		self.nav.highlight(row);
	}

	/// The open submenu, if any.
	pub fn submenu(&self) -> Option<Entity<MenuView>> {
		self.submenu.as_ref().map(|open| open.view.clone())
	}

	/// The layer this menu draws in.
	pub fn layer(&self) -> Option<LayerId> {
		self.own
	}

	fn choose(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
		match self.def.items.get(row) {
			Some(MenuItem::Action(action)) if !action.disabled => {
				let id = action.id.clone();
				self.select(&id, window, cx);
			}
			Some(MenuItem::Submenu(submenu)) if !submenu.disabled => {
				self.open_submenu(row, true, window, cx)
			}
			_ => {}
		}
	}

	fn select(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
		if let Some(root) = self.root.get() {
			layer::dismiss(root, window, cx);
		}
		let on_select = self.on_select.clone();
		on_select(id, window, cx);
	}

	/// Opens the submenu at `row`. `focus` moves the keyboard into it, as
	/// Right and Enter do; hover leaves focus here.
	fn open_submenu(
		&mut self,
		row: usize,
		focus: bool,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if let Some(open) = self.submenu.as_ref().filter(|open| open.row == row) {
			if focus {
				let view = open.view.clone();
				let handle = view.update(cx, |menu, cx| {
					if menu.nav.highlighted().is_none() {
						menu.nav.first(&menu.def);
					}
					cx.notify();
					menu.focus.clone()
				});
				window.focus(&handle, cx);
			}
			return;
		}
		self.close_submenu(window, cx);
		let Some(MenuItem::Submenu(submenu)) = self.def.items.get(row) else {
			return;
		};
		let Some(bounds) = self.rows.borrow().get(row).copied() else {
			return;
		};
		if submenu.disabled {
			return;
		}
		let (def, on_select, root) = (
			submenu.menu.clone(),
			self.on_select.clone(),
			self.root.clone(),
		);
		let view = cx.new(|cx| {
			let mut menu = MenuView::build(def, on_select, root, true, cx);
			if focus {
				menu.nav.first(&menu.def);
			}
			menu
		});
		let handle = view.read(cx).focus.clone();
		let options = LayerOptions::at(bounds.top_right())
			.offset(submenu_offset())
			.focus(if focus {
				LayerFocus::Handle(handle)
			} else {
				LayerFocus::Keep
			});
		if let Some(id) = layer::open(window, cx, view.clone(), options) {
			view.update(cx, |menu, _| menu.own = Some(id));
			self.submenu = Some(OpenSubmenu {
				row,
				layer: id,
				view,
			});
		}
		cx.notify();
	}

	fn close_submenu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if let Some(open) = self.submenu.take() {
			layer::dismiss(open.layer, window, cx);
			cx.notify();
		}
	}

	fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
		let keystroke = &event.keystroke;
		let modifiers = keystroke.modifiers;
		let modified =
			modifiers.control || modifiers.alt || modifiers.platform || modifiers.function;
		let Some(key) = MenuKey::parse(&keystroke.key, keystroke.key_char.as_deref(), modified)
		else {
			return;
		};
		match self
			.nav
			.key(&self.def, key, Instant::now(), self.is_submenu)
		{
			MenuOutcome::Ignored => return,
			MenuOutcome::Handled => {
				let row = self.nav.highlighted();
				if self
					.submenu
					.as_ref()
					.is_some_and(|open| Some(open.row) != row)
				{
					self.close_submenu(window, cx);
				}
			}
			MenuOutcome::Choose(id) => self.select(&id, window, cx),
			MenuOutcome::OpenSubmenu(row) => self.open_submenu(row, true, window, cx),
			MenuOutcome::CloseSubmenu | MenuOutcome::Dismiss => match self.own {
				Some(own) => layer::dismiss(own, window, cx),
				// A menu drawn in place has nothing to close.
				None => return,
			},
		}
		cx.stop_propagation();
		cx.notify();
	}

	fn on_row_hover(
		&mut self,
		row: usize,
		hovered: bool,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if !hovered {
			return;
		}
		self.nav.highlight(Some(row));
		if matches!(self.def.items.get(row), Some(MenuItem::Submenu(_))) {
			self.open_submenu(row, false, window, cx);
		} else {
			self.close_submenu(window, cx);
		}
		cx.notify();
	}

	fn row(&self, row: usize, item: &MenuItem, style: &RowStyle, cx: &Context<Self>) -> AnyElement {
		let active = self.nav.highlighted() == Some(row)
			|| self.submenu.as_ref().is_some_and(|open| open.row == row);
		let element = row_element(item, active, style).id(("menu-row", row));
		if !item.is_enabled() {
			return element.into_any_element();
		}
		element
			.on_hover(cx.listener(move |menu, hovered: &bool, window, cx| {
				menu.on_row_hover(row, *hovered, window, cx)
			}))
			.on_click(
				cx.listener(move |menu, _: &ClickEvent, window, cx| menu.choose(row, window, cx)),
			)
			.into_any_element()
	}
}

/// A bold Phosphor glyph by name.
fn glyph(name: &str, size: Pixels, color: Hsla) -> impl IntoElement {
	svg()
		.path(Assets::phosphor("bold", name))
		.size(size)
		.flex_none()
		.text_color(color)
}

/// The theme values a menu draws with.
struct RowStyle {
	background: Hsla,
	ink: Hsla,
	faint: Hsla,
	hover: Hsla,
	danger: Hsla,
	line: Hsla,
	panel_radius: Pixels,
	radius: Pixels,
	text_size: Pixels,
	hint_size: Pixels,
	/// Some row is a check item, so every row keeps the check slot.
	checks: bool,
}

impl RowStyle {
	fn new(def: &MenuDef, cx: &App) -> Self {
		let theme = cx.theme();
		RowStyle {
			background: theme.menu,
			ink: theme.menu_ink,
			faint: theme.menu_faint,
			hover: theme.menu_hover,
			danger: theme.status_error,
			line: theme.menu_line,
			panel_radius: theme.radius_lg,
			radius: theme.radius_md,
			text_size: theme.text_sm,
			hint_size: theme.text_xs,
			checks: def
				.items
				.iter()
				.any(|item| matches!(item, MenuItem::Action(action) if action.checked.is_some())),
		}
	}
}

/// The panel around the rows.
fn panel(style: &RowStyle) -> Div {
	div()
		.flex()
		.flex_col()
		.min_w(MIN_WIDTH)
		.py(px(4.0))
		.bg(style.background)
		.border_1()
		.border_color(style.line)
		.rounded(style.panel_radius)
		.shadow(layer::shadow_2xl())
		.text_size(style.text_size)
		.line_height(relative(LEADING_SM))
		.text_color(style.ink)
}

/// One row as it looks, with no behavior.
fn row_element(item: &MenuItem, active: bool, style: &RowStyle) -> Div {
	let (label, icon, keybind, checked, disabled, danger, submenu) = match item {
		MenuItem::Separator => {
			return div().mx(px(4.0)).my(px(4.0)).h(px(1.0)).bg(style.line);
		}
		MenuItem::Action(action) => (
			&action.label,
			action.icon,
			action.keybind.clone(),
			action.checked,
			action.disabled,
			action.danger,
			false,
		),
		MenuItem::Submenu(submenu) => (
			&submenu.label,
			submenu.icon,
			None,
			None,
			submenu.disabled,
			false,
			true,
		),
	};
	let color = if danger { style.danger } else { style.ink };
	div()
		.mx(px(4.0))
		.px(px(8.0))
		.py(px(4.0))
		.flex()
		.items_center()
		.gap(px(8.0))
		.rounded(style.radius)
		.text_color(color)
		.when(active && !disabled, |row| row.bg(style.hover))
		.when(disabled, |row| row.opacity(DISABLED_OPACITY))
		.when(style.checks, |row| {
			row.child(match checked {
				Some(true) => glyph("check", ICON, color).into_any_element(),
				_ => div().size(ICON).flex_none().into_any_element(),
			})
		})
		.when_some(icon, |row, icon| row.child(glyph(icon, ICON, color)))
		.child(
			div()
				.flex_1()
				.whitespace_nowrap()
				.child(SharedString::from(label.clone())),
		)
		.when_some(keybind, |row, keybind| {
			row.child(
				div()
					.ml(px(8.0))
					.text_size(style.hint_size)
					.text_color(style.faint)
					.child(SharedString::from(keybind)),
			)
		})
		.when(submenu, |row| {
			row.child(glyph("caret-right", CARET, style.faint))
		})
}

impl Focusable for MenuView {
	fn focus_handle(&self, _cx: &App) -> FocusHandle {
		self.focus.clone()
	}
}

impl Render for MenuView {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		// A submenu closed from outside, by a click elsewhere.
		if self
			.submenu
			.as_ref()
			.is_some_and(|open| !layer::is_open(open.layer, window, cx))
		{
			self.submenu = None;
		}
		let style = RowStyle::new(&self.def, cx);
		let rows: Vec<AnyElement> = self
			.def
			.items
			.iter()
			.enumerate()
			.map(|(row, item)| self.row(row, item, &style, cx))
			.collect();
		let measured = self.rows.clone();
		panel(&style)
			.id("menu")
			.track_focus(&self.focus)
			.on_key_down(cx.listener(Self::on_key_down))
			.child(
				div()
					.flex()
					.flex_col()
					.on_children_prepainted(move |bounds, _, _| *measured.borrow_mut() = bounds)
					.children(rows),
			)
	}
}
