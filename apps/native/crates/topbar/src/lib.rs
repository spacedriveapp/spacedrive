//! # sd-native-topbar
//!
//! The top bar and path bar, React's `TopBar`, `PathBar` and the explorer's
//! top bar items (`packages/interface/src/`). W1-7 (SD-116).
//!
//! The bar works on the pane's [`sd_native_model::ExplorerSession`]: back and
//! forward from its history, the view mode and sort it holds, and the path
//! pill over its folder. The sort button cycles and the overflowed items are
//! dropped until the menu layer (W1-8) lands; the search button is a slot
//! W1-11 fills.

pub mod actions;
pub mod breadcrumb;
pub mod overflow;
#[cfg(feature = "preview")]
pub mod scenes;
pub mod view;

use gpui::App;

pub use view::{TopBar, TopBarEvent};

/// Bind the top bar's keys. Call once at startup.
pub fn register(cx: &mut App) {
	cx.bind_keys(actions::key_bindings());
}
