//! Which top bar items fit, React's `useOverflowCalculation`
//! (`packages/interface/src/TopBar/useOverflowCalculation.ts`). High priority
//! items are always kept; the rest are kept in order while they fit, and the
//! first that does not fit starts the overflow. Overflowed items are dropped
//! for now: React lists them in a menu, which waits for the menu layer (W1-8).

/// `GAP = 8` (`useOverflowCalculation.ts:4`).
pub const GAP: f32 = 8.0;
/// `OVERFLOW_BUTTON_WIDTH = 44` (`useOverflowCalculation.ts:5`).
pub const OVERFLOW_BUTTON_WIDTH: f32 = 44.0;
/// `SAFETY_MARGIN = 60` (`useOverflowCalculation.ts:23`).
pub const SAFETY_MARGIN: f32 = 60.0;
/// The bar's `px-3` on both sides (`useOverflowCalculation.ts:63`).
pub const PADDING: f32 = 24.0;
/// The `gap-3` between the three sections (`useOverflowCalculation.ts:64`).
pub const SECTION_GAPS: f32 = 24.0;
/// Each side may use this share of the room (`useOverflowCalculation.ts:84`).
pub const SIDE_SHARE: f32 = 0.45;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
	High,
	Normal,
	Low,
}

/// One item and the room it takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Item {
	pub id: &'static str,
	pub width: f32,
	pub priority: Priority,
}

/// The room one side of a bar `bar_width` wide may use.
pub fn side_width(bar_width: f32) -> f32 {
	(bar_width - PADDING - SECTION_GAPS).max(0.0) * SIDE_SHARE
}

/// The ids of the items that stay, in the order given. `available` is the
/// room for one side.
pub fn visible(items: &[Item], available: f32) -> Vec<&'static str> {
	let mut keep: Vec<&'static str> = Vec::new();
	let mut used = 0.0;
	for item in items.iter().filter(|item| item.priority == Priority::High) {
		keep.push(item.id);
		used += item.width + GAP;
	}

	// React sorts by priority first, so normal items are tried before low.
	let mut overflowing = false;
	for rank in [Priority::Normal, Priority::Low] {
		for item in items.iter().filter(|item| item.priority == rank) {
			let width = item.width + GAP;
			let reserved = if overflowing {
				OVERFLOW_BUTTON_WIDTH
			} else {
				0.0
			};
			if used + width + reserved + SAFETY_MARGIN <= available {
				keep.push(item.id);
				used += width;
			} else {
				overflowing = true;
			}
		}
	}

	items
		.iter()
		.map(|item| item.id)
		.filter(|id| keep.contains(id))
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn item(id: &'static str, width: f32, priority: Priority) -> Item {
		Item {
			id,
			width,
			priority,
		}
	}

	fn right() -> Vec<Item> {
		vec![
			item("search", 32.0, Priority::High),
			item("view", 32.0, Priority::Normal),
			item("sort", 100.0, Priority::Low),
			item("inspector", 32.0, Priority::High),
		]
	}

	#[test]
	fn everything_fits_when_wide() {
		let ids = visible(&right(), side_width(1280.0));
		assert_eq!(ids, ["search", "view", "sort", "inspector"]);
	}

	#[test]
	fn low_priority_goes_first_when_narrow() {
		// 860 wide: 0.45 * 812 = 365 of room; the sort button no longer fits.
		let ids = visible(&right(), side_width(560.0));
		assert_eq!(ids, ["search", "view", "inspector"]);
	}

	#[test]
	fn high_priority_stays_however_narrow() {
		let ids = visible(&right(), side_width(300.0));
		assert_eq!(ids, ["search", "inspector"]);
		assert_eq!(visible(&right(), 0.0), ["search", "inspector"]);
	}

	#[test]
	fn a_dropped_item_reserves_room_for_the_overflow_button() {
		let items = [
			item("a", 10.0, Priority::High),
			item("b", 100.0, Priority::Normal),
			item("c", 10.0, Priority::Low),
		];
		// a uses 18. b needs 18 + 108 + 60 = 186, over 150: dropped. After a
		// drop c must also leave room for the overflow button: 18 + 18 + 44 +
		// 60 = 140, which fits 150 but not 130.
		assert_eq!(visible(&items, 150.0), ["a", "c"]);
		assert_eq!(visible(&items, 130.0), ["a"]);
	}
}
