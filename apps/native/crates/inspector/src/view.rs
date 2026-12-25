//! What the inspector draws: React's `Inspector/primitives/*` and the file,
//! multi and empty variants over the data in [`crate::content`].
//!
//! Sizes and colors are the ones `docs/native/ui-reference/inspector.md`
//! traces from React at `723724b`. The panel is the inset presentation (the
//! shell is inset): `bg-app` with a 1px `border-app-line` on its left.

use gpui::{
	div, img, px, relative, svg, AnyElement, App, Div, FontWeight, Hsla, InteractiveElement as _,
	IntoElement, ObjectFit, ParentElement as _, Stateful, StatefulInteractiveElement as _,
	Styled as _, StyledImage as _,
};

use sd_native_model::{Row, ThemeMode, Thumbs};
use sd_native_theme::{ActiveTheme as _, Assets, Theme};

use crate::content::{self, Body, InfoRow, Section, Summary, TagPill};

/// `SHELL_INSPECTOR_WIDTH = 280` (`contexts/ShellGeometryContext.tsx:5`).
pub const WIDTH: f32 = 280.0;

fn v_flex() -> Div {
	div().flex().flex_col()
}

fn weight_semibold() -> FontWeight {
	FontWeight::SEMIBOLD
}

/// The icon set follows the theme: the `_Light` art for a light app color.
fn theme_mode(theme: &Theme) -> ThemeMode {
	if theme.app.l > 0.5 {
		ThemeMode::Light
	} else {
		ThemeMode::Dark
	}
}

/// The panel's frame: width, background, left border, and the padding of the
/// content wrapper (`p-2.5 pb-2`, `Inspector.tsx:97`).
pub fn frame(theme: &Theme, content: impl IntoElement) -> Stateful<Div> {
	div()
		.id("inspector")
		.flex_none()
		.w(px(WIDTH))
		.h_full()
		.flex()
		.flex_col()
		.overflow_hidden()
		.bg(theme.app)
		.border_l(px(1.0))
		.border_color(theme.app_line)
		.text_color(theme.sidebar_ink)
		.text_size(theme.text_xs)
		.child(
			v_flex()
				.size_full()
				.px(px(10.0))
				.pt(px(10.0))
				.pb(px(8.0))
				.child(content),
		)
}

/// "Select an item to view details", centered (`Inspector.tsx:127-135`).
pub fn empty(theme: &Theme) -> AnyElement {
	div()
		.flex_1()
		.flex()
		.items_center()
		.justify_center()
		.text_size(theme.text_xs)
		.text_color(theme.sidebar_ink_dull)
		.child("Select an item to view details")
		.into_any_element()
}

/// A scrolling body (`no-scrollbar ... overflow-y-scroll pb-10`).
fn scroll(id: &'static str) -> Stateful<Div> {
	div()
		.id(id)
		.flex_1()
		.min_h_0()
		.overflow_y_scroll()
		.pb(px(40.0))
}

/// `Divider`: `h-px bg-sidebar-line/50 mx-2`.
fn divider(theme: &Theme) -> Div {
	div()
		.h(px(1.0))
		.mx(px(8.0))
		.bg(theme.sidebar_line.opacity(0.5))
}

/// `Section`: icon and title, then the body (`primitives/Section.tsx`).
fn section(theme: &Theme, data: &Section) -> Div {
	let header = div()
		.flex()
		.items_center()
		.gap(px(8.0))
		.px(px(8.0))
		.child(
			svg()
				.path(Assets::phosphor("bold", data.icon))
				.size(px(16.0))
				.flex_none()
				.text_color(theme.accent),
		)
		.child(
			div()
				.text_size(theme.text_xs)
				.font_weight(weight_semibold())
				.text_color(theme.sidebar_ink_faint)
				.child(data.title.to_uppercase()),
		);
	let body = match &data.body {
		Body::Rows(rows) => v_flex()
			.gap(px(8.0))
			.px(px(8.0))
			.children(rows.iter().map(|row| info_row(theme, row)))
			.into_any_element(),
		Body::Tags(tags) => div()
			.flex()
			.flex_wrap()
			.gap(px(6.0))
			.px(px(8.0))
			.children(tags.iter().map(|tag| tag_pill(theme, tag)))
			.into_any_element(),
	};
	v_flex().gap(px(12.0)).child(header).child(body)
}

/// `InfoRow`: label left and dull, value right and medium, truncating.
fn info_row(theme: &Theme, row: &InfoRow) -> Div {
	div()
		.flex()
		.justify_between()
		.items_start()
		.gap(px(12.0))
		.text_size(theme.text_xs)
		.child(
			div()
				.flex_none()
				.text_color(theme.sidebar_ink_dull)
				.child(row.label.clone()),
		)
		.child(
			div()
				.min_w_0()
				.text_color(theme.sidebar_ink)
				.font_weight(FontWeight::MEDIUM)
				.text_right()
				.truncate()
				.child(row.value.clone()),
		)
}

