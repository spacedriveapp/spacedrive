//! The grid view and its zoom, React's `GridView`
//! (`views/GridView/GridView.tsx@723724b`): rows of file cards on a
//! `uniform_list`, so only the rows in view are built, with the arithmetic in
//! [`layout`]. The item size comes from the session and changes with the View
//! Settings slider and a trackpad pinch (no anchor solve; wave 2 keeps the
//! point under the fingers still).
//!
//! The source lives in an entity and the view re-renders by observing it, the
//! session and the selection. Rows a source has not loaded draw as empty
//! cells.

mod card;
pub mod fixture;
pub mod layout;

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
	canvas, div, prelude::FluentBuilder as _, px, uniform_list, AnyElement, AnyView, App,
	AppContext as _, Bounds, ClickEvent, Context, Entity, EventEmitter, InteractiveElement as _,
	IntoElement, MouseButton, ParentElement as _, PinchEvent, Pixels, Point, Render,
	ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
	TouchPhase, UniformListScrollHandle, WeakEntity, Window,
};

use sd_native_model::{
	ExplorerMode, ExplorerSession, Row, RowId, RowSource, Selection, ThemeMode, ThumbProvider,
	Thumbs,
};
use sd_native_theme::{ActiveTheme as _, Assets, ThemeName};

use crate::view_settings::{snap_item_size, GridSettings, GridSettingsPanel, Pinch};
use crate::ViewGeometry;

pub use card::{format_bytes, FileCard};
pub use layout::GridLayout;

/// What the grid asks of the pane around it (SD-123).
#[derive(Clone, Debug, PartialEq)]
pub enum GridEvent {
	/// A double-click on a file.
	Open(RowId),
	/// A right-click, after the cell was selected if it was not: the file
	/// menu, or the empty-space menu when `row` is none.
	ContextMenu {
		row: Option<RowId>,
		position: Point<Pixels>,
	},
}

impl<S: RowSource> EventEmitter<GridEvent> for GridView<S> {}

/// The grid's cells as [`ViewGeometry`], held apart from the view.
pub struct GridGeometry {
	layout: GridLayout,
	scroll: UniformListScrollHandle,
}

impl ViewGeometry for GridGeometry {
	fn cols(&self) -> usize {
		self.layout.cols()
	}

	fn index_at(&self, point: Point<Pixels>) -> Option<usize> {
		self.layout.index_at(point)
	}

	fn rect_range(&self, rect: Bounds<Pixels>) -> Vec<usize> {
		self.layout.rect_range(rect)
	}

	fn scroll_to(&self, index: usize) {
		self.scroll
			.scroll_to_item(index / self.layout.cols(), ScrollStrategy::Nearest);
	}
}

pub struct GridView<S: RowSource> {
	source: Entity<S>,
	session: Entity<ExplorerSession>,
	selection: Entity<Selection>,
	settings: GridSettings,
	settings_open: bool,
	scroll: UniformListScrollHandle,
	/// The view's width from the last paint.
	width: Rc<Cell<Pixels>>,
	/// The layout of the last render, which [`ViewGeometry`] answers from.
	layout: GridLayout,
	/// The size a pinch started from, and the pinch.
	pinch: Option<(f32, Pinch)>,
	/// The inline rename field and the row it edits (SD-123).
	name_editor: Option<(RowId, AnyView)>,
	_subscriptions: Vec<Subscription>,
}

impl<S: RowSource> GridView<S> {
	pub fn new(
		source: Entity<S>,
		session: Entity<ExplorerSession>,
		selection: Entity<Selection>,
		cx: &mut Context<Self>,
	) -> Self {
		let mut subscriptions = vec![
			// Once W1-10 (SD-114) adds `Selection::retain_present`, drop ids
			// the source no longer holds here, so `contains` and `len` stay
			// right under select-all.
			cx.observe(&source, |_, _, cx| cx.notify()),
			cx.observe(&session, |_, _, cx| cx.notify()),
			cx.observe(&selection, |_, _, cx| cx.notify()),
		];
		// Thumbnails land after the cells that ask for them were drawn.
		if let Some(changes) = Thumbs::get(cx).and_then(|thumbs| thumbs.changes()) {
			subscriptions.push(cx.observe(&changes, |_, _, cx| cx.notify()));
		}
		let settings = GridSettings::default();
		let layout = GridLayout::new(
			f32::from(session.read(cx).grid_size),
			settings.gap,
			px(0.0),
			source.read(cx).len(),
		);
		GridView {
			source,
			session,
			selection,
			settings,
			settings_open: false,
			scroll: UniformListScrollHandle::new(),
			width: Rc::default(),
			layout,
			pinch: None,
			name_editor: None,
			_subscriptions: subscriptions,
		}
	}

