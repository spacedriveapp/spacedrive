//! The menu's keyboard model, with no gpui in it: roving highlight over the
//! enabled rows, typeahead, and the keys that open and close submenus. It
//! follows Radix's menu (`@radix-ui/react-menu`), which the web menus use:
//! arrows move without wrapping and skip separators and disabled rows, Home
//! and End jump, Enter and Space choose, Right opens a submenu and Left
//! closes it, and typed letters jump to the next row whose label starts
//! with them. Typing the same letter again cycles through the rows that
//! start with it; a pause of [`TYPEAHEAD_RESET`] starts a new search.

use std::time::{Duration, Instant};

use super::def::{MenuDef, MenuItem};

/// How long typeahead keeps what was typed (Radix clears it after 1s).
pub const TYPEAHEAD_RESET: Duration = Duration::from_millis(1000);

/// A key the menu reacts to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKey<'a> {
	Up,
	Down,
	Home,
	End,
	/// Enter or Space.
	Enter,
	Right,
	Left,
	Escape,
	/// One typed character, for typeahead.
	Char(&'a str),
}

impl<'a> MenuKey<'a> {
	/// The menu key for a keystroke's `key` and `key_char`. `modified` is
	/// whether Control, Alt, the platform key or Function was held; such
	/// keystrokes belong to shortcuts, not to the menu. Shift is allowed so
	/// a capital letter still types.
	pub fn parse(key: &'a str, key_char: Option<&'a str>, modified: bool) -> Option<Self> {
		if modified {
			return None;
		}
		Some(match key {
			"up" => MenuKey::Up,
			"down" => MenuKey::Down,
			"home" | "pageup" => MenuKey::Home,
			"end" | "pagedown" => MenuKey::End,
			"enter" | "space" => MenuKey::Enter,
			"right" => MenuKey::Right,
			"left" => MenuKey::Left,
			"escape" => MenuKey::Escape,
			_ => {
				let typed = key_char?;
				let mut chars = typed.chars();
				match (chars.next(), chars.next()) {
					(Some(c), None) if !c.is_control() && !c.is_whitespace() => {
						MenuKey::Char(typed)
					}
					_ => return None,
				}
			}
		})
	}
}

/// What a key asks the renderer to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuOutcome {
	/// The key was the menu's, and only the highlight changed, if anything.
	Handled,
	/// Not the menu's key; let it go on.
	Ignored,
	/// Run the action with this id and close the whole menu.
	Choose(String),
	/// Open the submenu at this row and move into it.
	OpenSubmenu(usize),
	/// Close this submenu and go back to its parent.
	CloseSubmenu,
	/// Close this menu.
	Dismiss,
}

/// One menu's highlight and typeahead.
#[derive(Clone, Debug, Default)]
pub struct MenuNav {
	highlighted: Option<usize>,
	typed: String,
	typed_at: Option<Instant>,
}

fn enabled(def: &MenuDef) -> Vec<usize> {
	def.items
		.iter()
		.enumerate()
		.filter(|(_, item)| item.is_enabled())
		.map(|(index, _)| index)
		.collect()
}

impl MenuNav {
	pub fn highlighted(&self) -> Option<usize> {
		self.highlighted
	}

	pub fn highlight(&mut self, index: Option<usize>) {
		self.highlighted = index;
	}

	/// Highlights the first enabled row, as a submenu does when the
	/// keyboard opens it.
	pub fn first(&mut self, def: &MenuDef) {
		self.highlighted = enabled(def).first().copied();
	}

	/// Reacts to `key` in `def`. `submenu` is whether this menu is a
	/// submenu, which is what Left closes.
	pub fn key(
		&mut self,
		def: &MenuDef,
		key: MenuKey<'_>,
		now: Instant,
		submenu: bool,
	) -> MenuOutcome {
		let rows = enabled(def);
		match key {
			MenuKey::Up | MenuKey::Down | MenuKey::Home | MenuKey::End => {
				let (Some(&first), Some(&last)) = (rows.first(), rows.last()) else {
					return MenuOutcome::Handled;
				};
				let at = self
					.highlighted
					.and_then(|current| rows.iter().position(|&row| row == current));
				self.highlighted = Some(match (key, at) {
					(MenuKey::Home, _) | (MenuKey::Down, None) => first,
					(MenuKey::End, _) | (MenuKey::Up, None) => last,
					(MenuKey::Down, Some(at)) => rows[(at + 1).min(rows.len() - 1)],
					(MenuKey::Up, Some(at)) => rows[at.saturating_sub(1)],
					// Only the four keys above reach this match.
					_ => first,
				});
				MenuOutcome::Handled
			}
			MenuKey::Enter => match self.highlighted.and_then(|row| def.items.get(row)) {
				Some(MenuItem::Action(action)) if !action.disabled => {
					MenuOutcome::Choose(action.id.clone())
				}
				Some(MenuItem::Submenu(menu)) if !menu.disabled => {
					MenuOutcome::OpenSubmenu(self.highlighted.unwrap_or_default())
				}
				_ => MenuOutcome::Handled,
			},
			MenuKey::Right => match self.highlighted.and_then(|row| def.items.get(row)) {
				Some(MenuItem::Submenu(menu)) if !menu.disabled => {
					MenuOutcome::OpenSubmenu(self.highlighted.unwrap_or_default())
				}
				_ => MenuOutcome::Ignored,
			},
			MenuKey::Left if submenu => MenuOutcome::CloseSubmenu,
			MenuKey::Left => MenuOutcome::Ignored,
			MenuKey::Escape => MenuOutcome::Dismiss,
			MenuKey::Char(typed) => {
				self.typeahead(def, &rows, typed, now);
				MenuOutcome::Handled
			}
		}
	}

