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
//! - [`cachefile`]: one pvcache file, read by position, never mapped.
//! - [`pvformat`]: the pvcache on-disk format, decoded.
//! - [`cache`]: the byte-bounded LRU of decoded tiles.
//! - [`provider`]: the provider and its off-main-thread worker.

pub mod actions;
pub mod batch;
pub mod cache;
pub mod cachefile;
pub mod icons;
pub mod provider;
pub mod pvformat;
pub mod tiles;

use std::sync::Arc;

use gpui::{App, Global, Window};

use sd_native_services::{LiveClient, Target, ThumbsClient};

pub use batch::WindowKey;
pub use icons::KindIcons;
pub use provider::{HotThumbs, Shared};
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
	cx.set_global(Paints(provider.shared()));
	cx.set_global(Thumbs(Arc::new(provider)));
}

/// What [`begin_paint`] tells, kept beside the [`Thumbs`] global because
/// that one is a trait object.
struct Paints(Arc<Shared>);

impl Global for Paints {}

/// `window` is about to paint: every row drawn until the next window's call
/// is a frame of this window, however long it takes. The provider counts
/// frames per window from these calls, so views drawn in several windows
/// cannot unpin each other's rows. Call it from the window root's `render`,
/// once per paint, before any child draws; it does nothing before
/// [`install`]. A window that never calls it is told apart by the time
/// between draws instead, which is only sound while it is the one window.
pub fn begin_paint(window: &Window, cx: &App) {
	let Some(Paints(shared)) = cx.try_global::<Paints>() else {
		return;
	};
	let id = window.window_handle().window_id().as_u64();
	shared.begin_paint(id);
	// The window being drawn is not in `windows` while gpui holds it.
	let open: Vec<WindowKey> = cx
		.windows()
		.iter()
		.map(|handle| handle.window_id().as_u64())
		.collect();
	shared.retain_windows(|window| window == id || open.contains(&window));
}

/// The provider's shared state, for diagnostics; `None` before [`install`].
pub fn shared(cx: &App) -> Option<Arc<Shared>> {
	cx.try_global::<Paints>().map(|paints| paints.0.clone())
}
