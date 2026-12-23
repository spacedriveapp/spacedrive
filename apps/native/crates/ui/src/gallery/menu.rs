//! The gallery's `Menu` section: a menu with every item kind, drawn open
//! with its submenu beside it, and live: a button that opens it and an area
//! that opens it where it is right-clicked.

use gpui::{div, px, AnyElement, App, ClickEvent, IntoElement, ParentElement as _, Styled as _};

use sd_native_theme::ActiveTheme as _;

use super::Section;
use crate::menu::{menu_panel, open_menu, ContextMenu, MenuAction, MenuDef, MenuItem, Submenu};
use crate::Button;

pub(super) const SECTION: Section = Section {
	title: "Menu",
	body,
};

/// Every item kind: icon, keybind hint, check, disabled, danger, separator
/// and a submenu.
pub(crate) fn sample() -> MenuDef {
	MenuDef::new()
		.item(
			MenuAction::new("open", "Open")
				.icon("folder-open")
				.keybind("⌘O"),
		)
		.submenu(
			Submenu::new(
				"Open With",
				MenuDef::new()
					.item(MenuAction::new("preview", "Preview"))
					.item(MenuAction::new("textedit", "TextEdit"))
					.separator()
					.item(MenuAction::new("other", "Other…").disabled(true)),
			)
			.icon("arrow-square-out"),
		)
		.item(MenuAction::new("reveal", "Show in Finder").icon("magnifying-glass"))
		.separator()
		.item(MenuAction::new("hidden", "Show Hidden Files").checked(true))
		.item(MenuAction::new("extensions", "Show Extensions").checked(false))
		.separator()
		.item(MenuAction::new("copy", "Copy").icon("copy").keybind("⌘C"))
		.item(
			MenuAction::new("paste", "Paste")
				.icon("copy")
				.keybind("⌘V")
				.disabled(true),
		)
		.separator()
		.item(
			MenuAction::new("delete", "Delete")
				.icon("trash")
				.keybind("⌘⌫")
				.danger(),
		)
}

fn body(cx: &App) -> AnyElement {
	let theme = cx.theme();
	let def = sample();
	let submenu_row = def
		.items
		.iter()
		.position(|item| matches!(item, MenuItem::Submenu(_)));
	let submenu = submenu_row.and_then(|row| match &def.items[row] {
		MenuItem::Submenu(submenu) => Some(submenu.menu.clone()),
		_ => None,
	});
	div()
		.flex()
		.flex_wrap()
		.items_start()
		.gap(px(24.0))
		.child(
			div()
				.flex()
				.items_start()
				.gap(px(4.0))
				.child(menu_panel(&def, submenu_row, cx))
				.children(
					submenu
						.map(|submenu| div().mt(px(30.0)).child(menu_panel(&submenu, Some(1), cx))),
				),
		)
		.child(
			div()
				.flex()
				.flex_col()
				.gap(px(12.0))
				.child(Button::new("menu-open", "Open menu").on_click(
					|event: &ClickEvent, window, cx| {
						open_menu(window, cx, sample(), event.position(), |_, _, _| {});
					},
				))
				.child(
					ContextMenu::new("menu-context", |_, _| sample(), |_, _, _| {})
						.w(px(280.0))
						.h(px(160.0))
						.flex()
						.items_center()
						.justify_center()
						.rounded(theme.radius_lg)
						.border_1()
						.border_color(theme.app_line)
						.bg(theme.app_box)
						.text_size(theme.text_xs)
						.text_color(theme.ink_faint)
						.child("Right-click here"),
				),
		)
		.into_any_element()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_sample_has_every_item_kind() {
		let def = sample();
		let actions = || {
			def.items.iter().filter_map(|item| match item {
				MenuItem::Action(action) => Some(action),
				_ => None,
			})
		};
		assert!(actions().any(|action| action.icon.is_some()), "icon");
		assert!(actions().any(|action| action.keybind.is_some()), "keybind");
		assert!(
			actions().any(|action| action.checked == Some(true)),
			"check"
		);
		assert!(actions().any(|action| action.disabled), "disabled");
		assert!(actions().any(|action| action.danger), "danger");
		assert!(def.items.iter().any(MenuItem::is_separator), "separator");
		assert!(
			def.items
				.iter()
				.any(|item| matches!(item, MenuItem::Submenu(_))),
			"submenu"
		);
		assert_eq!(def.clone().collapsed(), def, "the sample is already tidy");
	}

	#[test]
	fn every_icon_is_bundled() {
		use gpui::AssetSource as _;
		use sd_native_theme::Assets;

		fn icons(def: &MenuDef, out: &mut Vec<&'static str>) {
			for item in &def.items {
				match item {
					MenuItem::Action(action) => out.extend(action.icon),
					MenuItem::Submenu(submenu) => {
						out.extend(submenu.icon);
						icons(&submenu.menu, out);
					}
					MenuItem::Separator => {}
				}
			}
		}
		let mut names = vec!["check", "caret-right"];
		icons(&sample(), &mut names);
		for name in names {
			let path = Assets::phosphor("bold", name);
			assert!(
				Assets.load(&path).unwrap().is_some(),
				"{path} is not bundled"
			);
		}
	}
}
