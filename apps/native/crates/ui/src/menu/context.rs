//! Right-click menus, as React's `useContextMenu` shows them
//! (`packages/interface/src/hooks/useContextMenu.ts:131-173@723724b`): the
//! menu is built when the click lands, so its conditions read the state of
//! that moment; its separators collapse; it opens at the pointer, kept
//! [`WINDOW_MARGIN`] inside the window; and a menu already open closes
//! first.

use std::rc::Rc;

use gpui::{
	div, point, AnyElement, App, ElementId, Entity, InteractiveElement as _, IntoElement,
	MouseButton, ParentElement, Pixels, Point, RenderOnce, Size, Stateful, StyleRefinement, Styled,
	Window,
};

use super::def::MenuDef;
use super::view::{open_menu_with, MenuAnchor, MenuView, OnSelect};
use crate::layer::{self, WINDOW_MARGIN};

/// `position` moved inside `viewport` by at least [`WINDOW_MARGIN`].
pub fn clamp_to_window(position: Point<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
	fn clamp(value: Pixels, low: Pixels, high: Pixels) -> Pixels {
		let high = if high < low { low } else { high };
		if value < low {
			low
		} else if value > high {
			high
		} else {
			value
		}
	}
	point(
		clamp(position.x, WINDOW_MARGIN, viewport.width - WINDOW_MARGIN),
		clamp(position.y, WINDOW_MARGIN, viewport.height - WINDOW_MARGIN),
	)
}

/// Opens `def` at `position`, the pointer, closing any open menu first.
/// Separators collapse; an empty menu opens nothing.
pub fn open_context_menu(
	window: &mut Window,
	cx: &mut App,
	def: MenuDef,
	position: Point<Pixels>,
	on_select: impl Fn(&str, &mut Window, &mut App) + 'static,
) -> Option<Entity<MenuView>> {
	open_context_with(window, cx, def, position, Rc::new(on_select))
}

fn open_context_with(
	window: &mut Window,
	cx: &mut App,
	def: MenuDef,
	position: Point<Pixels>,
	on_select: OnSelect,
) -> Option<Entity<MenuView>> {
	layer::dismiss_all(window, cx);
	let def = def.collapsed();
	if def.items.is_empty() {
		return None;
	}
	let position = clamp_to_window(position, window.viewport_size());
	open_menu_with(window, cx, def, MenuAnchor::Point(position), on_select)
}

type BuildMenu = Rc<dyn Fn(&mut Window, &mut App) -> MenuDef>;

/// An area that opens a menu where it is right-clicked. Style it and give
/// it children like a `div`.
#[derive(IntoElement)]
pub struct ContextMenu {
	base: Stateful<gpui::Div>,
	menu: BuildMenu,
	on_select: OnSelect,
}

impl ContextMenu {
	/// `menu` builds the menu at click time, leaving out rows whose
	/// condition fails; `on_select` gets the chosen row's id.
	pub fn new(
		id: impl Into<ElementId>,
		menu: impl Fn(&mut Window, &mut App) -> MenuDef + 'static,
		on_select: impl Fn(&str, &mut Window, &mut App) + 'static,
	) -> Self {
		ContextMenu {
			base: div().id(id),
			menu: Rc::new(menu),
			on_select: Rc::new(on_select),
		}
	}
}

impl ParentElement for ContextMenu {
	fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
		self.base.extend(elements);
	}
}

impl Styled for ContextMenu {
	fn style(&mut self) -> &mut StyleRefinement {
		self.base.style()
	}
}

impl RenderOnce for ContextMenu {
	fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
		let (menu, on_select) = (self.menu, self.on_select);
		self.base
			.on_mouse_down(MouseButton::Right, move |event, window, cx| {
				let def = menu(window, cx);
				open_context_with(window, cx, def, event.position, on_select.clone());
				cx.stop_propagation();
			})
	}
}

#[cfg(test)]
mod tests {
	use gpui::{px, size};

	use super::*;

	#[test]
	fn a_point_inside_stays_where_it_is() {
		let at = point(px(300.0), px(200.0));
		assert_eq!(clamp_to_window(at, size(px(800.0), px(600.0))), at);
	}

	#[test]
	fn a_point_past_an_edge_comes_back_inside_the_margin() {
		let viewport = size(px(800.0), px(600.0));
		assert_eq!(
			clamp_to_window(point(px(-20.0), px(900.0)), viewport),
			point(WINDOW_MARGIN, px(600.0) - WINDOW_MARGIN)
		);
		assert_eq!(
			clamp_to_window(point(px(799.0), px(2.0)), viewport),
			point(px(800.0) - WINDOW_MARGIN, WINDOW_MARGIN)
		);
	}

	#[test]
	fn a_window_smaller_than_the_margins_pins_to_the_margin() {
		assert_eq!(
			clamp_to_window(point(px(5.0), px(5.0)), size(px(10.0), px(10.0))),
			point(WINDOW_MARGIN, WINDOW_MARGIN)
		);
	}
}
