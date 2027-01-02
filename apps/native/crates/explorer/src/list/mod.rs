//! The list view, React's `views/ListView/{ListView,TableRow,useTable}.tsx`
//! (`packages/interface/src/routes/explorer/`, pinned at `723724b`) and
//! `docs/native/ui-reference/explorer-list.md`.
//!
//! A 32px header over a `uniform_list` of 36px rows. Name, Size, Modified and
//! Type; a header click sorts, the boundary on the left of Size, Modified and
//! Type resizes, and the Name column fills the window (the LIST-2 verdict
//! on G-LIST-2). Clicks go through [`sd_native_model::Selection`]; the view
//! reports what the pane must do (sort, open, a context menu) as
//! [`ListEvent`]s and implements [`ViewGeometry`] through [`ListGeometry`].

pub mod columns;
pub mod format;
pub mod layout;
pub mod local;
#[cfg(feature = "preview")]
pub mod scenes;
pub mod select;

use gpui::prelude::*;
use gpui::{
	div, img, px, transparent_black, uniform_list, AnyView, App, ClickEvent, Context, Entity,
	EventEmitter, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
	SharedString, UniformListScrollHandle, Window,
};
use std::ops::Range;

use sd_native_model::{Row, RowId, RowSource, Selection, ThemeMode, Thumbs};
use sd_native_services::wire::{DirectorySortBy, Tag};
use sd_native_theme::{ActiveTheme as _, Assets, Icon, Theme};
use sd_native_ui::{clock, Glyph};

pub use columns::{Column, Columns};
pub use layout::ListGeometry;

use columns::{HEADER_HEIGHT, NAME_MIN_WIDTH, ROW_HEIGHT, TABLE_PADDING_X};

/// What the list asks of the pane around it.
#[derive(Clone, Debug, PartialEq)]
pub enum ListEvent {
	/// A header click: sort by this. Not sent for the column already sorted
	/// by; React has no direction toggle (`ListView.tsx:148-163@723724b`).
	Sort(DirectorySortBy),
	/// A double-click on a row: open a folder, or open a file.
	Open(RowId),
	/// A right-click, after the row was selected if it was not: show the file
	/// menu for the selection, or the empty-space menu when `row` is none.
	ContextMenu {
		row: Option<RowId>,
		position: Point<Pixels>,
	},
}

/// A column resize in progress.
struct ColumnDrag {
	column: Column,
	start_x: Pixels,
	start_width: Pixels,
}

pub struct ListView<S: RowSource> {
	source: Entity<S>,
	selection: Entity<Selection>,
	columns: Columns,
	sort: DirectorySortBy,
	scroll: UniformListScrollHandle,
	drag: Option<ColumnDrag>,
	/// The inline rename field and the row it edits (W1-12, SD-123).
	name_editor: Option<(RowId, AnyView)>,
}

impl<S: RowSource> EventEmitter<ListEvent> for ListView<S> {}

impl<S: RowSource> ListView<S> {
	/// A list over `source`. The source is an entity, so the list redraws
	/// when the source notifies; whoever changes the source calls
	/// `cx.notify()` after.
	pub fn new(source: Entity<S>, selection: Entity<Selection>, cx: &mut Context<Self>) -> Self {
		cx.observe(&selection, |_, _, cx| cx.notify()).detach();
		cx.observe(&source, |_, _, cx| cx.notify()).detach();
		ListView {
			source,
			selection,
			columns: Columns::default(),
			sort: DirectorySortBy::Name,
			scroll: UniformListScrollHandle::new(),
			drag: None,
			name_editor: None,
		}
	}

	/// Draw another source's rows, keeping the columns.
	pub fn set_source(&mut self, source: Entity<S>, cx: &mut Context<Self>) {
		cx.observe(&source, |_, _, cx| cx.notify()).detach();
		self.source = source;
		cx.notify();
	}

	/// Draw `editor` in place of row `row`'s name, or no editor.
	pub fn set_name_editor(&mut self, editor: Option<(RowId, AnyView)>, cx: &mut Context<Self>) {
		self.name_editor = editor;
		cx.notify();
	}

