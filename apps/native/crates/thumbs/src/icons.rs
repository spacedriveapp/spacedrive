//! Kind icons, as React's `Thumb` picks them: `getFileKindForIcon` for the
//! kind name, then `getIcon` over the official art
//! (packages/ts-client/src/fileUtils.ts:26-35@723724b,
//! packages/assets/util/index.ts:36-72@723724b, icons.md section 3).
//!
//! The lookup runs over the WebPs bundled in sd-native-theme, so a name with
//! no file falls through to the next step: Folder, then `<Kind>_<ext>`, then
//! `<Kind>`, then Document. The art is embedded and gpui decodes each file
//! once into its asset cache, where it stays for the life of the app.

use std::collections::HashSet;
use std::sync::OnceLock;

use gpui::{AssetSource as _, SharedString};

use sd_native_model::ThemeMode;
use sd_native_services::wire::ContentKind;
use sd_native_theme::Assets;

/// Whether the `_Light` art is drawn in the light theme. React hard-codes
/// `isDark = true` (packages/interface/src/routes/explorer/File/Thumb.tsx:84-89@723724b),
/// so wave 1 draws the dark art in every theme (R-ICON-1, G-ICON-3). The
/// resolver already takes the mode; flipping this, and bundling the
/// `_Light` files, is all the light art needs.
const LIGHT_ART: bool = false;

const PREFIX: &str = "icons/kinds/";

/// The bundled kind art, by base name (`Document_pdf`, `Folder`).
pub struct KindIcons {
	names: HashSet<String>,
}

impl KindIcons {
	/// The resolver over the art bundled in sd-native-theme, built once.
	pub fn bundled() -> &'static KindIcons {
		static ICONS: OnceLock<KindIcons> = OnceLock::new();
		ICONS.get_or_init(|| {
			let names = Assets
				.list(PREFIX)
				.unwrap_or_default()
				.iter()
				.filter_map(|path| path.strip_prefix(PREFIX)?.strip_suffix(".webp"))
				.map(str::to_owned)
				.collect();
			KindIcons { names }
		})
	}

	/// Whether `name` is bundled.
	pub fn has(&self, name: &str) -> bool {
		self.names.contains(name)
	}

	/// The base name of the icon for an entry, as `getIcon` resolves it.
	pub fn name(
		&self,
		kind: ContentKind,
		ext: Option<&str>,
		is_dir: bool,
		mode: ThemeMode,
	) -> String {
		let light = LIGHT_ART && mode == ThemeMode::Light;
		let suffix = if light { "_Light" } else { "" };
		let pick = |name: String| self.has(&name).then_some(name);

		if is_dir {
			return pick(format!("Folder{suffix}")).unwrap_or_else(|| "Folder".into());
		}
		let document = || pick(format!("Document{suffix}")).unwrap_or_else(|| "Document".into());
		// An unclassified file's kind name is its capitalized extension in
		// React, so `.lock` or `.node` can land on unrelated art. That is
		// G-ICON-6, a bug icons.md says not to replicate: unknown draws Document.
		let Some(kind) = kind_name(kind) else {
			return document();
		};
		let by_ext = ext
			.filter(|ext| !ext.is_empty())
			.and_then(|ext| pick(format!("{kind}_{}{suffix}", ext.to_lowercase())));
		let light_kind = || light.then(|| pick(format!("{kind}_Light"))).flatten();
		by_ext
			.or_else(light_kind)
			.or_else(|| pick(kind.clone()))
			.unwrap_or_else(document)
	}

	/// The asset path of the icon for an entry.
	pub fn resolve(
		&self,
		kind: ContentKind,
		ext: Option<&str>,
		is_dir: bool,
		mode: ThemeMode,
	) -> SharedString {
		Assets::kind(&self.name(kind, ext, is_dir, mode)).into()
	}
}

