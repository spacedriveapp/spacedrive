//! `MenuDef`: a menu as plain data, with no gpui in it, so one definition
//! can feed the drawn menu here and a native menu later (NSMenu, PLT-7). It
//! carries what React's `useContextMenu` items carry
//! (`packages/interface/src/hooks/useContextMenu.ts@723724b`): label, icon,
//! keybind hint, danger, disabled, separator and submenu, plus a check mark.
//!
//! An item reports its choice by `id`; the renderer hands the id back to the
//! caller. Icons are Phosphor names, drawn in the bold weight as the web menu
//! draws them (`context-menus.md`), so a native renderer can map them by name.

/// A whole menu, top to bottom.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuDef {
	pub items: Vec<MenuItem>,
}

/// One row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuItem {
	Action(MenuAction),
	Separator,
	Submenu(Submenu),
}

/// A row that does something when chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuAction {
	/// Handed back when the row is chosen.
	pub id: String,
	pub label: String,
	/// A Phosphor glyph name, such as `copy`.
	pub icon: Option<&'static str>,
	/// The shortcut's display string, such as `⌘C`. A hint only.
	pub keybind: Option<String>,
	/// `Some` makes the row a check item; `true` draws the mark.
	pub checked: Option<bool>,
	pub disabled: bool,
	/// Drawn in the error color, as Delete is.
	pub danger: bool,
}

/// A row that opens another menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submenu {
	pub label: String,
	pub icon: Option<&'static str>,
	pub disabled: bool,
	pub menu: MenuDef,
}

impl MenuDef {
	pub fn new() -> Self {
		MenuDef::default()
	}

	pub fn item(mut self, action: MenuAction) -> Self {
		self.items.push(MenuItem::Action(action));
		self
	}

	pub fn separator(mut self) -> Self {
		self.items.push(MenuItem::Separator);
		self
	}

	pub fn submenu(mut self, submenu: Submenu) -> Self {
		self.items.push(MenuItem::Submenu(submenu));
		self
	}

	/// The menu with no leading, trailing or doubled separators, in every
	/// submenu too (useContextMenu.ts:59-76@723724b). Callers leave out the
	/// rows whose condition fails and let this tidy what remains.
	pub fn collapsed(self) -> MenuDef {
		let mut items: Vec<MenuItem> = Vec::with_capacity(self.items.len());
		for item in self.items {
			let item = match item {
				MenuItem::Submenu(mut submenu) => {
					submenu.menu = submenu.menu.collapsed();
					MenuItem::Submenu(submenu)
				}
				other => other,
			};
			if item.is_separator() && items.last().is_none_or(|last| last.is_separator()) {
				continue;
			}
			items.push(item);
		}
		if items.last().is_some_and(MenuItem::is_separator) {
			items.pop();
		}
		MenuDef { items }
	}
}

impl MenuItem {
	pub fn is_separator(&self) -> bool {
		matches!(self, MenuItem::Separator)
	}

	/// Whether the row can be highlighted and chosen.
	pub fn is_enabled(&self) -> bool {
		match self {
			MenuItem::Action(action) => !action.disabled,
			MenuItem::Submenu(submenu) => !submenu.disabled,
			MenuItem::Separator => false,
		}
	}

	pub fn label(&self) -> Option<&str> {
		match self {
			MenuItem::Action(action) => Some(&action.label),
			MenuItem::Submenu(submenu) => Some(&submenu.label),
			MenuItem::Separator => None,
		}
	}
}

impl MenuAction {
	pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
		MenuAction {
			id: id.into(),
			label: label.into(),
			icon: None,
			keybind: None,
			checked: None,
			disabled: false,
			danger: false,
		}
	}

	pub fn icon(mut self, icon: &'static str) -> Self {
		self.icon = Some(icon);
		self
	}

	pub fn keybind(mut self, keybind: impl Into<String>) -> Self {
		self.keybind = Some(keybind.into());
		self
	}

	pub fn checked(mut self, checked: bool) -> Self {
		self.checked = Some(checked);
		self
	}

	pub fn disabled(mut self, disabled: bool) -> Self {
		self.disabled = disabled;
		self
	}

	pub fn danger(mut self) -> Self {
		self.danger = true;
		self
	}
}

impl Submenu {
	pub fn new(label: impl Into<String>, menu: MenuDef) -> Self {
		Submenu {
			label: label.into(),
			icon: None,
			disabled: false,
			menu,
		}
	}

	pub fn icon(mut self, icon: &'static str) -> Self {
		self.icon = Some(icon);
		self
	}

	pub fn disabled(mut self, disabled: bool) -> Self {
		self.disabled = disabled;
		self
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn action(id: &str) -> MenuAction {
		MenuAction::new(id, id)
	}

	#[test]
	fn separators_collapse_at_the_ends_and_between() {
		let menu = MenuDef::new()
			.separator()
			.item(action("a"))
			.separator()
			.separator()
			.item(action("b"))
			.separator()
			.collapsed();
		assert_eq!(
			menu.items,
			vec![
				MenuItem::Action(action("a")),
				MenuItem::Separator,
				MenuItem::Action(action("b")),
			]
		);
	}

	#[test]
	fn separators_collapse_inside_submenus() {
		let menu = MenuDef::new()
			.submenu(Submenu::new(
				"sub",
				MenuDef::new().separator().item(action("a")).separator(),
			))
			.collapsed();
		let MenuItem::Submenu(submenu) = &menu.items[0] else {
			panic!("the submenu is gone");
		};
		assert_eq!(submenu.menu.items, vec![MenuItem::Action(action("a"))]);
	}

	#[test]
	fn only_separators_collapse_to_nothing() {
		let menu = MenuDef::new().separator().separator().collapsed();
		assert!(menu.items.is_empty());
	}

	#[test]
	fn disabled_rows_and_separators_are_not_enabled() {
		assert!(MenuItem::Action(action("a")).is_enabled());
		assert!(!MenuItem::Action(action("a").disabled(true)).is_enabled());
		assert!(!MenuItem::Separator.is_enabled());
		assert!(!MenuItem::Submenu(Submenu::new("s", MenuDef::new()).disabled(true)).is_enabled());
	}
}
