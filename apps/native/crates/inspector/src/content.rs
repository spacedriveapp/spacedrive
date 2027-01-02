//! What the inspector says, as data: the sections of the file variant and the
//! summary of the multi variant. The views only draw it, so a test can pin
//! which rows show for which file without a window.
//!
//! React: `Inspector/variants/FileInspector.tsx` (the Overview tab, lines
//! 583-918) and `MultiFileInspector.tsx`, pinned at `723724b`. Wave 1 builds
//! the Overview's Details, Dates, media info, Storage and Tags; the tabs and
//! the sections that write (Add tags, remove) are wave 2.

use std::collections::HashMap;

use sd_native_model::Row;
use sd_native_services::wire::{File, SdPath, Tag};

use crate::format::{
	capitalized, coordinates, date_range, date_text, date_time_text, duration, format_bytes,
	kind_label, kind_name, Stamp,
};

/// Which variant the selection gets (`Inspector.tsx:36-45`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
	Empty,
	File,
	Multi,
}

impl Variant {
	pub fn of(selected: usize) -> Variant {
		match selected {
			0 => Variant::Empty,
			1 => Variant::File,
			_ => Variant::Multi,
		}
	}
}

/// A label and its value, React's `InfoRow`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoRow {
	pub label: String,
	pub value: String,
}

fn info(label: impl Into<String>, value: impl Into<String>) -> InfoRow {
	InfoRow {
		label: label.into(),
		value: value.into(),
	}
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
	Rows(Vec<InfoRow>),
	/// Pills. `partial` tags sit at half opacity, which only the multi
	/// variant uses.
	Tags(Vec<TagPill>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct TagPill {
	pub name: String,
	/// `0xRRGGBB`.
	pub color: u32,
	/// How many of the selected files carry it, when not all do.
	pub partial: Option<usize>,
}

/// One titled block of the inspector (`primitives/Section.tsx`).
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
	/// A Phosphor name, drawn in bold.
	pub icon: &'static str,
	pub title: &'static str,
	pub body: Body,
}

/// The name and kind label under the thumbnail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
	pub name: String,
	pub kind: String,
}

pub fn file_header(row: &Row, detail: Option<&File>) -> Header {
	Header {
		name: row.name.to_string(),
		kind: kind_label(
			row.kind,
			detail.map(|file| file.kind).or(Some(if row.is_dir {
				sd_native_services::wire::EntryKind::Directory
			} else {
				sd_native_services::wire::EntryKind::File
			})),
			row.ext.as_deref(),
		),
	}
}

