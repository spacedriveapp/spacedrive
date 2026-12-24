//! # sd-native-inspector
//!
//! The inspector panel, React's `Inspector` (`packages/interface/src/`).
//! W1-13 (SD-117) builds it; until then the shell mounts an empty panel.

pub mod actions;
pub mod panel;

use gpui::App;

pub use panel::InspectorPanel;

/// Bind the inspector's keys. Call once at startup.
pub fn register(cx: &mut App) {
	cx.bind_keys(actions::key_bindings());
}
