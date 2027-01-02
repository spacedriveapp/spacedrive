//! File domain model - the forward-facing file representation
//!
//! This module provides the File domain type that aggregates data from Entry,
//! ContentIdentity, and Tags into a developer-friendly interface.
//! The File struct is computed from pre-fetched data rather than fetching
//! individual pieces on demand.

use crate::domain::{
	addressing::SdPath,
	content_identity::{ContentIdentity, ContentKind},
	media_data::{AudioMediaData, ImageMediaData, VideoMediaData},
	tag::Tag,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

/// Type of filesystem entry
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Type)]
pub enum EntryKind {
	/// Regular file
	File,

	/// Directory
	Directory,

	/// Symbolic link
	Symlink,
}

/// Represents a file within the Spacedrive VDFS.
///
/// This is a computed domain model that aggregates data from Entry, ContentIdentity,
/// and Tags. It provides a rich, developer-friendly interface without
/// duplicating data in the database.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct File {
	/// The unique identifier of the file entry
	pub id: Uuid,

	/// The universal path to the file in Spacedrive's VDFS
	pub sd_path: SdPath,

	/// The file kind (file, directory, symlink)
	pub kind: EntryKind,

	/// The name of the file, including the extension
	pub name: String,

	/// The file extension (without dot)
	pub extension: Option<String>,

	/// The size of the file in bytes
	pub size: u64,

	/// Information about the file's content, including its content hash
	pub content_identity: Option<ContentIdentity>,

	/// A list of other paths that share the same content identity
	pub alternate_paths: Vec<SdPath>,

	/// The semantic tags associated with this file
	pub tags: Vec<Tag>,

	/// Media-specific metadata (extracted from EXIF/FFmpeg)
	pub image_media_data: Option<ImageMediaData>,
	pub video_media_data: Option<VideoMediaData>,
	pub audio_media_data: Option<AudioMediaData>,

	/// Timestamps for creation, modification, and access
	pub created_at: DateTime<Utc>,
	pub modified_at: DateTime<Utc>,
	pub accessed_at: Option<DateTime<Utc>>,

	/// Additional computed fields
	pub content_kind: ContentKind, // Populated by the indexer, for when a File does not have a ContentIdentity
	/// The extension kind id (`<extension id>:<name>`) the content identity
	/// phase stored, whether or not that extension is loaded now;
	/// `content_kind` is then its parent. `None` for a built-in kind.
	#[serde(default)]
	pub content_kind_name: Option<String>,
	pub is_local: bool, // this is redundant with SdPath

	/// Video duration (for grid display optimization)
	pub duration_seconds: Option<f64>,

	/// A locally resolvable preview image for files that have no sidecar
	/// thumbnails yet — e.g. a photo library's own derivative, or the file
	/// itself when it is a small local image. UI-facing only.
	#[serde(default)]
	pub thumbnail_path: Option<std::path::PathBuf>,
}

impl crate::domain::resource::Identifiable for File {
	fn id(&self) -> Uuid {
		self.id
	}

	fn resource_type() -> &'static str {
		"file"
	}

	fn sync_dependencies() -> &'static [&'static str] {
		// File payloads are announced directly from the volume index and the
		// stores; nothing routes them out of library rows anymore.
		&[]
	}

	fn alternate_ids(&self) -> Vec<Uuid> {
		// Files can be matched by content UUID
		if let Some(content) = &self.content_identity {
			vec![content.uuid]
		} else {
			vec![]
		}
	}

	fn no_merge_fields() -> &'static [&'static str] {
		&["sd_path"]
	}
}

impl File {
	/// When the photo was taken, as its EXIF says. Only the image facet
	/// knows it, so a file listed from an arena has it once the listing
	/// decorates from the store, and a file without EXIF never does.
	pub fn captured_at(&self) -> Option<DateTime<Utc>> {
		self.image_media_data.as_ref()?.date_taken
	}

	/// Whether the photo's EXIF places it: both coordinates present.
	pub fn has_location(&self) -> bool {
		self.image_media_data
			.as_ref()
			.is_some_and(|image| image.latitude.is_some() && image.longitude.is_some())
	}

	/// The file at this path, as the volume index has it.
	///
	/// The one place a `File` comes from now: resolve the partition, read the
	/// entry, take the content kind. Everything that used to build one from an
	/// entry row goes through here.
	pub async fn at_path(
		cache: &crate::ops::indexing::VolumeIndex,
		path: &std::path::Path,
		uuid: Uuid,
	) -> Option<Self> {
		let owned = path.to_path_buf();
		let index = cache.resolve_index(path);
		let mut index = index.write().await;
		let metadata = index.get_entry_ref(&owned)?;
		let content_kind = index.get_content_kind(&owned);
		drop(index);

		let mut file = Self::from_arena(uuid, &metadata, SdPath::local(path.to_path_buf()));
		file.content_kind = content_kind;
		Some(file)
	}