/// The Overview's sections for one file. `detail` is the file `files.by_id`
/// answered, once it has; until then the row gives what it holds.
pub fn file_sections(row: &Row, detail: Option<&File>) -> Vec<Section> {
	let mut sections = Vec::new();
	let header = file_header(row, detail);

	// Details: Size, Extension (files with one), Kind (lines 622-628).
	let mut details = vec![info(
		"Size",
		format_bytes(detail.map_or(row.size, |f| f.size)),
	)];
	if let Some(ext) = row.ext.as_deref().filter(|ext| !ext.is_empty()) {
		details.push(info("Extension", ext.to_lowercase()));
	}
	details.push(info("Kind", header.kind));
	sections.push(Section {
		icon: "info",
		title: "Details",
		body: Body::Rows(details),
	});

	// Dates: Taken, Created, Modified, Accessed (lines 633-661).
	let mut dates = Vec::new();
	if let Some(taken) = detail
		.and_then(|f| f.image_media_data.as_ref())
		.and_then(|image| image.date_taken.as_deref())
	{
		dates.push(info("Taken", date_time_text(taken)));
	}
	if let Some(file) = detail {
		dates.push(info("Created", date_text(&file.created_at)));
	}
	dates.push(info(
		"Modified",
		date_text(detail.map_or(row.modified.as_ref(), |f| f.modified_at.as_str())),
	));
	if let Some(accessed) = detail.and_then(|f| f.accessed_at.as_deref()) {
		dates.push(info("Accessed", date_text(accessed)));
	}
	sections.push(Section {
		icon: "calendar",
		title: "Dates",
		body: Body::Rows(dates),
	});

	if let Some(file) = detail {
		// Every media section draws the `Image` icon, which is how React does
		// it (G-INSP-3).
		if let Some(rows) = image_info(file).filter(|rows| !rows.is_empty()) {
			sections.push(Section {
				icon: "image",
				title: "Image Info",
				body: Body::Rows(rows),
			});
		}
		if let Some(rows) = video_info(file).filter(|rows| !rows.is_empty()) {
			sections.push(Section {
				icon: "image",
				title: "Video Info",
				body: Body::Rows(rows),
			});
		}
		if let Some(rows) = audio_info(file).filter(|rows| !rows.is_empty()) {
			sections.push(Section {
				icon: "image",
				title: "Audio Info",
				body: Body::Rows(rows),
			});
		}
	}

	// Storage: Path, Local (lines 822-834).
	let local = detail.map_or(matches!(row.sd_path, SdPath::Physical { .. }), |f| {
		f.is_local
	});
	sections.push(Section {
		icon: "hard-drive",
		title: "Storage",
		body: Body::Rows(vec![
			info("Path", storage_path(&row.sd_path)),
			info("Local", if local { "Yes" } else { "No" }),
		]),
	});

	// Tags, read only here (lines 837-891).
	let tags = detail.map_or(&row.tags, |f| &f.tags);
	if !tags.is_empty() {
		sections.push(Section {
			icon: "tag",
			title: "Tags",
			body: Body::Tags(tags.iter().map(|tag| pill(tag, None)).collect()),
		});
	}
	sections
}

/// The Path row: a physical path, a cloud path, or the word `Content`.
pub fn storage_path(path: &SdPath) -> String {
	match path {
		SdPath::Physical { path, .. } => path.display().to_string(),
		SdPath::Cloud { path, .. } => path.clone(),
		_ => "Content".into(),
	}
}

fn image_info(file: &File) -> Option<Vec<InfoRow>> {
	let image = file.image_media_data.as_ref()?;
	let mut rows = Vec::new();
	if let (Some(width), Some(height)) = (image.width, image.height) {
		rows.push(info("Dimensions", format!("{width} \u{d7} {height}")));
	}
	if let (Some(latitude), Some(longitude)) = (image.latitude, image.longitude) {
		rows.push(info("Location", coordinates(latitude, longitude)));
	}
	let camera = [image.camera_make.as_deref(), image.camera_model.as_deref()]
		.into_iter()
		.flatten()
		.filter(|part| !part.is_empty())
		.collect::<Vec<_>>()
		.join(" ");
	if !camera.is_empty() {
		rows.push(info("Camera", camera));
	}
	if let Some(lens) = image.lens_model.as_deref().filter(|lens| !lens.is_empty()) {
		rows.push(info("Lens", lens));
	}
	Some(rows)
}

fn video_info(file: &File) -> Option<Vec<InfoRow>> {
	let video = file.video_media_data.as_ref()?;
	let mut rows = Vec::new();
	if let (Some(width), Some(height)) = (video.width, video.height) {
		rows.push(info("Resolution", format!("{width} \u{d7} {height}")));
	}
	if let Some(seconds) = video.duration_seconds.or(file.duration_seconds) {
		rows.push(info("Duration", duration(seconds)));
	}
	if let Some(codec) = video.codec.as_deref().filter(|codec| !codec.is_empty()) {
		rows.push(info("Codec", codec));
	}
	Some(rows)
}

