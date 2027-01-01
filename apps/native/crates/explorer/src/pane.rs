//! The explorer pane the shell mounts over its content area, and the focus
//! target the explorer's key bindings apply in. It shows the list view (W1-3,
//! SD-112) or the grid (W1-4, SD-113) over the [`DirSource`] of the window's
//! session, and the search results while the session searches. Every row
//! comes from the daemon; the pane never reads the disk.
//!
//! The pane takes focus when it first renders and on every press inside it,
//! so its `Explorer` key context is on the dispatch path (W1-10, SD-114). The
//! rename field stops its own presses, so a press in it keeps its focus and
//! a press anywhere else takes focus back, which commits the rename.
//!
//! File actions (W1-12, SD-123) run from here: the keys and both views'
//! right-click menus go to the flows in [`crate::ops::flows`], which open the
//! pane's dialogs and toasts. They act only on loaded rows of the folder on
//! screen: none runs while the session searches, loads its first rows or
//! shows why it has none.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
	canvas, point, px, Bounds, KeyDownEvent, MouseDownEvent, MouseMoveEvent, Pixels, Point,
	ScrollHandle,
};
use gpui::{
	div, AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
	InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, SharedString,
	Styled as _, Subscription, Task, Window,
};

use sd_native_model::adapters::dir::{on_daemon, DaemonRuntime, DirSource};
use sd_native_model::{
	ExplorerMode, ExplorerSession, Row, RowId, RowSource as _, Selection, ViewMode, WindowCx,
};
use sd_native_services::wire::SdPath;
use sd_native_theme::ActiveTheme as _;
use sd_native_ui::{DialogHost, ToastHost};

use crate::actions::{
	Back, Copy, Cut, Forward, Open, Paste, Rename, SelectAll, Trash, ViewGrid, ViewList,
};
use crate::context_menu::MenuCommand;
use crate::grid::{GridEvent, GridView};
use crate::keyboard::{explorer_has_focus, ExplorerKeyboard, KeyOutcome};
use crate::list::{local, ListEvent, ListView};
use crate::marquee::{auto_scroll, Marquee};
use crate::ops::basics::FolderDeletes;
use crate::ops::flows::{self, DeletePermanently, PasteMove};
use crate::rename::RenameField;
use crate::search::{CloseSearch, SearchResults};
use crate::surface::{Surface, SurfaceSource};
use crate::KEY_CONTEXT;

/// How long to wait before asking again for this device's slug, after each
/// lookup without one. Then the next folder or library asks.
pub(crate) const DEVICE_RETRY: [Duration; 5] = [
	Duration::from_millis(500),
	Duration::from_secs(1),
	Duration::from_secs(2),
	Duration::from_secs(4),
	Duration::from_secs(8),
];

/// The two views, made when the first listing arrives and then moved from
/// one listing to the next, so column widths and grid settings stay.
pub(crate) struct Views {
	pub(crate) list: Entity<ListView<DirSource>>,
	pub(crate) grid: Entity<GridView<DirSource>>,
	_events: [Subscription; 2],
}

pub struct ExplorerPane {
	pub(crate) focus: FocusHandle,
	pub(crate) views: Option<Views>,
	/// The session's listing, as last followed.
	pub(crate) source: Option<Entity<DirSource>>,
	source_changes: Option<Subscription>,
	pub(crate) selection: Entity<Selection>,
	pub(crate) session: Entity<ExplorerSession>,
	/// What shows while the session searches.
	search: Entity<SearchResults>,
	pub(crate) dialogs: Entity<DialogHost>,
	pub(crate) toasts: Entity<ToastHost>,
	/// The folder `source` lists, as the session names it.
	pub(crate) place: Option<SdPath>,
	/// The slug the daemon gives this device, once it has answered.
	pub(crate) device: Option<String>,
	/// The library `device` was asked of.
	device_library: Option<RowId>,
	device_load: Option<Task<()>>,
	/// A paste is reading the folder it goes into.
	pub(crate) preparing_paste: bool,
	pub(crate) folder_deletes: FolderDeletes,
	pub(crate) renaming: Option<(Entity<RenameField>, Subscription)>,
	keyboard: ExplorerKeyboard,
	/// A press that may become a box selection, and where it started.
	marquee: Option<(Marquee, Point<Pixels>)>,
	/// The view area's bounds from the last paint, which the box is drawn in.
	area: Rc<Cell<Bounds<Pixels>>>,
	/// Every toast shown, for the tests.
	#[cfg(test)]
	pub(crate) toast_log: std::cell::RefCell<Vec<sd_native_ui::Toast>>,
	/// Made on the first render, which has the window they need.
	subscriptions: Vec<Subscription>,
	focused_once: bool,
}

