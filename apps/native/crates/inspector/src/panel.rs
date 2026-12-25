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

	/// The client and library this panel reads through. A panel follows its
	/// window's installed context itself when it draws, so this is for a host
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
		// The window's context changes under the panel: a cold launch opens
		// the window before the daemon is ready (no library), then binds one.
		// Take the installed context whenever its library differs, and read.
		let installed = WindowCx::get(window, cx)
			.filter(|installed| {
				self.context
					.as_ref()
					.is_none_or(|known| known.library_id != installed.library_id)
			})
			.cloned();
		if let Some(installed) = installed {
			if self.context.is_some() {
				// Another library: the last answer and read are not for it.
				self.detail = None;
				self.requested = None;
				// Dropping the task cancels a read still out for the old
				// library; a read for no library would not replace it.
				self._read = None;
			}
			self.context = Some(installed);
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

#[cfg(test)]
mod tests {
	use std::sync::Arc;
	use std::time::Duration;

	use gpui::{TestAppContext, VisualTestContext};
	use sd_native_model::{Row, WindowCx};
	use sd_native_services::memory::{file, local, MemoryClient};
	use sd_native_services::wire::EntryKind;
	use sd_native_services::Clients;
	use tokio::sync::broadcast;
	use uuid::Uuid;

	use super::*;

	const LIBRARY: Uuid = Uuid::from_u128(0xa);

	fn install(clients: &Clients, library: Option<Uuid>, vcx: &mut VisualTestContext) {
		let clients = clients.clone();
		vcx.update(|window, cx| {
			WindowCx {
				clients,
				library_id: library,
				events: broadcast::channel(16).0,
			}
			.install(window, cx);
			window.refresh();
		});
		vcx.run_until_parked();
	}

	/// The window opens before the daemon is ready, so its context has no
	/// library. When the library binds and the context is installed again,
	/// the panel reads the selected file.
	#[gpui::test]
	fn reads_once_the_library_binds_after_open(cx: &mut TestAppContext) {
		let dir = local("/Users/me");
		let photo = file(&dir, "beach.jpg", EntryKind::File);
		let memory = Arc::new(MemoryClient::online(Vec::new()));
		memory.set_folder(dir, vec![photo.clone()]);
		let clients = Clients::from_one(memory);

		cx.update(|cx| cx.set_global(sd_native_theme::Theme::dark()));
		let (panel, vcx) = cx.add_window_view(|_, _| InspectorPanel {
			open: true,
			rows: Vec::new(),
			detail: None,
			requested: None,
			context: None,
			window: None,
			_read: None,
		});
		install(&clients, None, vcx);
		panel.update(vcx, |panel, cx| {
			panel.set_selection(vec![Row::from(&photo)], cx)
		});
		vcx.run_until_parked();
		panel.read_with(vcx, |panel, _| {
			assert_eq!(panel.requested, None, "no library, no read");
			assert!(panel.detail.is_none());
		});

		install(&clients, Some(LIBRARY), vcx);
		panel.read_with(vcx, |panel, _| {
			assert_eq!(
				panel
					.context
					.as_ref()
					.and_then(|context| context.library_id),
				Some(LIBRARY)
			);
			assert_eq!(panel.requested, Some(photo.id), "the read was issued");
		});

		// The read runs on a thread of its own; wait for its answer.
		vcx.executor().allow_parking();
		for _ in 0..200 {
			vcx.run_until_parked();
			if panel.read_with(vcx, |panel, _| panel.detail.is_some()) {
				break;
			}
			std::thread::sleep(Duration::from_millis(10));
		}
		panel.read_with(vcx, |panel, _| {
			assert_eq!(panel.detail.as_ref(), Some(&photo));
		});
	}

	/// A read still out for a library that closes must not land after the
	/// window's context has no library.
	#[gpui::test]
	fn a_read_for_a_closed_library_does_not_land(cx: &mut TestAppContext) {
		let dir = local("/Users/me");
		let photo = file(&dir, "beach.jpg", EntryKind::File);
		let memory = Arc::new(MemoryClient::online(Vec::new()));
		memory.set_folder(dir, vec![photo.clone()]);
		let clients = Clients::from_one(memory);

		cx.update(|cx| cx.set_global(sd_native_theme::Theme::dark()));
		let (panel, vcx) = cx.add_window_view(|_, _| InspectorPanel {
			open: true,
			rows: Vec::new(),
			detail: None,
			requested: None,
			context: None,
			window: None,
			_read: None,
		});
		install(&clients, None, vcx);
		panel.update(vcx, |panel, cx| {
			panel.set_selection(vec![Row::from(&photo)], cx)
		});
		vcx.run_until_parked();

		// Bind the library and draw, which issues the read, without running
		// the foreground executor: the read's task cannot take its answer yet.
		let bound = clients.clone();
		vcx.update(|window, cx| {
			WindowCx {
				clients: bound,
				library_id: Some(LIBRARY),
				events: broadcast::channel(16).0,
			}
			.install(window, cx);
			window.refresh();
		});
		panel.read_with(vcx, |panel, _| {
			assert_eq!(panel.requested, Some(photo.id), "the read was issued");
		});
		// Its thread answers in the meantime.
		std::thread::sleep(Duration::from_millis(200));

		// The library closes before the answer is taken.
		install(&clients, None, vcx);
		vcx.executor().allow_parking();
		for _ in 0..20 {
			vcx.run_until_parked();
			std::thread::sleep(Duration::from_millis(10));
		}
		panel.read_with(vcx, |panel, _| {
			assert_eq!(
				panel
					.context
					.as_ref()
					.and_then(|context| context.library_id),
				None
			);
			assert!(panel.detail.is_none(), "the old library's read landed");
		});
	}
}