	/// Draw another source's rows, keeping the settings.
	pub fn set_source(&mut self, source: Entity<S>, cx: &mut Context<Self>) {
		self._subscriptions
			.push(cx.observe(&source, |_, _, cx| cx.notify()));
		self.source = source;
		cx.notify();
	}

	/// Where the cells sit, from the last render.
	pub fn geometry(&self) -> GridGeometry {
		GridGeometry {
			layout: self.layout,
			scroll: self.scroll.clone(),
		}
	}

	/// Where the cells scroll.
	pub fn scroll_handle(&self) -> UniformListScrollHandle {
		self.scroll.clone()
	}

	/// Scroll back to the first row, as a folder change does.
	pub fn scroll_to_top(&self) {
		self.scroll.scroll_to_item(0, ScrollStrategy::Top);
	}

	/// Draw `editor` in place of row `row`'s name pill, or no editor.
	pub fn set_name_editor(&mut self, editor: Option<(RowId, AnyView)>, cx: &mut Context<Self>) {
		self.name_editor = editor;
		cx.notify();
	}

	pub fn item_size(&self, cx: &App) -> f32 {
		f32::from(self.session.read(cx).grid_size)
	}

	/// Set the session's item size, snapped to the slider's steps.
	pub fn set_item_size(&mut self, size: f32, cx: &mut Context<Self>) {
		let size = px(snap_item_size(size));
		self.session.update(cx, |session, cx| {
			if session.grid_size != size {
				session.grid_size = size;
				cx.notify();
			}
		});
	}

	pub fn settings(&self) -> GridSettings {
		self.settings
	}

	pub fn set_settings(&mut self, settings: GridSettings, cx: &mut Context<Self>) {
		if self.settings != settings {
			self.settings = settings;
			cx.notify();
		}
	}

	/// Show or hide the View Settings panel over the grid's top right. The
	/// top bar's Sliders button toggles it.
	pub fn set_settings_open(&mut self, open: bool, cx: &mut Context<Self>) {
		self.settings_open = open;
		cx.notify();
	}

	pub fn toggle_settings(&mut self, cx: &mut Context<Self>) {
		self.set_settings_open(!self.settings_open, cx);
	}

	/// Whether a render has seen the view's real width yet.
	pub fn is_measured(&self) -> bool {
		self.layout.width > 0.0
	}

	fn on_pinch(&mut self, event: &PinchEvent, _: &mut Window, cx: &mut Context<Self>) {
		let current = self.item_size(cx);
		match event.phase {
			TouchPhase::Started | TouchPhase::Moved => {
				let (_, pinch) = self
					.pinch
					.get_or_insert_with(|| (current, Pinch::start(current)));
				let size = pinch.apply(event.delta);
				self.set_item_size(size, cx);
			}
			TouchPhase::Ended => self.pinch = None,
			// The system took the gesture: put the size back.
			TouchPhase::Cancelled => {
				if let Some((start, _)) = self.pinch.take() {
					self.set_item_size(start, cx);
				}
			}
		}
	}

	fn settings_panel(&self, cx: &mut Context<Self>) -> GridSettingsPanel {
		let (on_size, on_settings) = (cx.entity().downgrade(), cx.entity().downgrade());
		GridSettingsPanel::new(
			self.item_size(cx),
			self.settings,
			move |size, _, cx| {
				on_size
					.update(cx, |grid, cx| grid.set_item_size(size, cx))
					.ok();
			},
			move |settings, _, cx| {
				on_settings
					.update(cx, |grid, cx| grid.set_settings(settings, cx))
					.ok();
			},
		)
	}
}

/// What one frame's rows draw from.
#[derive(Clone)]
struct Frame<S: RowSource> {
	source: Entity<S>,
	session: Entity<ExplorerSession>,
	selection: Entity<Selection>,
	layout: GridLayout,
	show_file_size: bool,
	view: WeakEntity<GridView<S>>,
	editor: Option<(RowId, AnyView)>,
}