/// The kind name `getFileKindForIcon` builds: the snake-case content kind
/// with its first letter upper-cased (`model_entry` is `Model_entry`).
/// `None` for an unknown kind.
pub fn kind_name(kind: ContentKind) -> Option<String> {
	if kind == ContentKind::Unknown {
		return None;
	}
	let wire = serde_json::to_value(kind).ok()?;
	let mut chars = wire.as_str()?.chars();
	let first = chars.next()?;
	Some(first.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn name(kind: ContentKind, ext: Option<&str>) -> String {
		KindIcons::bundled().name(kind, ext, false, ThemeMode::Dark)
	}

	#[test]
	fn kind_names_capitalize_only_the_first_letter() {
		assert_eq!(kind_name(ContentKind::Image).as_deref(), Some("Image"));
		assert_eq!(
			kind_name(ContentKind::ModelEntry).as_deref(),
			Some("Model_entry")
		);
		assert_eq!(kind_name(ContentKind::Unknown), None);
	}

	#[test]
	fn directories_draw_the_folder_first() {
		let icons = KindIcons::bundled();
		for mode in [ThemeMode::Dark, ThemeMode::Light] {
			assert_eq!(
				icons.name(ContentKind::Image, Some("jpg"), true, mode),
				"Folder"
			);
		}
	}

	#[test]
	fn an_extension_override_wins_over_the_kind() {
		assert_eq!(name(ContentKind::Document, Some("pdf")), "Document_pdf");
		assert_eq!(name(ContentKind::Document, Some("PDF")), "Document_pdf");
		assert_eq!(name(ContentKind::Document, Some("doc")), "Document_doc");
		assert_eq!(
			name(ContentKind::Document, Some("memory")),
			"Document_memory"
		);
		assert_eq!(name(ContentKind::Text, Some("txt")), "Text_txt");
	}

	#[test]
	fn the_kind_then_document_are_the_fallbacks() {
		assert_eq!(name(ContentKind::Image, Some("jpg")), "Image");
		assert_eq!(name(ContentKind::Video, None), "Video");
		assert_eq!(name(ContentKind::Document, Some("docx")), "Document");
		assert_eq!(name(ContentKind::Text, Some("md")), "Text");
		// No 3D art for these kinds (G-ICON-1, G-ICON-2).
		for kind in [
			ContentKind::Code,
			ContentKind::Config,
			ContentKind::Font,
			ContentKind::Binary,
			ContentKind::Presentation,
			ContentKind::ModelEntry,
			ContentKind::Memory,
		] {
			assert_eq!(name(kind, None), "Document", "{kind:?}");
		}
		// `Document_xls` is keyed under Document, not Spreadsheet (G-ICON-7).
		assert_eq!(name(ContentKind::Spreadsheet, Some("xls")), "Document");
	}

	#[test]
	fn unknown_files_draw_document_even_when_the_extension_names_art() {
		assert_eq!(name(ContentKind::Unknown, None), "Document");
		assert_eq!(name(ContentKind::Unknown, Some("home")), "Document");
		assert_eq!(name(ContentKind::Unknown, Some("server")), "Document");
	}

	#[test]
	fn the_light_theme_draws_the_dark_art_in_wave_one() {
		let icons = KindIcons::bundled();
		for (kind, ext) in [
			(ContentKind::Image, None),
			(ContentKind::Document, Some("pdf")),
			(ContentKind::Archive, None),
		] {
			assert_eq!(
				icons.name(kind, ext, false, ThemeMode::Light),
				icons.name(kind, ext, false, ThemeMode::Dark)
			);
		}
	}

	#[test]
	fn every_resolved_icon_is_bundled() {
		let icons = KindIcons::bundled();
		let kinds = [
			ContentKind::Unknown,
			ContentKind::Image,
			ContentKind::Video,
			ContentKind::Audio,
			ContentKind::Document,
			ContentKind::Archive,
			ContentKind::Code,
			ContentKind::Text,
			ContentKind::Database,
			ContentKind::Book,
			ContentKind::Font,
			ContentKind::Mesh,
			ContentKind::Config,
			ContentKind::Encrypted,
			ContentKind::Key,
			ContentKind::Executable,
			ContentKind::Binary,
			ContentKind::Spreadsheet,
			ContentKind::Presentation,
			ContentKind::Email,
			ContentKind::Calendar,
			ContentKind::Contact,
			ContentKind::Web,
			ContentKind::Shortcut,
			ContentKind::Package,
			ContentKind::ModelEntry,
			ContentKind::Memory,
		];
		for kind in kinds {
			for ext in [None, Some("pdf"), Some("txt"), Some("zzz")] {
				for is_dir in [false, true] {
					let path = icons.resolve(kind, ext, is_dir, ThemeMode::Dark);
					assert!(
						Assets.load(&path).expect("loads").is_some(),
						"{kind:?} {ext:?}: {path}"
					);
				}
			}
		}
		// The table in icons.md section 3, row by row, for the kinds with art.
		for (kind, file) in [
			(ContentKind::Audio, "Audio"),
			(ContentKind::Archive, "Archive"),
			(ContentKind::Database, "Database"),
			(ContentKind::Book, "Book"),
			(ContentKind::Mesh, "Mesh"),
			(ContentKind::Encrypted, "Encrypted"),
			(ContentKind::Key, "Key"),
			(ContentKind::Executable, "Executable"),
			(ContentKind::Package, "Package"),
		] {
			assert_eq!(name(kind, None), file);
		}
	}
}