impl ExplorerPane {
	pub fn build(session: Entity<ExplorerSession>, cx: &mut App) -> Entity<ExplorerPane> {
		flows::bind_keys(cx);
		let search = SearchResults::build(session.clone(), cx);
		cx.new(|cx| ExplorerPane {
			search,
			focus: cx.focus_handle(),
			views: None,
			source: None,
			source_changes: None,
			selection: cx.new(|_| Selection::default()),
			session,
			dialogs: cx.new(DialogHost::new),
			toasts: cx.new(ToastHost::new),
			place: None,
			device: None,
			device_library: None,
			device_load: None,
			preparing_paste: false,
			folder_deletes: Default::default(),
			renaming: None,
			keyboard: ExplorerKeyboard::default(),
			marquee: None,
			area: Rc::default(),
			#[cfg(test)]
			toast_log: Default::default(),
			subscriptions: Vec::new(),
			focused_once: false,
		})
	}

	fn subscribe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let found = self.search.read(cx).selection.clone();
		self.subscriptions = vec![
			// The shell reads the selection when the pane notifies.
			cx.observe_in(&self.selection, window, |pane, _, window, cx| {
				pane.selection_changed(window, cx);
				cx.notify();
			}),
			cx.observe_in(&found, window, |_, _, _, cx| cx.notify()),
			// The grid and the top bar move the session; follow it.
			cx.observe_in(&self.session, window, |pane, session, window, cx| {
				if session.read(cx).is_searching() {
					pane.close_overlays(window, cx);
				}
				pane.follow_session(window, cx);
				cx.notify();
			}),
		];
		// The session may have moved between the build and this render.
		self.follow_session(window, cx);
	}

	fn list_event(&mut self, event: &ListEvent, window: &mut Window, cx: &mut Context<Self>) {
		match event {
			ListEvent::Sort(sort) => {
				let sort = *sort;
				self.session
					.update(cx, |session, cx| session.set_sort(sort, cx));
			}
			ListEvent::Open(id) => self.open_row(*id, cx),
			ListEvent::ContextMenu { row, position } => self.show_menu(*row, *position, window, cx),
		}
	}

	fn grid_event(&mut self, event: &GridEvent, window: &mut Window, cx: &mut Context<Self>) {
		match event {
			GridEvent::Open(id) => self.open_row(*id, cx),
			GridEvent::ContextMenu { row, position } => self.show_menu(*row, *position, window, cx),
		}
	}

	/// Go into a folder, or open a file of this device with its app.
	fn open_row(&mut self, id: RowId, cx: &mut Context<Self>) {
		if !self.shows_session_folder(cx) {
			return;
		}
		let Some(row) = self.row(id, cx) else { return };
		if row.is_dir {
			let mode = ExplorerMode::Browse(row.sd_path.clone());
			self.session
				.update(cx, |session, cx| session.navigate(mode, cx));
		} else if let Some(path) = self.local_path(&row) {
			cx.open_with_system(&path);
		}
	}

	/// Go where the session has gone. A search has no folder and leaves the
	/// pane on the one it covers.
	fn follow_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		// A view setting may have been written straight to its field.
		self.session
			.update(cx, |session, cx| session.sync_listing(cx));
		let session = self.session.read(cx);
		if session.is_searching() {
			return;
		}
		let (source, place, sort) = (
			session.source().cloned(),
			session.path().cloned(),
			session.sort,
		);
		let moved = self.place != place || source.is_none();
		if moved {
			self.close_overlays(window, cx);
			// This device may have been renamed since it was asked.
			if matches!(&place, Some(SdPath::Physical { device_slug, .. }) if device_slug != local::DEVICE)
			{
				self.load_device(window, cx);
			}
			self.place = place;
			self.selection.update(cx, |selection, cx| {
				if !selection.is_empty() {
					selection.clear();
					cx.notify();
				}
			});
		}
		if self.source != source {
			self.source = source.clone();
			self.source_changes = source.as_ref().map(|source| {
				cx.observe_in(source, window, |pane, _, window, cx| {
					pane.source_changed(window, cx)
				})
			});
			if let Some(source) = source {
				self.show_source(source, moved, window, cx);
			}
		}
		if let Some(views) = &self.views {
			views.list.update(cx, |list, cx| list.set_sort(sort, cx));
		}
	}

	fn show_source(
		&mut self,
		source: Entity<DirSource>,
		to_top: bool,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if let Some(device) = self.device.clone() {
			source.update(cx, |source, _| source.set_device(device));
		}
		if let Some(views) = &self.views {
			views.list.update(cx, |list, cx| {
				list.set_source(source.clone(), cx);
				if to_top {
					list.scroll_to_top();
				}
			});
			views.grid.update(cx, |grid, cx| {
				grid.set_source(source, cx);
				if to_top {
					grid.scroll_to_top();
				}
			});
			return;
		}
		let list = cx.new(|cx| ListView::new(source.clone(), self.selection.clone(), cx));
		let grid =
			cx.new(|cx| GridView::new(source, self.session.clone(), self.selection.clone(), cx));
		let events = [
			cx.subscribe_in(&list, window, |pane, _, event: &ListEvent, window, cx| {
				pane.list_event(event, window, cx)
			}),
			cx.subscribe_in(&grid, window, |pane, _, event: &GridEvent, window, cx| {
				pane.grid_event(event, window, cx)
			}),
		];
		self.views = Some(Views {
			list,
			grid,
			_events: events,
		});
	}

	/// Rows arrived, moved or left: keep what is still selected, by id.
	fn source_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(source) = self.source.clone() else {
			return;
		};
		let (failed, settled) = {
			let source = source.read(cx);
			let listing = source.listing();
			let settled = listing.answered()
				&& !listing.is_loading()
				&& !source.is_settling()
				&& listing.store().is_complete();
			(listing.error().is_some(), settled)
		};
		if failed {
			self.close_overlays(window, cx);
			self.selection.update(cx, |selection, cx| {
				if !selection.is_empty() {
					selection.clear();
					cx.notify();
				}
			});
		} else if settled {
			self.selection.update(cx, |selection, cx| {
				let before = selection.len();
				selection.retain_present(source.read(cx));
				if selection.len() != before {
					cx.notify();
				}
			});
		}
		cx.notify();
	}

	/// Ask the daemon for the folder again. The rows on screen stay until it
	/// answers.
	pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
		if let Some(source) = &self.source {
			source.update(cx, |source, cx| source.reload(cx));
		}
	}

	/// The loaded row with `id`.
	pub(crate) fn row(&self, id: RowId, cx: &App) -> Option<Row> {
		let source = self.source.as_ref()?.read(cx);
		source.row(source.locate(id)?).cloned()
	}

	/// Whether the rows on screen are those of the folder the session is on.
	pub(crate) fn shows_session_folder(&self, cx: &App) -> bool {
		let session = self.session.read(cx);
		let Some(source) = &self.source else {
			return false;
		};
		session.source() == Some(source)
			&& self.place.as_ref() == session.path()
			&& source.read(cx).listing().answered()
			&& source.read(cx).listing().error().is_none()
	}

	/// Why there are no rows, shown in their place.
	pub(crate) fn notice(&self, cx: &App) -> Option<SharedString> {
		let Some(source) = &self.source else {
			return Some("No library is open".into());
		};
		let source = source.read(cx);
		let listing = source.listing();
		if let Some(error) = listing.error() {
			let name = match &self.place {
				Some(SdPath::Physical { path, .. }) => path.display().to_string(),
				_ => "this folder".into(),
			};
			return Some(format!("Could not open {name}: {error}").into());
		}
		if !source.is_empty() {
			None
		} else if listing.awaiting_permission() {
			Some("Waiting for permission to open this folder. Answer the system prompt.".into())
		} else if source.is_settling() {
			Some("Loading\u{2026}".into())
		} else {
			Some(
				"No items to show. The folder is empty, or Spacedrive is not allowed to read it."
					.into(),
			)
		}
	}

	/// Whether the folder on screen is on this device.
	pub(crate) fn folder_is_here(&self) -> bool {
		matches!(&self.place, Some(SdPath::Physical { device_slug, .. })
			if device_slug == local::DEVICE || Some(device_slug) == self.device.as_ref())
	}

	/// Ask the daemon for this device's slug, which the sidebar's own folders
	/// carry, and again after each of [`DEVICE_RETRY`] while none comes.
	/// Without an answer what was known stands.
	fn load_device(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(window_cx) = WindowCx::get(window, cx) else {
			return;
		};
		let Some(library) = window_cx.library_id else {
			return;
		};
		let client = window_cx.clients.sidebar.clone();
		let runtime = cx.try_global::<DaemonRuntime>().cloned();
		self.device_load = Some(cx.spawn_in(window, async move |this, cx| {
			let mut retries = DEVICE_RETRY.into_iter();
			loop {
				let client = client.clone();
				let call = async move { client.devices(library).await };
				if let Some(Ok(devices)) = on_daemon(runtime.clone(), call).await {
					let slug = devices
						.into_iter()
						.find(|device| device.is_current)
						.map(|device| device.slug);
					let known = slug.is_some();
					let shown = this.update(cx, |pane, cx| pane.set_device(slug, cx));
					if known || shown.is_err() {
						return;
					}
				}
				let Some(wait) = retries.next() else { return };
				cx.background_executor().timer(wait).await;
			}
		}));
	}

	/// This device's slug is now `slug`.
	fn set_device(&mut self, slug: Option<String>, cx: &mut Context<Self>) {
		if self.device == slug {
			return;
		}
		self.device = slug.clone();
		if let (Some(source), Some(slug)) = (&self.source, slug) {
			source.update(cx, |source, _| source.set_device(slug));
		}
		cx.notify();
	}

	/// Ask for the slug again when the window's library changes. Another
	/// library may give the old slug to another device.
	fn follow_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let library = WindowCx::get(window, cx).and_then(|window_cx| window_cx.library_id);
		if self.device_library == library {
			return;
		}
		self.device_library = library;
		cx.defer_in(window, |pane, window, cx| {
			pane.device_load = None;
			pane.set_device(None, cx);
			pane.load_device(window, cx);
		});
	}

	/// The rows on screen, a folder's or a search's.
	fn surface(&self, cx: &App) -> Option<Surface> {
		let session = self.session.read(cx);
		let view = session.view_mode;
		if session.is_searching() {
			return self.search.read(cx).surface(view, cx);
		}
		if !self.shows_session_folder(cx) || self.notice(cx).is_some() {
			return None;
		}
		let views = self.views.as_ref()?;
		let (geometry, scroll): (Box<dyn crate::ViewGeometry>, _) = match view {
			ViewMode::List => {
				let list = views.list.read(cx);
				(Box::new(list.geometry(cx)), list.scroll_handle())
			}
			ViewMode::Grid => {
				let grid = views.grid.read(cx);
				(Box::new(grid.geometry()), grid.scroll_handle())
			}
		};
		Some(Surface {
			source: SurfaceSource::Folder(self.source.clone()?),
			selection: self.selection.clone(),
			geometry,
			scroll,
		})
	}

	/// The selected rows on screen, the focused one last, for the inspector.
	pub fn inspected_rows(&self, cx: &App) -> Vec<Row> {
		let Some(surface) = self.surface(cx) else {
			return Vec::new();
		};
		let source = surface.source.read(cx);
		let selection = surface.selection.read(cx);
		if selection.is_empty() {
			return Vec::new();
		}
		let mut ids = selection.selected(source);
		if let Some(focus) = selection.focus.filter(|id| ids.contains(id)) {
			ids.retain(|id| *id != focus);
			ids.push(focus);
		}
		ids.into_iter()
			.filter_map(|id| source.row(source.locate(id)?).cloned())
			.collect()
	}

	/// What Quick Preview opens on: the listing and where the one selected
	/// row is in it. None unless exactly one row is selected and no rename
	/// or dialog has the keys.
	pub fn preview_rows(&self, cx: &App) -> Option<(Vec<Row>, usize)> {
		if self.renaming.is_some() || self.dialogs.read(cx).has_open() {
			return None;
		}
		let surface = self.surface(cx)?;
		let source = surface.source.read(cx);
		let selection = surface.selection.read(cx);
		if selection.len() != 1 {
			return None;
		}
		let id = *selection.selected(source).first()?;
		let rows: Vec<Row> = (0..source.len())
			.filter_map(|index| source.row(index).cloned())
			.collect();
		let index = rows.iter().position(|row| row.id == id)?;
		Some((rows, index))
	}

	/// Select `id` alone and bring it into view, as Quick Preview steps.
	pub fn select_shown(&mut self, id: RowId, cx: &mut Context<Self>) {
		let Some(surface) = self.surface(cx) else {
			return;
		};
		let Some(index) = surface.source.read(cx).locate(id) else {
			return;
		};
		surface.selection.update(cx, |selection, cx| {
			selection.select_only(id);
			cx.notify();
		});
		surface.geometry.scroll_to(index);
	}

	/// Whether a rename field or a dialog has the keys.
	fn has_overlay(&self, cx: &App) -> bool {
		self.renaming.is_some() || self.dialogs.read(cx).has_open()
	}

	fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
		if !explorer_has_focus(&self.focus, window) || self.has_overlay(cx) {
			return;
		}
		let Some(surface) = self.surface(cx) else {
			return;
		};
		let mut selection = surface.selection.read(cx).clone();
		let outcome = self.keyboard.key_down(
			&event.keystroke,
			Instant::now(),
			surface.geometry.as_ref(),
			surface.source.read(cx),
			&mut selection,
		);
		match outcome {
			KeyOutcome::Ignored => return,
			KeyOutcome::Handled => set_selection(&surface.selection, selection, cx),
			KeyOutcome::Dispatch(action) => window.dispatch_action(action, cx),
		}
		cx.stop_propagation();
	}

	/// Every row on screen, by id: a row that arrives later is not selected.
	fn select_all(&mut self, cx: &mut Context<Self>) {
		if self.has_overlay(cx) {
			cx.propagate();
			return;
		}
		let Some(surface) = self.surface(cx) else {
			return;
		};
		let source = surface.source.read(cx);
		let ids: Vec<RowId> = (0..source.len())
			.filter_map(|index| source.row(index).map(|row| row.id))
			.collect();
		let mut selection = surface.selection.read(cx).clone();
		selection.anchor = ids.last().copied();
		selection.select_ids(ids);
		set_selection(&surface.selection, selection, cx);
	}

	/// Move through history, unless a rename or dialog has the keys.
	fn go(
		&mut self,
		step: fn(&mut ExplorerSession, &mut Context<ExplorerSession>),
		cx: &mut Context<Self>,
	) {
		if self.has_overlay(cx) {
			cx.propagate();
			return;
		}
		self.session.update(cx, step);
	}

	fn press_box(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
		self.marquee = None;
		if self.has_overlay(cx) {
			return;
		}
		let Some(surface) = self.surface(cx) else {
			return;
		};
		let scroll = surface.scroll.0.borrow().base_handle.clone();
		if !scroll.bounds().contains(&event.position) {
			return;
		}
		self.marquee = Marquee::press(
			content_point(&scroll, event.position),
			&event.modifiers,
			surface.geometry.as_ref(),
			surface.source.read(cx),
			surface.selection.read(cx),
		)
		.map(|marquee| (marquee, event.position));
	}

	fn drag_box(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
		if !event.dragging() {
			if self.marquee.take().is_some() {
				cx.notify();
			}
			return;
		}
		let Some(surface) = self.surface(cx) else {
			return;
		};
		let Some((marquee, start)) = &mut self.marquee else {
			return;
		};
		// A click that trembles is still a click.
		let moved = event.position - *start;
		if !marquee.has_moved() && moved.x.abs() < DRAG_SLOP && moved.y.abs() < DRAG_SLOP {
			return;
		}
		let scroll = surface.scroll.0.borrow().base_handle.clone();
		let step = auto_scroll(event.position, scroll.bounds());
		let mut offset = scroll.offset();
		offset.y = (offset.y - step.y).min(px(0.0));
		scroll.set_offset(offset);
		let mut selection = surface.selection.read(cx).clone();
		marquee.drag_to(
			content_point(&scroll, event.position),
			surface.geometry.as_ref(),
			surface.source.read(cx),
			&mut selection,
		);
		set_selection(&surface.selection, selection, cx);
		cx.notify();
	}

	/// End a box. A drag is not also a click, which would clear or narrow
	/// what the box selected.
	fn release_box(&mut self, cx: &mut Context<Self>) {
		if let Some((marquee, _)) = self.marquee.take() {
			if marquee.has_moved() {
				cx.stop_propagation();
				cx.notify();
			}
		}
	}

	/// The box being dragged, over the view area.
	fn box_layer(&self, cx: &App) -> Option<gpui::Div> {
		let (marquee, _) = self.marquee.as_ref()?;
		if !marquee.has_moved() {
			return None;
		}
		let surface = self.surface(cx)?;
		let scroll = surface.scroll.0.borrow().base_handle.clone();
		let area = self.area.get();
		Some(marquee.render(content_point(&scroll, area.origin)))
	}

	fn set_view(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
		self.session.update(cx, |session, cx| {
			session.view_mode = mode;
			cx.notify();
		});
	}
}

