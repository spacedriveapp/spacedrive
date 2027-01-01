//! The menu bar. Libraries are listed in their own **Libraries** menu (owner
//! decision of 2026-12-22, no switcher); choosing one opens it in a new
//! window. The bar is rebuilt whenever the daemon's library list changes.

use gpui::{App, Menu, MenuItem};

use sd_native::actions::{CloseWindow, NewWindow, OpenLibrary, Quit};
use sd_native::state::AppState;
use sd_native_explorer::ops::basics::NewFolder;
use sd_native_services::wire::LibraryInfo;

/// The menu bar for these libraries, already sorted by name.
pub fn menus(libraries: &[LibraryInfo]) -> Vec<Menu> {
	let library_items = if libraries.is_empty() {
		vec![MenuItem::action("No Libraries", NewWindow).disabled(true)]
	} else {
		libraries
			.iter()
			.map(|library| {
				MenuItem::action(
					library.name.clone(),
					OpenLibrary {
						id: library.id.as_u128(),
					},
				)
			})
			.collect()
	};
	vec![
		Menu::new("Spacedrive").items([MenuItem::action("Quit Spacedrive", Quit)]),
		Menu::new("File").items([
			MenuItem::action("New Window", NewWindow),
			MenuItem::action("New Folder", NewFolder),
			MenuItem::separator(),
			MenuItem::action("Close Window", CloseWindow),
		]),
		Menu::new("Libraries").items(library_items),
	]
}

/// Set the menu bar now and again on every change to the library list.
pub fn install(cx: &mut App) {
	let libraries = AppState::get(cx).libraries.clone();
	cx.set_menus(menus(libraries.read(cx)));
	cx.observe(&libraries, |libraries, cx| {
		let menus = menus(libraries.read(cx));
		cx.set_menus(menus);
	})
	.detach();
}

#[cfg(test)]
mod tests {
	use sd_native_services::Uuid;

	use super::*;

	fn names(menu: &Menu) -> Vec<(String, bool)> {
		menu.items
			.iter()
			.filter_map(|item| match item {
				MenuItem::Action { name, disabled, .. } => Some((name.to_string(), *disabled)),
				_ => None,
			})
			.collect()
	}

	#[test]
	fn lists_every_library_in_the_libraries_menu() {
		let libraries = vec![
			LibraryInfo {
				id: Uuid::from_u128(1),
				name: "Alpha".into(),
			},
			LibraryInfo {
				id: Uuid::from_u128(2),
				name: "Beta".into(),
			},
		];
		let bar = menus(&libraries);
		let titles: Vec<_> = bar.iter().map(|menu| menu.name.to_string()).collect();
		assert_eq!(titles, ["Spacedrive", "File", "Libraries"]);
		assert_eq!(
			names(&bar[2]),
			[("Alpha".to_owned(), false), ("Beta".to_owned(), false)]
		);
		let MenuItem::Action { action, .. } = &bar[2].items[1] else {
			panic!("an action");
		};
		assert_eq!(
			action.as_any().downcast_ref::<OpenLibrary>(),
			Some(&OpenLibrary { id: 2 })
		);
	}

	#[test]
	fn an_empty_list_says_so() {
		assert_eq!(names(&menus(&[])[2]), [("No Libraries".to_owned(), true)]);
	}
}
