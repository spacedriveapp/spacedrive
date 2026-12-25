//! Text for the inspector's rows, as React writes it
//! (`routes/explorer/utils.ts`, `Inspector/variants/FileInspector.tsx`). Pure
//! functions over wire values, so a test can pin each rule.

use sd_native_services::wire::{ContentKind, EntryKind};

/// `formatBytes`: base 1024, whole numbers (`utils.ts:7-16`).
pub fn format_bytes(bytes: u64) -> String {
	if bytes == 0 {
		return "0 B".into();
	}
	const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
	let mut index = 0;
	let mut scaled = bytes as f64;
	while scaled >= 1024.0 && index < UNITS.len() - 1 {
		scaled /= 1024.0;
		index += 1;
	}
	format!("{} {}", scaled.round() as u64, UNITS[index])
}

/// A date and time read out of RFC 3339 text, as written, with no zone
/// conversion: the daemon writes UTC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Stamp {
	pub year: u32,
	pub month: u32,
	pub day: u32,
	pub hour: u32,
	pub minute: u32,
	pub second: u32,
}

impl Stamp {
	/// Reads `2026-01-19T14:30:05Z` and its variants (a space for the `T`,
	/// fractions, offsets). `None` when the text is not a date.
	pub fn parse(text: &str) -> Option<Stamp> {
		let number = |range: std::ops::Range<usize>| -> Option<u32> {
			let digits = text.get(range)?;
			if digits.bytes().all(|b| b.is_ascii_digit()) {
				digits.parse().ok()
			} else {
				None
			}
		};
		let stamp = Stamp {
			year: number(0..4)?,
			month: number(5..7)?,
			day: number(8..10)?,
			hour: number(11..13).unwrap_or(0),
			minute: number(14..16).unwrap_or(0),
			second: number(17..19).unwrap_or(0),
		};
		let bytes = text.as_bytes();
		let separators = bytes.get(4) == Some(&b'-') && bytes.get(7) == Some(&b'-');
		((1..=12).contains(&stamp.month) && (1..=31).contains(&stamp.day) && separators)
			.then_some(stamp)
	}

	fn month_name(&self) -> &'static str {
		const MONTHS: [&str; 12] = [
			"Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
		];
		MONTHS[(self.month as usize).saturating_sub(1).min(11)]
	}

	/// `toLocaleDateString('en-US', {month:'short', day:'numeric',
	/// year:'numeric'})`: `Jan 19, 2026`.
	pub fn short_date(&self) -> String {
		format!("{} {}, {}", self.month_name(), self.day, self.year)
	}

	/// The same with the time, 12 hour: `Jan 19, 2026, 02:30 PM`.
	pub fn short_date_time(&self) -> String {
		let (hour, meridiem) = match self.hour {
			0 => (12, "AM"),
			1..=11 => (self.hour, "AM"),
			12 => (12, "PM"),
			_ => (self.hour - 12, "PM"),
		};
		format!(
			"{}, {hour:02}:{:02} {meridiem}",
			self.short_date(),
			self.minute
		)
	}

	/// `toLocaleDateString()` in `en-US`: `1/19/2026`.
	pub fn numeric_date(&self) -> String {
		format!("{}/{}/{}", self.month, self.day, self.year)
	}
}

/// A date row's text: `Jan 19, 2026`, or the text itself when it is no date.
pub fn date_text(text: &str) -> String {
	Stamp::parse(text).map_or_else(|| text.to_string(), |stamp| stamp.short_date())
}

/// A taken-at row's text: date and time.
pub fn date_time_text(text: &str) -> String {
	Stamp::parse(text).map_or_else(|| text.to_string(), |stamp| stamp.short_date_time())
}

/// Modified over many files: `earliest - latest`, or one date when they fall
/// on the same day (`MultiFileInspector.tsx:194-218`).
pub fn date_range(stamps: &[Stamp]) -> Option<String> {
	let first = stamps.iter().min()?.numeric_date();
	let last = stamps.iter().max()?.numeric_date();
	Some(if first == last {
		first
	} else {
		format!("{first} - {last}")
	})
}

/// `m:ss` (`FileInspector.tsx` duration rows).
pub fn duration(seconds: f64) -> String {
	let total = seconds.max(0.0).round() as u64;
	format!("{}:{:02}", total / 60, total % 60)
}

/// `12.34567° N, 98.76543° W`: five decimals and a hemisphere letter
/// (`FileInspector.tsx:535-540`).
pub fn coordinates(latitude: f64, longitude: f64) -> String {
	let lat = if latitude >= 0.0 { 'N' } else { 'S' };
	let lon = if longitude >= 0.0 { 'E' } else { 'W' };
	format!(
		"{:.5}\u{b0} {lat}, {:.5}\u{b0} {lon}",
		latitude.abs(),
		longitude.abs()
	)
}

/// The daemon's name for a content kind (`snake_case`), which React shows in
/// lowercase as the built-in kind label.
pub fn kind_name(kind: ContentKind) -> String {
	let mut name = String::new();
	for (index, c) in format!("{kind:?}").chars().enumerate() {
		if c.is_uppercase() {
			if index > 0 {
				name.push('_');
			}
			name.extend(c.to_lowercase());
		} else {
			name.push(c);
		}
	}
	name
}

