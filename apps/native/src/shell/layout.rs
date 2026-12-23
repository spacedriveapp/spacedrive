//! The shell's geometry, traced from the React shell. Every value names the
//! class it comes from and where; Tailwind lengths resolve through
//! Tailwind v4.1 `theme.css` (`--spacing: 0.25rem`, `--radius-2xl: 1rem`) at
//! a 16px root, and the `@spacedrive/tokens` 0.2.3 `theme.css` where it
//! overrides them (`--radius-lg: 8px`).
//!
//! Paths are under `packages/interface/src/`.

use gpui::{px, Pixels};

/// One Tailwind v4.1 spacing step, `--spacing: 0.25rem` (`theme.css:277`).
const fn spacing(steps: f32) -> Pixels {
	px(steps * 4.0)
}

/// `SHELL_SIDEBAR_WIDTH = 220` (`contexts/ShellGeometryContext.tsx:4`).
pub const SIDEBAR_WIDTH: Pixels = px(220.0);
/// `SHELL_TOOLBAR_HEIGHT = 48` (`contexts/ShellGeometryContext.tsx:6`), the
/// top bar's `h-12` (`TopBar/TopBar.tsx:35`) and the content's `pt-12`
/// (`ShellLayout.tsx:187`).
pub const TOOLBAR_HEIGHT: Pixels = px(48.0);
/// The top bar's `px-3` (`TopBar/TopBar.tsx:44`).
pub const TOOLBAR_PADDING_X: Pixels = spacing(3.0);
/// The top bar's `gap-3` (`TopBar/TopBar.tsx:44`).
pub const TOOLBAR_GAP: Pixels = spacing(3.0);

/// The workspace's `my-[10px] mr-[10px]` (`ShellLayout.tsx:145`).
pub const WORKSPACE_INSET: Pixels = px(10.0);
/// The workspace's `rounded-2xl`, `--radius-2xl: 1rem` (`ShellLayout.tsx:145`).
pub const WORKSPACE_RADIUS: Pixels = px(16.0);
/// The workspace's `border`, 1px (`ShellLayout.tsx:145`).
pub const WORKSPACE_BORDER: Pixels = px(1.0);

/// The sidebar column's `p-2` (`components/Sidebar/index.tsx:351`).
pub const SIDEBAR_PADDING: Pixels = spacing(2.0);
/// The nav's `p-2.5` (`components/Sidebar/index.tsx:370`).
pub const NAV_PADDING: Pixels = spacing(2.5);
/// The nav's `pb-2` (`components/Sidebar/index.tsx:370`).
pub const NAV_PADDING_BOTTOM: Pixels = spacing(2.0);
/// The nav's `pt-[43px]` when the app draws under the system's title bar
/// (`components/Sidebar/index.tsx:371`, `platform === 'tauri'`).
pub const NAV_PADDING_TOP_UNDER_CHROME: Pixels = px(43.0);
/// The section list's `mt-4` (`components/Sidebar/index.tsx:386`).
pub const SECTIONS_MARGIN_TOP: Pixels = spacing(4.0);
/// The section list's `gap-4` (`components/Sidebar/index.tsx:386`).
pub const SECTIONS_GAP: Pixels = spacing(4.0);
/// The section list's `pb-8` (`components/Sidebar/index.tsx:386`).
pub const SECTIONS_PADDING_BOTTOM: Pixels = spacing(8.0);
/// The footer's `pt-2` (`components/Sidebar/index.tsx:623`).
pub const FOOTER_PADDING_TOP: Pixels = spacing(2.0);

/// A section's `space-y-1` (`components/Sidebar/SidebarSection.tsx:24`).
pub const SECTION_GAP: Pixels = spacing(1.0);
/// A heading's `h-6` (`components/Sidebar/SidebarSection.tsx:26`).
pub const HEADING_HEIGHT: Pixels = spacing(6.0);
/// A heading's `px-1`, outer and inner (`components/Sidebar/SidebarSection.tsx:26,33`).
pub const HEADING_PADDING_X: Pixels = spacing(1.0);
/// A heading's `text-[11px]` (`components/Sidebar/SidebarSection.tsx:33`).
pub const HEADING_TEXT: Pixels = px(11.0);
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
/// An idle row's icon, `opacity-70` (`components/Sidebar/SidebarItem.tsx:99`).
pub const ITEM_ICON_IDLE_OPACITY: f32 = 0.7;
/// A tag row's dot, `TagDot size="md"`, `size-2` (`components/Tags/TagDot.tsx:28`).
pub const TAG_DOT: Pixels = spacing(2.0);

