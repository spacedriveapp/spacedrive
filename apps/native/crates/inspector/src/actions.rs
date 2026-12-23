//! The inspector's actions and their default keys, from React's keybind
//! registry: Command-I toggles the panel.
//!
//! The top bar's inspector button, in another crate, dispatches the same
//! action by name: `cx.build_action(TOGGLE_ACTION, None)`.

use gpui::KeyBinding;

// The namespace is not `inspector`: gpui-component registers
// `inspector::ToggleInspector` for gpui's own inspector, and two actions of one
// name panic at startup.
gpui::actions!(native_inspector, [ToggleInspector]);

/// The registered name of [`ToggleInspector`], for a crate that dispatches it
/// without depending on this one.
pub const TOGGLE_ACTION: &str = "native_inspector::ToggleInspector";

/// The key context the explorer's bindings apply in. The explorer binds
/// Command-I to its own `ToggleInspector` there (React's
/// `explorer.toggleMetadata`), which would swallow the key while the explorer
/// has focus, so the inspector binds it there too. Later bindings win, and
/// the shell registers the inspector after the explorer.
const EXPLORER_CONTEXT: &str = "Explorer";

/// The default key bindings for the inspector's actions. `secondary` is
/// Command on macOS and Control elsewhere.
pub fn key_bindings() -> Vec<KeyBinding> {
	vec![
		KeyBinding::new("secondary-i", ToggleInspector, None),
		KeyBinding::new("secondary-i", ToggleInspector, Some(EXPLORER_CONTEXT)),
	]
}

#[cfg(test)]
mod tests {
	use gpui::Action as _;

	use super::*;

	#[test]
	fn the_toggle_binds_and_has_its_registered_name() {
		assert_eq!(key_bindings().len(), 2);
		assert_eq!(ToggleInspector.name(), TOGGLE_ACTION);
	}
}
