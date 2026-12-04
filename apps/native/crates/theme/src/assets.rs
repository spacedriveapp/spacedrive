//! # Bundled assets
//!
//! The Phosphor glyphs and file-kind icons the React explorer uses, embedded
//! in the binary so a release build has no loose files to ship. Paths are
//! relative to this crate's `assets` folder: `icons/phosphor/<weight>/<name>.svg`
//! and `icons/kinds/<Name>.webp`. See `assets/README.md` for what each set is
//! and its license. Code names an icon through [`crate::Icon`], not a path.
//!
//! Hand [`Assets`] to gpui's application builder with `.with_assets(Assets)`.

use std::borrow::Cow;

use anyhow::Result;
use gpui::{AssetSource, SharedString};

pub struct Assets;

// Every file under `assets/icons`, as `(path, bytes)` sorted by path. build.rs
// writes the table, so adding an icon file needs no edit here.
include!(concat!(env!("OUT_DIR"), "/assets.rs"));

impl Assets {
	/// Path of a Phosphor icon: weight is `regular`, `bold` or `fill`; name is the kebab-case Phosphor name.
	pub fn phosphor(weight: &str, name: &str) -> String {
		format!("icons/phosphor/{weight}/{name}.svg")
	}

	/// Path of a file-kind or device icon, named as in `packages/assets/icons`.
	pub fn kind(name: &str) -> String {
		format!("icons/kinds/{name}.webp")
	}
}

impl AssetSource for Assets {
	fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
		Ok(FILES
			.iter()
			.find(|(p, _)| *p == path)
			.map(|(_, bytes)| Cow::Borrowed(*bytes)))
	}

	fn list(&self, path: &str) -> Result<Vec<SharedString>> {
		Ok(FILES
			.iter()
			.filter(|(p, _)| p.starts_with(path))
			.map(|(p, _)| SharedString::from(*p))
			.collect())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_bundled_file_loads() {
		assert!(!FILES.is_empty());
		for (path, _) in FILES {
			let bytes = Assets.load(path).unwrap().expect(path);
			assert!(!bytes.is_empty(), "{path} is empty");
		}
	}

	#[test]
	fn svgs_and_webps_have_the_right_magic() {
		for (path, bytes) in FILES {
			if path.ends_with(".svg") {
				assert!(bytes.starts_with(b"<svg"), "{path}");
			} else {
				assert!(
					bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP",
					"{path}"
				);
			}
		}
	}

	#[test]
	fn resolves_icons_by_helper_paths() {
		assert!(Assets
			.load(&Assets::phosphor("regular", "magnifying-glass"))
			.unwrap()
			.is_some());
		assert!(Assets
			.load(&Assets::phosphor("fill", "heart"))
			.unwrap()
			.is_some());
		for name in ["calendar-blank", "ruler", "file-text"] {
			assert!(
				Assets
					.load(&Assets::phosphor("bold", name))
					.unwrap()
					.is_some(),
				"{name}"
			);
		}
		assert!(Assets.load(&Assets::kind("Folder")).unwrap().is_some());
		assert!(Assets
			.load(&Assets::kind("Document_pdf"))
			.unwrap()
			.is_some());
		assert!(Assets.load("icons/kinds/Nope.webp").unwrap().is_none());
		assert_eq!(Assets.list("icons/kinds/").unwrap().len(), 35);
	}
}
