//! The inspector's preview scenes: the three variants, over fixed files, so
//! a render shows the same panel every time. Dev only (the `preview`
//! feature).

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
	div, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, RenderImage,
	SharedString, Styled as _, Window,
};

use sd_native_model::{Row, ThemeMode, ThumbProvider, Thumbs};
use sd_native_services::wire::{
	ContentKind, EntryKind, File, ImageMediaData, SdPath, Tag, VideoMediaData,
};
use sd_native_theme::{ActiveTheme as _, Assets};
use sd_native_ui::scene::{Built, Scene};

use crate::InspectorPanel;

pub fn scenes() -> Vec<Scene> {
	vec![
		Scene {
			name: "inspector-empty",
			description: "The inspector with nothing selected",
			needs_daemon: false,
			build: |_, _, cx| stage(&[], false, cx),
		},
		Scene {
			name: "inspector-file",
			description: "The inspector for one photo: details, dates, image info, storage, tags",
			needs_daemon: false,
			build: |_, _, cx| stage(&[photo()], true, cx),
		},
		Scene {
			name: "inspector-video",
			description: "The inspector for one video",
			needs_daemon: false,
			build: |_, _, cx| stage(&[clip()], true, cx),
		},
		Scene {
			name: "inspector-multi",
			description: "The inspector for several files: stacked header, count, summary",
			needs_daemon: false,
			build: |_, _, cx| stage(&[photo(), clip(), notes()], false, cx),
		},
	]
}

/// The window around the panel: the app color, the panel on the right.
struct Stage {
	panel: Entity<InspectorPanel>,
}

impl gpui::Render for Stage {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		div()
			.size_full()
			.flex()
			.justify_end()
			.bg(cx.theme().app)
			.child(self.panel.clone())
	}
}

/// `with_detail` answers the one selected file's `files.by_id` with the file
/// itself, as the daemon would.
fn stage(selected: &[File], with_detail: bool, cx: &mut App) -> Built {
	if Thumbs::get(cx).is_none() {
		cx.set_global(Thumbs(Arc::new(KindIcons)));
	}
	let panel = InspectorPanel::build(cx);
	panel.update(cx, |panel, cx| {
		panel.set_selection(selected.iter().map(Row::from).collect(), cx);
		if let (true, [only]) = (with_detail, selected) {
			panel.set_detail(only.clone(), cx);
		}
	});
	Built::still(cx.new(|_| Stage { panel }))
}

/// The kind icons, by content kind, for a scene run without the thumbs
/// crate's provider.
struct KindIcons;

impl ThumbProvider for KindIcons {
	fn icon(&self, kind: ContentKind, _ext: Option<&str>, _mode: ThemeMode) -> SharedString {
		let name = match kind {
			ContentKind::Image => "Image",
			ContentKind::Video => "Video",
			ContentKind::Audio => "Audio",
			ContentKind::Text => "Text",
			_ => "Document",
		};
		Assets::kind(name).into()
	}

	fn thumb(&self, _row: &Row, _px: u32) -> Option<Arc<RenderImage>> {
		None
	}
}

fn tag(n: u128, name: &str, color: &str) -> Tag {
	Tag {
		id: uuid_from(n),
		path: name.into(),
		name: name.into(),
		color: Some(color.into()),
		icon: None,
	}
}

fn uuid_from(n: u128) -> sd_native_model::RowId {
	sd_native_model::RowId::from_u128(n)
}

fn base(n: u128, name: &str, kind: ContentKind, size: u64, modified: &str) -> File {
	File {
		id: uuid_from(n),
		sd_path: SdPath::Physical {
			device_slug: "macbook".into(),
			path: PathBuf::from("/Users/demo/Pictures").join(name),
		},
		kind: EntryKind::File,
		name: name.into(),
		extension: name.rsplit_once('.').map(|(_, ext)| ext.to_string()),
		size,
		content_identity: None,
		tags: Vec::new(),
		image_media_data: None,
		video_media_data: None,
		audio_media_data: None,
		created_at: modified.into(),
		modified_at: modified.into(),
		accessed_at: None,
		content_kind: kind,
		is_local: true,
		duration_seconds: None,
		thumbnail_path: None,
	}
}

fn photo() -> File {
	let mut photo = base(
		1,
		"IMG_4021.jpg",
		ContentKind::Image,
		3_400_000,
		"2026-01-19T14:30:00Z",
	);
	photo.created_at = "2026-01-17T16:05:00Z".into();
	photo.accessed_at = Some("2026-02-01T08:00:00Z".into());
	photo.tags = vec![
		tag(1, "Holiday", "#F59E0B"),
		tag(2, "Beach", "#3B82F6"),
		tag(3, "Favorites", "#EC4899"),
	];
	photo.image_media_data = Some(ImageMediaData {
		width: Some(4032),
		height: Some(3024),
		date_taken: Some("2026-01-17T16:05:00Z".into()),
		latitude: Some(36.96195),
		longitude: Some(-122.0262),
		camera_make: Some("Apple".into()),
		camera_model: Some("iPhone 15 Pro".into()),
		lens_model: Some("iPhone 15 Pro back camera 6.86mm f/1.78".into()),
		orientation: None,
	});
	photo
}

fn clip() -> File {
	let mut clip = base(
		2,
		"Surf Trip.mp4",
		ContentKind::Video,
		412_000_000,
		"2026-01-20T09:12:00Z",
	);
	clip.tags = vec![tag(1, "Holiday", "#F59E0B")];
	clip.duration_seconds = Some(95.0);
	clip.video_media_data = Some(VideoMediaData {
		width: Some(3840),
		height: Some(2160),
		duration_seconds: Some(95.0),
		codec: Some("hevc".into()),
	});
	clip
}

fn notes() -> File {
	let mut notes = base(
		3,
		"Packing list.txt",
		ContentKind::Text,
		2_048,
		"2026-03-02T18:00:00Z",
	);
	notes.tags = vec![tag(1, "Holiday", "#F59E0B"), tag(4, "Todo", "#10B981")];
	notes
}
