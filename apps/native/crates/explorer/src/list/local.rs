//! Rows without a daemon: a folder read straight from the disk, and a
//! synthetic fixture. They keep the list usable until the live row source
//! (W1-2, SD-120) feeds it, and they give previews and tests something to
//! draw. The daemon's own listing replaces [`read_dir`] in the app.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gpui::SharedString;
use sd_native_model::{Row, RowId};
use sd_native_services::wire::{ContentKind, DirectorySortBy, SdPath, Tag};

use super::format::rfc3339;

/// The device slug local rows carry. The daemon's real slug replaces it once
/// rows come from the daemon.
const DEVICE: &str = "local";

/// The user's home directory.
pub fn home() -> Option<PathBuf> {
	std::env::var_os("HOME")
		.or_else(|| std::env::var_os("USERPROFILE"))
		.map(PathBuf::from)
}

/// The visible entries of `dir`, sorted by name. Dot files are skipped, as the
/// session's `show_hidden` default is off.
pub fn read_dir(dir: &Path) -> io::Result<Vec<Row>> {
	let mut rows = Vec::new();
	for entry in std::fs::read_dir(dir)? {
		// An entry that vanishes or cannot be read is left out, as a listing
		// that raced a delete would.
		let Ok(entry) = entry else { continue };
		let name = entry.file_name().to_string_lossy().into_owned();
		if name.starts_with('.') {
			continue;
		}
		let Ok(metadata) = entry.metadata() else {
			continue;
		};
		// `metadata` does not follow a symlink; a link to a folder is a folder
		// to open.
		let is_dir =
			metadata.is_dir() || (metadata.file_type().is_symlink() && entry.path().is_dir());
		let ext = if is_dir {
			None
		} else {
			Path::new(&name)
				.extension()
				.map(|ext| ext.to_string_lossy().into_owned())
		};
		let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
		rows.push(Row {
			id: id_for(&entry.path()),
			sd_path: SdPath::Physical {
				device_slug: DEVICE.into(),
				path: entry.path(),
			},
			kind: if is_dir {
				ContentKind::Unknown
			} else {
				kind_for(ext.as_deref())
			},
			name: name.into(),
			ext: ext.map(SharedString::from),
			is_dir,
			size: if is_dir { 0 } else { metadata.len() },
			modified: rfc3339(modified).into(),
			tags: Vec::new(),
		});
	}
	sort_rows(&mut rows, DirectorySortBy::Name);
	Ok(rows)
}

/// Sort rows the way the list's headers ask. Names compare without case;
/// time and size put the largest first. The daemon decides this in the app.
pub fn sort_rows(rows: &mut [Row], by: DirectorySortBy) {
	let name = |row: &Row| row.name.to_lowercase();
	match by {
		DirectorySortBy::Name => rows.sort_by_cached_key(name),
		DirectorySortBy::Size => {
			rows.sort_by_cached_key(|row| (std::cmp::Reverse(row.size), name(row)))
		}
		DirectorySortBy::Modified | DirectorySortBy::DateTaken => rows.sort_by_cached_key(|row| {
			(
				std::cmp::Reverse(super::format::parse_rfc3339(&row.modified)),
				name(row),
			)
		}),
		DirectorySortBy::Type => rows.sort_by_cached_key(|row| {
			(
				!row.is_dir,
				row.ext.as_deref().unwrap_or_default().to_lowercase(),
				name(row),
			)
		}),
	}
}

/// A stable id for a path, so a reload keeps its selection.
fn id_for(path: &Path) -> RowId {
	let mut high = DefaultHasher::new();
	path.hash(&mut high);
	let mut low = DefaultHasher::new();
	(path, 1u8).hash(&mut low);
	RowId::from_u128(u128::from(high.finish()) << 64 | u128::from(low.finish()))
}

/// A coarse content kind from the extension, enough to pick an icon.
fn kind_for(ext: Option<&str>) -> ContentKind {
	let Some(ext) = ext else {
		return ContentKind::Unknown;
	};
	match ext.to_lowercase().as_str() {
		"png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "tiff" | "bmp" | "svg" | "raw" => {
			ContentKind::Image
		}
		"mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" => ContentKind::Video,
		"mp3" | "wav" | "flac" | "aac" | "m4a" | "ogg" => ContentKind::Audio,
		"pdf" | "doc" | "docx" | "pages" | "rtf" => ContentKind::Document,
		"zip" | "tar" | "gz" | "tgz" | "7z" | "rar" | "dmg" => ContentKind::Archive,
		"rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "c" | "h" | "cpp" | "swift" | "sh"
		| "java" | "rb" => ContentKind::Code,
		"txt" | "md" | "log" => ContentKind::Text,
		"json" | "toml" | "yaml" | "yml" | "plist" | "ini" => ContentKind::Config,
		"db" | "sqlite" | "sqlite3" => ContentKind::Database,
		"xls" | "xlsx" | "csv" | "numbers" => ContentKind::Spreadsheet,
		"ppt" | "pptx" | "key" => ContentKind::Presentation,
		"app" | "exe" => ContentKind::Executable,
		_ => ContentKind::Unknown,
	}
}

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

	#[test]
	fn sorts_by_each_header() {
		let mut rows = fixture(60);
		sort_rows(&mut rows, DirectorySortBy::Size);
		assert!(rows.windows(2).all(|pair| pair[0].size >= pair[1].size));
		sort_rows(&mut rows, DirectorySortBy::Name);
		assert!(rows
			.windows(2)
			.all(|pair| pair[0].name.to_lowercase() <= pair[1].name.to_lowercase()));
		sort_rows(&mut rows, DirectorySortBy::Type);
		let folders = rows.iter().take_while(|row| row.is_dir).count();
		assert!(rows[folders..].iter().all(|row| !row.is_dir));
		sort_rows(&mut rows, DirectorySortBy::Modified);
		assert!(rows
			.windows(2)
			.all(|pair| pair[0].modified >= pair[1].modified));
	}

	#[test]
	fn reads_a_real_folder() {
		let dir = std::env::temp_dir().join(format!("sd-list-test-{}", std::process::id()));
		std::fs::create_dir_all(dir.join("Sub")).expect("mkdir");
		std::fs::write(dir.join("b.txt"), b"hello").expect("write");
		std::fs::write(dir.join("A.png"), b"x").expect("write");
		std::fs::write(dir.join(".hidden"), b"x").expect("write");
		let rows = read_dir(&dir).expect("lists");
		std::fs::remove_dir_all(&dir).expect("cleanup");

		let names: Vec<_> = rows.iter().map(|row| row.name.as_ref()).collect();
		assert_eq!(names, ["A.png", "b.txt", "Sub"]);
		assert_eq!(rows[0].kind, ContentKind::Image);
		assert_eq!(rows[1].size, 5);
		assert_eq!(rows[1].ext.as_deref(), Some("txt"));
		assert!(rows[2].is_dir);
		assert_eq!(rows[2].size, 0);
		assert!(rows[0].modified.ends_with('Z'));
	}

	#[test]
	fn ids_follow_the_path() {
		assert_eq!(id_for(Path::new("/a/b")), id_for(Path::new("/a/b")));
		assert_ne!(id_for(Path::new("/a/b")), id_for(Path::new("/a/c")));
	}
}