	/// Scroll back to the first row, as a folder change does.
	pub fn scroll_to_top(&self) {
		self.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
	}

	/// Where the rows scroll.
	pub fn scroll_handle(&self) -> UniformListScrollHandle {
		self.scroll.clone()
	}

	/// The sort the header shows.
	pub fn set_sort(&mut self, sort: DirectorySortBy, cx: &mut Context<Self>) {
		if self.sort != sort {
			self.sort = sort;
			cx.notify();
		}
	}

	pub fn sort(&self) -> DirectorySortBy {
		self.sort
	}

	pub fn columns(&self) -> &Columns {
		&self.columns
	}

	/// Where the rows sit, for keyboard navigation and the marquee.
	pub fn geometry(&self, cx: &App) -> ListGeometry {
		ListGeometry::new(self.source.read(cx).len(), self.scroll.clone())
	}

	fn row_clicked(&mut self, index: usize, event: &ClickEvent, cx: &mut Context<Self>) {
		if !event.standard_click() {
			return;
		}
		let Some(id) = self.source.read(cx).row(index).map(|row| row.id) else {
			return;
		};
		if event.click_count() >= 2 {
			cx.emit(ListEvent::Open(id));
			return;
		}
		let source = self.source.clone();
		let mods = select::ClickMods::from(event.modifiers());
		self.selection.update(cx, |selection, cx| {
			select::click(selection, source.read(cx), index, mods);
			cx.notify();
		});
	}

	fn row_context(&mut self, index: usize, event: &MouseDownEvent, cx: &mut Context<Self>) {
		let source = self.source.clone();
		self.selection.update(cx, |selection, cx| {
			select::context_click(selection, source.read(cx), index);
			cx.notify();
		});
		cx.emit(ListEvent::ContextMenu {
			row: self.source.read(cx).row(index).map(|row| row.id),
			position: event.position,
		});
	}

	fn header_clicked(&mut self, column: Column, cx: &mut Context<Self>) {
		if self.sort != column.sort() {
			cx.emit(ListEvent::Sort(column.sort()));
		}
	}