	fn typeahead(&mut self, def: &MenuDef, rows: &[usize], typed: &str, now: Instant) {
		if self
			.typed_at
			.is_none_or(|at| now.saturating_duration_since(at) > TYPEAHEAD_RESET)
		{
			self.typed.clear();
		}
		self.typed_at = Some(now);
		self.typed.push_str(&typed.to_lowercase());

		// The same letter again cycles through the rows it starts.
		let mut chars = self.typed.chars();
		let first = chars.next();
		let search: String = match first {
			Some(first) if chars.all(|c| c == first) => first.to_string(),
			_ => self.typed.clone(),
		};
		let single = search.chars().count() == 1;

		let count = rows.len();
		let start = self
			.highlighted
			.and_then(|current| rows.iter().position(|&row| row == current));
		let skip = usize::from(single && start.is_some());
		let found = (0..count)
			.map(|step| rows[(start.unwrap_or(0) + step) % count])
			.skip(skip)
			.find(|&row| {
				def.items[row]
					.label()
					.is_some_and(|label| label.to_lowercase().starts_with(&search))
			});
		if found.is_some() {
			self.highlighted = found;
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::menu::{MenuAction, Submenu};

	/// Every item kind: icon, keybind, check, disabled, danger, separator
	/// and a submenu.
	fn sample() -> MenuDef {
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
			.item(MenuAction::new("hidden", "Hidden Files").checked(true))
			.separator()
			.item(MenuAction::new("copy", "Copy").icon("copy").keybind("⌘C"))
			.item(
				MenuAction::new("paste", "Paste")
					.icon("copy")
					.disabled(true),
			)
			.separator()
			.item(MenuAction::new("delete", "Delete").icon("trash").danger())
	}

	/// Drives a menu and its submenus the way the drawn renderer does: one
	/// [`MenuNav`] per open menu, top of the stack focused.
	struct Walk {
		stack: Vec<(MenuDef, MenuNav)>,
		chosen: Option<String>,
		now: Instant,
	}

	impl Walk {
		fn new(def: MenuDef) -> Self {
			Walk {
				stack: vec![(def, MenuNav::default())],
				chosen: None,
				now: Instant::now(),
			}
		}

		/// Presses space-separated keys, as gpui's `simulate_keystrokes`
		/// names them; anything else is typed.
		fn press(&mut self, keys: &str) {
			for name in keys.split(' ') {
				let key = MenuKey::parse(name, Some(name), false).expect("a menu key");
				let depth = self.stack.len();
				let (def, nav) = self.stack.last_mut().expect("a menu is open");
				let outcome = nav.key(def, key, self.now, depth > 1);
				match outcome {
					MenuOutcome::Choose(id) => {
						self.chosen = Some(id);
						self.stack.clear();
					}
					MenuOutcome::OpenSubmenu(row) => {
						let MenuItem::Submenu(submenu) = &def.items[row] else {
							panic!("row {row} is not a submenu");
						};
						let menu = submenu.menu.clone();
						let mut nav = MenuNav::default();
						nav.first(&menu);
						self.stack.push((menu, nav));
					}
					MenuOutcome::CloseSubmenu | MenuOutcome::Dismiss => {
						self.stack.pop();
					}
					MenuOutcome::Handled | MenuOutcome::Ignored => {}
				}
				self.now += Duration::from_millis(50);
			}
		}

		fn depth(&self) -> usize {
			self.stack.len()
		}

		fn highlighted(&self) -> Option<usize> {
			self.stack.last().and_then(|(_, nav)| nav.highlighted())
		}
	}

	#[test]
	fn keyboard_walkthrough() {
		let mut walk = Walk::new(sample());
		assert_eq!(
			walk.highlighted(),
			None,
			"a menu opens with nothing highlighted"
		);

		walk.press("down");
		assert_eq!(walk.highlighted(), Some(0), "Open");
		walk.press("down");
		assert_eq!(walk.highlighted(), Some(1), "Open With");

		walk.press("right");
		assert_eq!(walk.depth(), 2, "Right opens the submenu");
		assert_eq!(walk.highlighted(), Some(0), "on its first row, Preview");
		walk.press("down");
		assert_eq!(walk.highlighted(), Some(1), "TextEdit");
		walk.press("down");
		assert_eq!(
			walk.highlighted(),
			Some(1),
			"no wrap, and Other… is disabled"
		);

		walk.press("left");
		assert_eq!(walk.depth(), 1, "Left closes the submenu");
		assert_eq!(walk.highlighted(), Some(1), "back on Open With");

		walk.press("down down");
		assert_eq!(walk.highlighted(), Some(4), "the separator is skipped");
		walk.press("down down");
		assert_eq!(walk.highlighted(), Some(9), "disabled Paste is skipped");
		walk.press("down");
		assert_eq!(walk.highlighted(), Some(9), "Down stops at the last row");
		walk.press("up");
		assert_eq!(walk.highlighted(), Some(6), "Copy");
		walk.press("home");
		assert_eq!(walk.highlighted(), Some(0));
		walk.press("end");
		assert_eq!(walk.highlighted(), Some(9));

		walk.press("o");
		assert_eq!(walk.highlighted(), Some(0), "typeahead finds Open");
		walk.press("enter");
		assert_eq!(walk.chosen.as_deref(), Some("open"));
		assert_eq!(walk.depth(), 0, "choosing closes the menu");
	}

	#[test]
	fn enter_opens_a_submenu_and_chooses_inside_it() {
		let mut walk = Walk::new(sample());
		walk.press("down down enter down enter");
		assert_eq!(walk.chosen.as_deref(), Some("textedit"));
		assert_eq!(walk.depth(), 0, "the parent closes too");
	}

	#[test]
	fn escape_closes_one_level_at_a_time() {
		let mut walk = Walk::new(sample());
		walk.press("down down right");
		assert_eq!(walk.depth(), 2);
		walk.press("escape");
		assert_eq!(walk.depth(), 1);
		walk.press("escape");
		assert_eq!(walk.depth(), 0);
		assert_eq!(walk.chosen, None);
	}

	#[test]
	fn enter_on_a_disabled_row_does_nothing() {
		let mut walk = Walk::new(sample());
		walk.stack[0].1.highlight(Some(7));
		walk.press("enter");
		assert_eq!(walk.chosen, None);
		assert_eq!(walk.depth(), 1);
	}

	#[test]
	fn up_from_nothing_highlights_the_last_row() {
		let mut walk = Walk::new(sample());
		walk.press("up");
		assert_eq!(walk.highlighted(), Some(9));
	}

	#[test]
	fn typeahead_cycles_a_repeated_letter_and_matches_a_prefix() {
		let def = MenuDef::new()
			.item(MenuAction::new("copy", "Copy"))
			.item(MenuAction::new("cut", "Cut"))
			.item(MenuAction::new("cancel", "Cancel"))
			.item(MenuAction::new("delete", "Delete"));
		let mut nav = MenuNav::default();
		let mut now = Instant::now();
		let mut press = |nav: &mut MenuNav, typed: &str, after: Duration| {
			now += after;
			nav.key(&def, MenuKey::Char(typed), now, false);
			nav.highlighted()
		};
		let quick = Duration::from_millis(100);
		let pause = TYPEAHEAD_RESET + quick;

		assert_eq!(press(&mut nav, "c", quick), Some(0), "Copy");
		assert_eq!(press(&mut nav, "c", quick), Some(1), "Cut");
		assert_eq!(press(&mut nav, "c", quick), Some(2), "Cancel");
		assert_eq!(press(&mut nav, "c", quick), Some(0), "back to Copy");

		assert_eq!(press(&mut nav, "d", pause), Some(3), "a pause starts over");
		assert_eq!(press(&mut nav, "c", pause), Some(0));
		assert_eq!(press(&mut nav, "u", quick), Some(1), "\"cu\" is Cut");
		assert_eq!(
			press(&mut nav, "x", quick),
			Some(1),
			"no match keeps the row"
		);
	}

	#[test]
	fn shortcuts_are_not_menu_keys() {
		assert_eq!(MenuKey::parse("c", Some("c"), true), None);
		assert_eq!(
			MenuKey::parse("c", Some("c"), false),
			Some(MenuKey::Char("c"))
		);
		assert_eq!(
			MenuKey::parse("space", Some(" "), false),
			Some(MenuKey::Enter)
		);
		assert_eq!(MenuKey::parse("tab", None, false), None);
		assert_eq!(MenuKey::parse("escape", None, false), Some(MenuKey::Escape));
	}
}
