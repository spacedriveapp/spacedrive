//! The explorer's right-click menus as [`MenuDef`] data, React's
//! `useFileContextMenu` and `useEmptySpaceContextMenu`
//! (`routes/explorer/hooks/*.ts@723724b`, `docs/native/ui-reference/context-menus.md`).
//! Wave 1 carries the rows this card's ops back: Open, Quick Look, Rename,
//! Copy, Cut, Paste, Move to Trash, Show in Finder, Open with the default
//! app, Copy path and Get Info. The menus are built when the click lands, so
//! their conditions read that moment (R-MENU-1); separators collapse in the
//! menu itself.
//!
//! A chosen row comes back as its id; [`MenuCommand::from_id`] turns it into
//! what the pane runs.

use sd_native_ui::menu::{MenuAction, MenuDef};

/// What a menu row asks the pane to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuCommand {
	Open,
	QuickLook,
	OpenWithDefault,
	Reveal,
	Rename,
	Copy,
	Cut,
	Paste,
	CopyPath,
	GetInfo,
	Trash,
	NewFolder,
	AddToLocations,
}

impl MenuCommand {
	const ALL: [MenuCommand; 13] = [
		MenuCommand::Open,
		MenuCommand::QuickLook,
		MenuCommand::OpenWithDefault,
		MenuCommand::Reveal,
		MenuCommand::Rename,
		MenuCommand::Copy,
		MenuCommand::Cut,
		MenuCommand::Paste,
		MenuCommand::CopyPath,
		MenuCommand::GetInfo,
		MenuCommand::Trash,
		MenuCommand::NewFolder,
		MenuCommand::AddToLocations,
	];

	pub fn id(self) -> &'static str {
		match self {
			MenuCommand::Open => "open",
			MenuCommand::QuickLook => "quick-look",
			MenuCommand::OpenWithDefault => "open-with-default",
			MenuCommand::Reveal => "reveal",
			MenuCommand::Rename => "rename",
			MenuCommand::Copy => "copy",
			MenuCommand::Cut => "cut",
			MenuCommand::Paste => "paste",
			MenuCommand::CopyPath => "copy-path",
			MenuCommand::GetInfo => "get-info",
			MenuCommand::Trash => "trash",
			MenuCommand::NewFolder => "new-folder",
			MenuCommand::AddToLocations => "add-to-locations",
		}
	}

	pub fn from_id(id: &str) -> Option<MenuCommand> {
		Self::ALL.into_iter().find(|command| command.id() == id)
	}
}

/// What the file menu reads at click time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileMenuState {
	/// How many rows the menu acts on: the selection, which a right-click
	/// joins first (R-MENU-7).
	pub count: usize,
	/// The clicked row is a folder.
	pub is_dir: bool,
	/// The clicked row has a path on this disk.
	pub physical: bool,
	/// The clipboard holds files.
	pub can_paste: bool,
	/// The clicked row is a folder of this device.
	pub can_add: bool,
}

/// "Copy" for one row, "Copy 3 items" for more (R-MENU-3).
fn counted(verb: &str, count: usize) -> String {
	if count > 1 {
		format!("{verb} {count} items")
	} else {
		verb.to_string()
	}
}

fn action(command: MenuCommand, label: impl Into<String>) -> MenuAction {
	MenuAction::new(command.id(), label)
}

/// The menu for a right-click on a file or folder.
pub fn file_menu(state: FileMenuState) -> MenuDef {
	let one = state.count <= 1;
	let mut def = MenuDef::new()
		.item(
			action(MenuCommand::QuickLook, "Quick Look")
				.icon("eye")
				.keybind("Space"),
		)
		.item(
			action(MenuCommand::Open, "Open")
				.icon("folder-open")
				.keybind("⌘O"),
		);
	if !state.is_dir && state.physical && one {
		def = def.item(
			action(MenuCommand::OpenWithDefault, "Open with Default App").icon("arrow-square-out"),
		);
	}
	if state.physical && one {
		def = def.item(
			action(MenuCommand::Reveal, "Show in Finder")
				.icon("magnifying-glass")
				.keybind("⌘⇧R"),
		);
	}
	def = def.separator();
	if one {
		def = def.item(
			action(MenuCommand::Rename, "Rename")
				.icon("pencil")
				.keybind("⏎"),
		);
	}
	def = def
		.separator()
		.item(
			action(MenuCommand::Copy, counted("Copy", state.count))
				.icon("copy")
				.keybind("⌘C"),
		)
		.item(
			action(MenuCommand::Cut, counted("Cut", state.count))
				.icon("scissors")
				.keybind("⌘X"),
		);
	if state.can_paste {
		def = def.item(
			action(MenuCommand::Paste, "Paste")
				.icon("copy")
				.keybind("⌘V"),
		);
	}
	if state.physical && one {
		def = def.item(action(MenuCommand::CopyPath, "Copy Path").icon("link-simple"));
	}
	if state.can_add && one {
		def = def.item(action(MenuCommand::AddToLocations, "Add to Locations").icon("books"));
	}
	def.separator()
		.item(
			action(MenuCommand::GetInfo, "Get Info")
				.icon("info")
				.keybind("⌘I"),
		)
		.separator()
		.item(
			action(MenuCommand::Trash, counted("Move to Trash", state.count))
				.icon("trash")
				.keybind("⌘⌫")
				.danger(),
		)
}

