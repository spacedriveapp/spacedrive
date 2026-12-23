//! # sd-native-quickpreview
//!
//! Quick Preview, React's `components/QuickPreview`
//! (`packages/interface/src/`). W1-14 (SD-118) builds it; until then the
//! shell mounts an empty layer over the window.

pub mod actions;
pub mod layer;

use gpui::App;

pub use layer::QuickPreviewLayer;

/// Bind Quick Preview's keys. Call once at startup.
pub fn register(cx: &mut App) {
	cx.bind_keys(actions::key_bindings());
}
