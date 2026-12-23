//! What the list's cells say. React's `formatBytes` and `formatRelativeTime`
//! (`routes/explorer/utils.ts:7-30@723724b`) and the Size and Type accessors
//! (`views/ListView/useTable.tsx:49-63@723724b`).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sd_native_model::Row;

/// The em dash React shows for an empty Size or Type.
pub const DASH: &str = "\u{2014}";

/// `formatBytes`: base 1024, rounded to a whole number, `B` to `TB`.
pub fn format_bytes(bytes: u64) -> String {
	if bytes == 0 {
		return "0 B".into();
	}
	const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
	let mut index = 0;
	let mut value = bytes as f64;
	// `Math.floor(Math.log(n) / Math.log(1024))`, without float log error at
	// exact powers.
	while value >= 1024.0 && index < UNITS.len() - 1 {
		value /= 1024.0;
		index += 1;
	}
	// JavaScript's `Math.round` rounds halves up.
	format!("{} {}", (value + 0.5).floor() as u64, UNITS[index])
}

/// The Size cell: the literal dash when the size is 0.
pub fn size_cell(row: &Row) -> String {
	if row.size > 0 {
		format_bytes(row.size)
	} else {
		DASH.into()
	}
}

/// The Type cell: the upper-cased extension (or a dash) for files, `Folder`
/// otherwise.
pub fn type_cell(row: &Row) -> String {
	if row.is_dir {
		return "Folder".into();
	}
	match row.ext.as_deref() {
		Some(ext) if !ext.is_empty() => ext.to_uppercase(),
		_ => DASH.into(),
	}
}

/// The Modified cell: `formatRelativeTime` of the row's RFC 3339 text.
pub fn modified_cell(row: &Row, now: SystemTime) -> String {
	match parse_rfc3339(&row.modified) {
		Some(at) => relative_time(at, now),
		None => String::new(),
	}
}

/// `formatRelativeTime`: `Just now`, `Nm ago`, `Nh ago`, `Nd ago` up to a week,
/// then the date as `M/D/YYYY` (en-US `toLocaleDateString`, in UTC).
pub fn relative_time(at: i64, now: SystemTime) -> String {
	let now = match now.duration_since(UNIX_EPOCH) {
		Ok(since) => since.as_secs() as i64,
		Err(before) => -(before.duration().as_secs() as i64),
	};
	let seconds = now - at;
	let minutes = seconds.div_euclid(60);
	let hours = minutes.div_euclid(60);
	let days = hours.div_euclid(24);
	if days > 7 {
		let (year, month, day) = civil_from_days(at.div_euclid(86_400));
		format!("{month}/{day}/{year}")
	} else if days > 0 {
		format!("{days}d ago")
	} else if hours > 0 {
		format!("{hours}h ago")
	} else if minutes > 0 {
		format!("{minutes}m ago")
	} else {
		"Just now".into()
	}
}

/// Seconds since the Unix epoch for `YYYY-MM-DDTHH:MM:SS[.fraction](Z|±HH:MM)`.
pub fn parse_rfc3339(text: &str) -> Option<i64> {
	let bytes = text.as_bytes();
	let number = |from: usize, to: usize| -> Option<i64> {
		let digits = bytes.get(from..to)?;
		if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
			return None;
		}
		digits
			.iter()
			.try_fold(0i64, |acc, digit| Some(acc * 10 + i64::from(digit - b'0')))
	};
	let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
	if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
		return None;
	}
	if !matches!(bytes.get(10), Some(b'T' | b't' | b' ')) {
		return None;
	}
	let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
	if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
		return None;
	}
	let mut rest = 19;
	if bytes.get(rest) == Some(&b'.') {
		rest += 1;
		while bytes.get(rest).is_some_and(u8::is_ascii_digit) {
			rest += 1;
		}
	}
	let offset = match bytes.get(rest)? {
		b'Z' | b'z' if rest + 1 == bytes.len() => 0,
		sign @ (b'+' | b'-') if rest + 6 == bytes.len() && bytes.get(rest + 3) == Some(&b':') => {
			let seconds = number(rest + 1, rest + 3)? * 3600 + number(rest + 4, rest + 6)? * 60;
			if *sign == b'-' {
				-seconds
			} else {
				seconds
			}
		}
		_ => return None,
	};
	let days = days_from_civil(year, month, day);
	Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// `YYYY-MM-DDTHH:MM:SSZ` for a system time, as the daemon writes them.
pub fn rfc3339(at: SystemTime) -> String {
	let seconds = at
		.duration_since(UNIX_EPOCH)
		.unwrap_or(Duration::ZERO)
		.as_secs() as i64;
	let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
	let in_day = seconds.rem_euclid(86_400);
	format!(
		"{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
		in_day / 3600,
		in_day % 3600 / 60,
		in_day % 60
	)
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
	let year = if month <= 2 { year - 1 } else { year };
	let era = year.div_euclid(400);
	let year_of_era = year - era * 400;
	let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
	let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
	era * 146_097 + day_of_era - 719_468
}

