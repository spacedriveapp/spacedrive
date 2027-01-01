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
	CreateFolderInput, CreateFolderOutput, Device, EntryKind, FileConflictResolution,
	FileCopyInput, FileDeleteInput, FileRenameInput, JobReceipt, LibraryInfo, OperatingSystem,
};
use sd_native_services::{Clients, FileOpsClient};
use sd_native_ui::ToastKind;

use super::*;
use crate::pane::DEVICE_RETRY;
use crate::search::SearchField;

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
	CreateFolder(CreateFolderInput),
}

type Reply<'a> = Pin<Box<dyn Future<Output = gpui::Result<JobReceipt>> + Send + 'a>>;

/// The in-memory daemon's file ops, recording each request.
struct Recorder {
	memory: Arc<MemoryClient>,
	sent: Mutex<Vec<Request>>,
	/// Refuse every copy after this many.
	copies_allowed: Mutex<Option<usize>>,
	/// Lose the connection on a copy past `copies_allowed`, not refuse it.
	lose_connection: Mutex<bool>,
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

	fn create_folder<'life0, 'async_trait>(
		&'life0 self,
		library: RowId,
		input: CreateFolderInput,
	) -> std::pin::Pin<
		Box<
			dyn std::future::Future<Output = gpui::Result<CreateFolderOutput>>
				+ Send
				+ 'async_trait,
		>,
	>
	where
		'life0: 'async_trait,
		Self: 'async_trait,
	{
		self.sent
			.lock()
			.unwrap()
			.push(Request::CreateFolder(input.clone()));
		self.memory.create_folder(library, input)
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
		let mut sent = self.sent.lock().unwrap();
		sent.push(Request::Copy(input.clone()));
		let copies = sent
			.iter()
			.filter(|request| matches!(request, Request::Copy(_)))
			.count();
		if (*self.copies_allowed.lock().unwrap()).is_some_and(|allowed| copies > allowed) {
			if *self.lose_connection.lock().unwrap() {
				return Box::pin(async { Err(std::io::Error::other("connection reset").into()) });
			}
			let refused = sd_native_services::Refused("the disk is full".into());
			return Box::pin(async { Err(refused.into()) });
		}
		self.memory.copy(library, input)
	}
}

/// `path` as the pane's rows, read from disk, address it. The in-memory
/// daemon matches whole paths, device included.
fn local(path: impl Into<PathBuf>) -> SdPath {
	on("local", path)
}

fn on(device: &str, path: impl Into<PathBuf>) -> SdPath {
	SdPath::Physical {
		device_slug: device.into(),
		path: path.into(),
	}
}

/// The slugs the in-memory daemon gives this device and another.
const THIS: &str = "studio";
const OTHER: &str = "laptop";

