//! # sd-native-quickpreview
//!
//! Quick Preview, React's `components/QuickPreview` (`packages/interface/src/`), as W1-14
//! (SD-118) builds it: a layer over the workspace with a header (previous, next, name, close),
//! an image viewer with zoom and pan, a plain text viewer over the first megabyte, and a kind
//! card with metadata for everything else.
//!
//! The explorer opens it on Space (`explorer::QuickPreview`) by calling
//! [`QuickPreviewLayer::open_selection`] with its row source and selection. While open the layer
//! owns Space, Escape, the arrows and the zoom keys, and tells the opener where it went through
//! [`PreviewEvent`], so the explorer can move its selection to follow.

pub mod actions;
pub mod content;
pub mod layer;
pub mod navigation;
pub mod zoom;

use gpui::App;

pub use layer::{Insets, PreviewEvent, QuickPreviewLayer};
pub use navigation::Navigation;

/// Bind Quick Preview's keys. Call once at startup.
pub fn register(cx: &mut App) {
	cx.bind_keys(actions::key_bindings());
}
