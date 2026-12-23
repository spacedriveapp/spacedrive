//! The sidebar's geometry, traced from the React sidebar. Every value names
//! the class it comes from and where; Tailwind lengths resolve at
//! `--spacing: 0.25rem` and a 16px root. Paths are under
//! `packages/interface/src/`.

use gpui::{px, Pixels};

/// One Tailwind v4.1 spacing step (`--spacing: 0.25rem`).
const fn spacing(steps: f32) -> Pixels {
	px(steps * 4.0)
}

/// `SHELL_SIDEBAR_WIDTH = 220` (`contexts/ShellGeometryContext.tsx:4`).
pub const SIDEBAR_WIDTH: Pixels = px(220.0);
/// The sidebar column's `p-2` (`components/Sidebar/index.tsx:351`).
pub const SIDEBAR_PADDING: Pixels = spacing(2.0);
/// The nav's `p-2.5` (`components/Sidebar/index.tsx:370`).
pub const NAV_PADDING: Pixels = spacing(2.5);
/// The nav's `pb-2` (`components/Sidebar/index.tsx:370`).
pub const NAV_PADDING_BOTTOM: Pixels = spacing(2.0);
/// The nav's `pt-[43px]` when the app draws under the system's title bar
/// (`components/Sidebar/index.tsx:371`, `platform === 'tauri'`).
pub const NAV_PADDING_TOP_UNDER_CHROME: Pixels = px(43.0);
/// The section list's `gap-4` (`components/Sidebar/index.tsx:386`). With no
/// library switcher above it, the list starts at the nav's top edge.
pub const SECTIONS_GAP: Pixels = spacing(4.0);
/// The section list's `pb-8` (`components/Sidebar/index.tsx:386`).
pub const SECTIONS_PADDING_BOTTOM: Pixels = spacing(8.0);
/// The footer's `pt-2` (`components/Sidebar/index.tsx:623`).
pub const FOOTER_PADDING_TOP: Pixels = spacing(2.0);
/// A section's `space-y-1` (`components/Sidebar/SidebarSection.tsx:24`).
pub const SECTION_GAP: Pixels = spacing(1.0);
/// A heading's `h-6` (`components/Sidebar/SidebarSection.tsx:26`).
pub const HEADING_HEIGHT: Pixels = spacing(6.0);
/// A heading's `gap-1` (`components/Sidebar/SidebarSection.tsx:26`).
pub const HEADING_GAP: Pixels = spacing(1.0);
/// A heading's `px-1`, outer and inner (`components/Sidebar/SidebarSection.tsx:26,33`).
pub const HEADING_PADDING_X: Pixels = spacing(1.0);
/// A heading's `text-[11px]` (`components/Sidebar/SidebarSection.tsx:33`).
pub const HEADING_TEXT: Pixels = px(11.0);
/// A collapsible heading's caret, `size={10}` (`components/Sidebar/SidebarSection.tsx:38`).
pub const HEADING_CARET: Pixels = px(10.0);
/// A section's rows, `space-y-0.5` (`components/Sidebar/SidebarSection.tsx:52`).
pub const ROW_GAP: Pixels = spacing(0.5);
/// A row's `h-8` (`components/Sidebar/SidebarItem.tsx:85`).
pub const ITEM_HEIGHT: Pixels = spacing(8.0);
/// A row's `gap-2` (`components/Sidebar/SidebarItem.tsx:85`).
pub const ITEM_GAP: Pixels = spacing(2.0);
/// A row's `px-2` (`components/Sidebar/SidebarItem.tsx:85`).
pub const ITEM_PADDING_X: Pixels = spacing(2.0);
/// A row's icon slot, `size-4` and `size={16}` (`components/Sidebar/SidebarItem.tsx:98,104`).
pub const ITEM_ICON: Pixels = spacing(4.0);
/// A row's image icon, `size-[18px]` (`components/Sidebar/index.tsx:465`).
pub const ITEM_ART: Pixels = px(18.0);
/// A row's trailing status glyph, `size={14}` in a 16px box
/// (`components/Sidebar/SidebarItem.tsx:110-118`).
pub const STATUS_GLYPH: Pixels = px(14.0);
/// An idle row's icon, `opacity-70` (`components/Sidebar/SidebarItem.tsx:99`).
pub const ITEM_ICON_IDLE_OPACITY: f32 = 0.7;
/// A disabled row, `opacity-40` (`components/Sidebar/SidebarItem.tsx:92`).
pub const ITEM_DISABLED_OPACITY: f32 = 0.4;
/// A tag row's dot, `TagDot size="md"`, `size-2` (`components/Tags/TagDot.tsx:28`).
pub const TAG_DOT: Pixels = spacing(2.0);
/// The footer buttons, `CircleButton size="lg"`: `h-9 w-9`
/// (`@spacedrive/primitives` 0.2.3, used at `components/Sidebar/index.tsx:625,658`).
pub const CIRCLE_BUTTON: Pixels = spacing(9.0);
/// `CircleButton`'s glyph, `size-[18px]`.
pub const CIRCLE_BUTTON_ICON: Pixels = px(18.0);

/// The tag color React falls back to (`TagDot`, reference R-SB-19).
pub const TAG_FALLBACK_COLOR: u32 = 0x3B82F6;

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn geometry_matches_react() {
		assert_eq!(SIDEBAR_WIDTH, px(220.0));
		assert_eq!(SIDEBAR_PADDING, px(8.0));
		assert_eq!(NAV_PADDING, px(10.0));
		assert_eq!(NAV_PADDING_BOTTOM, px(8.0));
		assert_eq!(SECTIONS_GAP, px(16.0));
		assert_eq!(SECTIONS_PADDING_BOTTOM, px(32.0));
		assert_eq!(SECTION_GAP, px(4.0));
		assert_eq!(HEADING_HEIGHT, px(24.0));
		assert_eq!(HEADING_GAP, px(4.0));
		assert_eq!(HEADING_PADDING_X, px(4.0));
		assert_eq!(ROW_GAP, px(2.0));
		assert_eq!(ITEM_HEIGHT, px(32.0));
		assert_eq!(ITEM_GAP, px(8.0));
		assert_eq!(ITEM_PADDING_X, px(8.0));
		assert_eq!(ITEM_ICON, px(16.0));
		assert_eq!(TAG_DOT, px(8.0));
		assert_eq!(CIRCLE_BUTTON, px(36.0));
	}
}
