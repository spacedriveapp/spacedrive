//! The explorer pane the shell mounts over its content area, and the focus
//! target the explorer's key bindings apply in. It shows the list view (W1-3,
//! SD-112) over the user's home folder, read from disk, until the session and
//! the live row source (W1-2, SD-120) feed it from the daemon, and the grid
//! (W1-4) joins it.
//!
//! The pane takes focus when it first renders and on every press inside it,
//! so its `Explorer` key context is on the dispatch path (W1-10, SD-114).

use std::path::PathBuf;

use gpui::{
	div, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
	IntoElement, MouseButton, ParentElement as _, Render, Styled as _, Subscription, Window,
};

use sd_native_model::{Row, Selection, VecRowSource};
use sd_native_services::wire::{DirectorySortBy, SdPath};

use crate::list::{local, ListEvent, ListView};
use crate::KEY_CONTEXT;

pub struct ExplorerPane {
	focus: FocusHandle,
	list: Entity<ListView<VecRowSource>>,
	source: Entity<VecRowSource>,
	selection: Entity<Selection>,
	dir: Option<PathBuf>,
	rows: Vec<Row>,
	sort: DirectorySortBy,
	_list_events: Subscription,
	focused_once: bool,
}

impl ExplorerPane {
	pub fn build(cx: &mut App) -> Entity<ExplorerPane> {
		cx.new(|cx| {
			let dir = local::home();
			let rows = dir
				.as_deref()
				.and_then(|dir| local::read_dir(dir).ok())
				.unwrap_or_default();
			let selection = cx.new(|_| Selection::default());
			let source = cx.new(|_| VecRowSource::new(rows.clone()));
			let list = cx.new(|cx| ListView::new(source.clone(), selection.clone(), cx));
			let _list_events = cx.subscribe(
				&list,
				|pane: &mut ExplorerPane, _, event: &ListEvent, cx| pane.list_event(event, cx),
			);
			ExplorerPane {
				focus: cx.focus_handle(),
				list,
				source,
				selection,
				dir,
				rows,
				sort: DirectorySortBy::Name,
				_list_events,
				focused_once: false,
			}
		})
	}

	fn list_event(&mut self, event: &ListEvent, cx: &mut Context<Self>) {
		match event {
			ListEvent::Sort(sort) => {
				self.sort = *sort;
				local::sort_rows(&mut self.rows, *sort);
				self.show_rows(cx);
			}
			ListEvent::Open(id) => {
				let folder = self.rows.iter().find(|row| row.id == *id && row.is_dir);
				if let Some(SdPath::Physical { path, .. }) = folder.map(|row| &row.sd_path) {
					self.navigate(path.clone(), cx);
				}
			}
			ListEvent::ContextMenu { .. } => {}
		}
	}

	/// Open a folder, as a double-click on one does. A folder that cannot be
	/// read leaves the pane where it is.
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
		self.show_rows(cx);
	}

	fn show_rows(&mut self, cx: &mut Context<Self>) {
		let rows = self.rows.clone();
		self.source.update(cx, |source, cx| {
			source.set_rows(rows);
			cx.notify();
		});
		let sort = self.sort;
		self.list.update(cx, |list, cx| {
			list.scroll_to_top();
			list.set_sort(sort, cx);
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
		}
		let focus = self.focus.clone();
		div()
			.key_context(KEY_CONTEXT)
			.track_focus(&self.focus)
			.on_mouse_down(MouseButton::Left, move |_, window, cx| {
				window.focus(&focus, cx);
			})
			.size_full()
			.flex()
			.flex_col()
			.child(self.list.clone())
	}
}
