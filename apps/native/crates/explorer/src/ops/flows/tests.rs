//! The file-op flows on a real pane in a test window: real keys, menus and
//! dialogs, the in-memory daemon behind a client that records every request,
//! and a scratch folder on disk for the listing. Nothing on disk is changed:
//! the in-memory daemon only edits its own rows.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use gpui::{div, point, px, Modifiers, TestAppContext, VisualTestContext};
use gpui::{IntoElement, ParentElement as _, Render, Styled as _};
use sd_native_model::adapters::dir::Paging;
use sd_native_model::session::SessionLink;
use sd_native_model::{ExplorerSession, RowId, WindowCx};
use sd_native_services::memory::{file, MemoryClient};
use sd_native_services::wire::{
	EntryKind, FileCopyInput, FileDeleteInput, FileRenameInput, JobReceipt, LibraryInfo,
};
use sd_native_services::{Clients, FileOpsClient};
use sd_native_ui::ToastKind;

use super::*;

const LIBRARY: RowId = RowId::from_u128(7);

#[cfg(target_os = "macos")]
const TRASH_KEYS: &str = "cmd-backspace";
#[cfg(not(target_os = "macos"))]
const TRASH_KEYS: &str = "delete";

#[derive(Clone, Debug)]
enum Request {
	Rename(FileRenameInput),
	Delete(FileDeleteInput),
	Copy(FileCopyInput),
}

type Reply<'a> = Pin<Box<dyn Future<Output = gpui::Result<JobReceipt>> + Send + 'a>>;

/// The in-memory daemon's file ops, recording each request.
struct Recorder {
	memory: Arc<MemoryClient>,
	sent: Mutex<Vec<Request>>,
}

impl FileOpsClient for Recorder {
	fn rename<'life0, 'async_trait>(
		&'life0 self,
		library: RowId,
		input: FileRenameInput,
	) -> Reply<'async_trait>
	where
		'life0: 'async_trait,
		Self: 'async_trait,
	{
		self.sent
			.lock()
			.unwrap()
			.push(Request::Rename(input.clone()));
		self.memory.rename(library, input)
	}

	fn delete<'life0, 'async_trait>(
		&'life0 self,
		library: RowId,
		input: FileDeleteInput,
	) -> Reply<'async_trait>
	where
		'life0: 'async_trait,
		Self: 'async_trait,
	{
		self.sent
			.lock()
			.unwrap()
			.push(Request::Delete(input.clone()));
		self.memory.delete(library, input)
	}

	fn copy<'life0, 'async_trait>(
		&'life0 self,
		library: RowId,
		input: FileCopyInput,
	) -> Reply<'async_trait>
	where
		'life0: 'async_trait,
		Self: 'async_trait,
	{
		self.sent.lock().unwrap().push(Request::Copy(input.clone()));
		self.memory.copy(library, input)
	}
}

/// `path` as the pane's rows, read from disk, address it. The in-memory
/// daemon matches whole paths, device included.
fn local(path: impl Into<PathBuf>) -> SdPath {
	SdPath::Physical {
		device_slug: "local".into(),
		path: path.into(),
	}
}

/// A folder of this test's own, removed when it ends.
struct Scratch(PathBuf);