/// The library switcher, `SelectPill size="lg"`: `h-9`
/// (`@spacedrive/primitives` 0.2.3 `SelectPill`, used at `components/Sidebar/LibrarySwitcher.tsx:47`).
pub const PILL_HEIGHT: Pixels = spacing(9.0);
/// `SelectPill size="lg"`: `px-3.5`.
pub const PILL_PADDING_X: Pixels = spacing(3.5);
/// `SelectPill`: `gap-2`.
pub const PILL_GAP: Pixels = spacing(2.0);
/// `SelectPill`'s label span: `gap-1.5`.
pub const PILL_LABEL_GAP: Pixels = spacing(1.5);
/// The library glyph, `size={16}` (`components/Sidebar/LibrarySwitcher.tsx:48`).
pub const PILL_ICON: Pixels = px(16.0);

/// The footer buttons, `CircleButton size="lg"`: `h-9 w-9`
/// (`@spacedrive/primitives` 0.2.3, used at `components/Sidebar/index.tsx:625,658`).
pub const CIRCLE_BUTTON: Pixels = spacing(9.0);
/// `CircleButton`'s glyph, `size-[18px]`.
pub const CIRCLE_BUTTON_ICON: Pixels = px(18.0);

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn shell_geometry_matches_react() {
		assert_eq!(SIDEBAR_WIDTH, px(220.0));
		assert_eq!(TOOLBAR_HEIGHT, px(48.0));
		assert_eq!(TOOLBAR_PADDING_X, px(12.0));
		assert_eq!(TOOLBAR_GAP, px(12.0));
		assert_eq!(WORKSPACE_INSET, px(10.0));
		assert_eq!(WORKSPACE_RADIUS, px(16.0));
		assert_eq!(WORKSPACE_BORDER, px(1.0));
	}

	#[test]
	fn sidebar_geometry_matches_react() {
		assert_eq!(SIDEBAR_PADDING, px(8.0));
		assert_eq!(NAV_PADDING, px(10.0));
		assert_eq!(NAV_PADDING_BOTTOM, px(8.0));
		assert_eq!(NAV_PADDING_TOP_UNDER_CHROME, px(43.0));
		assert_eq!(SECTIONS_MARGIN_TOP, px(16.0));
		assert_eq!(SECTIONS_GAP, px(16.0));
		assert_eq!(SECTIONS_PADDING_BOTTOM, px(32.0));
		assert_eq!(FOOTER_PADDING_TOP, px(8.0));
		assert_eq!(SECTION_GAP, px(4.0));
		assert_eq!(HEADING_HEIGHT, px(24.0));
		assert_eq!(HEADING_PADDING_X, px(4.0));
		assert_eq!(HEADING_TEXT, px(11.0));
		assert_eq!(ROW_GAP, px(2.0));
		assert_eq!(ITEM_HEIGHT, px(32.0));
		assert_eq!(ITEM_GAP, px(8.0));
		assert_eq!(ITEM_PADDING_X, px(8.0));
		assert_eq!(ITEM_ICON, px(16.0));
		assert_eq!(ITEM_ICON_IDLE_OPACITY, 0.7);
		assert_eq!(TAG_DOT, px(8.0));
		assert_eq!(PILL_HEIGHT, px(36.0));
		assert_eq!(PILL_PADDING_X, px(14.0));
		assert_eq!(PILL_GAP, px(8.0));
		assert_eq!(PILL_LABEL_GAP, px(6.0));
		assert_eq!(PILL_ICON, px(16.0));
		assert_eq!(CIRCLE_BUTTON, px(36.0));
		assert_eq!(CIRCLE_BUTTON_ICON, px(18.0));
	}

	#[test]
	fn the_sidebar_and_its_padding_fit_the_column() {
		// The nav's content box: 220 less the column's p-2 and the nav's p-2.5 on both sides.
		let content = SIDEBAR_WIDTH - (SIDEBAR_PADDING + NAV_PADDING) * 2.0;
		assert_eq!(content, px(184.0));
	}
}
