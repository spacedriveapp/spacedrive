//! The explorer pane the shell mounts over its content area, and the focus
//! target the explorer's key bindings apply in. It shows the list view (W1-3,
//! SD-112) or the grid (W1-4, SD-113) over the folder the window's session
//! browses, read from disk until the live row source (W1-2, SD-120) feeds it
//! from the daemon, and the search results while the session searches.
//!
//! The pane takes focus when it first renders and on every press inside it,
//! so its `Explorer` key context is on the dispatch path (W1-10, SD-114). The
//! rename field stops its own presses, so a press in it keeps its focus and
//! a press anywhere else takes focus back, which commits the rename.
//!
//! File actions (W1-12, SD-123) run from here: the keys and both views'
//! right-click menus go to the flows in [`crate::ops::flows`], which open the
//! pane's dialogs and toasts. None of them runs while the session searches,
//! since the folder's selection is out of sight then.
//!
//! The rows come from this device's disk, so the pane lists a folder only
//! when the session's path names this device, by `"local"` or by the slug the
//! daemon gives it. For any other folder, and for one that cannot be read, it
//! shows why in place of the rows, and no file action runs.

use std::path::Path;
use std::time::Duration;

use gpui::{
	div, AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
	InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, SharedString,
	Styled as _, Subscription, Task, Window,
};

use sd_native_model::adapters::dir::{on_daemon, DaemonRuntime};
use sd_native_model::{
	ExplorerMode, ExplorerSession, Row, RowId, Selection, VecRowSource, ViewMode, WindowCx,
};
use sd_native_services::wire::{DirectorySortBy, SdPath};
use sd_native_theme::ActiveTheme as _;
use sd_native_ui::{DialogHost, ToastHost};

use crate::actions::{Copy, Cut, Open, Paste, Rename, Trash, ViewGrid, ViewList};
use crate::context_menu::MenuCommand;
use crate::grid::{GridEvent, GridView};
use crate::list::{local, ListEvent, ListView};
use crate::ops::flows::{self, DeletePermanently, PasteMove};
use crate::rename::RenameField;
use crate::search::{CloseSearch, SearchResults};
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

pub struct ExplorerPane {
	pub(crate) focus: FocusHandle,
	pub(crate) list: Entity<ListView<VecRowSource>>,
	pub(crate) grid: Entity<GridView<VecRowSource>>,
	pub(crate) source: Entity<VecRowSource>,
	pub(crate) selection: Entity<Selection>,
	pub(crate) session: Entity<ExplorerSession>,
	/// What shows while the session searches.
	search: Entity<SearchResults>,
	pub(crate) dialogs: Entity<DialogHost>,
	pub(crate) toasts: Entity<ToastHost>,
	/// The session folder last followed, whether or not it could be shown.
	place: Option<SdPath>,
	/// The folder `rows` lists, as the session names it. None when the
	/// session's folder is not on this device or cannot be read.
	pub(crate) dir: Option<SdPath>,
	pub(crate) rows: Vec<Row>,
	/// Why there are no rows, shown in their place.
	pub(crate) notice: Option<SharedString>,
	/// The slug the daemon gives this device, once it has answered.
	device: Option<String>,
	/// The library `device` was asked of.
	device_library: Option<RowId>,
	device_load: Option<Task<()>>,
	sort: DirectorySortBy,
	pub(crate) renaming: Option<(Entity<RenameField>, Subscription)>,
	/// Every toast shown, for the tests.
	#[cfg(test)]
	pub(crate) toast_log: std::cell::RefCell<Vec<sd_native_ui::Toast>>,
	/// Made on the first render, which has the window they need.
	subscriptions: Vec<Subscription>,
	focused_once: bool,
}

/// `place` as a path on this disk, or none when it is not known to be on this
/// device. `device` is this device's slug; until it is known only
/// [`local::DEVICE`] counts, since another device's paths read as this one's.
fn path_here<'a>(place: &'a SdPath, device: Option<&str>) -> Option<&'a Path> {
	match place {
		SdPath::Physical { device_slug, path }
			if device_slug == local::DEVICE || Some(device_slug.as_str()) == device =>
		{
			Some(path)
		}
		_ => None,
	}
}

