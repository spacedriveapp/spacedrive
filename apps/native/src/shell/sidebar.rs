//! The sidebar, React's `Sidebar` in its flat (inset) presentation, as a
//! static skeleton: the library switcher, the destination rows, the section
//! headings and the footer buttons, with placeholder labels where React reads
//! the library. Nothing here is wired to data or navigation yet.
//!
//! Paths are under `packages/interface/src/`; geometry is in [`super::layout`].

use gpui::{
	div, img, svg, App, FontWeight, Hsla, IntoElement, ParentElement as _, SharedString,
	Styled as _,
};

use sd_native_theme::{ActiveTheme as _, Assets};

use super::layout::*;

/// A destination row.
struct Item {
	label: &'static str,
	mark: Mark,
	/// `aria-current="page"`: React marks the row whose route is open. The
	/// skeleton opens on Home, React's index route.
	active: bool,
}

/// What leads a row.
enum Mark {
	/// A bold Phosphor glyph, `<Icon size={16} weight="bold" />`
	/// (`components/Sidebar/SidebarItem.tsx:104`), by its kebab-case name.
	Glyph(&'static str),
	/// WebP art at `size-[18px]` (`components/Sidebar/index.tsx:465`).
	Art(&'static str),
	/// A `TagDot size="md"` (`components/Sidebar/index.tsx:564`).
	Dot,
}

const fn item(label: &'static str, glyph: &'static str) -> Item {
	Item {
		label,
		mark: Mark::Glyph(glyph),
		active: false,
	}
}

/// The untitled first section (`components/Sidebar/index.tsx:387-444`).
/// Photos is left out: React shows it only when a photo source exists.
const DESTINATIONS: [Item; 7] = [
	Item {
		label: "Home",
		mark: Mark::Glyph("house"),
		active: true,
	},
	item("Recents", "clock"),
	item("Screenshots", "camera"),
	item("Videos", "film-strip"),
	item("Storage", "hard-drives"),
	item("Protection", "shield-check"),
	item("Trash", "trash"),
];

pub fn render(cx: &App) -> impl IntoElement {
	let theme = cx.theme();
	// The nav clears the system's window buttons when the app draws under
	// them: `pt-[43px]` for `platform === 'tauri'` (`index.tsx:371`).
	let top = if sd_native_platform::chrome().transparent_titlebar {
		NAV_PADDING_TOP_UNDER_CHROME
	} else {
		NAV_PADDING
	};
	// `flex h-full flex-col p-2`, `width: SHELL_SIDEBAR_WIDTH` (`index.tsx:351-352`).
	div()
		.flex_none()
		.w(SIDEBAR_WIDTH)
		.h_full()
		.flex()
		.flex_col()
		.p(SIDEBAR_PADDING)
		.child(
			// `flex h-full flex-col overflow-hidden bg-sidebar` (`index.tsx:356-358`).
			div()
				.h_full()
				.flex()
				.flex_col()
				.overflow_hidden()
				.bg(theme.sidebar)
				.child(
					// `relative flex h-full flex-col p-2.5 pb-2` (`index.tsx:370`).
					div()
						.relative()
						.h_full()
						.flex()
						.flex_col()
						.px(NAV_PADDING)
						.pt(top)
						.pb(NAV_PADDING_BOTTOM)
						.child(library_switcher(cx))
						.child(sections(cx))
						.child(footer(cx)),
				),
		)
}

/// `SelectPill variant="sidebar" size="lg"` (`components/Sidebar/LibrarySwitcher.tsx:47-52`).
fn library_switcher(cx: &App) -> impl IntoElement {
	let theme = cx.theme();
	// `flex items-center gap-2 border font-medium`, `h-9 rounded-full px-3.5
	// text-sm`, `border-sidebar-line/30 bg-sidebar-box/20 text-sidebar-ink-dull`.
	div()
		.flex_none()
		.h(PILL_HEIGHT)
		.px(PILL_PADDING_X)
		.flex()
		.items_center()
		.gap(PILL_GAP)
		.rounded_full()
		.border_1()
		.border_color(theme.sidebar_line.opacity(0.3))
		.bg(theme.sidebar_box.opacity(0.2))
		.text_size(theme.text_sm)
		.font_weight(FontWeight::MEDIUM)
		.text_color(theme.sidebar_ink_dull)
		.child(
			// `flex flex-1 items-center gap-1.5 truncate text-left`.
			div()
				.flex_1()
				.min_w_0()
				.flex()
				.items_center()
				.gap(PILL_LABEL_GAP)
				.child(glyph("books", PILL_ICON, theme.accent))
				.child(div().min_w_0().flex_1().truncate().child("Library")),
		)
		// `CaretDown className="size-3 shrink-0" weight="bold"`.
		.child(glyph(
			"caret-down",
			ITEM_ICON * 0.75,
			theme.sidebar_ink_dull,
		))
}

/// `mt-4 flex min-h-0 grow flex-col gap-4 overflow-y-auto pb-8` (`index.tsx:386`).
fn sections(cx: &App) -> impl IntoElement {
	div()
		.mt(SECTIONS_MARGIN_TOP)
		.min_h_0()
		.flex_grow(1.0)
		.flex()
		.flex_col()
		.gap(SECTIONS_GAP)
		.overflow_hidden()
		.pb(SECTIONS_PADDING_BOTTOM)
		.child(section(None, false, DESTINATIONS.iter(), cx))
		.child(section(
			Some("Spaces"),
			true,
			[item("Space", "planet")].iter(),
			cx,
		))
		.child(section(
			Some("Places"),
			false,
			[
				Item {
					label: "Home",
					mark: Mark::Art("Home"),
					active: false,
				},
				Item {
					label: "Folder",
					mark: Mark::Art("Folder"),
					active: false,
				},
			]
			.iter(),
			cx,
		))
		.child(section(
			Some("Tags"),
			false,
			[Item {
				label: "Tag",
				mark: Mark::Dot,
				active: false,
			}]
			.iter(),
			cx,
		))
}

/// `SidebarSection` (`components/Sidebar/SidebarSection.tsx:24-53`).
fn section<'a>(
	title: Option<&'static str>,
	action: bool,
	items: impl Iterator<Item = &'a Item>,
	cx: &App,
) -> impl IntoElement {
	let theme = cx.theme();
	let rows = div()
		.flex()
		.flex_col()
		.gap(ROW_GAP)
		.children(items.map(|item| row(item, cx)));
	// `space-y-1`.
	div()
		.flex()
		.flex_col()
		.gap(SECTION_GAP)
		.children(title.map(|title| {
			// `flex h-6 items-center gap-1 px-1`, then `text-sidebar-ink-faint
			// flex min-w-0 flex-1 items-center gap-1.5 rounded px-1 text-[11px]
			// font-semibold uppercase tracking-wide`.
			div()
				.h(HEADING_HEIGHT)
				.px(HEADING_PADDING_X)
				.flex()
				.items_center()
				.gap(SECTION_GAP)
				.child(
					div()
						.flex_1()
						.min_w_0()
						.px(HEADING_PADDING_X)
						.truncate()
						.text_size(HEADING_TEXT)
						.font_weight(FontWeight::SEMIBOLD)
						.text_color(theme.sidebar_ink_faint)
						.child(SharedString::from(title.to_uppercase())),
				)
				// Spaces' "New workspace" button: `flex size-5 items-center
				// justify-center rounded`, `Plus size={12}`
				// (`components/Spaces/SpacesSection.tsx:96-98`).
				.children(action.then(|| {
					div()
						.size(ITEM_ICON * 1.25)
						.flex()
						.items_center()
						.justify_center()
						.child(glyph("plus", ITEM_ICON * 0.75, theme.sidebar_ink_faint))
				}))
		}))
		.child(rows)
}

/// `SidebarItem` (`components/Sidebar/SidebarItem.tsx:84-107`).
fn row(item: &Item, cx: &App) -> impl IntoElement {
	let theme = cx.theme();
	let (bg, ink) = if item.active {
		(theme.sidebar_selected, theme.sidebar_ink)
	} else {
		(gpui::transparent_black(), theme.sidebar_ink_dull)
	};
	let mark = match item.mark {
		Mark::Glyph(name) => glyph(name, ITEM_ICON, ink).into_any_element(),
		Mark::Art(name) => img(SharedString::from(Assets::kind(name)))
			.size(ITEM_ICON * 1.125)
			.flex_none()
			.into_any_element(),
		Mark::Dot => div()
			.size(TAG_DOT)
			.rounded_full()
			.bg(theme.accent)
			.into_any_element(),
	};
	// `flex size-4 shrink-0 items-center justify-center`, `opacity-70` idle.
	let slot = div()
		.flex_none()
		.size(ITEM_ICON)
		.flex()
		.items_center()
		.justify_center()
		.when_idle(!item.active)
		.child(mark);
	// `flex h-8 w-full min-w-0 items-center gap-2 rounded-lg px-2 text-sm font-medium`.
	div()
		.h(ITEM_HEIGHT)
		.w_full()
		.min_w_0()
		.px(ITEM_PADDING_X)
		.flex()
		.items_center()
		.gap(ITEM_GAP)
		.rounded(theme.radius_lg)
		.bg(bg)
		.text_size(theme.text_sm)
		.font_weight(FontWeight::MEDIUM)
		.text_color(ink)
		.child(slot)
		// `min-w-0 flex-1 truncate`.
		.child(div().min_w_0().flex_1().truncate().child(item.label))
}

/// The footer: Activity and Settings, `flex shrink-0 items-center
/// justify-between pt-2` (`index.tsx:623`).
fn footer(cx: &App) -> impl IntoElement {
	div()
		.flex_none()
		.pt(FOOTER_PADDING_TOP)
		.flex()
		.items_center()
		.justify_between()
		.child(circle_button("list-bullets", cx))
		.child(circle_button("gear-six", cx))
}

/// `CircleButton size="lg"`, default variant: `flex items-center
/// justify-center border border-app-line/50 rounded-full h-9 w-9
/// bg-app-overlay/80 text-sidebar-ink-dull` (`@spacedrive/primitives` 0.2.3).
fn circle_button(name: &'static str, cx: &App) -> impl IntoElement {
	let theme = cx.theme();
	div()
		.size(CIRCLE_BUTTON)
		.flex()
		.items_center()
		.justify_center()
		.rounded_full()
		.border_1()
		.border_color(theme.app_line.opacity(0.5))
		.bg(theme.app_overlay.opacity(0.8))
		.child(glyph(name, CIRCLE_BUTTON_ICON, theme.sidebar_ink_dull))
}

/// A bold Phosphor glyph. The theme crate's `Icon` list carries the regular
/// weight only, and this card does not edit that crate, so the shell names
/// the bold files directly.
fn glyph(name: &str, size: gpui::Pixels, color: Hsla) -> impl IntoElement {
	svg()
		.path(SharedString::from(Assets::phosphor("bold", name)))
		.flex_none()
		.size(size)
		.text_color(color)
}

trait Idle: gpui::Styled + Sized {
	/// An idle row's icon, `opacity-70`.
	fn when_idle(self, idle: bool) -> Self {
		if idle {
			self.opacity(ITEM_ICON_IDLE_OPACITY)
		} else {
			self
		}
	}
}

impl<T: gpui::Styled> Idle for T {}

#[cfg(test)]
mod tests {
	use gpui::AssetSource as _;

	use super::*;

	#[test]
	fn destinations_follow_react() {
		let labels: Vec<_> = DESTINATIONS.iter().map(|item| item.label).collect();
		assert_eq!(
			labels,
			[
				"Home",
				"Recents",
				"Screenshots",
				"Videos",
				"Storage",
				"Protection",
				"Trash"
			]
		);
		assert_eq!(DESTINATIONS.iter().filter(|item| item.active).count(), 1);
	}

	#[test]
	fn every_glyph_and_art_is_bundled() {
		let glyphs = DESTINATIONS
			.iter()
			.filter_map(|item| match item.mark {
				Mark::Glyph(name) => Some(name),
				_ => None,
			})
			.chain([
				"books",
				"caret-down",
				"planet",
				"plus",
				"list-bullets",
				"gear-six",
			]);
		for name in glyphs {
			let path = Assets::phosphor("bold", name);
			assert!(
				Assets.load(&path).unwrap().is_some(),
				"{path} is not bundled"
			);
		}
		for name in ["Home", "Folder"] {
			let path = Assets::kind(name);
			assert!(
				Assets.load(&path).unwrap().is_some(),
				"{path} is not bundled"
			);
		}
	}
}