/// The menu for a right-click on empty space: New Folder when a folder is
/// shown, then Paste when there is something to paste (R-MENU-5; Regenerate
/// Thumbnails belongs to another card).
pub fn empty_space_menu(has_folder: bool, can_paste: bool) -> MenuDef {
	let mut def = MenuDef::new();
	if has_folder {
		def = def.item(action(MenuCommand::NewFolder, "New Folder").icon("folder-plus"));
	}
	if can_paste {
		def = def.item(
			action(MenuCommand::Paste, "Paste")
				.icon("copy")
				.keybind("⌘V"),
		);
	}
	def
}

#[cfg(test)]
mod tests {
	use super::*;

	fn ids(def: &MenuDef) -> Vec<String> {
		def.clone()
			.collapsed()
			.items
			.iter()
			.map(|item| match item {
				sd_native_ui::menu::MenuItem::Action(action) => action.id.clone(),
				sd_native_ui::menu::MenuItem::Separator => "-".into(),
				sd_native_ui::menu::MenuItem::Submenu(_) => "sub".into(),
			})
			.collect()
	}

	#[test]
	fn every_command_round_trips_its_id() {
		for command in MenuCommand::ALL {
			assert_eq!(MenuCommand::from_id(command.id()), Some(command));
		}
		assert_eq!(MenuCommand::from_id("nope"), None);
	}

	#[test]
	fn the_file_menu_on_one_file() {
		let def = file_menu(FileMenuState {
			count: 1,
			is_dir: false,
			physical: true,
			can_paste: false,
			can_add: false,
		});
		assert_eq!(
			ids(&def),
			[
				"quick-look",
				"open",
				"open-with-default",
				"reveal",
				"-",
				"rename",
				"-",
				"copy",
				"cut",
				"copy-path",
				"-",
				"get-info",
				"-",
				"trash"
			]
		);
	}

	#[test]
	fn several_rows_count_and_drop_single_item_rows() {
		let def = file_menu(FileMenuState {
			count: 3,
			is_dir: false,
			physical: true,
			can_paste: true,
			can_add: false,
		});
		let ids = ids(&def);
		assert!(!ids.contains(&"rename".to_string()));
		assert!(!ids.contains(&"reveal".to_string()));
		assert!(ids.contains(&"paste".to_string()));
		let labels: Vec<String> = def
			.items
			.iter()
			.filter_map(|item| item.label().map(str::to_string))
			.collect();
		assert!(labels.contains(&"Copy 3 items".to_string()));
		assert!(labels.contains(&"Move to Trash 3 items".to_string()));
	}

	#[test]
	fn a_folder_has_no_open_with() {
		let def = file_menu(FileMenuState {
			count: 1,
			is_dir: true,
			physical: true,
			can_paste: false,
			can_add: false,
		});
		assert!(!ids(&def).contains(&"open-with-default".to_string()));
	}

	#[test]
	fn empty_space_offers_new_folder_and_paste_with_a_clip() {
		assert!(empty_space_menu(false, false).collapsed().items.is_empty());
		assert_eq!(ids(&empty_space_menu(true, false)), ["new-folder"]);
		assert_eq!(ids(&empty_space_menu(true, true)), ["new-folder", "paste"]);
	}

	#[test]
	fn a_folder_of_this_device_can_be_added_to_locations() {
		let state = FileMenuState {
			count: 1,
			is_dir: true,
			physical: true,
			can_paste: false,
			can_add: true,
		};
		assert!(ids(&file_menu(state)).contains(&"add-to-locations".to_string()));
		let two = FileMenuState { count: 2, ..state };
		assert!(!ids(&file_menu(two)).contains(&"add-to-locations".to_string()));
	}
}