	fn drag_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
		let Some(drag) = &self.drag else { return };
		if !event.dragging() {
			self.drag = None;
			cx.notify();
			return;
		}
		let width = Columns::dragged_width(
			drag.start_width,
			event.position.x - drag.start_x,
			drag.column,
		);
		let column = drag.column;
		self.columns.set_width(column, width);
		cx.notify();
	}

	fn drag_ended(&mut self, cx: &mut Context<Self>) {
		if self.drag.take().is_some() {
			cx.notify();
		}
	}

	fn render_rows(
		&mut self,
		range: Range<usize>,
		_window: &mut Window,
		cx: &Context<Self>,
	) -> Vec<gpui::AnyElement> {
		let theme = cx.theme();
		let mode = mode_of(theme);
		let thumbs = Thumbs::get(cx);
		let now = clock::now();
		let selection = self.selection.read(cx);
		let source = self.source.read(cx);
		// A paged source loads what the view shows.
		source.request(range.clone());
		let mut rows = Vec::with_capacity(range.len());
		for index in range {
			// A row the source has not loaded yet draws as a placeholder.
			let Some(row) = source.row(index) else {
				rows.push(placeholder_row(index, theme).into_any_element());
				continue;
			};
			let selected = selection.contains(row.id);
			let (previous, next) = if selected {
				select::neighbors_selected(selection, source, index)
			} else {
				(false, false)
			};
			let icon = icon_path(row, thumbs.as_deref(), mode);
			let cells = Cells {
				size: format::size_cell(row).into(),
				modified: format::modified_cell(row, now).into(),
				kind: format::type_cell(row).into(),
			};
			rows.push(
				render_row(
					index,
					row,
					RowState {
						selected,
						previous,
						next,
					},
					icon,
					cells,
					&self.columns,
					self.name_editor
						.as_ref()
						.filter(|(id, _)| *id == row.id)
						.map(|(_, editor)| editor.clone()),
					theme,
					cx,
				)
				.into_any_element(),
			);
		}
		rows
	}

	fn render_header(&self, cx: &Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		let sorted = Column::sorted_by(self.sort);
		let dragging = self.drag.as_ref().map(|drag| drag.column);
		div()
			.flex()
			.flex_none()
			.items_center()
			.h(HEADER_HEIGHT)
			.w_full()
			.px(TABLE_PADDING_X)
			.border_b_1()
			.border_color(theme.app_line)
			.bg(theme.app.opacity(0.9))
			.children(Column::ALL.into_iter().map(|column| {
				let is_sorted = sorted == Some(column);
				let color = if is_sorted { theme.ink } else { theme.ink_dull };
				let ink = theme.ink;
				let mut cell = div()
					.id(SharedString::from(format!(
						"list-header-{}",
						column.label()
					)))
					.relative()
					.flex()
					.items_center()
					.gap_1()
					.h_full()
					.px_2()
					.overflow_hidden()
					.text_size(theme.text_xs)
					.font_weight(gpui::FontWeight::MEDIUM)
					.text_color(color)
					.cursor_pointer()
					.hover(move |style| style.text_color(ink))
					.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
						this.header_clicked(column, cx)
					}))
					.child(column.label())
					.when(is_sorted, |cell| {
						cell.child(
							Glyph::new(Icon::CaretDown)
								.size(px(12.0))
								.color(theme.ink_faint),
						)
					});
				cell = if column.resizable() {
					cell.w(self.columns.width(column))
						.flex_none()
						.child(self.resize_handle(column, dragging == Some(column), cx))
				} else {
					cell.flex_1().min_w(NAME_MIN_WIDTH)
				};
				cell
			}))
	}

	/// `absolute h-4 w-1 -translate-y-1/2 cursor-col-resize rounded-full`,
	/// transparent, `hover:bg-ink-faint/50`, accent while resizing
	/// (`ListView.tsx:217-232@723724b`), on the column's left boundary.
	fn resize_handle(&self, column: Column, active: bool, cx: &Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		let hover = theme.ink_faint.opacity(0.5);
		div()
			.id(SharedString::from(format!(
				"list-resize-{}",
				column.label()
			)))
			.absolute()
			.left(px(-2.0))
			.top((HEADER_HEIGHT - px(16.0)) / 2.0)
			.w(px(4.0))
			.h(px(16.0))
			.rounded_full()
			.cursor_col_resize()
			.bg(if active {
				theme.accent
			} else {
				transparent_black()
			})
			.hover(move |style| style.bg(hover))
			.on_mouse_down(
				MouseButton::Left,
				cx.listener(move |this, event: &MouseDownEvent, _, cx| {
					this.drag = Some(ColumnDrag {
						column,
						start_x: event.position.x,
						start_width: this.columns.width(column),
					});
					cx.stop_propagation();
					cx.notify();
				}),
			)
	}
}

impl<S: RowSource> Render for ListView<S> {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		let len = self.source.read(cx).len();
		div()
			.id("list-view")
			.flex()
			.flex_col()
			.size_full()
			.min_h_0()
			.overflow_hidden()
			.bg(theme.app)
			.text_color(theme.ink)
			.text_size(theme.text_sm)
			.on_mouse_move(
				cx.listener(|this, event: &MouseMoveEvent, _, cx| this.drag_moved(event, cx)),
			)
			.on_mouse_up(
				MouseButton::Left,
				cx.listener(|this, _: &MouseUpEvent, _, cx| this.drag_ended(cx)),
			)
			.on_mouse_up_out(
				MouseButton::Left,
				cx.listener(|this, _: &MouseUpEvent, _, cx| this.drag_ended(cx)),
			)
			.child(self.render_header(cx))
			.child(
				uniform_list(
					"list-rows",
					len,
					cx.processor(|this, range: Range<usize>, window, cx| {
						this.render_rows(range, window, cx)
					}),
				)
				.track_scroll(&self.scroll)
				.flex_1()
				.min_h_0(),
			)
			.on_mouse_down(
				MouseButton::Right,
				cx.listener(|_, event: &MouseDownEvent, _, cx| {
					// A row stops its own right-click; this one is the empty
					// space (`ListView.tsx:94-100@723724b`).
					cx.emit(ListEvent::ContextMenu {
						row: None,
						position: event.position,
					});
				}),
			)
	}
}

