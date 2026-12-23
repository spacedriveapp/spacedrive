//! # sd-native-thumbs
//!
//! Thumbnails and kind icons behind [`ThumbProvider`]. The trait lives in
//! sd-native-model so other feature crates read thumbnails without depending
//! on this one; [`register`] installs this crate's provider as the
//! [`Thumbs`] global. W1-5 (SD-115) builds the real provider.

pub mod actions;
pub mod provider;

use std::sync::Arc;

use gpui::App;

pub use provider::KindIcons;
pub use sd_native_model::{ThemeMode, ThumbProvider, Thumbs};

/// Install the provider and bind this crate's keys. Call once at startup.
pub fn register(cx: &mut App) {
	cx.set_global(Thumbs(Arc::new(KindIcons)));
	cx.bind_keys(actions::key_bindings());
}