fn devices() -> Vec<Device> {
	[THIS, OTHER]
		.into_iter()
		.enumerate()
		.map(|(n, slug)| Device {
			id: RowId::from_u128(n as u128 + 1),
			name: slug.into(),
			slug: slug.into(),
			os: OperatingSystem::MacOS,
			hardware_model: None,
			is_online: true,
			is_current: slug == THIS,
			is_paired: slug == OTHER,
			is_connected: slug == OTHER,
		})
		.collect()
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

struct Host(Entity<ExplorerPane>, Entity<SearchField>);

impl Render for Host {
	fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
		div()
			.size_full()
			.flex()
			.flex_col()
			.child(self.1.clone())
			.child(div().flex_1().min_h_0().child(self.0.clone()))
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
	fixture_on("local", devices(), name, cx)
}

/// A pane built on a session at the scratch folder's path on `device`, with
/// a daemon that lists `known` devices.
fn fixture_on(device: &str, known: Vec<Device>, name: &str, cx: &mut TestAppContext) -> Fixture {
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
	memory.set_devices(known);
	let recorder = Arc::new(Recorder {
		memory: memory.clone(),
		sent: Mutex::default(),
		copies_allowed: Mutex::default(),
		lose_connection: Mutex::default(),
	});
	let mut clients = Clients::from_one(memory.clone());
	clients.file_ops = recorder.clone();

	cx.update(|cx| {
		cx.set_global(sd_native_theme::Theme::dark());
		crate::register(cx);
		// Dialogs open in place, so a click on one does not chase it.
		cx.set_reduce_motion(true);
	});
	let session =
		cx.new(|_| ExplorerSession::new(ExplorerMode::Browse(on(device, scratch.0.clone()))));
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
	let search = cx.update(|cx| SearchField::build(session.clone(), cx));
	let (_, vcx) = cx.add_window_view(|_, _| Host(pane.clone(), search));
	vcx.update(|window, cx| {
		WindowCx {
			clients,
			library_id: Some(LIBRARY),
			events: tokio::sync::broadcast::channel(16).0,
		}
		.install(window, cx);
		window.activate_window();
		window.refresh();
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
		self.go_to(local(dir));
	}

	fn go_to(&mut self, dir: SdPath) {
		let mode = ExplorerMode::Browse(dir);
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

	fn names(&self) -> Vec<String> {
		self.pane.read_with(&self.cx, |pane, _| {
			pane.rows.iter().map(|row| row.name.to_string()).collect()
		})
	}

	fn notice(&self) -> Option<String> {
		self.pane.read_with(&self.cx, |pane, _| {
			pane.notice.as_ref().map(|n| n.to_string())
		})
	}

	/// Fire every file command at whatever the pane shows, with `a.txt` on
	/// the clipboard, and check that none of them does anything.
	fn assert_nothing_acts(&mut self) {
		let a = local(self.scratch.0.join("elsewhere/a.txt"));
		let clip = Clip {
			op: ClipOp::Copy,
			paths: vec![a],
			names: vec!["a.txt".into()],
			folders_only: false,
		};
		self.cx
			.update(|_, cx| Clipboard::set(Some(clip.clone()), cx));
		for keys in [
			TRASH_KEYS,
			DELETE_KEYS,
			"secondary-c",
			"secondary-x",
			"secondary-v",
			"secondary-alt-v",
			"enter",
		] {
			// Whatever rows are there, the user could select one.
			if self.names().contains(&"a.txt".to_string()) {
				self.select(&["a.txt"]);
			}
			self.press(keys);
			assert!(self.sent().is_empty(), "{keys} sent {:?}", self.sent());
			assert!(!self.dialog_open(), "{keys} opened a dialog");
			assert!(!self.renaming(), "{keys} started a rename");
			assert_eq!(self.clip(), Some(clip.clone()), "{keys} changed the clip");
		}
		for command in [
			MenuCommand::Rename,
			MenuCommand::Copy,
			MenuCommand::Cut,
			MenuCommand::Paste,
			MenuCommand::Trash,
		] {
			self.run(command);
			assert!(self.sent().is_empty(), "{} sent", command.id());
			assert!(!self.renaming());
			assert_eq!(self.clip(), Some(clip.clone()));
		}
		assert_eq!(self.names(), Vec::<String>::new());
		assert_eq!(self.selected(), 0);
		assert!(self
			.pane
			.read_with(&self.cx, |pane, _| pane.current_folder().is_none()));
		assert!(self.notice().is_some(), "the pane says why it is empty");
		assert!(self.cx.debug_bounds("explorer-notice").is_some());
	}

	/// Copy `a.txt` and `b.txt`, then paste into Docs, which holds `b.txt`.
	/// The dialog is left open, and `a.txt` turns up in Docs behind it.
	fn paste_over_b(&mut self) {
		let docs = self.scratch.0.join("Docs");
		std::fs::write(docs.join("b.txt"), "old").unwrap();
		self.select(&["a.txt", "b.txt"]);
		self.press("secondary-c");
		self.go(&docs);
		self.press("secondary-v");
		assert_eq!(
			self.dialog_text().as_deref(),
			Some("An item named 'b.txt' is already in this folder.")
		);
		std::fs::write(docs.join("a.txt"), "new here").unwrap();
	}

	/// Click Replace in the conflict dialog, then confirm it.
	fn replace(&mut self) {
		let row = self
			.cx
			.debug_bounds("conflict-Replace")
			.expect("Replace is drawn");
		self.cx.simulate_click(row.center(), Modifiers::none());
		self.cx.run_until_parked();
		self.press("enter");
		assert!(!self.dialog_open());
	}

	/// Cut `a.txt` and `b.txt`, then paste into Docs, which holds `b.txt`.
	/// The dialog is left open; Replace sends `b.txt` first, then `a.txt`.
	fn move_over_b(&mut self) {
		let docs = self.scratch.0.join("Docs");
		std::fs::write(docs.join("b.txt"), "old").unwrap();
		self.select(&["a.txt", "b.txt"]);
		self.press("secondary-x");
		self.go(&docs);
		self.press("secondary-v");
		assert!(self.dialog_open());
	}

	fn advance(&mut self, by: Duration) {
		self.cx.executor().advance_clock(by);
		self.cx.run_until_parked();
	}

	fn dialog_text(&self) -> Option<String> {
		self.pane.read_with(&self.cx, |pane, cx| {
			let (_, dialog) = pane.dialogs.read(cx).top()?;
			dialog.text().1.map(str::to_string)
		})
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

#[gpui::test]
fn a_pane_built_on_another_device_shows_and_does_nothing(cx: &mut TestAppContext) {
	// The path exists on this disk too: the slug alone tells them apart.
	let mut f = fixture_on(OTHER, devices(), "remote-build", cx);
	f.assert_nothing_acts();
	assert!(f.notice().unwrap().contains("another device (laptop)"));

	// This device's folders still work, by either name.
	for (device, sent) in [(THIS, 1), ("local", 2)] {
		f.go_to(on(device, f.scratch.0.clone()));
		assert_eq!(f.names(), ["a.txt", "b.txt", "Docs"], "{device}");
		assert_eq!(f.notice(), None);
		f.select(&[["a.txt", "b.txt"][sent - 1]]);
		f.press(TRASH_KEYS);
		assert_eq!(f.sent().len(), sent, "{device}");
	}
}

#[gpui::test]
fn navigating_to_another_device_leaves_nothing_to_act_on(cx: &mut TestAppContext) {
	let mut f = fixture("remote-nav", cx);
	f.select(&["a.txt"]);
	f.press("enter");
	assert!(f.renaming());
	f.cx.simulate_input("changed");
	// The very same path, on the other device.
	f.go_to(on(OTHER, f.scratch.0.clone()));
	assert!(!f.renaming());
	f.assert_nothing_acts();
}

#[gpui::test]
fn a_pane_built_on_this_devices_own_slug_lists_it_and_pastes(cx: &mut TestAppContext) {
	let mut f = fixture_on(THIS, devices(), "own-slug", cx);
	assert_eq!(f.names(), ["a.txt", "b.txt", "Docs"]);
	f.select(&["a.txt"]);
	f.press("secondary-c");
	f.go_to(on(THIS, f.scratch.0.join("Docs")));
	f.press("secondary-v");
	// Both ends carry one slug, which core needs to finish a move.
	assert!(matches!(
		f.sent().as_slice(),
		[Request::Copy(input)]
			if input.destination == local(f.scratch.0.join("Docs"))
				&& input.sources.paths == [local(f.scratch.0.join("a.txt"))]
	));
}

#[gpui::test]
fn until_this_devices_slug_is_known_only_local_is_shown(cx: &mut TestAppContext) {
	let mut f = fixture_on(THIS, Vec::new(), "no-slug", cx);
	f.assert_nothing_acts();
	assert!(f.notice().unwrap().contains("doesn't know yet"));
	f.go(&f.scratch.0.clone());
	assert_eq!(f.names().len(), 3);

	// The next visit asks the daemon again.
	f.recorder.memory.set_devices(devices());
	f.go_to(on(THIS, f.scratch.0.clone()));
	assert_eq!(f.names().len(), 3);
}

#[gpui::test]
fn a_folder_that_cannot_be_read_clears_the_old_one(cx: &mut TestAppContext) {
	let mut f = fixture("unreadable", cx);
	f.select(&["a.txt"]);
	f.press("enter");
	assert!(f.renaming());
	f.cx.simulate_input("changed");
	f.go(&f.scratch.0.join("missing"));
	assert!(!f.renaming());
	f.assert_nothing_acts();
	assert!(f.notice().unwrap().starts_with("Could not open "));

	f.go(&f.scratch.0.clone());
	assert_eq!(f.names(), ["a.txt", "b.txt", "Docs"]);
	assert_eq!(f.notice(), None);
	f.select(&["a.txt"]);
	f.press(TRASH_KEYS);
	assert_eq!(f.sent().len(), 1);
}

#[gpui::test]
fn a_reload_of_a_folder_that_vanished_clears_it(cx: &mut TestAppContext) {
	let mut f = fixture("vanished", cx);
	f.select(&["a.txt"]);
	std::fs::remove_dir_all(&f.scratch.0).unwrap();
	let pane = f.pane.clone();
	f.cx.update(|window, cx| pane.update(cx, |pane, cx| pane.reload(window, cx)));
	f.cx.run_until_parked();
	f.assert_nothing_acts();
}

#[gpui::test]
fn a_paste_into_a_folder_that_vanished_sends_nothing(cx: &mut TestAppContext) {
	let mut f = fixture("paste-vanished", cx);
	let docs = f.scratch.0.join("Docs");
	f.select(&["b.txt"]);
	f.press("secondary-c");
	f.go(&docs);
	std::fs::remove_dir(&docs).unwrap();
	f.press("secondary-v");
	assert!(f.sent().is_empty());
	let toasts = f.toasts();
	assert_eq!(toasts.len(), 1, "{toasts:?}");
	assert_eq!(toasts[0].kind, ToastKind::Error);
	assert_eq!(toasts[0].title.as_ref(), "Could not paste 'b.txt'");
}

/// The second guard: a command that runs after the session has moved but
/// before the pane has followed it.
#[gpui::test]
fn no_command_runs_while_the_pane_is_behind_the_session(cx: &mut TestAppContext) {
	let mut f = fixture("behind", cx);
	f.select(&["a.txt"]);
	let (pane, session) = (f.pane.clone(), f.session.clone());
	let docs = ExplorerMode::Browse(local(f.scratch.0.join("Docs")));
	f.cx.update(|window, cx| {
		session.update(cx, |session, cx| session.navigate(docs, cx));
		pane.update(cx, |pane, cx| {
			assert_eq!(pane.selected_rows(cx).len(), 1, "not followed yet");
			pane.run_command(MenuCommand::Trash, window, cx)
		});
	});
	f.cx.run_until_parked();
	assert!(f.sent().is_empty());
}

#[gpui::test]
fn replace_is_sent_only_for_the_names_the_dialog_showed(cx: &mut TestAppContext) {
	let mut f = fixture("replace", cx);
	f.paste_over_b();
	f.replace();
	let sent = f.sent();
	let [Request::Copy(named), Request::Copy(rest)] = sent.as_slice() else {
		panic!("{sent:?}");
	};
	assert!(named.overwrite);
	assert_eq!(named.sources.paths, [local(f.scratch.0.join("b.txt"))]);
	assert!(!rest.overwrite);
	assert_eq!(rest.on_conflict, Some(FileConflictResolution::Skip));
	assert_eq!(rest.sources.paths, [local(f.scratch.0.join("a.txt"))]);
}

#[gpui::test]
fn a_paste_reads_the_folder_again_before_it_asks(cx: &mut TestAppContext) {
	let mut f = fixture("reread", cx);
	let docs = f.scratch.0.join("Docs");
	f.select(&["b.txt"]);
	f.press("secondary-c");
	f.go(&docs);
	assert!(f.names().is_empty());
	std::fs::write(docs.join("B.txt"), "since the listing").unwrap();
	f.press("secondary-v");
	assert!(f.dialog_open(), "the dialog asks about the new file");
	assert!(f.sent().is_empty());
}

#[gpui::test]
fn a_half_refused_paste_says_so_and_reloads(cx: &mut TestAppContext) {
	let mut f = fixture("partial", cx);
	*f.recorder.copies_allowed.lock().unwrap() = Some(1);
	f.paste_over_b();
	f.replace();
	assert_eq!(f.sent().len(), 2);
	assert_eq!(f.names(), ["b.txt"], "not reloaded yet");
	let toasts = f.toasts();
	assert_eq!(toasts.len(), 1, "{toasts:?}");
	assert_eq!(toasts[0].kind, ToastKind::Error);
	assert_eq!(
		toasts[0].title.as_ref(),
		"Only part of the paste was requested"
	);
	assert_eq!(
		toasts[0].body.as_ref().map(|body| body.as_ref()),
		Some("Requested copy of 'b.txt'. Refused: 'a.txt' (the disk is full).")
	);
	assert_eq!(f.names(), ["a.txt", "b.txt"], "the folder reloaded");
}

#[gpui::test]
fn moving_focus_to_the_search_field_commits_a_rename(cx: &mut TestAppContext) {
	let mut f = fixture("rename-blur", cx);
	f.select(&["a.txt"]);
	f.press("enter");
	f.cx.simulate_input("changed");
	assert!(f.renaming());
	f.press("secondary-f");
	f.cx.run_until_parked();
	assert!(!f.renaming());
	let committed = |f: &Fixture| matches!(f.sent().as_slice(), [Request::Rename(input)] if input.new_name == "changed.txt");
	assert!(committed(&f), "{:?}", f.sent());

	// The field has the focus, and the search it starts sends nothing more.
	f.cx.simulate_input("txt");
	f.cx.executor().advance_clock(Duration::from_secs(1));
	f.cx.run_until_parked();
	assert!(f
		.session
		.read_with(&f.cx, |session, _| session.is_searching()));
	assert!(committed(&f), "{:?}", f.sent());
}

#[gpui::test]
fn a_delete_reply_leaves_a_later_selection_alone(cx: &mut TestAppContext) {
	let mut f = fixture("late-reply", cx);
	f.select(&["a.txt"]);
	let pane = f.pane.clone();
	f.cx.update(|window, cx| {
		pane.update(cx, |pane, cx| {
			pane.run_command(MenuCommand::Trash, window, cx);
			let b = pane.rows.iter().find(|row| row.name.as_ref() == "b.txt");
			let b = b.expect("listed").id;
			pane.selection.update(cx, |selection, cx| {
				selection.select_only(b);
				cx.notify();
			});
		})
	});
	f.cx.run_until_parked();
	assert_eq!(f.sent().len(), 1);
	assert_eq!(f.selected(), 1);
}

#[gpui::test]
fn the_conflict_dialog_lists_the_clashing_names(cx: &mut TestAppContext) {
	let text = |count: usize, cx: &mut TestAppContext| {
		let names: Vec<String> = (1..=count).map(|n| format!("{n}.txt")).collect();
		let body = cx.update(conflict_body);
		let dialog = conflict_dialog(false, &names, body);
		dialog.text().1.expect("a description").to_string()
	};
	assert_eq!(
		text(2, cx),
		"2 items are already in this folder: '1.txt', '2.txt'."
	);
	assert_eq!(
		text(7, cx),
		"7 items are already in this folder: '1.txt', '2.txt', '3.txt', '4.txt', '5.txt' and 2 more."
	);
}

/// A lost connection and a dropped call: the daemon may have taken either.
#[gpui::test]
fn a_call_without_an_answer_is_unknown_and_reloads(cx: &mut TestAppContext) {
	for dropped in [false, true] {
		let mut f = fixture(&format!("unknown-{dropped}"), cx);
		f.select(&["b.txt"]);
		f.press("secondary-c");
		if dropped {
			f.cx.update(|_, cx| cx.set_global(DaemonRuntime(Arc::new(drop))));
		} else {
			f.recorder.memory.set_online(false);
		}
		f.select(&["a.txt"]);
		f.press(TRASH_KEYS);
		f.select(&["a.txt"]);
		f.press("enter");
		f.cx.simulate_input("changed");
		f.press("enter");
		assert!(!f.renaming(), "there is nothing to correct");
		f.go(&f.scratch.0.join("Docs"));
		f.press("secondary-v");
		std::fs::write(f.scratch.0.join("Docs/b.txt"), "moved after all").unwrap();
		assert!(f.names().is_empty(), "not reloaded yet");

		let toasts = f.toasts();
		let titles: Vec<&str> = toasts.iter().map(|toast| toast.title.as_ref()).collect();
		assert_eq!(
			titles,
			[
				"Result unknown: move of 'a.txt' to the Trash",
				"Result unknown: rename of 'a.txt' to 'changed.txt'",
				"Result unknown: copy of 'b.txt'",
			]
		);
		for toast in &toasts {
			assert_eq!(toast.kind, ToastKind::Error);
			let body = toast.body.as_ref().expect("a body");
			assert!(body.contains("may have taken the request"), "{body}");
		}
		assert_eq!(f.names(), ["b.txt"], "the folder reloaded");
	}
}

/// Each op alone, so no other op's reload hides a missing one.
#[gpui::test]
fn an_unknown_trash_or_rename_reloads_the_folder(cx: &mut TestAppContext) {
	for rename in [false, true] {
		let mut f = fixture(&format!("unknown-reload-{rename}"), cx);
		f.recorder.memory.set_online(false);
		f.select(&["a.txt"]);
		if rename {
			f.press("enter");
			f.cx.simulate_input("changed");
			f.press("enter");
		} else {
			f.press(TRASH_KEYS);
		}
		std::fs::remove_file(f.scratch.0.join("a.txt")).unwrap();
		assert_eq!(f.names(), ["a.txt", "b.txt", "Docs"], "not reloaded yet");
		assert_eq!(f.toasts().len(), 1);
		assert_eq!(f.names(), ["b.txt", "Docs"], "rename: {rename}");
	}
}

/// Core can queue a job and still answer with an error. Each op alone, so no
/// other op's reload hides a missing one.
#[gpui::test]
fn a_refusal_reloads_the_folder(cx: &mut TestAppContext) {
	for rename in [false, true] {
		let mut f = fixture(&format!("refused-reload-{rename}"), cx);
		// On disk but not in the in-memory daemon, which refuses it.
		let c = f.scratch.0.join("c.txt");
		std::fs::write(&c, "c").unwrap();
		f.go(&f.scratch.0.join("Docs"));
		f.go(&f.scratch.0.clone());
		f.select(&["c.txt"]);
		if rename {
			f.press("enter");
			f.cx.simulate_input("changed");
			f.press("enter");
			assert!(f.renaming(), "open for a correction");
		} else {
			f.press(TRASH_KEYS);
		}
		std::fs::remove_file(&c).unwrap();
		assert_eq!(f.names().len(), 4, "not reloaded yet");
		let toasts = f.toasts();
		assert_eq!(toasts.len(), 1, "{toasts:?}");
		assert!(toasts[0].title.starts_with("Could not "), "{toasts:?}");
		assert_eq!(f.names(), ["a.txt", "b.txt", "Docs"], "rename: {rename}");
		assert!(!f.renaming(), "the row is gone");
	}

	let mut f = fixture("refused-reload-paste", cx);
	*f.recorder.copies_allowed.lock().unwrap() = Some(0);
	f.select(&["a.txt"]);
	f.press("secondary-c");
	let docs = f.scratch.0.join("Docs");
	f.go(&docs);
	f.press("secondary-v");
	std::fs::write(docs.join("a.txt"), "copied after all").unwrap();
	assert!(f.names().is_empty(), "not reloaded yet");
	let toasts = f.toasts();
	assert_eq!(toasts.len(), 1, "{toasts:?}");
	assert_eq!(toasts[0].title.as_ref(), "Could not paste 'a.txt'");
	assert_eq!(f.names(), ["a.txt"]);
}

#[gpui::test]
fn the_reload_after_a_refused_rename_keeps_the_field_open(cx: &mut TestAppContext) {
	let mut f = fixture("refused-field", cx);
	std::fs::write(f.scratch.0.join("c.txt"), "c").unwrap();
	f.go(&f.scratch.0.join("Docs"));
	f.go(&f.scratch.0.clone());
	f.select(&["c.txt"]);
	f.press("enter");
	f.cx.simulate_input("changed");
	f.press("enter");
	assert_eq!(f.toasts().len(), 1);
	assert!(f.renaming());
	// The typed name is still there to send again.
	f.press("enter");
	let sent = f.sent();
	assert_eq!(sent.len(), 2);
	assert!(sent.iter().all(
		|request| matches!(request, Request::Rename(input) if input.new_name == "changed.txt")
	));
}

#[gpui::test]
fn a_connection_lost_mid_paste_says_what_is_known(cx: &mut TestAppContext) {
	let mut f = fixture("unknown-partial", cx);
	*f.recorder.copies_allowed.lock().unwrap() = Some(1);
	*f.recorder.lose_connection.lock().unwrap() = true;
	f.move_over_b();
	f.replace();
	let toasts = f.toasts();
	assert_eq!(toasts.len(), 1, "{toasts:?}");
	assert_eq!(toasts[0].title.as_ref(), "Result unknown: move of 'a.txt'");
	assert_eq!(
		toasts[0].body.as_ref().map(|body| body.as_ref()),
		Some("The daemon may have taken the request (connection reset). Requested: 'b.txt'.")
	);
	// `a.txt` may not have been taken, so it can still be pasted.
	assert_eq!(f.clip().expect("a clip").names, ["a.txt"]);
}

#[gpui::test]
fn after_a_partial_move_a_paste_sends_only_the_rest(cx: &mut TestAppContext) {
	let mut f = fixture("partial-move", cx);
	*f.recorder.copies_allowed.lock().unwrap() = Some(1);
	f.move_over_b();
	f.replace();
	assert_eq!(f.sent().len(), 2);
	let a = local(f.scratch.0.join("a.txt"));
	let clip = f.clip().expect("the rest");
	assert_eq!(clip.op, ClipOp::Cut);
	assert_eq!(clip.paths, std::slice::from_ref(&a));
	assert_eq!(clip.names, ["a.txt"]);

	*f.recorder.copies_allowed.lock().unwrap() = None;
	f.press("secondary-v");
	let sent = f.sent();
	let Some(Request::Copy(last)) = sent.last() else {
		panic!("{sent:?}");
	};
	assert_eq!(sent.len(), 3);
	assert!(last.move_files);
	assert_eq!(last.sources.paths, [a]);
	assert_eq!(f.toasts().last().unwrap().kind, ToastKind::Info);
}

#[gpui::test]
fn a_partial_move_leaves_a_newer_clipboard_alone(cx: &mut TestAppContext) {
	let mut f = fixture("partial-newer", cx);
	*f.recorder.copies_allowed.lock().unwrap() = Some(1);
	f.move_over_b();
	// Copied elsewhere, in another window, while the dialog was open. It
	// shares `b.txt` with the move.
	let newer = Clip {
		op: ClipOp::Copy,
		..f.clip().expect("the cut")
	};
	f.cx.update(|_, cx| Clipboard::set(Some(newer.clone()), cx));
	f.replace();
	assert_eq!(f.sent().len(), 2);
	assert_eq!(f.clip(), Some(newer));
}

#[gpui::test]
fn a_refused_delete_keeps_the_case_of_the_name(cx: &mut TestAppContext) {
	let mut f = fixture("title-case", cx);
	// On disk but not in the in-memory daemon, which refuses it.
	std::fs::write(f.scratch.0.join("Report FINAL.TXT"), "r").unwrap();
	f.go(&f.scratch.0.join("Docs"));
	f.go(&f.scratch.0.clone());
	f.select(&["Report FINAL.TXT"]);
	f.press(TRASH_KEYS);
	let toasts = f.toasts();
	assert_eq!(toasts.len(), 1, "{toasts:?}");
	assert_eq!(
		toasts[0].title.as_ref(),
		"Could not trash 'Report FINAL.TXT'"
	);
}

#[gpui::test]
fn a_failed_slug_lookup_is_tried_again_without_navigation(cx: &mut TestAppContext) {
	let mut f = fixture_on(THIS, Vec::new(), "slug-retry", cx);
	f.recorder.memory.set_online(false);
	f.advance(DEVICE_RETRY[0]);
	f.assert_nothing_acts();
	f.recorder.memory.set_online(true);
	f.recorder.memory.set_devices(devices());
	f.advance(DEVICE_RETRY[1]);
	assert_eq!(f.names(), ["a.txt", "b.txt", "Docs"]);
	assert_eq!(f.notice(), None);
}

#[gpui::test]
fn slug_lookups_stop_and_the_folder_stays_blocked(cx: &mut TestAppContext) {
	let mut f = fixture_on(THIS, Vec::new(), "slug-bound", cx);
	for wait in DEVICE_RETRY {
		f.advance(wait);
	}
	f.recorder.memory.set_devices(devices());
	f.advance(Duration::from_secs(600));
	f.assert_nothing_acts();
	assert!(f.notice().unwrap().contains("doesn't know yet"));
}

/// This device was renamed, and another now has the slug it had.
#[gpui::test]
fn a_slug_this_device_no_longer_has_is_not_shown(cx: &mut TestAppContext) {
	let mut f = fixture_on(THIS, devices(), "renamed", cx);
	assert_eq!(f.names().len(), 3);
	f.go(&f.scratch.0.join("Docs"));
	let mut known = devices();
	known[0].slug = "mini".into();
	known[1].slug = THIS.into();
	f.recorder.memory.set_devices(known);
	f.go_to(on(THIS, f.scratch.0.clone()));
	f.assert_nothing_acts();
	assert!(f.notice().unwrap().contains("another device (studio)"));
}

#[gpui::test]
fn switching_library_drops_the_old_slug(cx: &mut TestAppContext) {
	let mut f = fixture_on(THIS, devices(), "library", cx);
	assert_eq!(f.names().len(), 3);
	// The new library does not answer yet.
	f.recorder.memory.set_online(false);
	f.cx.update(|window, cx| {
		let mut window_cx = WindowCx::get(window, cx).cloned().unwrap();
		window_cx.library_id = Some(RowId::from_u128(8));
		window_cx.install(window, cx);
		window.refresh();
	});
	f.cx.run_until_parked();
	f.assert_nothing_acts();
	assert!(f.notice().unwrap().contains("doesn't know yet"));

	// There, the old slug is another device's.
	let mut known = devices();
	known[0].slug = "mini".into();
	known[1].slug = THIS.into();
	f.recorder.memory.set_devices(known);
	f.recorder.memory.set_online(true);
	f.advance(DEVICE_RETRY[0]);
	f.assert_nothing_acts();
	assert!(f.notice().unwrap().contains("another device (studio)"));

	f.go_to(on("mini", f.scratch.0.clone()));
	f.select(&["a.txt"]);
	f.press(TRASH_KEYS);
	assert_eq!(f.sent().len(), 1);
}

gpui::actions!(native_inspector, [ToggleInspector]);

// The listing is read from disk and the in-memory daemon keeps its own rows,
// so the test makes the folder on disk, as the daemon would.
#[gpui::test]
fn new_folder_sends_a_free_name_and_renames_it_once_listed(cx: &mut TestAppContext) {
	let mut f = fixture("new-folder", cx);
	f.run(MenuCommand::NewFolder);
	let sent = f.sent();
	let [Request::CreateFolder(input)] = sent.as_slice() else {
		panic!("one createFolder, not {sent:?}");
	};
	assert_eq!(input.name, "Untitled Folder");
	assert_eq!(input.parent, local(f.scratch.0.clone()));
	assert!(input.items.is_empty());
	assert!(!f.renaming(), "not listed yet");
	std::fs::create_dir(f.scratch.0.join("Untitled Folder")).unwrap();
	f.advance(RELOAD_AFTER[0]);
	assert!(f.renaming());
	assert_eq!(f.selected(), 1);
}

#[gpui::test]
fn the_menu_bar_new_folder_reaches_the_pane_and_skips_a_taken_name(cx: &mut TestAppContext) {
	let mut f = fixture("new-folder-menu", cx);
	std::fs::create_dir(f.scratch.0.join("Untitled Folder")).unwrap();
	f.cx.update(|window, cx| window.dispatch_action(Box::new(crate::ops::basics::NewFolder), cx));
	f.cx.run_until_parked();
	assert!(matches!(
		f.sent().as_slice(),
		[Request::CreateFolder(input)] if input.name == "Untitled Folder 2"
	));
}

#[gpui::test]
fn a_refused_new_folder_says_so(cx: &mut TestAppContext) {
	let mut f = fixture("new-folder-refused", cx);
	// The daemon has the name already, though the listing does not.
	let dir = local(f.scratch.0.clone());
	f.recorder.memory.set_folder(
		dir.clone(),
		vec![file(&dir, "Untitled Folder", EntryKind::Directory)],
	);
	f.run(MenuCommand::NewFolder);
	let toasts = f.toasts();
	assert!(
		toasts.iter().any(|toast| toast.kind == ToastKind::Error
			&& toast.title.as_ref() == "Could not create 'Untitled Folder'"),
		"{toasts:?}"
	);
	assert!(!f.renaming());
}

#[gpui::test]
fn command_up_goes_to_the_parent(cx: &mut TestAppContext) {
	let mut f = fixture("command-up", cx);
	let root = f.scratch.0.clone();
	f.go(&root.join("Docs"));
	f.press("secondary-up");
	f.cx.run_until_parked();
	assert_eq!(
		f.session
			.read_with(&f.cx, |session, _| session.path().cloned()),
		Some(local(root))
	);
}

#[gpui::test]
fn get_info_dispatches_the_inspectors_toggle(cx: &mut TestAppContext) {
	let mut f = fixture("get-info", cx);
	let toggles = std::rc::Rc::new(std::cell::Cell::new(0));
	f.cx.update(|_, cx| {
		let toggles = toggles.clone();
		cx.on_action(move |_: &ToggleInspector, _| toggles.set(toggles.get() + 1));
	});
	f.select(&["a.txt"]);
	f.run(MenuCommand::GetInfo);
	assert_eq!(toggles.get(), 1);
}
