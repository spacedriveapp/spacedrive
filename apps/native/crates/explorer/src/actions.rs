//! The explorer's actions and their default keys, from React's keybind
//! registry (`util/keybinds/registry.ts@723724b`). `secondary` is Command on
//! macOS and Control elsewhere, as React's `Cmd` is. Find is global in React
//! (`global.focusSearchBar`), so it binds with no context; the rest apply
//! while the explorer has focus. React has no key for the view switches.
//!
//! Binding a key is not handling it: keyboard.md G-KEY-1 lists the React ids
//! that are registered but dead. The card that handles an action decides
//! whether it is wired.

use gpui::KeyBinding;

use crate::KEY_CONTEXT;

gpui::actions!(
	explorer,
	[
		Open,
		OpenParent,
		Back,
		Forward,
		SelectAll,
		Rename,
		Trash,
		Copy,
		Cut,
		Paste,
		QuickPreview,
		ToggleInspector,
		Find,
		ViewList,
		ViewGrid,
	]
);

/// `explorer.delete`: Command-Backspace on macOS, Delete elsewhere.
#[cfg(target_os = "macos")]
const TRASH_KEYS: &str = "cmd-backspace";
#[cfg(not(target_os = "macos"))]
const TRASH_KEYS: &str = "delete";

/// The default key bindings for the actions above.
pub fn key_bindings() -> Vec<KeyBinding> {
	let explorer = Some(KEY_CONTEXT);
	vec![
		// `explorer.openFile`
		KeyBinding::new("secondary-o", Open, explorer),
		// `explorer.navigateToParent`
		KeyBinding::new("secondary-up", OpenParent, explorer),
		// `explorer.navigateBack`
		KeyBinding::new("secondary-left", Back, explorer),
		// `explorer.navigateForward`
		KeyBinding::new("secondary-right", Forward, explorer),
		// `explorer.selectAll`
		KeyBinding::new("secondary-a", SelectAll, explorer),
		// `explorer.renameFile`
		KeyBinding::new("enter", Rename, explorer),
		// `explorer.delete`
		KeyBinding::new(TRASH_KEYS, Trash, explorer),
		// `explorer.copy`, `explorer.cut`, `explorer.paste`
		KeyBinding::new("secondary-c", Copy, explorer),
		KeyBinding::new("secondary-x", Cut, explorer),
		KeyBinding::new("secondary-v", Paste, explorer),
		// `explorer.toggleQuickPreview`
		KeyBinding::new("space", QuickPreview, explorer),
		// `explorer.toggleMetadata`
		KeyBinding::new("secondary-i", ToggleInspector, explorer),
		// `global.focusSearchBar`
		KeyBinding::new("secondary-f", Find, None),
	]
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_binding_parses() {
		assert_eq!(key_bindings().len(), 13);
	}
}
