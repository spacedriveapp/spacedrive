//! One grid cell's card, React's `FileCard` over `File`, `Thumb`, `Title` and
//! `Metadata` (`views/GridView/FileCard.tsx:183-316@723724b`): the thumb box,
//! the name pill, the size line and the tag dots, top to bottom. Visual only;
//! the grid puts the click handlers on the cell around it.

use std::sync::Arc;

use gpui::{
	div, img, prelude::FluentBuilder as _, px, rgb, AnyView, App, Div, FontWeight, Hsla,
	ImageSource, IntoElement, ObjectFit, ParentElement as _, RenderImage, RenderOnce, Rgba,
	SharedString, Styled as _, StyledImage as _, Window,
};

use sd_native_model::Row;
use sd_native_services::wire::Tag;
use sd_native_theme::ActiveTheme as _;

use super::layout::{GridLayout, NAME_LINE, SIZE_LINE};

/// `TagDot`'s color when a tag has none (`components/Tags/TagDot.tsx`).
const DEFAULT_TAG_COLOR: u32 = 0x3B82F6;

#[derive(IntoElement)]
pub struct FileCard {
	row: Row,
	layout: GridLayout,
	selected: bool,
	focused: bool,
	show_file_size: bool,
	icon: SharedString,
	thumb: Option<Arc<RenderImage>>,
	/// The inline rename field, drawn in place of the name pill (SD-123).
	editor: Option<AnyView>,
}

impl FileCard {
	/// A card drawing `icon` (an asset path) until a thumbnail is given.
	pub fn new(row: &Row, layout: GridLayout, icon: SharedString) -> Self {
		FileCard {
			row: row.clone(),
			layout,
			selected: false,
			focused: false,
			show_file_size: true,
			icon,
			thumb: None,
			editor: None,
		}
	}

	/// Draw `editor` in place of the name pill while renaming.
	pub fn editor(mut self, editor: Option<AnyView>) -> Self {
		self.editor = editor;
		self
	}

	pub fn selected(mut self, selected: bool) -> Self {
		self.selected = selected;
		self
	}

	/// The keyboard focus. React passes it and draws nothing for it
	/// (G-GRID-5), so neither does this; the state is kept so the fix is a
	/// style change here alone.
	pub fn focused(mut self, focused: bool) -> Self {
		self.focused = focused;
		self
	}

	pub fn show_file_size(mut self, show: bool) -> Self {
		self.show_file_size = show;
		self
	}

	pub fn thumb(mut self, thumb: Option<Arc<RenderImage>>) -> Self {
		self.thumb = thumb;
		self
	}
}

impl RenderOnce for FileCard {
	fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
		let theme = cx.theme();
		let FileCard {
			row,
			layout,
			selected,
			focused: _,
			show_file_size,
			icon,
			thumb,
			editor,
		} = self;
		let source: ImageSource = match thumb {
			Some(thumb) => thumb.into(),
			None => icon.into(),
		};
		// `File`: `flex flex-col items-center gap-2 p-1 rounded-lg`.
		div()
			.flex()
			.flex_col()
			.items_center()
			.gap(px(8.0))
			.p(px(4.0))
			.max_w_full()
			.rounded(theme.radius_lg)
			.child(
				// The thumb box, `p-2 rounded-lg`, `app-box` when selected.
				div()
					.p(px(8.0))
					.rounded(theme.radius_lg)
					.when(selected, |thumb_box| thumb_box.bg(theme.app_box))
					.child(
						img(source)
							.size(px(layout.thumb_size()))
							.object_fit(ObjectFit::Contain),
					),
			)
			.child(
				div()
					.w_full()
					.flex()
					.flex_col()
					.items_center()
					.when_some(editor.clone(), |labels, editor| {
						labels.child(div().max_w_full().child(editor))
					})
					.when(editor.is_none(), |labels| {
						labels.child(
							// The name pill, `text-sm truncate px-2 py-0.5
							// rounded-md`, accent with white text when selected.
							div()
								.max_w_full()
								.px(px(8.0))
								.py(px(2.0))
								.rounded(theme.radius_md)
								.text_size(theme.text_sm)
								.line_height(px(NAME_LINE - 4.0))
								.truncate()
								.map(|pill| {
									if selected {
										pill.bg(theme.accent).text_color(theme.white)
									} else {
										pill.text_color(theme.ink)
									}
								})
								.child(row.name.clone()),
						)
					})
					.when(show_file_size && row.size > 0, |labels| {
						labels.child(
							div()
								.mt(px(2.0))
								.text_size(theme.text_xs)
								.line_height(px(SIZE_LINE - 2.0))
								.text_color(theme.ink_dull)
								.child(format_bytes(row.size)),
						)
					})
					.when(!row.tags.is_empty(), |labels| {
						labels.child(tag_dots(&row.tags, theme.ink_faint))
					}),
			)
	}
}

/// Up to three 6px dots, then `+N` (R-GRID-7). React's tooltip listing every
/// tag name is not drawn yet.
fn tag_dots(tags: &[Tag], faint: Hsla) -> Div {
	div()
		.flex()
		.items_center()
		.gap(px(4.0))
		.mt(px(4.0))
		.children(
			tags.iter()
				.take(3)
				.map(|tag| div().size(px(6.0)).rounded_full().bg(tag_color(tag))),
		)
		.when(tags.len() > 3, |dots| {
			dots.child(
				div()
					.text_size(px(10.0))
					.font_weight(FontWeight::MEDIUM)
					.text_color(faint)
					.child(format!("+{}", tags.len() - 3)),
			)
		})
}

fn tag_color(tag: &Tag) -> Hsla {
	tag.color
		.as_deref()
		.and_then(|color| Rgba::try_from(color).ok())
		.unwrap_or(rgb(DEFAULT_TAG_COLOR))
		.into()
}

/// React's `formatBytes` (`routes/explorer/utils.ts:7-16@723724b`): powers of
/// 1024, rounded to a whole number. React runs out of units past TB; this
/// stays on TB.
pub fn format_bytes(bytes: u64) -> String {
	const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
	if bytes == 0 {
		return "0 B".into();
	}
	let bytes = bytes as f64;
	let unit = ((bytes.ln() / 1024f64.ln()).floor() as usize).min(UNITS.len() - 1);
	let value = (bytes / 1024f64.powi(unit as i32)).round();
	format!("{value} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn bytes_format_as_react_does() {
		assert_eq!(format_bytes(0), "0 B");
		assert_eq!(format_bytes(1), "1 B");
		assert_eq!(format_bytes(1023), "1023 B");
		assert_eq!(format_bytes(1024), "1 KB");
		assert_eq!(format_bytes(1536), "2 KB");
		assert_eq!(format_bytes(1_500_000), "1 MB");
		assert_eq!(format_bytes(5 * 1024 * 1024 * 1024), "5 GB");
		assert_eq!(format_bytes(3 << 50), "3072 TB");
	}

	#[test]
	fn tags_fall_back_to_blue() {
		let tag = |color: Option<&str>| Tag {
			id: Default::default(),
			path: String::new(),
			name: "t".into(),
			color: color.map(Into::into),
			icon: None,
		};
		let blue: Hsla = rgb(DEFAULT_TAG_COLOR).into();
		assert_eq!(tag_color(&tag(None)), blue);
		assert_eq!(tag_color(&tag(Some("not a color"))), blue);
		let red: Hsla = rgb(0xFF0000).into();
		assert_eq!(tag_color(&tag(Some("#FF0000"))), red);
	}
}