	/// The file a record uuid names, wherever it lives.
	pub async fn for_record(cache: &crate::ops::indexing::VolumeIndex, uuid: Uuid) -> Option<Self> {
		let path = cache.path_of_record(uuid).await?;
		Self::at_path(cache, &path, uuid).await
	}

	/// Tell clients these files changed.
	///
	/// Content-scoped changes reach every copy of the bytes, so this takes a
	/// list rather than one uuid and the caller does not have to know how many
	/// copies there were.
	pub async fn announce(
		context: &std::sync::Arc<crate::context::CoreContext>,
		records: Vec<Uuid>,
	) {
		use crate::infra::event::{Event, ResourceMetadata};

		let cache = context.volume_index();
		let mut files = Vec::with_capacity(records.len());
		for record in records {
			if let Some(file) = Self::for_record(cache, record).await {
				files.push(file);
			}
		}
		// Clients merge this payload into what they render, so it has to
		// carry the tag state the change was usually about.
		crate::ops::tags::decorate::decorate_files(cache, &mut files).await;

		for file in files {
			let Ok(resource) = serde_json::to_value(&file) else {
				continue;
			};

			context.events.emit(Event::ResourceChanged {
				resource_type: "file".to_string(),
				resource,
				metadata: Some(ResourceMetadata {
					no_merge_fields:
						<Self as crate::domain::resource::Identifiable>::no_merge_fields()
							.iter()
							.map(|s| s.to_string())
							.collect(),
					alternate_ids: vec![],
					affected_paths: vec![file.sd_path.clone()],
				}),
			});
		}
	}

	/// Build a `File` from a store row: the cold twin of
	/// [`Self::from_arena`], with the same name/extension split and kind
	/// mapping, and timestamps from the store's millisecond fields. The
	/// content kind is the one hashing recorded, and where there is none, the
	/// one the extension gives, as for an index entry. A directory reports its
	/// own row's size, since a store keeps no subtree rollups.
	/// A file a plan would create, for a listing browsed through that plan:
	/// enough of a row to stand in the folder before it exists.
	pub fn planned(sd_path: SdPath, size: u64, is_directory: bool) -> Self {
		let name = sd_path
			.path()
			.and_then(|path| path.file_name())
			.map(|name| name.to_string_lossy().into_owned())
			.unwrap_or_default();
		let (name, extension, kind, content_kind) = if is_directory {
			(name, None, EntryKind::Directory, ContentKind::Unknown)
		} else {
			let path = std::path::Path::new(&name);
			let stem = path
				.file_stem()
				.and_then(|stem| stem.to_str())
				.unwrap_or(&name)
				.to_string();
			let extension = path
				.extension()
				.and_then(|extension| extension.to_str())
				.map(|extension| extension.to_lowercase());
			let content_kind =
				crate::filetype::FileTypeRegistry::current().identify_by_extension(path);
			(stem, extension, EntryKind::File, content_kind)
		};
		let now = Utc::now();
		Self {
			id: Uuid::new_v5(&Uuid::NAMESPACE_URL, sd_path.to_string().as_bytes()),
			is_local: sd_path.is_local(),
			sd_path,
			kind,
			name,
			extension,
			size,
			content_identity: None,
			alternate_paths: Vec::new(),
			tags: Vec::new(),
			image_media_data: None,
			video_media_data: None,
			audio_media_data: None,
			created_at: now,
			modified_at: now,
			accessed_at: None,
			content_kind,
			content_kind_name: None,
			duration_seconds: None,
			thumbnail_path: None,
		}
	}

