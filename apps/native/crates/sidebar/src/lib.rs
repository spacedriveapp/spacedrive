//! # sd-native-sidebar
//!
//! The sidebar, React's `components/Sidebar` (`packages/interface/src/`),
//! wired to the daemon: destinations and Places from `paths.system_folders`,
//! Locations from `sources.list`, Devices from `devices.list`, Volumes from
//! `volumes.list` and Tags from `tags.search`. The active row follows the
//! pane's [`sd_native_model::ExplorerSession`], and a click navigates it.
//!
//! Approved deviation from React: no `LibrarySwitcher`. Each window is bound
//! to one library, and the libraries are listed in the macOS menu bar.

pub mod actions;
pub mod data;
pub mod layout;
#[cfg(feature = "preview")]
pub mod scenes;
pub mod view;

use gpui::App;

pub use view::{spawn_on_runtime, Sidebar};

/// Bind the sidebar's keys. Call once at startup.
pub fn register(cx: &mut App) {
	cx.bind_keys(actions::key_bindings());
}
