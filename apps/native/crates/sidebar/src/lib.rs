//! # sd-native-sidebar
//!
//! The sidebar, React's `components/Sidebar` (`packages/interface/src/`).
//! W1-6 (SD-121) builds it; until then the shell mounts an empty column.

pub mod actions;
pub mod view;

use gpui::App;

pub use view::Sidebar;

/// Bind the sidebar's keys. Call once at startup.
pub fn register(cx: &mut App) {
	cx.bind_keys(actions::key_bindings());
}