	/// A file as its store row describes it.
	///
	/// The stored content kind is the answer when the identity phase has
	/// written one; a row identified before kinds were stored derives its
	/// parent from the name through the current registry, as every row did
	/// before. The stored kind name is reported whether or not the extension
	/// that declared it is loaded, so the client can fall back to the parent
	/// until the extension returns.
	pub fn from_store_entry(entry: &sd_store::FsEntry, sd_path: SdPath) -> Self {
		let is_local = sd_path.is_local();

		let (name, extension) = if entry.kind == sd_store::FileKind::File {
			let name = std::path::Path::new(&entry.name)
				.file_stem()
				.and_then(|s| s.to_str())
				.unwrap_or(&entry.name)
				.to_string();
			(name, entry.extension.as_ref().map(|e| e.to_lowercase()))
		} else {
			(entry.name.clone(), None)
		};

		let kind = match entry.kind {
			sd_store::FileKind::File => EntryKind::File,
			sd_store::FileKind::Directory => EntryKind::Directory,
			sd_store::FileKind::Symlink => EntryKind::Symlink,
		};

		let from_ms = shown_store_time;
		let content_kind = entry
			.content_kind
			.and_then(|kind| i32::try_from(kind).ok())
			.and_then(|kind| ContentKind::try_from(kind).ok())
			.filter(|kind| *kind != ContentKind::Unknown)
			.unwrap_or_else(|| {
				if entry.kind == sd_store::FileKind::File {
					crate::filetype::FileTypeRegistry::current()
						.identify_by_extension(std::path::Path::new(&entry.name))
				} else {
					ContentKind::Unknown
				}
			});

		Self {
			id: entry.uuid,
			sd_path,
			name,
			size: entry.size.unwrap_or(0).max(0) as u64,
			content_identity: None,
			alternate_paths: Vec::new(),
			tags: Vec::new(),
			image_media_data: entry
				.image
				.as_ref()
				.and_then(|facet| ImageMediaData::from_facet(entry.uuid, facet)),
			video_media_data: None,
			audio_media_data: None,
			created_at: from_ms(entry.created_ms).unwrap_or_else(Utc::now),
			modified_at: from_ms(entry.mtime_ms).unwrap_or_else(Utc::now),
			accessed_at: from_ms(entry.atime_ms),
			content_kind,
			content_kind_name: entry.content_kind_name.clone(),
			extension,
			kind,
			is_local,
			duration_seconds: None,
			thumbnail_path: None,
		}
	}

	pub fn from_arena(
		id: Uuid,
		metadata: &crate::ops::indexing::metadata::EntryMetadata,
		sd_path: SdPath,
	) -> Self {
		let is_local = sd_path.is_local();

		// Extract name and extension from path
		let file_name = metadata
			.path
			.file_name()
			.and_then(|n| n.to_str())
			.unwrap_or("unknown");

		let (name, extension) = if metadata.kind == crate::ops::indexing::state::EntryKind::File {
			let extension = metadata
				.path
				.extension()
				.and_then(|e| e.to_str())
				.map(|s| s.to_lowercase());

			let name = metadata
				.path
				.file_stem()
				.and_then(|s| s.to_str())
				.unwrap_or(file_name)
				.to_string();

			(name, extension)
		} else {
			(file_name.to_string(), None)
		};

		// Convert indexing EntryKind to domain EntryKind
		let kind = match metadata.kind {
			crate::ops::indexing::state::EntryKind::File => EntryKind::File,
			crate::ops::indexing::state::EntryKind::Directory => EntryKind::Directory,
			crate::ops::indexing::state::EntryKind::Symlink => EntryKind::Symlink,
		};

		// Convert SystemTime to chrono::DateTime
		let created_at = metadata
			.created
			.and_then(|t| {
				chrono::DateTime::from_timestamp(
					t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64,
					0,
				)
			})
			.unwrap_or_else(chrono::Utc::now);

		let modified_at = metadata
			.modified
			.and_then(|t| {
				chrono::DateTime::from_timestamp(
					t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64,
					0,
				)
			})
			.unwrap_or_else(chrono::Utc::now);

		let accessed_at = metadata.accessed.and_then(|t| {
			chrono::DateTime::from_timestamp(
				t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64,
				0,
			)
		});

		Self {
			id,
			sd_path,
			name,
			size: metadata.size,
			content_identity: None,
			alternate_paths: Vec::new(),
			tags: Vec::new(),
			image_media_data: None,
			video_media_data: None,
			audio_media_data: None,
			created_at,
			modified_at,
			accessed_at,
			content_kind: ContentKind::Unknown,
			content_kind_name: None,
			extension,
			kind,
			is_local,
			duration_seconds: None,
			thumbnail_path: None,
		}
	}

	/// Check if this file has content identity information
	pub fn has_content_identity(&self) -> bool {
		self.content_identity.is_some()
	}

	/// Check if this file has any tags
	pub fn has_tags(&self) -> bool {
		!self.tags.is_empty()
	}

	/// Check if this file has alternate paths (duplicates)
	pub fn has_duplicates(&self) -> bool {
		!self.alternate_paths.is_empty()
	}

	/// Get the total number of copies of this file across all devices
	pub fn total_copies(&self) -> usize {
		self.alternate_paths.len() + 1 // +1 for the original path
	}