fn audio_info(file: &File) -> Option<Vec<InfoRow>> {
	let audio = file.audio_media_data.as_ref()?;
	let mut rows = Vec::new();
	for (label, value) in [
		("Artist", &audio.artist),
		("Album", &audio.album),
		("Title", &audio.title),
	] {
		if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
			rows.push(info(label, value));
		}
	}
	if let Some(seconds) = audio.duration_seconds.or(file.duration_seconds) {
		rows.push(info("Duration", duration(seconds)));
	}
	Some(rows)
}

fn pill(tag: &Tag, partial: Option<usize>) -> TagPill {
	TagPill {
		name: tag.name.clone(),
		color: crate::format::tag_color(tag.color.as_deref()),
		partial,
	}
}

/// The multi variant's numbers (`MultiFileInspector.tsx:137-223`).
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
	pub items: usize,
	pub total_size: u64,
	/// Up to five content kinds, most common first.
	pub types: Vec<(String, usize)>,
	/// Every tag on any selected file, most common first.
	pub tags: Vec<TagPill>,
	/// Modified, as `earliest - latest`.
	pub modified: Option<String>,
}

impl Summary {
	pub fn of(rows: &[Row]) -> Summary {
		let mut kinds: HashMap<String, usize> = HashMap::new();
		for row in rows {
			*kinds.entry(kind_name(row.kind)).or_default() += 1;
		}
		let mut types: Vec<(String, usize)> = kinds.into_iter().collect();
		types.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
		types.truncate(5);

		let mut counted: Vec<(&Tag, usize)> = Vec::new();
		for tag in rows.iter().flat_map(|row| &row.tags) {
			match counted.iter_mut().find(|(seen, _)| seen.id == tag.id) {
				Some((_, count)) => *count += 1,
				None => counted.push((tag, 1)),
			}
		}
		counted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));
		let tags = counted
			.into_iter()
			.map(|(tag, count)| pill(tag, (count < rows.len()).then_some(count)))
			.collect();

		let stamps: Vec<Stamp> = rows
			.iter()
			.filter_map(|row| Stamp::parse(&row.modified))
			.collect();
		Summary {
			items: rows.len(),
			total_size: rows.iter().map(|row| row.size).sum(),
			types,
			tags,
			modified: date_range(&stamps),
		}
	}

	/// `{n} Items Selected`.
	pub fn title(&self) -> String {
		format!("{} Items Selected", self.items)
	}

	pub fn sections(&self) -> Vec<Section> {
		let mut sections = vec![Section {
			icon: "files",
			title: "Summary",
			body: Body::Rows(vec![
				info("Total Size", format_bytes(self.total_size)),
				info("Items", self.items.to_string()),
			]),
		}];
		if !self.types.is_empty() {
			sections.push(Section {
				icon: "folder",
				title: "Types",
				body: Body::Rows(
					self.types
						.iter()
						.map(|(kind, count)| info(capitalized(kind), count.to_string()))
						.collect(),
				),
			});
		}
		if !self.tags.is_empty() {
			sections.push(Section {
				icon: "tag",
				title: "Tags",
				body: Body::Tags(self.tags.clone()),
			});
		}
		if let Some(modified) = &self.modified {
			sections.push(Section {
				icon: "calendar",
				title: "Dates",
				body: Body::Rows(vec![info("Modified", modified.clone())]),
			});
		}
		sections
	}
}

#[cfg(test)]
mod tests {
	use sd_native_services::memory::{file, local};
	use sd_native_services::wire::{ContentKind, EntryKind, ImageMediaData, VideoMediaData};
	use uuid::Uuid;

	use super::*;

	fn tag(n: u128, name: &str) -> Tag {
		Tag {
			id: Uuid::from_u128(n),
			path: name.into(),
			name: name.into(),
			color: Some("#FF8800".into()),
			icon: None,
		}
	}