/// The kind label under the name (`FileInspector.tsx:574-581`): the kind when
/// it is known, else the extension for a file, else what the entry is.
pub fn kind_label(kind: ContentKind, entry: Option<EntryKind>, extension: Option<&str>) -> String {
	if kind != ContentKind::Unknown {
		return kind_name(kind);
	}
	match entry {
		Some(EntryKind::Directory) => "Directory".into(),
		Some(EntryKind::Symlink) => "Symlink".into(),
		_ => extension
			.filter(|ext| !ext.is_empty())
			.map_or_else(|| "File".into(), str::to_string),
	}
}

/// The first letter in capitals, for the multi inspector's Types rows.
pub fn capitalized(text: &str) -> String {
	let mut chars = text.chars();
	chars
		.next()
		.map(|first| first.to_uppercase().chain(chars).collect())
		.unwrap_or_default()
}

/// A tag's color as `0xRRGGBB`: `tag.color || '#3B82F6'` (`TagDot.tsx:4-6`).
pub fn tag_color(color: Option<&str>) -> u32 {
	const DEFAULT: u32 = 0x3B82F6;
	let Some(color) = color else {
		return DEFAULT;
	};
	let hex = color.trim().trim_start_matches('#');
	if hex.len() != 6 {
		return DEFAULT;
	}
	u32::from_str_radix(hex, 16).unwrap_or(DEFAULT)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn bytes_are_base_1024_and_whole() {
		assert_eq!(format_bytes(0), "0 B");
		assert_eq!(format_bytes(512), "512 B");
		assert_eq!(format_bytes(1024), "1 KB");
		assert_eq!(format_bytes(1536), "2 KB");
		assert_eq!(format_bytes(3 * 1024 * 1024), "3 MB");
		assert_eq!(format_bytes(5 * 1024 * 1024 * 1024), "5 GB");
	}

	#[test]
	fn dates_read_rfc_3339() {
		let stamp = Stamp::parse("2026-01-19T14:30:05.123Z").expect("a date");
		assert_eq!(stamp.short_date(), "Jan 19, 2026");
		assert_eq!(stamp.short_date_time(), "Jan 19, 2026, 02:30 PM");
		assert_eq!(stamp.numeric_date(), "1/19/2026");
		let midnight = Stamp::parse("2026-12-03 00:05:00+00:00").expect("a date");
		assert_eq!(midnight.short_date_time(), "Dec 3, 2026, 12:05 AM");
		assert_eq!(Stamp::parse("2026-01-19").expect("a date").hour, 0);
		assert_eq!(Stamp::parse("yesterday"), None);
		assert_eq!(Stamp::parse("2026-13-01T00:00:00Z"), None);
		assert_eq!(date_text("yesterday"), "yesterday");
		// A multibyte character where a digit belongs is no date, and no panic.
		assert_eq!(Stamp::parse("20\u{e9}6-01-19"), None);
	}

	#[test]
	fn a_range_is_one_date_when_the_days_match() {
		let a = Stamp::parse("2026-01-19T01:00:00Z").unwrap();
		let b = Stamp::parse("2026-01-19T23:00:00Z").unwrap();
		let c = Stamp::parse("2026-03-02T00:00:00Z").unwrap();
		assert_eq!(date_range(&[a, b]).as_deref(), Some("1/19/2026"));
		assert_eq!(
			date_range(&[c, a, b]).as_deref(),
			Some("1/19/2026 - 3/2/2026")
		);
		assert_eq!(date_range(&[]), None);
	}

	#[test]
	fn durations_and_places() {
		assert_eq!(duration(0.0), "0:00");
		assert_eq!(duration(75.4), "1:15");
		assert_eq!(duration(3600.0), "60:00");
		assert_eq!(
			coordinates(12.345_678, -98.765_432),
			"12.34568\u{b0} N, 98.76543\u{b0} W"
		);
		assert_eq!(
			coordinates(-33.5, 151.25),
			"33.50000\u{b0} S, 151.25000\u{b0} E"
		);
	}

	#[test]
	fn kind_labels_follow_react() {
		assert_eq!(kind_name(ContentKind::Image), "image");
		assert_eq!(kind_name(ContentKind::ModelEntry), "model_entry");
		let unknown = ContentKind::Unknown;
		assert_eq!(kind_label(ContentKind::Video, None, Some("mp4")), "video");
		assert_eq!(
			kind_label(unknown, Some(EntryKind::Directory), None),
			"Directory"
		);
		assert_eq!(
			kind_label(unknown, Some(EntryKind::Symlink), None),
			"Symlink"
		);
		assert_eq!(
			kind_label(unknown, Some(EntryKind::File), Some("xyz")),
			"xyz"
		);
		assert_eq!(kind_label(unknown, Some(EntryKind::File), None), "File");
		assert_eq!(capitalized("image"), "Image");
		assert_eq!(capitalized(""), "");
	}

	#[test]
	fn tag_colors_fall_back_to_blue() {
		assert_eq!(tag_color(Some("#FF8800")), 0xFF8800);
		assert_eq!(tag_color(Some("ff8800")), 0xFF8800);
		assert_eq!(tag_color(None), 0x3B82F6);
		assert_eq!(tag_color(Some("red")), 0x3B82F6);
		assert_eq!(tag_color(Some("#GGGGGG")), 0x3B82F6);
	}
}
