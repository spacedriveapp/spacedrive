//! # sd-native-topbar
//!
//! The top bar and path bar, React's `TopBar` (`packages/interface/src/`).
//! W1-7 (SD-116) builds it; until then the shell mounts an empty bar that
//! keeps the window's drag area.

pub mod actions;
pub mod view;

use gpui::App;

pub use view::TopBar;

/// Bind the top bar's keys. Call once at startup.
pub fn register(cx: &mut App) {
	cx.bind_keys(actions::key_bindings());
}
