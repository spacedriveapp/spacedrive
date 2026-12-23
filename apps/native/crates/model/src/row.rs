//! The lean row every explorer view draws: what a list line or a grid tile
//! needs, and nothing a single view alone reads. A view that needs more (the
//! inspector, Quick Preview) asks the daemon for the file by id.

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

impl From<&File> for Row {
	fn from(file: &File) -> Self {
		Row {
			id: file.id,
			sd_path: file.sd_path.clone(),
			name: file.name.clone().into(),
			ext: file.extension.clone().map(Into::into),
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
}
