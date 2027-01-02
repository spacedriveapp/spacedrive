//! The lean row every explorer view draws: what a list line or a grid tile
//! needs, and nothing a single view alone reads. A view that needs more (the
//! inspector, Quick Preview) asks the daemon for the file by id.

use std::path::{Path, PathBuf};

use gpui::SharedString;
use uuid::Uuid;

use sd_native_services::wire::{ContentKind, File, SdPath, Tag};

/// A row's identity: the file's id as the daemon gives it.
pub type RowId = Uuid;

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
	pub id: RowId,
	pub sd_path: SdPath,
	pub name: SharedString,
	/// The extension without its dot, as the daemon sends it.
	pub ext: Option<SharedString>,
	pub kind: ContentKind,
	pub is_dir: bool,
	pub size: u64,
	/// RFC 3339 text, as the daemon writes it.
	pub modified: SharedString,
	pub tags: Vec<Tag>,
}

/// `path` as people write it. The daemon spells a folder on the macOS data
/// volume by its mount point (`/System/Volumes/Data/Users/me`), which is the
/// same folder as `/Users/me`.
pub fn user_spelling(path: &Path) -> PathBuf {
	const FIRMLINKED: [&str; 8] = [
		"Applications",
		"Library",
		"Users",
		"Volumes",
		"cores",
		"opt",
		"private",
		"usr",
	];
	match path.strip_prefix("/System/Volumes/Data") {
		Ok(rest) if FIRMLINKED.iter().any(|first| rest.starts_with(first)) => {
			Path::new("/").join(rest)
		}
		_ => path.to_path_buf(),
	}
}

/// The name on disk. The daemon's `name` leaves the extension out, and file
/// actions need the whole name.
fn full_name(file: &File) -> String {
	if let SdPath::Physical { path, .. } = &file.sd_path {
		if let Some(name) = path.file_name() {
			return name.to_string_lossy().into_owned();
		}
	}
	match &file.extension {
		Some(ext) if !file.is_dir() && !file.name.ends_with(&format!(".{ext}")) => {
			format!("{}.{ext}", file.name)
		}
		_ => file.name.clone(),
	}
}

/// The extension as `name` writes it. The daemon lowercases its `extension`,
/// and a rename puts the row's back on the new name.
fn disk_extension(file: &File, name: &str) -> Option<String> {
	let ext = file.extension.as_ref()?;
	let written = Path::new(name)
		.extension()
		.and_then(|written| written.to_str())
		.filter(|written| written.to_lowercase() == ext.to_lowercase());
	Some(written.unwrap_or(ext).to_owned())
}

impl From<&File> for Row {
	fn from(file: &File) -> Self {
		let name = full_name(file);
		let ext = disk_extension(file, &name);
		Row {
			id: file.id,
			sd_path: match &file.sd_path {
				SdPath::Physical { device_slug, path } => SdPath::Physical {
					device_slug: device_slug.clone(),
					path: user_spelling(path),
				},
				other => other.clone(),
			},
			name: name.into(),
			ext: ext.map(Into::into),
			kind: file.content_kind,
			is_dir: file.is_dir(),
			size: file.size,
			modified: file.modified_at.clone().into(),
			tags: file.tags.clone(),
		}
	}
}

#[cfg(test)]
mod tests {
	use sd_native_services::memory::{file, local};
	use sd_native_services::wire::EntryKind;

	use super::*;

	#[test]
	fn a_row_keeps_what_views_draw() {
		let dir = local("/Users/demo");
		let photo = file(&dir, "beach.jpg", EntryKind::File);
		let row = Row::from(&photo);
		assert_eq!(row.id, photo.id);
		assert_eq!(row.name, "beach.jpg");
		assert_eq!(row.ext.as_deref(), Some("jpg"));
		assert!(!row.is_dir);

		let folder = Row::from(&file(&dir, "Photos", EntryKind::Directory));
		assert!(folder.is_dir);
		assert_eq!(folder.ext, None);
	}

	#[test]
	fn an_extension_keeps_its_case_on_disk() {
		let mut photo = file(&local("/d"), "IMG_1.JPG", EntryKind::File);
		photo.extension = Some("jpg".into());
		photo.name = "IMG_1".into();
		let row = Row::from(&photo);
		assert_eq!(row.name, "IMG_1.JPG");
		assert_eq!(row.ext.as_deref(), Some("JPG"));
	}

	#[test]
	fn a_daemon_row_gets_its_disk_name_and_spelling() {
		let dir = local("/System/Volumes/Data/Users/demo");
		let mut photo = file(&dir, "beach.jpg", EntryKind::File);
		// The daemon's name has no extension.
		photo.name = "beach".into();
		let row = Row::from(&photo);
		assert_eq!(row.name, "beach.jpg");
		assert_eq!(row.sd_path, local("/Users/demo/beach.jpg"));
		assert_eq!(
			user_spelling(Path::new("/System/Volumes/Data")),
			Path::new("/System/Volumes/Data")
		);
	}
}
