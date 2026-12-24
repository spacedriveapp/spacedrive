//! The stub provider: every row draws the generic document icon and has no
//! thumbnail. W1-5 (SD-115) maps kinds and extensions as icons.md does and
//! loads thumbnails.

use std::sync::Arc;

use gpui::{RenderImage, SharedString};

use sd_native_model::{Row, ThemeMode, ThumbProvider};
use sd_native_services::wire::ContentKind;
use sd_native_theme::Assets;

pub struct KindIcons;

impl ThumbProvider for KindIcons {
	fn icon(&self, _kind: ContentKind, _ext: Option<&str>, _mode: ThemeMode) -> SharedString {
		Assets::kind("Document").into()
	}

	fn thumb(&self, _row: &Row, _px: u32) -> Option<Arc<RenderImage>> {
		None
	}
}

#[cfg(test)]
mod tests {
	use gpui::AssetSource as _;

	use super::*;

	#[test]
	fn the_stub_icon_is_bundled() {
		let path = KindIcons.icon(ContentKind::Unknown, None, ThemeMode::Dark);
		assert!(Assets.load(&path).expect("loads").is_some());
	}
}
