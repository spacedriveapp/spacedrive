//! When typed text becomes a search, React's rule (`search.md` R-SRCH-2,
//! `ExplorerView.tsx:117-128`): under two characters clears the query at
//! once, anything longer applies after 300 ms without typing.

use std::time::Duration;

use gpui::SharedString;

/// The shortest text that searches.
pub const MIN_CHARS: usize = 2;

/// How long typing must pause before the query applies.
pub const DEBOUNCE: Duration = Duration::from_millis(300);

/// The query `text` stands for, or none when it is too short to search.
pub fn effective(text: &str) -> Option<SharedString> {
	let trimmed = text.trim();
	(trimmed.chars().count() >= MIN_CHARS).then(|| SharedString::from(trimmed.to_owned()))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn two_characters_search() {
		assert_eq!(effective(""), None);
		assert_eq!(effective("a"), None);
		assert_eq!(effective(" a "), None);
		assert_eq!(effective("ab").as_deref(), Some("ab"));
		assert_eq!(effective("  cat ").as_deref(), Some("cat"));
	}

	#[test]
	fn counts_characters_not_bytes() {
		assert_eq!(effective("é"), None);
		assert_eq!(effective("日本").as_deref(), Some("日本"));
	}
}
