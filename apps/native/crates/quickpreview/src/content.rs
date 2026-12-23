//! Which viewer a row gets, and the text viewer's file read. React's `ContentRenderer.tsx`
//! picks by content kind; wave 1 has three: an image, a plain text view, and a large kind icon
//! with metadata for everything else (video, audio, PDF and folders are later work).

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use sd_native_model::Row;
use sd_native_services::wire::ContentKind;

/// The text viewer reads this much of a file: the first megabyte.
pub const TEXT_LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Viewer {
	Image,
	Text,
	/// The kind icon, name and metadata.
	Card,
}

/// Formats gpui's image loader decodes.
const IMAGE_EXTENSIONS: &[&str] = &[
	"png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico", "svg",
];

/// Extensions shown as text when the daemon has not typed the file as text, code or config.
const TEXT_EXTENSIONS: &[&str] = &[
	"txt", "md", "markdown", "log", "csv", "tsv", "json", "toml", "yaml", "yml", "xml", "ini",
	"cfg", "conf", "rs", "c", "h", "cpp", "hpp", "cc", "js", "jsx", "ts", "tsx", "py", "rb", "go",
	"java", "kt", "swift", "sh", "zsh", "bash", "css", "scss", "html", "htm", "sql", "lua", "php",
];

pub fn viewer_for(row: &Row) -> Viewer {
	if row.is_dir {
		return Viewer::Card;
	}
	let ext = row.ext.as_deref().map(str::to_ascii_lowercase);
	let ext = ext.as_deref();
	let listed = |list: &[&str]| ext.is_some_and(|ext| list.contains(&ext));
	match row.kind {
		// An image gpui cannot decode (HEIC, RAW) gets the card.
		ContentKind::Image => {
			if listed(IMAGE_EXTENSIONS) {
				Viewer::Image
			} else {
				Viewer::Card
			}
		}
		ContentKind::Text | ContentKind::Code | ContentKind::Config => Viewer::Text,
		ContentKind::Unknown | ContentKind::Binary | ContentKind::Document => {
			if listed(IMAGE_EXTENSIONS) {
				Viewer::Image
			} else if listed(TEXT_EXTENSIONS) {
				Viewer::Text
			} else {
				Viewer::Card
			}
		}
		_ => Viewer::Card,
	}
}

/// The first [`TEXT_LIMIT`] bytes of `path` as text, and whether the file is longer. Bytes that
/// are not UTF-8 become U+FFFD; so does a character cut off by the limit, which is dropped.
pub fn read_text_prefix(path: &Path) -> io::Result<(String, bool)> {
	let file = File::open(path)?;
	let mut bytes = Vec::new();
	// One byte past the limit tells whether the file goes on.
	file.take(TEXT_LIMIT + 1).read_to_end(&mut bytes)?;
	let truncated = bytes.len() as u64 > TEXT_LIMIT;
	if truncated {
		bytes.truncate(TEXT_LIMIT as usize);
	}
	let mut text = String::from_utf8_lossy(&bytes).into_owned();
	if truncated && text.ends_with('\u{FFFD}') {
		text.pop();
	}
	Ok((text, truncated))
}

/// The lines of `text`, with tabs widened to four spaces so a line draws as one run.
pub fn split_lines(text: &str) -> Vec<String> {
	text.lines()
		.map(|line| line.replace('\t', "    "))
		.collect()
}

/// The name of the official kind icon (`icons/kinds/<name>.webp`) for the card, when the
/// thumbs provider is not installed.
pub fn fallback_icon_name(row: &Row) -> &'static str {
	if row.is_dir {
		return "Folder";
	}
	match row.kind {
		ContentKind::Image => "Image",
		ContentKind::Video => "Video",
		ContentKind::Audio => "Audio",
		ContentKind::Archive => "Archive",
		ContentKind::Text | ContentKind::Code | ContentKind::Config => "Text",
		ContentKind::Database => "Database",
		ContentKind::Book => "Book",
		ContentKind::Mesh => "Mesh",
		ContentKind::Encrypted => "Encrypted",
		ContentKind::Key => "Key",
		ContentKind::Executable => "Executable",
		ContentKind::Package => "Package",
		_ => "Document",
	}
}

#[cfg(test)]
mod tests {
	use std::io::Write as _;

	use sd_native_services::memory::{file, local};
	use sd_native_services::wire::EntryKind;

	use super::*;

	fn row(name: &str, kind: EntryKind, content: ContentKind) -> Row {
		let mut row = Row::from(&file(&local("/demo"), name, kind));
		row.kind = content;
		row
	}

	#[test]
	fn picks_a_viewer_by_kind_then_extension() {
		let image = row("a.png", EntryKind::File, ContentKind::Image);
		assert_eq!(viewer_for(&image), Viewer::Image);
		let heic = row("a.heic", EntryKind::File, ContentKind::Image);
		assert_eq!(viewer_for(&heic), Viewer::Card);
		let text = row("a.txt", EntryKind::File, ContentKind::Text);
		assert_eq!(viewer_for(&text), Viewer::Text);
		let code = row("a.rs", EntryKind::File, ContentKind::Code);
		assert_eq!(viewer_for(&code), Viewer::Text);
		// Untyped files fall back on the extension.
		let untyped = row("notes.TXT", EntryKind::File, ContentKind::Unknown);
		assert_eq!(viewer_for(&untyped), Viewer::Text);
		let video = row("a.mp4", EntryKind::File, ContentKind::Video);
		assert_eq!(viewer_for(&video), Viewer::Card);
		let folder = row("Photos", EntryKind::Directory, ContentKind::Unknown);
		assert_eq!(viewer_for(&folder), Viewer::Card);
	}

	#[test]
	fn reads_a_small_file_whole() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("a.txt");
		std::fs::write(&path, "one\ntwo\n").unwrap();
		let (text, truncated) = read_text_prefix(&path).unwrap();
		assert_eq!(text, "one\ntwo\n");
		assert!(!truncated);
		assert_eq!(split_lines(&text), vec!["one", "two"]);
	}

	#[test]
	fn reads_only_the_first_megabyte() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("big.txt");
		let mut out = std::fs::File::create(&path).unwrap();
		out.write_all(&vec![b'x'; TEXT_LIMIT as usize + 10])
			.unwrap();
		let (text, truncated) = read_text_prefix(&path).unwrap();
		assert_eq!(text.len() as u64, TEXT_LIMIT);
		assert!(truncated);

		// Exactly the limit is not truncated.
		std::fs::write(&path, vec![b'x'; TEXT_LIMIT as usize]).unwrap();
		assert!(!read_text_prefix(&path).unwrap().1);
	}

	#[test]
	fn a_character_cut_by_the_limit_is_dropped() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("wide.txt");
		let mut bytes = vec![b'x'; TEXT_LIMIT as usize - 1];
		bytes.extend("é".as_bytes()); // two bytes, the second past the limit
		bytes.push(b'y');
		std::fs::write(&path, bytes).unwrap();
		let (text, truncated) = read_text_prefix(&path).unwrap();
		assert!(truncated);
		assert!(!text.contains('\u{FFFD}'));
		assert_eq!(text.len() as u64, TEXT_LIMIT - 1);
	}

	#[test]
	fn a_missing_file_is_an_error() {
		assert!(read_text_prefix(Path::new("/nonexistent/qp.txt")).is_err());
	}
}
