//! Search (W1-11, SD-122): the expandable field in the top bar slot, ⌘F, and
//! the results pane. React's `ExpandableSearchButton.tsx`, the search wiring
//! in `ExplorerView.tsx:115-198` and `SearchToolbar.tsx` (scope only; the
//! filter pills are wave 2). `docs/native/ui-reference/search.md` §11.
//!
//! The pieces:
//! - [`query`]: when typed text becomes a query (two characters, 300 ms).
//! - [`SearchField`]: the field itself. The shell mounts it where the top
//!   bar's search button is; it drives the window's `ExplorerSession` into
//!   and out of search mode.
//! - [`SearchResults`]: what the pane shows while the session searches, the
//!   list view over `sd_native_model::adapters::search::SearchSource`.
//!
//! Escape in the field, the field's clear button, and `CloseSearch` (Escape
//! in the explorer) all return to the folder the search started from.

pub mod field;
pub mod query;
pub mod results;

#[cfg(feature = "preview")]
pub mod scenes;

use gpui::{actions, App, KeyBinding};

pub use field::SearchField;
pub use results::SearchResults;

use crate::KEY_CONTEXT;

actions!(explorer_search, [CloseSearch]);

/// Bind Escape to [`CloseSearch`] in the explorer, and make ⌘F open the
/// search field of the window it is pressed in. Called by
/// [`crate::register`].
pub fn register(cx: &mut App) {
	cx.bind_keys([KeyBinding::new("escape", CloseSearch, Some(KEY_CONTEXT))]);
	field::register(cx);
}