/// How far a press moves before it draws a box.
const DRAG_SLOP: Pixels = px(4.0);

/// `at`, in window coordinates, as a point of the scrolled content.
fn content_point(scroll: &ScrollHandle, at: Point<Pixels>) -> Point<Pixels> {
	let (origin, offset) = (scroll.bounds().origin, scroll.offset());
	point(at.x - origin.x - offset.x, at.y - origin.y - offset.y)
}

fn set_selection(entity: &Entity<Selection>, next: Selection, cx: &mut App) {
	if *entity.read(cx) != next {
		entity.update(cx, |selection, cx| {
			*selection = next;
			cx.notify();
		});
	}
}

impl Focusable for ExplorerPane {
	fn focus_handle(&self, _cx: &App) -> FocusHandle {
		self.focus.clone()
	}
}

impl Render for ExplorerPane {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		if !self.focused_once {
			self.focused_once = true;
			window.focus(&self.focus, cx);
			self.subscribe(window, cx);
		}
		self.follow_library(window, cx);
		let theme = cx.theme();
		let (text_size, text_color) = (theme.text_sm, theme.ink_dull);
		let session = self.session.read(cx);
		let view: AnyElement = if session.is_searching() {
			self.search.clone().into_any_element()
		} else if let Some(notice) = self.notice(cx) {
			div()
				.debug_selector(|| "explorer-notice".into())
				.on_mouse_down(
					MouseButton::Right,
					cx.listener(|_, event: &MouseDownEvent, window, cx| {
						// After the press, as the views' menus open: the press
						// focuses the pane, which would take focus off the menu.
						let position = event.position;
						cx.defer_in(window, move |pane, window, cx| {
							pane.show_menu(None, position, window, cx)
						});
					}),
				)
				.flex_1()
				.flex()
				.items_center()
				.justify_center()
				.p_4()
				.text_size(text_size)
				.text_color(text_color)
				.child(notice)
				.into_any_element()
		} else {
			match (&self.views, session.view_mode) {
				(Some(views), ViewMode::List) => views.list.clone().into_any_element(),
				(Some(views), ViewMode::Grid) => views.grid.clone().into_any_element(),
				(None, _) => div().flex_1().into_any_element(),
			}
		};
		div()
			.key_context(KEY_CONTEXT)
			.track_focus(&self.focus)
			// Escape returns from a search to the folder, and otherwise goes on
			// to clear the selection.
			.on_action(cx.listener(|pane, _: &CloseSearch, _, cx| {
				if pane.session.read(cx).is_searching() {
					pane.session
						.update(cx, |session, cx| session.close_search(cx));
				} else {
					cx.propagate();
				}
			}))
			.on_key_down(cx.listener(Self::key_down))
			.on_action(cx.listener(|pane, _: &SelectAll, _, cx| pane.select_all(cx)))
			.on_action(cx.listener(|pane, _: &Back, _, cx| pane.go(ExplorerSession::go_back, cx)))
			.on_action(
				cx.listener(|pane, _: &Forward, _, cx| pane.go(ExplorerSession::go_forward, cx)),
			)
			.on_action(cx.listener(|pane, _: &Open, window, cx| {
				pane.run_command(MenuCommand::Open, window, cx)
			}))
			.on_action(cx.listener(|pane, _: &Rename, window, cx| {
				// Enter in an open menu chooses its row; it is not a rename.
				if pane.focus.is_focused(window) {
					pane.run_command(MenuCommand::Rename, window, cx)
				} else {
					cx.propagate();
				}
			}))
			.on_action(cx.listener(|pane, _: &Trash, window, cx| {
				pane.run_command(MenuCommand::Trash, window, cx)
			}))
			.on_action(cx.listener(|pane, _: &Copy, window, cx| {
				pane.run_command(MenuCommand::Copy, window, cx)
			}))
			.on_action(cx.listener(|pane, _: &Cut, window, cx| {
				pane.run_command(MenuCommand::Cut, window, cx)
			}))
			.on_action(cx.listener(|pane, _: &Paste, window, cx| {
				pane.run_command(MenuCommand::Paste, window, cx)
			}))
			.on_action(cx.listener(|pane, _: &PasteMove, window, cx| pane.paste(true, window, cx)))
			.on_action(cx.listener(|pane, _: &DeletePermanently, window, cx| {
				pane.delete_permanently(window, cx)
			}))
			.on_action(cx.listener(|pane, _: &ViewList, _, cx| pane.set_view(ViewMode::List, cx)))
			.on_action(cx.listener(|pane, _: &ViewGrid, _, cx| pane.set_view(ViewMode::Grid, cx)))
			// A click in the pane takes focus from the search field. From the
			// rename field, `track_focus` takes it, which commits the rename.
			.on_mouse_down(
				MouseButton::Left,
				cx.listener(|pane, _, window, cx| {
					if !pane.focus.contains_focused(window, cx) {
						window.focus(&pane.focus, cx);
					}
				}),
			)
			.size_full()
			.flex()
			.flex_col()
			.child(
				div()
					.relative()
					.flex_1()
					.min_h_0()
					.flex()
					.flex_col()
					.on_mouse_down(MouseButton::Left, cx.listener(Self::press_box))
					.on_mouse_move(cx.listener(Self::drag_box))
					.capture_any_mouse_up(cx.listener(|pane, _, _, cx| pane.release_box(cx)))
					.on_mouse_up_out(
						MouseButton::Left,
						cx.listener(|pane, _, _, cx| pane.release_box(cx)),
					)
					.child(
						canvas(
							{
								let area = self.area.clone();
								move |bounds, _, _| area.set(bounds)
							},
							|_, _, _, _| {},
						)
						.absolute()
						.size_full(),
					)
					.child(view)
					.children(self.box_layer(cx)),
			)
			.child(self.dialogs.clone())
			.child(self.toasts.clone())
			// The window's overlay slot for menus. `src/root.rs` hosts it once
			// W1-0b and W1-8 meet there; until then the pane does, since only
			// its menus open in the window.
			.child(sd_native_ui::layer::slot(window, cx))
	}
}
