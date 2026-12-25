//! # sd-native-inspector
//!
//! The inspector panel, React's `Inspector` (`packages/interface/src/
//! components/Inspector/`, pinned at `723724b`): 280px on the right, empty,
//! one file, or many.
//!
//! Wave 1 draws the Overview of a file (thumbnail, name and kind, Details,
//! Dates, Image, Video and Audio info from the media data, Storage, Tags as
//! read-only pills) and the multi summary. The tab bar, sidecars, instances,
//! activity, tag editing and the favorite button are not here: favorite stays
//! hidden (INSP-1), and the rest is wave 2.
//!
//! The panel takes the selected rows from its host with
//! [`InspectorPanel::set_selection`]; see `panel.rs`.

pub mod actions;
pub mod content;
mod fetch;
pub mod format;
pub mod panel;
#[cfg(feature = "preview")]
pub mod scenes;
pub mod view;

use gpui::App;

pub use actions::{ToggleInspector, TOGGLE_ACTION};
pub use panel::InspectorPanel;

/// Bind the inspector's keys and handle its actions. Call once at startup.
pub fn register(cx: &mut App) {
	cx.bind_keys(actions::key_bindings());
	cx.on_action(|_: &ToggleInspector, cx| panel::toggle_active(cx));
}
