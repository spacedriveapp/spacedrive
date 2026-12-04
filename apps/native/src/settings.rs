//! # Settings
//!
//! The settings pages, one line each. Navigation, search and deep links all
//! read this list, so a page that is not here does not exist. A surface adds
//! its page by adding its line and the page's view in its own folder.

use sd_native_theme::Icon;

/// A settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
	/// Stable and `[a-z-]`: deep links and saved state name a page by it.
	pub id: &'static str,
	pub title: &'static str,
	pub icon: Icon,
}

#[rustfmt::skip]
pub const PAGES: &[Page] = &[
	Page { id: "general", title: "General", icon: Icon::GearSix },
];

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn page_ids_are_unique_and_link_safe() {
		for (index, page) in PAGES.iter().enumerate() {
			assert!(
				!page.id.is_empty() && page.id.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
				"page id {:?} is not [a-z-]",
				page.id
			);
			assert!(
				PAGES[..index].iter().all(|other| other.id != page.id),
				"page id {:?} is used twice",
				page.id
			);
		}
	}
}
