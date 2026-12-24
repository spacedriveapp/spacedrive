//! # sd-native-thumbs
//!
//! Thumbnails and kind icons behind [`ThumbProvider`]. The trait lives in
//! sd-native-model so other feature crates read thumbnails without depending
//! on this one; [`register`] installs this crate's provider as the
//! [`Thumbs`] global.
//!
//! - [`icons`]: the kind icon, Folder, then `<Kind>_<ext>`, then `<Kind>`,
//!   then Document, over the bundled official art.
//! - [`batch`]: which rows to ask `thumbs.request` about, per frame, and
//!   which to cancel when they scroll away.
//! - [`tiles`]: copying tiles out of the daemon's pvcache hot tier.
//! - [`cache`]: the byte-bounded LRU of decoded tiles.
//! - [`provider`]: the provider and its off-main-thread worker.

pub mod actions;
pub mod batch;
pub mod cache;
pub mod icons;
pub mod provider;
pub mod tiles;

use std::sync::Arc;

use gpui::App;

use sd_native_services::{LiveClient, Target, ThumbsClient};

pub use icons::KindIcons;
pub use provider::HotThumbs;
pub use sd_native_model::{ThemeMode, ThumbEpoch, ThumbProvider, Thumbs};

/// Install the provider and bind this crate's keys. Call once at startup.
/// The provider asks the daemon the app's connection follows.
pub fn register(cx: &mut App) {
	let target = Target::resolve();
	let client = Arc::new(LiveClient::new(target.socket_addr(), target.data_dir()));
	install(client, cx);
	cx.bind_keys(actions::key_bindings());
}

/// Install a provider over `client`.
pub fn install(client: Arc<dyn ThumbsClient>, cx: &mut App) {
	let provider = HotThumbs::start(client, cx);
	cx.set_global(Thumbs(Arc::new(provider)));
}
