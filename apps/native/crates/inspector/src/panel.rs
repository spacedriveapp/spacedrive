//! The inspector panel the shell mounts beside the explorer: 280px, toggled
//! by Command-I and the top bar, and showing what the selection is.
//!
//! The panel owns no selection. The explorer (or the shell for it) hands the
//! selected rows over with [`InspectorPanel::set_selection`], and the window's
//! [`WindowCx`] gives it the client for `files.by_id`, which it asks for
//! when exactly one row is selected. Until that answers, the row alone fills
//! the file variant.

use gpui::{
	AnyElement, App, AppContext as _, Context, Entity, Global, IntoElement, Render, Task,
	WeakEntity, Window, WindowId,
};

use sd_native_model::{Row, RowId, Selection, WindowCx};
use sd_native_services::wire::File;
use sd_native_theme::ActiveTheme as _;

use crate::content::Variant;
use crate::{fetch, view};

pub struct InspectorPanel {
	open: bool,
	/// The selected rows, the newest last.
	rows: Vec<Row>,
	/// The single selected file as `files.by_id` answered it.
	detail: Option<File>,
	/// The file the last read was for, so one selection reads once.
	requested: Option<RowId>,
	context: Option<WindowCx>,
	window: Option<WindowId>,
	_read: Option<Task<()>>,
}

/// Every panel, so a global action finds the one in the active window.
#[derive(Default)]
struct Panels(Vec<WeakEntity<InspectorPanel>>);

impl Global for Panels {}

impl InspectorPanel {
	/// A panel, open and empty.
	pub fn build(cx: &mut App) -> Entity<InspectorPanel> {
		let panel = cx.new(|_| InspectorPanel {
			open: true,
			rows: Vec::new(),
			detail: None,
			requested: None,
			context: None,
			window: None,
			_read: None,
		});
		cx.default_global::<Panels>().0.push(panel.downgrade());
		panel
	}

	pub fn is_open(&self) -> bool {
		self.open
	}

	pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
		if self.open != open {
			self.open = open;
			cx.notify();
		}
	}

	pub fn toggle(&mut self, cx: &mut Context<Self>) {
		self.set_open(!self.open, cx);
	}

	/// Which variant the selection gets.
	pub fn variant(&self) -> Variant {
		Variant::of(self.rows.len())
	}

	/// The selected rows, the newest last. Call it whenever the selection
	/// changes; the same rows again change nothing.
	pub fn set_selection(&mut self, rows: Vec<Row>, cx: &mut Context<Self>) {
		if rows == self.rows {
			return;
		}
		self.rows = rows;
		match self.rows.as_slice() {
			[only] => {
				if self.detail.as_ref().is_some_and(|file| file.id != only.id) {
					self.detail = None;
				}
			}
			_ => {
				self.detail = None;
				self.requested = None;
			}
		}
		self.read(cx);
		cx.notify();
	}

	/// The selection as rows of `source`: the focused row last, the rest in
	/// the source's order.
	pub fn rows_of(selection: &Selection, source: &dyn sd_native_model::RowSource) -> Vec<Row> {
		let mut rows: Vec<Row> = (0..source.len())
			.filter_map(|index| source.row(index))
			.filter(|row| selection.contains(row.id) && selection.focus != Some(row.id))
			.cloned()
			.collect();
		if let Some(focused) = selection
			.focus
			.and_then(|id| source.locate(id))
			.and_then(|index| source.row(index))
			.filter(|row| selection.contains(row.id))
		{
			rows.push(focused.clone());
		}
		rows
	}

	/// The client and library this panel reads through. A panel finds its
	/// window's context itself when it first draws, so this is for a host
	/// that has one in hand.
	pub fn set_context(&mut self, context: WindowCx, cx: &mut Context<Self>) {
		self.context = Some(context);
		self.read(cx);
	}

	/// Show `file` as the answer for the selected row, as a scene or test
	/// does in place of the daemon.
	pub fn set_detail(&mut self, file: File, cx: &mut Context<Self>) {
		if matches!(self.rows.as_slice(), [only] if only.id == file.id) {
			self.requested = Some(file.id);
			self.detail = Some(file);
			cx.notify();
		}
	}

	/// Ask the daemon for the one selected file, once.
	fn read(&mut self, cx: &mut Context<Self>) {
		let ([row], Some(context)) = (self.rows.as_slice(), self.context.as_ref()) else {
			return;
		};
		let Some(library) = context.library_id else {
			return;
		};
		let id = row.id;
		if self.requested == Some(id) {
			return;
		}
		self.requested = Some(id);
		let answer = fetch::by_id(context.clients.explorer.clone(), library, id);
		self._read = Some(cx.spawn(async move |this, cx| {
			let Ok(Ok(Some(file))) = answer.await else {
				return;
			};
			this.update(cx, |this, cx| this.set_detail(file, cx)).ok();
		}));
	}
}

/// Command-I: toggle the panel of the window the key went to.
pub(crate) fn toggle_active(cx: &mut App) {
	let active = cx.active_window().map(|window| window.window_id());
	let panels: Vec<_> = {
		let registry = cx.default_global::<Panels>();
		registry.0.retain(|panel| panel.upgrade().is_some());
		registry.0.clone()
	};
	let only_one = panels.len() == 1;
	for panel in panels.iter().filter_map(WeakEntity::upgrade) {
		let here = panel.read(cx).window;
		if here == active || (only_one && here.is_none()) {
			panel.update(cx, |panel, cx| panel.toggle(cx));
		}
	}
}

impl Render for InspectorPanel {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		self.window = Some(window.window_handle().window_id());
		if self.context.is_none() {
			self.context = WindowCx::get(window, cx).cloned();
			self.read(cx);
		}
		if !self.open {
			return gpui::Empty.into_any_element();
		}
		let theme = cx.theme();
		let content: AnyElement = match self.rows.as_slice() {
			[] => view::empty(theme),
			[row] => view::file(row, self.detail.as_ref(), cx),
			rows => view::multi(rows, cx),
		};
		view::frame(theme, content).into_any_element()
	}
}
