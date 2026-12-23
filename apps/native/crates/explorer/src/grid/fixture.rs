//! Made-up rows for previews and scroll checks: folders, photos, videos and
//! documents with sizes and a few tags, the same for the same count.

use std::path::PathBuf;

use sd_native_model::{Row, RowId};
use sd_native_services::wire::{ContentKind, SdPath, Tag};

const TAG_COLORS: [&str; 4] = ["#EF4444", "#F59E0B", "#10B981", "#8B5CF6"];

/// `count` rows in `/Users/demo/Fixture`.
pub fn fixture_rows(count: usize) -> Vec<Row> {
	(0..count).map(fixture_row).collect()
}

fn fixture_row(index: usize) -> Row {
	let n = index + 1;
	let (name, ext, kind, is_dir) = match index % 10 {
		0 => (format!("Folder {n:05}"), None, ContentKind::Unknown, true),
		1..=5 => (
			format!("IMG_{n:05}.jpg"),
			Some("jpg"),
			ContentKind::Image,
			false,
		),
		6 | 7 => (
			format!("Clip {n:05}.mov"),
			Some("mov"),
			ContentKind::Video,
			false,
		),
		_ => (
			format!("Report {n:05}.pdf"),
			Some("pdf"),
			ContentKind::Document,
			false,
		),
	};
	let size = if is_dir {
		0
	} else {
		(index as u64 * 7_919_993) % 48_000_000 + 2_048
	};
	let tags = match index {
		_ if index % 29 == 3 => (0..5).map(tag).collect(),
		_ if index % 13 == 4 => vec![tag(index % 4)],
		_ => Vec::new(),
	};
	Row {
		id: RowId::from_u128(index as u128 + 1),
		sd_path: SdPath::Physical {
			device_slug: "laptop".into(),
			path: PathBuf::from("/Users/demo/Fixture").join(&name),
		},
		name: name.into(),
		ext: ext.map(Into::into),
		kind,
		is_dir,
		size,
		modified: "2026-01-01T00:00:00Z".into(),
		tags,
	}
}

fn tag(index: usize) -> Tag {
	Tag {
		id: RowId::from_u128(0xFFFF_0000 + index as u128),
		path: format!("Tag {index}"),
		name: format!("Tag {index}"),
		color: Some(TAG_COLORS[index % TAG_COLORS.len()].into()),
		icon: None,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn fixtures_are_stable_and_unique() {
		let rows = fixture_rows(100);
		assert_eq!(rows, fixture_rows(100));
		assert!(rows[0].is_dir && rows[0].size == 0);
		assert_eq!(rows[1].ext.as_deref(), Some("jpg"));
		let ids: std::collections::HashSet<_> = rows.iter().map(|row| row.id).collect();
		assert_eq!(ids.len(), 100);
		assert!(rows.iter().any(|row| row.tags.len() > 3));
	}
}
