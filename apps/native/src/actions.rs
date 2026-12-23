//! # Actions
//!
//! Every app-wide action and its default key, one line each. A surface that
//! adds an action adds its line here and handles it in its own folder.
//! `secondary` is Command on macOS and Control elsewhere.

use gpui::KeyBinding;

macro_rules! actions {
    ($($name:ident => $keys:expr,)*) => {
        gpui::actions!(spacedrive, [$($name),*]);

        /// The default key bindings for the actions above.
        pub fn key_bindings() -> Vec<KeyBinding> {
            let mut bindings = Vec::new();
            $(
                let keys: Option<&str> = $keys;
                if let Some(keys) = keys {
                    bindings.push(KeyBinding::new(keys, $name, None));
                }
            )*
            bindings
        }
    };
}

actions! {
	Quit => Some("secondary-q"),
	CloseWindow => Some("secondary-w"),
	NewWindow => Some("secondary-n"),
}

/// Open a new window bound to the library with this id, from the Libraries
/// menu. The id is a `u128` because menus carry it, never JSON.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = spacedrive, no_json)]
pub struct OpenLibrary {
	pub id: u128,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_binding_parses() {
		assert_eq!(key_bindings().len(), 3);
	}
}