impl<S: RowSource> Frame<S> {
	fn row(&self, line: usize, window: &mut Window, cx: &App) -> AnyElement {
		let layout = self.layout;
		let cols = layout.cols();
		let start = line * cols;
		let end = (start + cols).min(layout.len);
		let thumbs = Thumbs::get(cx);
		let mode = theme_mode(cx);
		let edge = (layout.thumb_size() * window.scale_factor()).round() as u32;
		let source = self.source.read(cx);
		let selection = self.selection.read(cx);
		div()
			.h(px(layout.pitch()))
			.w_full()
			.px(px(layout::PADDING))
			.flex()
			.gap(px(layout.gap))
			.children((start..end).map(|index| {
				let cell = div()
					.id(("grid-cell", index))
					.w(px(layout.cell_width()))
					.h(px(layout.cell_height()))
					.flex()
					.flex_col()
					.items_center();
				let Some(row) = source.row(index) else {
					return cell.into_any_element();
				};
				let icon = icon_for(thumbs.as_deref(), row, mode);
				let thumb = thumbs.as_ref().and_then(|thumbs| thumbs.thumb(row, edge));
				let card = FileCard::new(row, layout, icon)
					.selected(selection.contains(row.id))
					.focused(selection.focus == Some(row.id))
					.show_file_size(self.show_file_size)
					.thumb(thumb)
					.editor(
						self.editor
							.as_ref()
							.filter(|(id, _)| *id == row.id)
							.map(|(_, editor)| editor.clone()),
					);
				self.handlers(cell, row).child(card).into_any_element()
			}))
			.into_any_element()
	}

	/// Click selects (Command toggles), double-click opens a folder, and a
	/// right-click selects first (`FileCard.tsx:63-97`). Shift ranges come
	/// with W1-10; opening files and the context menu with W1-12.
	fn handlers(&self, cell: gpui::Stateful<gpui::Div>, row: &Row) -> gpui::Stateful<gpui::Div> {
		let (id, is_dir, path) = (row.id, row.is_dir, row.sd_path.clone());
		let (selection, session) = (self.selection.clone(), self.session.clone());
		let right_selection = self.selection.clone();
		let source = self.source.clone();
		let view = self.view.clone();
		let open_view = self.view.clone();
		cell.on_click(move |event: &ClickEvent, _, cx| {
			cx.stop_propagation();
			let modifiers = event.modifiers();
			let multi = modifiers.secondary() || modifiers.shift;
			let double = event.click_count() == 2;
			selection.update(cx, |selection, cx| {
				// Shift ranges and Command toggles, as in the list.
				if multi || !(double && selection.contains(id)) {
					selection.click(id, &modifiers, source.read(cx));
				}
				cx.notify();
			});
			if double && is_dir && !multi {
				let mode = ExplorerMode::Browse(path.clone());
				session.update(cx, |session, cx| session.navigate(mode, cx));
			} else if double && !multi {
				open_view
					.update(cx, |_, cx| cx.emit(GridEvent::Open(id)))
					.ok();
			}
		})
		.on_mouse_down(MouseButton::Right, move |event, _, cx| {
			cx.stop_propagation();
			right_selection.update(cx, |selection, cx| {
				if !selection.contains(id) {
					selection.select_only(id);
					cx.notify();
				}
			});
			let position = event.position;
			view.update(cx, |_, cx| {
				cx.emit(GridEvent::ContextMenu {
					row: Some(id),
					position,
				})
			})
			.ok();
		})
	}
}

/// The kind icon for `row`. Without a provider, folders draw the folder icon
/// and everything else the generic document.
fn icon_for(thumbs: Option<&dyn ThumbProvider>, row: &Row, mode: ThemeMode) -> SharedString {
	match thumbs {
		Some(thumbs) => thumbs.row_icon(row, mode),
		None if row.is_dir => Assets::kind("Folder").into(),
		None => Assets::kind("Document").into(),
	}
}

/// The installed theme carries no name, so tell the light set by its colors.
fn theme_mode(cx: &App) -> ThemeMode {
	if cx.theme().app == ThemeName::Light.tokens().app {
		ThemeMode::Light
	} else {
		ThemeMode::Dark
	}
}