	fn photo() -> File {
		let mut photo = file(&local("/Users/demo"), "beach.jpg", EntryKind::File);
		photo.size = 3 * 1024 * 1024;
		photo.content_kind = ContentKind::Image;
		photo.created_at = "2026-01-18T09:00:00Z".into();
		photo.modified_at = "2026-01-19T14:30:00Z".into();
		photo.accessed_at = Some("2026-02-01T00:00:00Z".into());
		photo.tags = vec![tag(1, "Holiday")];
		photo.image_media_data = Some(ImageMediaData {
			width: Some(4032),
			height: Some(3024),
			date_taken: Some("2026-01-17T16:05:00Z".into()),
			latitude: Some(12.345_678),
			longitude: Some(-98.765_432),
			camera_make: Some("Apple".into()),
			camera_model: Some("iPhone 15".into()),
			lens_model: None,
			orientation: None,
		});
		photo
	}

	fn titles(sections: &[Section]) -> Vec<&'static str> {
		sections.iter().map(|section| section.title).collect()
	}

	fn rows_of<'a>(sections: &'a [Section], title: &str) -> &'a [InfoRow] {
		match &sections
			.iter()
			.find(|s| s.title == title)
			.expect(title)
			.body
		{
			Body::Rows(rows) => rows,
			Body::Tags(_) => panic!("{title} holds tags"),
		}
	}

	#[test]
	fn the_variant_follows_the_count() {
		assert_eq!(Variant::of(0), Variant::Empty);
		assert_eq!(Variant::of(1), Variant::File);
		assert_eq!(Variant::of(2), Variant::Multi);
		assert_eq!(Variant::of(200), Variant::Multi);
	}

	#[test]
	fn a_photo_shows_every_section_in_react_order() {
		let photo = photo();
		let sections = file_sections(&Row::from(&photo), Some(&photo));
		assert_eq!(
			titles(&sections),
			["Details", "Dates", "Image Info", "Storage", "Tags"]
		);
		let details = rows_of(&sections, "Details");
		assert_eq!(details[0], info("Size", "3 MB"));
		assert_eq!(details[1], info("Extension", "jpg"));
		assert_eq!(details[2], info("Kind", "image"));

		let dates: Vec<_> = rows_of(&sections, "Dates")
			.iter()
			.map(|row| (row.label.as_str(), row.value.as_str()))
			.collect();
		assert_eq!(
			dates,
			[
				("Taken", "Jan 17, 2026, 04:05 PM"),
				("Created", "Jan 18, 2026"),
				("Modified", "Jan 19, 2026"),
				("Accessed", "Feb 1, 2026"),
			]
		);

		let image = rows_of(&sections, "Image Info");
		assert_eq!(image[0], info("Dimensions", "4032 \u{d7} 3024"));
		assert_eq!(image[1].label, "Location");
		assert_eq!(image[2], info("Camera", "Apple iPhone 15"));
		assert_eq!(image.len(), 3, "no lens, so no Lens row");

		assert_eq!(
			rows_of(&sections, "Storage"),
			[info("Path", "/Users/demo/beach.jpg"), info("Local", "Yes")]
		);
		let Body::Tags(tags) = &sections[4].body else {
			panic!("tags");
		};
		assert_eq!(tags[0].name, "Holiday");
		assert_eq!(tags[0].color, 0xFF8800);
	}

	#[test]
	fn a_row_alone_gives_the_basics() {
		let mut plain = file(&local("/Users/demo"), "notes", EntryKind::File);
		plain.size = 10;
		let sections = file_sections(&Row::from(&plain), None);
		assert_eq!(titles(&sections), ["Details", "Dates", "Storage"]);
		let details = rows_of(&sections, "Details");
		assert_eq!(details.len(), 2, "no extension row");
		assert_eq!(details[1], info("Kind", "File"));
		assert_eq!(rows_of(&sections, "Dates").len(), 1, "only Modified");
	}

	#[test]
	fn a_folder_is_a_directory() {
		let folder = file(&local("/Users/demo"), "Photos", EntryKind::Directory);
		let row = Row::from(&folder);
		assert_eq!(file_header(&row, Some(&folder)).kind, "Directory");
		assert_eq!(file_header(&row, None).kind, "Directory");
	}

	#[test]
	fn a_video_shows_its_own_section() {
		let mut clip = file(&local("/Users/demo"), "clip.mp4", EntryKind::File);
		clip.content_kind = ContentKind::Video;
		clip.video_media_data = Some(VideoMediaData {
			width: Some(1920),
			height: Some(1080),
			duration_seconds: Some(75.0),
			codec: Some("h264".into()),
		});
		let sections = file_sections(&Row::from(&clip), Some(&clip));
		assert_eq!(
			rows_of(&sections, "Video Info"),
			[
				info("Resolution", "1920 \u{d7} 1080"),
				info("Duration", "1:15"),
				info("Codec", "h264")
			]
		);
	}

	#[test]
	fn a_cloud_file_is_not_local() {
		let mut remote = file(&local("/x"), "a.txt", EntryKind::File);
		remote.sd_path = SdPath::Cloud {
			service: "s3".into(),
			identifier: "bucket".into(),
			path: "bucket/a.txt".into(),
		};
		remote.is_local = false;
		let sections = file_sections(&Row::from(&remote), Some(&remote));
		assert_eq!(
			rows_of(&sections, "Storage"),
			[info("Path", "bucket/a.txt"), info("Local", "No")]
		);
	}

	#[test]
	fn many_files_summarize() {
		let dir = local("/Users/demo");
		let mut a = file(&dir, "a.jpg", EntryKind::File);
		a.size = 1024;
		a.content_kind = ContentKind::Image;
		a.tags = vec![tag(1, "Holiday"), tag(2, "Work")];
		a.modified_at = "2026-01-19T10:00:00Z".into();
		let mut b = file(&dir, "b.jpg", EntryKind::File);
		b.size = 2048;
		b.content_kind = ContentKind::Image;
		b.tags = vec![tag(1, "Holiday")];
		b.modified_at = "2026-03-02T10:00:00Z".into();
		let mut c = file(&dir, "c.mp4", EntryKind::File);
		c.size = 1024;
		c.content_kind = ContentKind::Video;
		c.tags = vec![tag(1, "Holiday")];

		let rows: Vec<Row> = [&a, &b, &c].into_iter().map(Row::from).collect();
		let summary = Summary::of(&rows);
		assert_eq!(summary.title(), "3 Items Selected");
		assert_eq!(summary.total_size, 4096);
		assert_eq!(
			summary.types,
			[("image".to_string(), 2), ("video".to_string(), 1)]
		);
		assert_eq!(summary.tags.len(), 2);
		assert_eq!(summary.tags[0].name, "Holiday");
		assert_eq!(summary.tags[0].partial, None, "on every file");
		assert_eq!(summary.tags[1].partial, Some(1), "on one of three");
		assert_eq!(summary.modified.as_deref(), Some("1/1/2026 - 3/2/2026"));

		let sections = summary.sections();
		assert_eq!(titles(&sections), ["Summary", "Types", "Tags", "Dates"]);
		assert_eq!(
			rows_of(&sections, "Summary"),
			[info("Total Size", "4 KB"), info("Items", "3")]
		);
	}

	#[test]
	fn types_stop_at_five() {
		let dir = local("/Users/demo");
		let kinds = [
			ContentKind::Image,
			ContentKind::Video,
			ContentKind::Audio,
			ContentKind::Document,
			ContentKind::Archive,
			ContentKind::Code,
		];
		let rows: Vec<Row> = kinds
			.iter()
			.enumerate()
			.map(|(n, kind)| {
				let mut f = file(&dir, &format!("f{n}"), EntryKind::File);
				f.content_kind = *kind;
				Row::from(&f)
			})
			.collect();
		assert_eq!(Summary::of(&rows).types.len(), 5);
	}
}
