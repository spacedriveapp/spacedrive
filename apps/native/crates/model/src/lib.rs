//! # sd-native-model
//!
//! The contracts the wave-1 surfaces share on the gpui side, so the feature
//! crates (explorer, sidebar, top bar, inspector, Quick Preview, thumbs) can
//! be built side by side without depending on each other: the per-window
//! [`WindowCx`], the [`ExplorerSession`] a pane browses with, the lean
//! [`Row`] views draw, the [`RowSource`] that feeds them, the [`Selection`]
//! and the [`ThumbProvider`].
//!
//! React's counterparts are `routes/explorer/context.tsx` and
//! `routes/explorer/SelectionContext.tsx` (`packages/interface/src/`).
//!
//! The signatures here are frozen for wave 1. A card may fill in a body in a
//! file it owns; a signature change goes through the sd-native coordinator.

pub mod adapters;
pub mod history;
pub mod live;
pub mod row;
pub mod row_source;
pub mod rowstore;
pub mod selection;
pub mod session;
pub mod thumbs;
pub mod window;

use gpui::App;

pub use row::{user_spelling, Row, RowId};
pub use row_source::{RowChange, RowSource, VecRowSource};
pub use selection::Selection;
pub use session::{ExplorerMode, ExplorerSession, ViewMode};
pub use thumbs::{ThemeMode, ThumbEpoch, ThumbProvider, Thumbs};
pub use window::WindowCx;

/// Install the model's globals. Call once at startup, before any window.
pub fn register(cx: &mut App) {
	window::init(cx);
}
