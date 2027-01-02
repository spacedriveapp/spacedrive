//! # sd-native-explorer
//!
//! The explorer pane: list and grid views over a [`sd_native_model::RowSource`],
//! selection, keyboard and marquee, file actions and search. React's
//! `routes/explorer/` (`packages/interface/src/`).
//!
//! Every module is declared here up front so the wave-1 cards each own their
//! own files: W1-3 `list`, W1-4 `grid` and `view_settings`, W1-10 `keyboard`,
//! `marquee` and `typeahead`, W1-11 `search`, W1-12 `ops`, `rename`,
//! `context_menu` and `clipboard`.

pub mod actions;
pub mod clipboard;
pub mod context_menu;
pub mod geometry;
pub mod grid;
pub mod keyboard;
pub mod list;
pub mod marquee;
pub mod ops;
pub mod pane;
pub mod rename;
pub mod search;
mod surface;
pub mod typeahead;
pub mod view_settings;

use gpui::App;

pub use geometry::ViewGeometry;
pub use pane::ExplorerPane;

/// The key context the explorer's bindings apply in.
pub const KEY_CONTEXT: &str = "Explorer";

/// Bind the explorer's keys. Call once at startup.
pub fn register(cx: &mut App) {
	cx.bind_keys(actions::key_bindings());
	search::register(cx);
}