	/// Get a display-friendly path string
	pub fn display_path(&self) -> String {
		self.sd_path.display()
	}

	/// Check if this is a media file
	pub fn is_media(&self) -> bool {
		matches!(
			self.content_kind,
			ContentKind::Image | ContentKind::Video | ContentKind::Audio
		)
	}

	/// Check if this is a document
	pub fn is_document(&self) -> bool {
		matches!(
			self.content_kind,
			ContentKind::Document | ContentKind::Text | ContentKind::Book
		)
	}

	/// Check if this is an archive
	pub fn is_archive(&self) -> bool {
		self.content_kind == ContentKind::Archive
	}
}

/// A stored millisecond time as a listing shows it: packed and unpacked
/// exactly as the arena holds the same file's time, so a row shows one date
/// whichever path lists it. `None` and 0 are no time, a time before 1970 is
/// the pre-epoch marker and shows no date, and a time in the epoch's first
/// two seconds shows as 1970-01-01T00:00:02.
fn shown_store_time(ms: Option<i64>) -> Option<DateTime<Utc>> {
	use crate::ops::indexing::types::{pack_stored_millis, unpack_secs};
	unpack_secs(pack_stored_millis(ms)).map(DateTime::<Utc>::from)
}

// Register File as a virtual resource (has dependencies on entry, content_identity, etc.)
crate::register_resource!(File, virtual);

#[cfg(test)]
mod tests {
	use super::*;

	fn store_entry(
		name: &str,
		kind: sd_store::FileKind,
		content_kind: Option<i64>,
	) -> sd_store::FsEntry {
		sd_store::FsEntry {
			uuid: Uuid::now_v7(),
			kind,
			name: name.to_string(),
			relative_path: name.to_string(),
			size: Some(1),
			mtime_ms: None,
			atime_ms: None,
			created_ms: None,
			is_hidden: false,
			extension: std::path::Path::new(name)
				.extension()
				.and_then(|extension| extension.to_str())
				.map(String::from),
			link_target: None,
			inode: None,
			mode: None,
			uid: None,
			gid: None,
			content_uuid: None,
			sampled_hash: None,
			integrity_hash: None,
			content_kind,
			content_kind_name: None,
			content_error: None,
			image: None,
		}
	}

	fn content_kind_of(entry: &sd_store::FsEntry) -> ContentKind {
		File::from_store_entry(entry, SdPath::local(format!("/photos/{}", entry.name))).content_kind
	}

	#[test]
	fn a_store_row_without_a_recorded_kind_takes_its_extensions() {
		let photo = store_entry("beach.jpg", sd_store::FileKind::File, None);
		assert_eq!(content_kind_of(&photo), ContentKind::Image);

		let clip = store_entry(
			"surf.mov",
			sd_store::FileKind::File,
			Some(ContentKind::Unknown as i64),
		);
		assert_eq!(content_kind_of(&clip), ContentKind::Video);
	}

	#[test]
	fn a_recorded_kind_wins_over_the_extension() {
		let entry = store_entry(
			"notes.jpg",
			sd_store::FileKind::File,
			Some(ContentKind::Text as i64),
		);
		assert_eq!(content_kind_of(&entry), ContentKind::Text);
	}

	#[test]
	fn a_directory_row_takes_no_kind_from_its_name() {
		let folder = store_entry("Trip.jpg", sd_store::FileKind::Directory, None);
		assert_eq!(content_kind_of(&folder), ContentKind::Unknown);
	}
}

/// SD-182: a store row shows the date an arena shows for the same file, so
/// one file never shows two dates depending on which path lists it.
#[cfg(test)]
mod pre_epoch_display {
	use std::time::{Duration, SystemTime, UNIX_EPOCH};

	use super::*;
	use crate::ops::indexing::metadata::EntryMetadata;
	use crate::ops::indexing::types::{
		pack_secs, pack_stored_millis, stored_millis, unpack_secs, FIRST_DATED_SECS, PRE_EPOCH_SECS,
	};

	fn at_ms(ms: i64) -> SystemTime {
		if ms < 0 {
			UNIX_EPOCH - Duration::from_millis(ms.unsigned_abs())
		} else {
			UNIX_EPOCH + Duration::from_millis(ms as u64)
		}
	}

