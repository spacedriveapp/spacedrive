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

use std::path::PathBuf;

use gpui::{
	div, AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
	InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, Styled as _,
	Subscription, Window,
};

use sd_native_model::{ExplorerMode, ExplorerSession, Row, Selection, VecRowSource, ViewMode};
use sd_native_services::wire::{DirectorySortBy, SdPath};
use sd_native_ui::{DialogHost, ToastHost};

use crate::actions::{Copy, Cut, Open, Paste, Rename, Trash, ViewGrid, ViewList};
use crate::context_menu::MenuCommand;
use crate::grid::{GridEvent, GridView};
use crate::list::{local, ListEvent, ListView};
use crate::ops::flows::{self, DeletePermanently, PasteMove};
use crate::rename::RenameField;
use crate::search::{CloseSearch, SearchResults};
use crate::KEY_CONTEXT;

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
	pub(crate) dir: Option<PathBuf>,
	pub(crate) rows: Vec<Row>,
	sort: DirectorySortBy,
	pub(crate) renaming: Option<(Entity<RenameField>, Subscription)>,
	/// Every toast shown, for the tests.
	#[cfg(test)]
	pub(crate) toast_log: std::cell::RefCell<Vec<sd_native_ui::Toast>>,
	/// Made on the first render, which has the window they need.
	subscriptions: Vec<Subscription>,
	focused_once: bool,
}

/// The folder on this disk the session browses; none while it searches.
fn session_folder(session: &Entity<ExplorerSession>, cx: &App) -> Option<PathBuf> {
	match session.read(cx).path() {
		Some(SdPath::Physical { path, .. }) => Some(path.clone()),
		_ => None,
	}
}

impl ExplorerPane {
	pub fn build(session: Entity<ExplorerSession>, cx: &mut App) -> Entity<ExplorerPane> {
		flows::bind_keys(cx);
		let search = SearchResults::build(session.clone(), cx);
		cx.new(|cx| {
			let dir = session_folder(&session, cx).or_else(local::home);
			let rows = dir
				.as_deref()
				.and_then(|dir| local::read_dir(dir).ok())
				.unwrap_or_default();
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
				dir,
				rows,
				sort: DirectorySortBy::Name,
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
					pane.search_started(window, cx);
				}
				let target = session_folder(&session, cx);
				if let Some(path) = target.filter(|path| pane.dir.as_ref() != Some(path)) {
					pane.navigate(path, cx);
				}
				cx.notify();
			}),
		];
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

	/// Open a folder. A folder that cannot be read leaves the pane where it
	/// is.
	fn navigate(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
		let Ok(mut rows) = local::read_dir(&dir) else {
			return;
		};
		local::sort_rows(&mut rows, self.sort);
		self.rows = rows;
		self.dir = Some(dir);
		self.selection.update(cx, |selection, cx| {
			selection.clear();
			cx.notify();
		});
		self.show_rows(true, cx);
	}

	/// Read the folder again after a file op, keeping the scroll position
	/// and what is still selected.
	pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
		let Some(Ok(mut rows)) = self.dir.as_deref().map(local::read_dir) else {
			return;
		};
		local::sort_rows(&mut rows, self.sort);
		self.rows = rows;
		self.show_rows(false, cx);
		let source = self.source.clone();
		self.selection.update(cx, |selection, cx| {
			selection.retain_present(source.read(cx));
			cx.notify();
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
		let session = self.session.read(cx);
		let view: AnyElement = if session.is_searching() {
			self.search.clone().into_any_element()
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