/// The rows of `place`, or what to tell the user instead.
fn read_place(
	place: &SdPath,
	device: Option<&str>,
	sort: DirectorySortBy,
) -> Result<Vec<Row>, SharedString> {
	let Some(path) = path_here(place, device) else {
		return Err(match place {
			SdPath::Physical { .. } if device.is_none() => {
				"Can't show this folder: Spacedrive doesn't know yet whether it is on this device"
					.into()
			}
			SdPath::Physical { device_slug, .. } => format!(
				"This folder is on another device ({device_slug}) and can't be shown here yet"
			)
			.into(),
			_ => "This folder is not on this device and can't be shown here yet".into(),
		});
	};
	let mut rows = local::read_dir(path)
		.map_err(|error| format!("Could not open {}: {error}", path.display()))?;
	local::sort_rows(&mut rows, sort);
	Ok(rows)
}

impl ExplorerPane {
	pub fn build(session: Entity<ExplorerSession>, cx: &mut App) -> Entity<ExplorerPane> {
		flows::bind_keys(cx);
		let search = SearchResults::build(session.clone(), cx);
		cx.new(|cx| {
			let sort = DirectorySortBy::Name;
			let place = session.read(cx).path().cloned();
			// The window, and so the daemon, comes with the first render.
			// Until then only a `"local"` folder is known to be here.
			let (dir, rows, notice) = match place.as_ref().map(|at| read_place(at, None, sort)) {
				Some(Ok(rows)) => (place.clone(), rows, None),
				Some(Err(notice)) => (None, Vec::new(), Some(notice)),
				None => (None, Vec::new(), None),
			};
			let selection = cx.new(|_| Selection::default());
			let source = cx.new(|_| VecRowSource::new(rows.clone()));
			let list = cx.new(|cx| ListView::new(source.clone(), selection.clone(), cx));
			let grid =
				cx.new(|cx| GridView::new(source.clone(), session.clone(), selection.clone(), cx));
			ExplorerPane {
				search,
				focus: cx.focus_handle(),
				list,
				grid,
				source,
				selection,
				session,
				dialogs: cx.new(DialogHost::new),
				toasts: cx.new(ToastHost::new),
				place,
				dir,
				rows,
				notice,
				device: None,
				device_library: None,
				device_load: None,
				sort,
				renaming: None,
				#[cfg(test)]
				toast_log: Default::default(),
				subscriptions: Vec::new(),
				focused_once: false,
			}
		})
	}