impl Scratch {
	/// `a.txt`, `b.txt` and an empty folder `Docs`.
	fn new(name: &str) -> Self {
		let root = std::env::temp_dir().join(format!("sd203-{name}-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&root);
		std::fs::create_dir_all(root.join("Docs")).unwrap();
		std::fs::write(root.join("a.txt"), "a").unwrap();
		std::fs::write(root.join("b.txt"), "b").unwrap();
		Scratch(root)
	}
}

impl Drop for Scratch {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

struct Host(Entity<ExplorerPane>);

impl Render for Host {
	fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
		div().size_full().child(self.0.clone())
	}
}

struct Fixture {
	pane: Entity<ExplorerPane>,
	session: Entity<ExplorerSession>,
	recorder: Arc<Recorder>,
	scratch: Scratch,
	cx: VisualTestContext,
}

fn fixture(name: &str, cx: &mut TestAppContext) -> Fixture {
	crate::search::install_test_runtime(cx);
	let scratch = Scratch::new(name);
	let dir = local(scratch.0.clone());
	let memory = Arc::new(MemoryClient::online(vec![LibraryInfo {
		id: LIBRARY,
		name: "Scratch".into(),
	}]));
	memory.set_folder(
		dir.clone(),
		vec![
			file(&dir, "a.txt", EntryKind::File),
			file(&dir, "b.txt", EntryKind::File),
			file(&dir, "Docs", EntryKind::Directory),
		],
	);
	memory.set_folder(local(scratch.0.join("Docs")), Vec::new());
	let recorder = Arc::new(Recorder {
		memory: memory.clone(),
		sent: Mutex::default(),
	});
	let mut clients = Clients::from_one(memory.clone());
	clients.file_ops = recorder.clone();

	cx.update(|cx| {
		cx.set_global(sd_native_theme::Theme::dark());
		crate::register(cx);
		// Dialogs open in place, so a click on one does not chase it.
		cx.set_reduce_motion(true);
	});
	let session = cx.new(|_| ExplorerSession::new(ExplorerMode::Browse(dir)));
	session.update(cx, |session, cx| {
		session.connect(
			SessionLink {
				library: LIBRARY,
				explorer: memory.clone(),
				search: Some(memory),
				events: None,
				group: None,
				paging: Paging::Paged,
			},
			cx,
		)
	});
	let pane = cx.update(|cx| ExplorerPane::build(session.clone(), cx));
	let (_, vcx) = cx.add_window_view(|_, _| Host(pane.clone()));
	vcx.update(|window, cx| {
		WindowCx {
			clients,
			library_id: Some(LIBRARY),
			events: tokio::sync::broadcast::channel(16).0,
		}
		.install(window, cx);
		window.activate_window();
	});
	vcx.run_until_parked();
	Fixture {
		pane,
		session,
		recorder,
		scratch,
		cx: vcx.clone(),
	}
}

impl Fixture {
	fn select(&mut self, names: &[&str]) {
		self.pane.update(&mut self.cx, |pane, cx| {
			let ids: Vec<RowId> = pane
				.rows
				.iter()
				.filter(|row| names.contains(&row.name.as_ref()))
				.map(|row| row.id)
				.collect();
			assert_eq!(ids.len(), names.len(), "{names:?} are listed");
			pane.selection.update(cx, |selection, cx| {
				selection.select_ids(ids);
				cx.notify();
			});
		});
		self.cx.run_until_parked();
	}

	fn selected(&self) -> usize {
		self.pane
			.read_with(&self.cx, |pane, cx| pane.selected_rows(cx).len())
	}

	fn press(&mut self, keys: &str) {
		self.cx.simulate_keystrokes(keys);
	}

	fn run(&mut self, command: MenuCommand) {
		let pane = self.pane.clone();
		self.cx
			.update(|window, cx| pane.update(cx, |pane, cx| pane.run_command(command, window, cx)));
		self.cx.run_until_parked();
	}

	fn go(&mut self, dir: &Path) {
		let mode = ExplorerMode::Browse(local(dir));
		self.session
			.update(&mut self.cx, |session, cx| session.navigate(mode, cx));
		self.cx.run_until_parked();
	}

	fn search(&mut self) {
		self.session.update(&mut self.cx, |session, cx| {
			session.search("txt".into(), true, cx)
		});
		self.cx.run_until_parked();
		assert!(self
			.session
			.read_with(&self.cx, |session, _| session.is_searching()));
	}

	fn close_search(&mut self) {
		self.session
			.update(&mut self.cx, |session, cx| session.close_search(cx));
		self.cx.run_until_parked();
	}

	fn sent(&self) -> Vec<Request> {
		self.recorder.sent.lock().unwrap().clone()
	}

	fn dialog_open(&self) -> bool {
		self.pane
			.read_with(&self.cx, |pane, cx| pane.dialogs.read(cx).has_open())
	}

	fn renaming(&self) -> bool {
		self.pane
			.read_with(&self.cx, |pane, _| pane.renaming.is_some())
	}

	fn clip(&self) -> Option<Clip> {
		self.cx.read(|cx| Clipboard::get(cx).cloned())
	}

	/// Every toast shown so far, once the folder has reloaded twice.
	fn toasts(&self) -> Vec<Toast> {
		for wait in RELOAD_AFTER {
			self.cx.executor().advance_clock(wait);
			self.cx.run_until_parked();
		}
		self.pane
			.read_with(&self.cx, |pane, _| pane.toast_log.borrow().clone())
	}
}

#[gpui::test]
fn permanent_delete_names_the_count_and_focuses_cancel(cx: &mut TestAppContext) {
	let mut f = fixture("count", cx);
	f.select(&["a.txt", "b.txt"]);
	f.press(DELETE_KEYS);

	let pane = f.pane.clone();
	f.cx.update(|window, cx| {
		let host = pane.read(cx).dialogs.read(cx);
		let (_, dialog) = host.top().expect("the dialog is open");
		let (title, description) = dialog.text();
		assert_eq!(title, "Delete 2 items");
		assert!(description
			.expect("a description")
			.starts_with("Deletes 2 items permanently."));
		assert!(host.is_close_focused(window), "Cancel has focus");
	});
	assert!(f.sent().is_empty());
}

#[gpui::test]
fn cancel_escape_and_enter_in_the_real_dialog_delete_nothing(cx: &mut TestAppContext) {
	let mut f = fixture("cancel", cx);
	f.select(&["a.txt", "b.txt"]);
	for way in ["click", "escape", "enter", "space"] {
		f.press(DELETE_KEYS);
		assert!(f.dialog_open(), "{way}");
		if way == "click" {
			let cancel = f.cx.debug_bounds("dialog-close").expect("Cancel is drawn");
			f.cx.simulate_click(cancel.center(), Modifiers::none());
			f.cx.run_until_parked();
		} else {
			f.press(way);
		}
		assert!(!f.dialog_open(), "{way} closes the dialog");
		assert!(f.sent().is_empty(), "{way} sends nothing");
		assert_eq!(f.selected(), 2, "{way} keeps the selection");
	}

	// The same dialog, confirmed, does send: the checks above can fail.
	f.press(DELETE_KEYS);
	let pane = f.pane.clone();
	f.cx.update(|window, cx| {
		let dialogs = pane.read(cx).dialogs.clone();
		dialogs.update(cx, |host, cx| {
			let id = host.top().expect("open").0;
			host.resolve(id, DialogResult::Confirmed, window, cx);
		});
	});
	f.cx.run_until_parked();
	assert!(matches!(f.sent().as_slice(), [Request::Delete(input)] if input.permanent));
}

#[gpui::test]
fn no_file_command_acts_on_hidden_rows_during_a_search(cx: &mut TestAppContext) {
	let mut f = fixture("hidden", cx);
	// Something to paste, so a paste has every reason to send.
	f.select(&["b.txt"]);
	f.press("secondary-c");
	let clip = f.clip();
	assert!(clip.is_some());

	f.select(&["a.txt"]);
	f.search();
	assert_eq!(
		f.selected(),
		1,
		"the folder's selection outlives the search"
	);

	let quiet = |f: &Fixture, what: &str| {
		assert!(f.sent().is_empty(), "{what} sent {:?}", f.sent());
		assert!(!f.dialog_open(), "{what} opened a dialog");
		assert!(!f.renaming(), "{what} started a rename");
		assert_eq!(f.clip(), clip, "{what} changed the clipboard");
	};
	for keys in [
		"enter",
		TRASH_KEYS,
		DELETE_KEYS,
		"secondary-c",
		"secondary-x",
		"secondary-v",
		"secondary-alt-v",
	] {
		f.press(keys);
		quiet(&f, keys);
	}
	for command in [
		MenuCommand::Rename,
		MenuCommand::Copy,
		MenuCommand::Cut,
		MenuCommand::Paste,
		MenuCommand::Trash,
	] {
		f.run(command);
		quiet(&f, command.id());
	}

	// A menu opened on the folder, still open when the search starts.
	f.close_search();
	let pane = f.pane.clone();
	f.cx.update(|window, cx| {
		pane.update(cx, |pane, cx| {
			let row = pane.selected_rows(cx)[0].id;
			pane.show_menu(Some(row), point(px(40.0), px(40.0)), window, cx)
		})
	});
	f.cx.run_until_parked();
	f.search();
	// The last row: Move to Trash.
	f.press("end enter");
	quiet(&f, "an open menu");

	// Back in the folder the same selection and key do send.
	f.close_search();
	assert_eq!(f.selected(), 1);
	f.press(TRASH_KEYS);
	assert!(matches!(f.sent().as_slice(), [Request::Delete(input)] if !input.permanent));
}

#[gpui::test]
fn starting_a_search_ends_a_rename_without_committing(cx: &mut TestAppContext) {
	let mut f = fixture("rename-search", cx);
	f.select(&["a.txt"]);
	f.press("enter");
	assert!(f.renaming());
	f.cx.simulate_input("changed");
	f.search();
	assert!(!f.renaming());
	assert!(f.sent().is_empty());
	f.close_search();
	assert!(!f.renaming());
	assert!(f.sent().is_empty());
}

#[gpui::test]
fn starting_a_search_cancels_an_open_delete_dialog(cx: &mut TestAppContext) {
	let mut f = fixture("dialog-search", cx);
	f.select(&["a.txt"]);
	f.press(DELETE_KEYS);
	assert!(f.dialog_open());
	f.search();
	assert!(!f.dialog_open());
	assert!(f.sent().is_empty());
}

#[gpui::test]
fn a_click_elsewhere_in_the_pane_commits_a_rename(cx: &mut TestAppContext) {
	let mut f = fixture("rename-click", cx);
	f.select(&["a.txt"]);
	f.press("enter");
	assert!(f.renaming());
	f.cx.simulate_input("changed");
	let corner = f.cx.update(|window, _| {
		let size = window.viewport_size();
		point(size.width / 2.0, size.height - px(20.0))
	});
	f.cx.simulate_click(corner, Modifiers::none());
	f.cx.run_until_parked();
	assert!(!f.renaming());
	assert!(
		matches!(f.sent().as_slice(), [Request::Rename(input)] if input.new_name == "changed.txt")
	);
}

/// The daemon answered every op with a receipt: the job is queued, no more.
#[gpui::test]
fn a_receipt_is_not_success_and_a_cut_stays_on_the_clipboard(cx: &mut TestAppContext) {
	let mut f = fixture("queued", cx);
	let (root, docs) = (f.scratch.0.clone(), f.scratch.0.join("Docs"));

	f.select(&["a.txt"]);
	f.press("secondary-c");
	f.go(&docs);
	f.press("secondary-v");
	f.go(&root);
	f.select(&["b.txt"]);
	f.press("secondary-x");
	let cut = f.clip().expect("a cut");
	assert_eq!(cut.op, ClipOp::Cut);
	f.go(&docs);
	f.press("secondary-v");
	let queued = f.toasts();
	assert_eq!(f.clip(), Some(cut), "a queued move does not clear the cut");
	assert_eq!(queued.len(), 2, "{queued:?}");

	f.go(&root);
	f.select(&["a.txt"]);
	f.press("enter");
	f.cx.simulate_input("changed");
	f.press("enter");
	// The disk is untouched, so the listing still has both files; give the
	// in-memory daemon the same rows again.
	let dir = local(root);
	f.recorder.memory.set_folder(
		dir.clone(),
		vec![
			file(&dir, "a.txt", EntryKind::File),
			file(&dir, "b.txt", EntryKind::File),
		],
	);
	f.select(&["a.txt"]);
	f.press(TRASH_KEYS);
	f.select(&["b.txt"]);
	f.press(DELETE_KEYS);
	let pane = f.pane.clone();
	f.cx.update(|window, cx| {
		let dialogs = pane.read(cx).dialogs.clone();
		dialogs.update(cx, |host, cx| {
			let id = host.top().expect("open").0;
			host.resolve(id, DialogResult::Confirmed, window, cx);
		});
	});
	f.cx.run_until_parked();

	let sent = f.sent();
	assert!(
		matches!(
			sent.as_slice(),
			[
				Request::Copy(copy),
				Request::Copy(cut),
				Request::Rename(_),
				Request::Delete(trash),
				Request::Delete(delete),
			] if !copy.move_files && cut.move_files && !trash.permanent && delete.permanent
		),
		"{sent:?}"
	);
	let toasts = f.toasts();
	let titles: Vec<&str> = toasts.iter().map(|toast| toast.title.as_ref()).collect();
	assert_eq!(
		titles,
		[
			"Requested copy of 'a.txt'",
			"Requested move of 'b.txt'",
			"Requested rename of 'a.txt' to 'changed.txt'",
			"Requested move of 'a.txt' to the Trash",
			"Requested permanent delete of 'b.txt'",
		]
	);
	for toast in &toasts {
		assert_eq!(toast.kind, ToastKind::Info, "{toast:?}");
		assert_eq!(toast.body, None);
	}
	// Nor did a later update turn a shown toast into anything else.
	let on_screen = f
		.pane
		.read_with(&f.cx, |pane, cx| pane.toasts.read(cx).len());
	assert_eq!(on_screen, toasts.len());
}