/// How a row's selection joins its neighbors'.
#[derive(Clone, Copy)]
struct RowState {
	selected: bool,
	previous: bool,
	next: bool,
}

/// The text cells after the name.
struct Cells {
	size: SharedString,
	modified: SharedString,
	kind: SharedString,
}

/// A row that has not loaded: a faint bar where the row will be.
fn placeholder_row(index: usize, theme: &Theme) -> impl IntoElement {
	div()
		.id(("list-placeholder", index))
		.flex_none()
		.w_full()
		.h(ROW_HEIGHT)
		.px(TABLE_PADDING_X)
		.py(px(6.0))
		.child(
			div()
				.size_full()
				.rounded(px(6.0))
				.bg(theme.app_dark_box.opacity(0.5)),
		)
}

/// Folders draw the folder icon; everything else asks the provider, and draws
/// the document icon until one is installed.
fn icon_path(
	row: &Row,
	thumbs: Option<&dyn sd_native_model::ThumbProvider>,
	mode: ThemeMode,
) -> SharedString {
	if row.is_dir {
		return Assets::kind("Folder").into();
	}
	match thumbs {
		Some(provider) => provider.icon(row.kind, row.ext.as_deref(), mode),
		None => Assets::kind("Document").into(),
	}
}

#[allow(clippy::too_many_arguments)]
fn render_row<S: RowSource>(
	index: usize,
	row: &Row,
	state: RowState,
	icon: SharedString,
	cells: Cells,
	columns: &Columns,
	editor: Option<AnyView>,
	theme: &Theme,
	cx: &Context<ListView<S>>,
) -> impl IntoElement {
	let RowState {
		selected,
		previous,
		next,
	} = state;

	// `absolute inset-0 rounded-md border`, inset 16px each side, then
	// `border-accent bg-accent/10` when selected, and squared where it joins
	// the row above or below (`TableRow.tsx:128-155@723724b`).
	let mut background = div()
		.absolute()
		.top_0()
		.bottom_0()
		.left(TABLE_PADDING_X)
		.right(TABLE_PADDING_X)
		.rounded(px(6.0))
		.border_1()
		.border_color(transparent_black());
	if selected {
		background = background
			.border_color(theme.accent)
			.bg(theme.accent.opacity(0.1));
		if previous {
			background = background.rounded_t_none().border_t_0().child(
				// `absolute inset-x-3 top-0 h-px bg-accent/20`.
				div()
					.absolute()
					.top_0()
					.left(px(12.0))
					.right(px(12.0))
					.h(px(1.0))
					.bg(theme.accent.opacity(0.2)),
			);
		}
		if next {
			background = background.rounded_b_none().border_b_0();
		}
	}

	let cell = |text: SharedString, width: Pixels| {
		div()
			.flex()
			.flex_none()
			.items_center()
			.h_full()
			.w(width)
			.px_2()
			.overflow_hidden()
			.text_color(theme.ink_dull)
			.child(div().truncate().child(text))
	};

	div()
		.id(("list-row", index))
		.relative()
		.flex_none()
		.w_full()
		.h(ROW_HEIGHT)
		.on_click(
			cx.listener(move |this, event: &ClickEvent, _, cx| this.row_clicked(index, event, cx)),
		)
		.on_mouse_down(
			MouseButton::Right,
			cx.listener(move |this, event: &MouseDownEvent, _, cx| {
				this.row_context(index, event, cx);
				cx.stop_propagation();
			}),
		)
		.child(background)
		.child(
			div()
				.relative()
				.flex()
				.items_center()
				.size_full()
				.px(TABLE_PADDING_X)
				.child(name_cell(row, icon, editor, theme))
				.child(cell(cells.size, columns.width(Column::Size)))
				.child(cell(cells.modified, columns.width(Column::Modified)))
				.child(cell(cells.kind, columns.width(Column::Type))),
		)
}

