//! The sidebar's actions and their default keys. React's sidebar registers
//! none (`util/keybinds/registry.ts@723724b` has no `sidebar.*` id), so there
//! are none here.

use gpui::KeyBinding;

/// The default key bindings for the sidebar's actions.
pub fn key_bindings() -> Vec<KeyBinding> {
	Vec::new()
}