	/// `(on-disk ms, stored ms, packed)`: the on-disk time a live walk
	/// sees, the value the writer stores for it, and what both pack to.
	/// `None` on disk is a file with no time, which the writer stores as 0.
	const CASES: [(Option<i64>, Option<i64>, u32); 11] = [
		(Some(-1_000), Some(-1_000), PRE_EPOCH_SECS),
		(Some(-1), Some(-1), PRE_EPOCH_SECS),
		(None, None, 0),
		(None, Some(0), 0),
		(Some(0), Some(1), FIRST_DATED_SECS),
		(Some(999), Some(999), FIRST_DATED_SECS),
		(Some(1_000), Some(1_000), FIRST_DATED_SECS),
		(Some(1_500), Some(1_500), FIRST_DATED_SECS),
		(Some(1_999), Some(1_999), FIRST_DATED_SECS),
		(Some(2_000), Some(2_000), 2),
		(
			Some(1_700_000_000_123),
			Some(1_700_000_000_123),
			1_700_000_000,
		),
	];

	fn store_row(stored: Option<i64>) -> sd_store::FsEntry {
		sd_store::FsEntry {
			uuid: Uuid::nil(),
			kind: sd_store::FileKind::File,
			name: "t.bin".to_string(),
			relative_path: "t.bin".to_string(),
			size: Some(1),
			mtime_ms: stored,
			atime_ms: None,
			created_ms: stored,
			is_hidden: false,
			extension: Some("bin".to_string()),
			link_target: None,
			inode: None,
			mode: None,
			uid: None,
			gid: None,
			content_uuid: None,
			sampled_hash: None,
			integrity_hash: None,
			content_kind: None,
			content_kind_name: None,
			content_error: None,
			image: None,
		}
	}

	/// The arena's entry for a file walked with this on-disk time: the
	/// times it holds are the live walk's packed ones, unpacked.
	fn arena_entry(disk: Option<i64>) -> EntryMetadata {
		let shown = unpack_secs(pack_secs(disk.map(at_ms)));
		EntryMetadata {
			path: "/t/t.bin".into(),
			kind: crate::ops::indexing::state::EntryKind::File,
			size: 1,
			modified: shown,
			accessed: None,
			created: shown,
			inode: None,
			permissions: None,
			uid: None,
			gid: None,
			link_target: None,
			is_hidden: false,
		}
	}

	#[test]
	fn the_writer_stores_each_case_as_the_table_says() {
		for (disk, stored, packed) in CASES {
			if let Some(disk) = disk {
				assert_eq!(Some(stored_millis(at_ms(disk))), stored, "{disk}: stored");
			}
			assert_eq!(pack_secs(disk.map(at_ms)), packed, "{disk:?}: live pack");
			assert_eq!(
				pack_stored_millis(stored),
				packed,
				"{stored:?}: stored pack"
			);
		}
	}

	/// What the store path really displays: the dates on the `File` that
	/// `from_store_entry` builds, against the dates `from_arena` builds from
	/// the live walk's packed times. The store-level tests check packing;
	/// this checks the date a listing shows.
	#[test]
	fn a_store_row_shows_the_date_the_arena_shows() {
		let path = SdPath::local("/t/t.bin");
		for (disk, stored, packed) in CASES {
			let arena_shown = unpack_secs(pack_secs(disk.map(at_ms))).map(DateTime::<Utc>::from);
			assert_eq!(shown_store_time(stored), arena_shown, "{stored:?}");

			let from_store = File::from_store_entry(&store_row(stored), path.clone());
			let from_arena = File::from_arena(Uuid::nil(), &arena_entry(disk), path.clone());
			match arena_shown {
				Some(shown) => {
					assert_eq!(from_store.modified_at, shown, "{stored:?}: modified");
					assert_eq!(from_store.created_at, shown, "{stored:?}: created");
					assert_eq!(from_arena.modified_at, shown, "{stored:?}: arena modified");
					assert_eq!(from_arena.created_at, shown, "{stored:?}: arena created");
				}
				None => {
					// Undated on both paths: neither shows the stored
					// time, and a pre-1970 row never shows its 1969 date.
					for file in [&from_store, &from_arena] {
						for at in [file.modified_at, file.created_at] {
							assert!(at.timestamp() > i64::from(FIRST_DATED_SECS), "{stored:?}");
						}
					}
				}
			}

			// Ranking: undated first, then pre-1970, then dated.
			assert_eq!(pack_stored_millis(stored), packed, "{stored:?}: rank");
			if packed == PRE_EPOCH_SECS {
				assert_eq!(arena_shown, None, "{stored:?}: pre-1970 shows no date");
			}
		}

		let second_two = DateTime::<Utc>::from(UNIX_EPOCH + Duration::from_secs(2));
		for ms in [1, 999, 1_000, 1_500, 1_999] {
			assert_eq!(shown_store_time(Some(ms)), Some(second_two), "{ms}");
		}
	}
}