/// `flex min-w-0 flex-1 items-center gap-2`: a 20px icon, the name, then up to
/// two tag pills and `+N` (`TableRow.tsx:235-287@723724b`).
fn name_cell(
	row: &Row,
	icon: SharedString,
	editor: Option<AnyView>,
	theme: &Theme,
) -> impl IntoElement {
	// While renaming, the field replaces the name and the tags hide
	// (`TableRow.tsx:253-267@723724b`).
	let renaming = editor.is_some();
	div()
		.flex()
		.flex_1()
		.min_w(NAME_MIN_WIDTH)
		.items_center()
		.gap_2()
		.h_full()
		.px_2()
		.overflow_hidden()
		.child(img(icon).flex_none().size(px(20.0)).rounded(px(2.0)))
		.map(|cell| match editor {
			Some(editor) => cell.child(div().min_w_0().flex_1().child(editor)),
			None => cell.child(
				div()
					.min_w_0()
					.truncate()
					.text_color(theme.ink)
					.child(row.name.clone()),
			),
		})
		.when(!renaming && !row.tags.is_empty(), |cell| {
			cell.child(
				div()
					.flex()
					.flex_none()
					.items_center()
					.gap_1()
					.children(row.tags.iter().take(2).map(|tag| tag_pill(tag, theme)))
					.when(row.tags.len() > 2, |tags| {
						tags.child(
							div()
								.text_size(px(10.0))
								.text_color(theme.ink_faint)
								.child(format!("+{}", row.tags.len() - 2)),
						)
					}),
			)
		})
}

/// `TagPill size="xs"`: `px-1.5 py-0.5 text-[10px]` rounded-full, the fill the
/// tag's color at `20` hex alpha, the text in the color, a 4px dot
/// (`components/Tags/TagPill.tsx:16-49@723724b`).
fn tag_pill(tag: &Tag, theme: &Theme) -> impl IntoElement {
	let color = tag_color(tag).unwrap_or(theme.accent);
	div()
		.flex()
		.items_center()
		.gap(px(4.0))
		.px(px(6.0))
		.py(px(2.0))
		.rounded_full()
		.bg(color.opacity(f32::from(0x20u8) / 255.0))
		.text_size(px(10.0))
		.text_color(color)
		.child(div().size(px(4.0)).rounded_full().bg(color))
		.child(tag.name.clone())
}

/// A tag's `#RRGGBB` color.
fn tag_color(tag: &Tag) -> Option<Hsla> {
	parse_hex(tag.color.as_deref()?)
}

fn parse_hex(text: &str) -> Option<Hsla> {
	let digits = text.strip_prefix('#')?;
	if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
		return None;
	}
	Some(gpui::rgb(u32::from_str_radix(digits, 16).ok()?).into())
}

/// Which icon set a theme draws: the light set on a light background.
fn mode_of(theme: &Theme) -> ThemeMode {
	if theme.app.l > 0.5 {
		ThemeMode::Light
	} else {
		ThemeMode::Dark
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn tag_colors_parse() {
		let blue = parse_hex("#3B82F6").expect("parses");
		let rgba = blue.to_rgb();
		assert!((rgba.r - 0x3B as f32 / 255.0).abs() < 0.01);
		assert!((rgba.b - 0xF6 as f32 / 255.0).abs() < 0.01);
		assert!(parse_hex("3B82F6").is_none());
		assert!(parse_hex("#3B82").is_none());
		assert!(parse_hex("#GGGGGG").is_none());
	}

	#[test]
	fn the_constants_are_reacts() {
		assert_eq!(ROW_HEIGHT, px(36.0));
		assert_eq!(HEADER_HEIGHT, px(32.0));
		assert_eq!(TABLE_PADDING_X, px(16.0));
	}
}
