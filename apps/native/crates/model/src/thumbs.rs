//! The thumbnail contract. Views draw a row's kind icon until its thumbnail
//! is ready, through one [`ThumbProvider`] the thumbs crate installs as the
//! [`Thumbs`] global. The trait lives here rather than in the thumbs crate so
//! the explorer, inspector and Quick Preview can read thumbnails without
//! depending on another feature crate; `sd_native_thumbs` re-exports it.

use std::sync::Arc;

use gpui::{App, Entity, Global, RenderImage, SharedString};

use sd_native_services::wire::ContentKind;
use sd_native_theme::{Assets, ThemeName};

use crate::Row;

/// Which variant of the official icons to draw: the dark set, or `_Light`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeMode {
	Dark,
	Light,
}

impl From<ThemeName> for ThemeMode {
	fn from(theme: ThemeName) -> Self {
		match theme {
			ThemeName::Light => ThemeMode::Light,
			_ => ThemeMode::Dark,
		}
	}
}

/// Bumped by the provider whenever thumbnails land or leave its cache. A view
/// that draws thumbnails observes it (`cx.observe`) and redraws.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ThumbEpoch(pub u64);

pub trait ThumbProvider: 'static {
	/// The asset path of the kind icon for `kind` and `ext`.
	fn icon(&self, kind: ContentKind, ext: Option<&str>, mode: ThemeMode) -> SharedString;
	/// The row's thumbnail for an edge of `px` device pixels, once loaded.
	/// `None` means draw the icon; the provider notifies when it arrives.
	fn thumb(&self, row: &Row, px: u32) -> Option<Arc<RenderImage>>;
	/// The kind icon for a row: `Folder` for a directory, else [`Self::icon`].
	fn row_icon(&self, row: &Row, mode: ThemeMode) -> SharedString {
		if row.is_dir {
			return Assets::kind("Folder").into();
		}
		self.icon(row.kind, row.ext.as_deref(), mode)
	}
	/// Rows just outside the viewport, the prefetch margin. Asked for after
	/// every row drawn this frame through [`Self::thumb`].
	fn prefetch(&self, _rows: &[Row]) {}
	/// The counter the provider notifies through when a thumbnail arrives.
	fn changes(&self) -> Option<Entity<ThumbEpoch>> {
		None
	}
}

/// The app's thumbnail provider.
#[derive(Clone)]
pub struct Thumbs(pub Arc<dyn ThumbProvider>);

impl Global for Thumbs {}

impl Thumbs {
	/// The installed provider, if the thumbs crate has registered.
	pub fn get(cx: &App) -> Option<Arc<dyn ThumbProvider>> {
		cx.try_global::<Thumbs>().map(|thumbs| thumbs.0.clone())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn only_the_light_theme_draws_light_icons() {
		for theme in ThemeName::ALL {
			let expected = if theme == ThemeName::Light {
				ThemeMode::Light
			} else {
				ThemeMode::Dark
			};
			assert_eq!(ThemeMode::from(theme), expected);
		}
	}
}
