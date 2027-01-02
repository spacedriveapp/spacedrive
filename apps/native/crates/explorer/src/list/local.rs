//! A synthetic fixture for previews and tests, and the device slug every
//! daemon reads as its own. The app's rows come from the daemon.

use std::path::PathBuf;
use std::time::SystemTime;

use gpui::SharedString;
use sd_native_model::{Row, RowId};
use sd_native_services::wire::{ContentKind, SdPath, Tag};

use super::format::rfc3339;

/// The device slug every daemon reads as its own.
pub(crate) const DEVICE: &str = "local";

/// `count` synthetic rows in a folder at `/Users/demo`: every sixth is a
/// folder, sizes and dates spread across the ranges the list formats, and some
/// rows carry tags. The same count always gives the same rows.
pub fn fixture(count: usize) -> Vec<Row> {
	const EXTS: [(&str, ContentKind); 8] = [
		("jpg", ContentKind::Image),
		("pdf", ContentKind::Document),
		("mp4", ContentKind::Video),
		("rs", ContentKind::Code),
		("txt", ContentKind::Text),
		("zip", ContentKind::Archive),
		("mp3", ContentKind::Audio),
		("json", ContentKind::Config),
	];
	const STEMS: [&str; 6] = ["Report", "Holiday", "Notes", "Invoice", "Backup", "Draft"];
	(0..count)
		.map(|n| {
			let is_dir = n % 6 == 0;
			let stem = STEMS[n % STEMS.len()];
			let (ext, kind) = EXTS[n % EXTS.len()];
			let name = if is_dir {
				format!("{stem} folder {n}")
			} else {
				format!("{stem} {n}.{ext}")
			};
			let seconds = 1_796_342_400 - (n as u64 % 90) * 86_400 - (n as u64 % 24) * 3_600;
			let tags = if n % 5 == 0 {
				(0..=(n / 5) % 4)
					.map(|t| Tag {
						id: RowId::from_u128((n * 4 + t) as u128 + 1),
						path: format!("tag{t}"),
						name: ["Work", "Travel", "Family", "Taxes"][t % 4].into(),
						color: Some(["#3B82F6", "#22C55E", "#F59E0B", "#EF4444"][t % 4].into()),
						icon: None,
					})
					.collect()
			} else {
				Vec::new()
			};
			Row {
				id: RowId::from_u128(n as u128 + 1),
				sd_path: SdPath::Physical {
					device_slug: DEVICE.into(),
					path: PathBuf::from("/Users/demo").join(&name),
				},
				name: name.into(),
				ext: (!is_dir).then(|| SharedString::from(ext)),
				kind: if is_dir { ContentKind::Unknown } else { kind },
				is_dir,
				size: if is_dir {
					0
				} else {
					((n as u64 * 2_654_435_761) % 4_000_000_000) >> (n % 20)
				},
				modified: rfc3339(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
					.into(),
				tags,
			}
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_fixture_is_stable_and_unique() {
		let rows = fixture(1000);
		assert_eq!(rows, fixture(1000));
		let ids: std::collections::HashSet<_> = rows.iter().map(|row| row.id).collect();
		assert_eq!(ids.len(), 1000);
		assert!(rows[0].is_dir && rows[0].ext.is_none());
		assert!(!rows[1].is_dir && rows[1].ext.is_some());
		assert!(rows.iter().any(|row| row.tags.len() > 2));
	}

	#[test]
	fn a_hundred_thousand_rows_build() {
		assert_eq!(fixture(100_000).len(), 100_000);
	}
}