impl<S: RowSource> Render for GridView<S> {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		self.layout = GridLayout::new(
			self.item_size(cx),
			self.settings.gap,
			self.width.get(),
			self.source.read(cx).len(),
		);
		let frame = Frame {
			source: self.source.clone(),
			session: self.session.clone(),
			selection: self.selection.clone(),
			layout: self.layout,
			show_file_size: self.settings.show_file_size,
			view: cx.entity().downgrade(),
			editor: self.name_editor.clone(),
		};
		let list = uniform_list(
			"explorer-grid",
			self.layout.rows(),
			move |lines: std::ops::Range<usize>, window, cx| {
				// A paged source loads what the view shows.
				let cols = frame.layout.cols();
				let len = frame.layout.len;
				frame
					.source
					.read(cx)
					.request((lines.start * cols).min(len)..(lines.end * cols).min(len));
				lines.map(|line| frame.row(line, window, cx)).collect()
			},
		)
		.track_scroll(&self.scroll)
		.size_full();

		let width = self.width.clone();
		let selection = self.selection.clone();
		div()
			.relative()
			.size_full()
			.on_pinch(cx.listener(Self::on_pinch))
			.child(
				canvas(
					move |bounds, window, _| {
						if width.get() != bounds.size.width {
							width.set(bounds.size.width);
							window.request_animation_frame();
						}
					},
					|_, _, _, _| {},
				)
				.absolute()
				.size_full(),
			)
			.child(
				// A click on empty space clears the selection.
				div()
					.id("explorer-grid-space")
					.size_full()
					.on_mouse_down(
						MouseButton::Right,
						cx.listener(|_, event: &gpui::MouseDownEvent, _, cx| {
							// A cell stops its own right-click; this one is empty space.
							cx.emit(GridEvent::ContextMenu {
								row: None,
								position: event.position,
							});
						}),
					)
					.on_click(move |_, _, cx| {
						selection.update(cx, |selection, cx| {
							if !selection.is_empty() {
								selection.clear();
								cx.notify();
							}
						});
					})
					.child(list),
			)
			.when(self.settings_open, |grid| {
				grid.child(
					div()
						.absolute()
						.top(px(8.0))
						.right(px(8.0))
						.child(self.settings_panel(cx)),
				)
			})
	}
}

impl<S: RowSource> ViewGeometry for GridView<S> {
	fn cols(&self) -> usize {
		self.layout.cols()
	}

	fn index_at(&self, point: Point<Pixels>) -> Option<usize> {
		self.layout.index_at(point)
	}

	fn rect_range(&self, rect: Bounds<Pixels>) -> Vec<usize> {
		self.layout.rect_range(rect)
	}

	fn scroll_to(&self, index: usize) {
		self.scroll
			.scroll_to_item(index / self.layout.cols(), ScrollStrategy::Nearest);
	}
}

/// A grid over `rows` held in memory, with its own session and selection.
pub fn build_fixture(
	rows: Vec<Row>,
	session: ExplorerSession,
	cx: &mut App,
) -> Entity<GridView<sd_native_model::VecRowSource>> {
	let source = cx.new(|_| sd_native_model::VecRowSource::new(rows));
	let session = cx.new(|_| session);
	let selection = cx.new(|_| Selection::default());
	cx.new(|cx| GridView::new(source, session, selection, cx))
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use gpui::RenderImage;
	use sd_native_services::wire::ContentKind;

	use super::*;

	/// Answers every kind with the document, as an unknown kind does.
	struct Documents;

	impl ThumbProvider for Documents {
		fn icon(&self, _: ContentKind, _: Option<&str>, _: ThemeMode) -> SharedString {
			Assets::kind("Document").into()
		}

		fn thumb(&self, _: &Row, _: u32) -> Option<Arc<RenderImage>> {
			None
		}
	}

	#[test]
	fn folders_draw_the_folder_icon_with_and_without_a_provider() {
		let rows = super::fixture::fixture_rows(10);
		let (folder, file) = (&rows[0], &rows[9]);
		assert!(folder.is_dir && !file.is_dir);
		for thumbs in [None, Some(&Documents as &dyn ThumbProvider)] {
			assert_eq!(
				icon_for(thumbs, folder, ThemeMode::Dark),
				SharedString::from(Assets::kind("Folder"))
			);
			assert_eq!(
				icon_for(thumbs, file, ThemeMode::Dark),
				SharedString::from(Assets::kind("Document"))
			);
		}
	}
}