/// `Tag` at size sm: a pill in the tag's color at 12.5%, a 6px dot, the name.
fn tag_pill(theme: &Theme, tag: &TagPill) -> Div {
	let color: Hsla = gpui::rgb(tag.color).into();
	let mut pill = div()
		.flex()
		.items_center()
		.gap(px(6.0))
		.rounded_full()
		.px(px(8.0))
		.py(px(2.0))
		.bg(color.opacity(0.125))
		.text_size(theme.text_xs)
		.font_weight(FontWeight::MEDIUM)
		.text_color(color)
		.child(div().size(px(6.0)).flex_none().rounded_full().bg(color))
		.child(tag.name.clone());
	if let Some(count) = tag.partial {
		// On some of the files only: half opacity and the count, as
		// `MultiFileInspector.tsx:156-182` draws it.
		pill = pill
			.opacity(0.5)
			.child(div().text_size(theme.text_tiny).child(format!("({count})")));
	}
	pill
}

/// A row's thumbnail, or its kind icon until the thumbnail is there, in a
/// square of `edge`. The icon is drawn at `icon_scale` of it
/// (`File.Thumb` `iconScale`).
fn thumb(row: &Row, edge: f32, icon_scale: f32, cx: &App) -> Div {
	let theme = cx.theme();
	let provider = Thumbs::get(cx);
	let frame = div()
		.size(px(edge))
		.flex_none()
		.flex()
		.items_center()
		.justify_center();
	if !row.is_dir {
		if let Some(image) = provider
			.as_ref()
			.and_then(|provider| provider.thumb(row, (edge * 2.0) as u32))
		{
			return frame.child(
				img(image)
					.size_full()
					.object_fit(ObjectFit::Contain)
					.rounded(px(6.0)),
			);
		}
	}
	let path = if row.is_dir {
		Assets::kind("Folder").into()
	} else {
		provider.map_or_else(
			|| Assets::kind("Document").into(),
			|provider| provider.icon(row.kind, row.ext.as_deref(), theme_mode(theme)),
		)
	};
	frame.child(img(path).size(px(edge * icon_scale)))
}

/// The file variant: thumbnail, name and kind, then the Overview's sections
/// (`FileInspector.tsx:583-918`, rhythm `space-y-5`).
pub fn file(row: &Row, detail: Option<&sd_native_services::wire::File>, cx: &App) -> AnyElement {
	let theme = cx.theme();
	let header = content::file_header(row, detail);
	let sections = content::file_sections(row, detail);
	let mut body = v_flex()
		.gap(px(20.0))
		.child(
			// `File.Thumb` at 200 with `iconScale 0.6`, centered with `px-4`.
			div()
				.flex()
				.justify_center()
				.px(px(16.0))
				.child(thumb(row, 200.0, 0.6, cx)),
		)
		.child(
			v_flex()
				.items_center()
				.child(
					div()
						.max_w_full()
						.text_size(theme.text_sm)
						.font_weight(weight_semibold())
						.text_color(theme.sidebar_ink)
						.truncate()
						.child(header.name),
				)
				.child(
					div()
						.mt(px(4.0))
						.text_size(theme.text_xs)
						.text_color(theme.sidebar_ink_dull)
						.child(header.kind),
				),
		)
		.child(divider(theme));
	for data in &sections {
		body = body.child(section(theme, data));
	}
	scroll("inspector-file").child(body).into_any_element()
}

/// The multi variant: up to three stacked thumbnails, newest on top, the
/// count, then the summary (`MultiFileInspector.tsx:20-226`). React rotates
/// the lower two by -5° and 7°; gpui cannot rotate an image element, so they
/// stay square.
pub fn multi(rows: &[Row], cx: &App) -> AnyElement {
	let theme = cx.theme();
	let summary = Summary::of(rows);

	// The last three selected, newest first.
	let newest: Vec<&Row> = rows.iter().rev().take(3).collect();
	let stack = if let [only] = newest.as_slice() {
		thumb(only, 240.0, 0.6, cx).into_any_element()
	} else {
		// 76%, 80% and 84% of the box, the newest on top (z 30, 20, 10).
		const SCALES: [f32; 3] = [0.76, 0.80, 0.84];
		let mut layers = div().relative().size(px(240.0)).flex_none();
		for (index, row) in newest.iter().enumerate().rev() {
			layers = layers.child(
				div()
					.absolute()
					.inset_0()
					.flex()
					.items_center()
					.justify_center()
					.child(
						div()
							.w(relative(SCALES[index]))
							.h(relative(SCALES[index]))
							.flex()
							.items_center()
							.justify_center()
							.rounded_lg()
							.overflow_hidden()
							.bg(theme.sidebar_box)
							.shadow_md()
							.child(thumb(row, 180.0, 0.6, cx)),
					),
			);
		}
		layers.into_any_element()
	};

	let mut body = v_flex()
		.gap(px(20.0))
		.child(
			div()
				.flex()
				.justify_center()
				.px(px(8.0))
				.pb(px(16.0))
				.child(stack),
		)
		.child(
			div()
				.text_size(theme.text_lg)
				.font_weight(weight_semibold())
				.text_color(theme.sidebar_ink)
				.flex()
				.justify_center()
				.child(summary.title()),
		)
		.child(divider(theme));
	for data in &summary.sections() {
		body = body.child(section(theme, data));
	}
	scroll("inspector-multi").child(body).into_any_element()
}