/// The inverse of [`days_from_civil`]: `(year, month, day)`.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
	let days = days + 719_468;
	let era = days.div_euclid(146_097);
	let day_of_era = days - era * 146_097;
	let year_of_era =
		(day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
	let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
	let month_index = (5 * day_of_year + 2) / 153;
	let day = day_of_year - (153 * month_index + 2) / 5 + 1;
	let month = if month_index < 10 {
		month_index + 3
	} else {
		month_index - 9
	};
	let year = year_of_era + era * 400 + i64::from(month <= 2);
	(year, month, day)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn at(text: &str) -> i64 {
		parse_rfc3339(text).expect(text)
	}

	fn now(text: &str) -> SystemTime {
		UNIX_EPOCH + Duration::from_secs(at(text) as u64)
	}

	#[test]
	fn bytes_are_base_1024_and_rounded() {
		assert_eq!(format_bytes(0), "0 B");
		assert_eq!(format_bytes(1), "1 B");
		assert_eq!(format_bytes(1023), "1023 B");
		assert_eq!(format_bytes(1024), "1 KB");
		assert_eq!(format_bytes(1536), "2 KB");
		assert_eq!(format_bytes(1024 * 1024), "1 MB");
		assert_eq!(format_bytes(5 * 1024 * 1024 * 1024), "5 GB");
		assert_eq!(format_bytes(3 * 1024u64.pow(4)), "3 TB");
		// Past a terabyte React indexes off the end; the list stays in TB.
		assert_eq!(format_bytes(2048 * 1024u64.pow(4)), "2048 TB");
	}

	#[test]
	fn parses_rfc3339_with_offsets_and_fractions() {
		assert_eq!(at("1970-01-01T00:00:00Z"), 0);
		assert_eq!(at("2026-12-04T00:00:00Z"), 1_796_342_400);
		assert_eq!(at("2026-12-04T00:00:00.123456Z"), 1_796_342_400);
		assert_eq!(at("2026-12-04T02:00:00+02:00"), 1_796_342_400);
		assert_eq!(at("2026-12-03T22:30:00-01:30"), 1_796_342_400);
		assert_eq!(parse_rfc3339("yesterday"), None);
		assert_eq!(parse_rfc3339("2026-13-04T00:00:00Z"), None);
		assert_eq!(parse_rfc3339("2026-12-04T00:00:00"), None);
	}

	#[test]
	fn rfc3339_round_trips() {
		for text in [
			"1970-01-01T00:00:00Z",
			"2024-02-29T23:59:59Z",
			"2026-12-04T10:20:30Z",
		] {
			let seconds = at(text);
			assert_eq!(
				rfc3339(UNIX_EPOCH + Duration::from_secs(seconds as u64)),
				text
			);
		}
	}

	#[test]
	fn relative_time_steps_like_react() {
		let reference = now("2026-12-04T12:00:00Z");
		let say = |text: &str| relative_time(at(text), reference);
		assert_eq!(say("2026-12-04T11:59:30Z"), "Just now");
		assert_eq!(say("2026-12-04T11:59:00Z"), "1m ago");
		assert_eq!(say("2026-12-04T11:01:00Z"), "59m ago");
		assert_eq!(say("2026-12-04T10:00:00Z"), "2h ago");
		assert_eq!(say("2026-12-03T10:00:00Z"), "1d ago");
		assert_eq!(say("2026-11-27T12:00:00Z"), "7d ago");
		assert_eq!(say("2026-11-26T12:00:00Z"), "11/26/2026");
		// A time in the future is "Just now", as in React.
		assert_eq!(say("2026-12-05T12:00:00Z"), "Just now");
	}

	#[test]
	fn size_and_type_cells() {
		use gpui::SharedString;
		use sd_native_model::RowId;
		use sd_native_services::wire::{ContentKind, SdPath};

		let mut row = Row {
			id: RowId::from_u128(1),
			sd_path: SdPath::Physical {
				device_slug: "laptop".into(),
				path: "/a.txt".into(),
			},
			name: "a.txt".into(),
			ext: Some(SharedString::from("txt")),
			kind: ContentKind::Text,
			is_dir: false,
			size: 0,
			modified: "2026-12-04T00:00:00Z".into(),
			tags: Vec::new(),
		};
		assert_eq!(size_cell(&row), DASH);
		assert_eq!(type_cell(&row), "TXT");
		row.size = 2048;
		assert_eq!(size_cell(&row), "2 KB");
		row.ext = None;
		assert_eq!(type_cell(&row), DASH);
		row.is_dir = true;
		assert_eq!(type_cell(&row), "Folder");
		assert_eq!(modified_cell(&row, now("2026-12-04T01:00:00Z")), "1h ago");
		row.modified = "garbage".into();
		assert_eq!(modified_cell(&row, UNIX_EPOCH), "");
	}
}