	fn subscribe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		self.subscriptions = vec![
			cx.subscribe_in(
				&self.list,
				window,
				|pane, _, event: &ListEvent, window, cx| pane.list_event(event, window, cx),
			),
			cx.subscribe_in(
				&self.grid,
				window,
				|pane, _, event: &GridEvent, window, cx| {
					let GridEvent::ContextMenu { row, position } = event;
					pane.show_menu(*row, *position, window, cx);
				},
			),
			cx.observe_in(&self.selection, window, |pane, _, window, cx| {
				pane.selection_changed(window, cx)
			}),
			// The grid opens folders through the session; follow it.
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
				self.sort = *sort;
				local::sort_rows(&mut self.rows, *sort);
				self.show_rows(true, cx);
			}
			ListEvent::Open(id) => {
				let Some(row) = self.rows.iter().find(|row| row.id == *id) else {
					return;
				};
				if row.is_dir {
					let mode = ExplorerMode::Browse(row.sd_path.clone());
					self.session
						.update(cx, |session, cx| session.navigate(mode, cx));
				} else if let SdPath::Physical { path, .. } = &row.sd_path {
					cx.open_with_system(path);
				}
			}
			ListEvent::ContextMenu { row, position } => self.show_menu(*row, *position, window, cx),
		}
	}

	/// Go where the session has gone. A search has no folder and leaves the
	/// pane on the one it covers.
	fn follow_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(place) = self.session.read(cx).path().cloned() else {
			return;
		};
		if self.place.as_ref() == Some(&place) {
			return;
		}
		let by_slug = path_here(&place, None).is_none();
		self.open(place, window, cx);
		// The slug may not have loaded, or may have changed since: another
		// device can have the one this device had.
		if by_slug {
			self.load_device(window, cx);
		}
	}

	/// Show `place` with nothing selected, or why it cannot be shown.
	fn open(&mut self, place: SdPath, window: &mut Window, cx: &mut Context<Self>) {
		self.close_overlays(window, cx);
		self.place = Some(place);
		self.selection.update(cx, |selection, cx| {
			selection.clear();
			cx.notify();
		});
		self.read(window, cx);
		self.show_rows(true, cx);
	}

	/// Read `place` into `rows`. When that fails nothing of the old folder
	/// stays for a file action to reach.
	fn read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(place) = &self.place else { return };
		match read_place(place, self.device.as_deref(), self.sort) {
			Ok(rows) => {
				self.rows = rows;
				self.dir = Some(place.clone());
				self.notice = None;
			}
			Err(notice) => {
				self.rows.clear();
				self.dir = None;
				self.notice = Some(notice);
				self.close_overlays(window, cx);
			}
		}
		cx.notify();
	}

	/// Read the folder again, keeping the scroll position and what is still
	/// selected.
	pub(crate) fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		self.read(window, cx);
		self.show_rows(false, cx);
		let source = self.source.clone();
		self.selection.update(cx, |selection, cx| {
			selection.retain_present(source.read(cx));
			cx.notify();
		});
	}

	/// Whether the rows are those of the folder the session is on.
	pub(crate) fn shows_session_folder(&self, cx: &App) -> bool {
		self.dir.is_some() && self.dir.as_ref() == self.session.read(cx).path()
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
					let shown =
						this.update_in(cx, |pane, window, cx| pane.set_device(slug, window, cx));
					if known || shown.is_err() {
						return;
					}
				}
				let Some(wait) = retries.next() else { return };
				cx.background_executor().timer(wait).await;
			}
		}));
	}

	/// This device's slug is now `slug`: look again at a folder named by one.
	fn set_device(&mut self, slug: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
		if self.device == slug {
			return;
		}
		self.device = slug;
		if let Some(place) = self
			.place
			.clone()
			.filter(|place| path_here(place, None).is_none())
		{
			self.open(place, window, cx);
		}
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
			pane.set_device(None, window, cx);
			pane.load_device(window, cx);
		});
	}

	fn show_rows(&mut self, to_top: bool, cx: &mut Context<Self>) {
		let rows = self.rows.clone();
		self.source.update(cx, |source, cx| {
			source.set_rows(rows);
			cx.notify();
		});
		let sort = self.sort;
		self.list.update(cx, |list, cx| {
			if to_top {
				list.scroll_to_top();
			}
			list.set_sort(sort, cx);
		});
	}

	fn set_view(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
		self.session.update(cx, |session, cx| {
			session.view_mode = mode;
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
		} else if let Some(notice) = &self.notice {
			div()
				.debug_selector(|| "explorer-notice".into())
				.flex_1()
				.flex()
				.items_center()
				.justify_center()
				.p_4()
				.text_size(text_size)
				.text_color(text_color)
				.child(notice.clone())
				.into_any_element()
		} else {
			match session.view_mode {
				ViewMode::List => self.list.clone().into_any_element(),
				ViewMode::Grid => self.grid.clone().into_any_element(),
			}
		};
		div()
			.key_context(KEY_CONTEXT)
			.track_focus(&self.focus)
			// Escape returns from a search to the folder.
			.on_action(cx.listener(|pane, _: &CloseSearch, _, cx| {
				pane.session
					.update(cx, |session, cx| session.close_search(cx));
			}))
			.on_action(cx.listener(|pane, _: &Open, window, cx| {
				pane.run_command(MenuCommand::Open, window, cx)
			}))
			.on_action(cx.listener(|pane, _: &Rename, window, cx| {
				pane.run_command(MenuCommand::Rename, window, cx)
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
			.child(view)
			.child(self.dialogs.clone())
			.child(self.toasts.clone())
			// The window's overlay slot for menus. `src/root.rs` hosts it once
			// W1-0b and W1-8 meet there; until then the pane does, since only
			// its menus open in the window.
			.child(sd_native_ui::layer::slot(window, cx))
	}
}
