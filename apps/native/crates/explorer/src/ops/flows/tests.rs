//! The file-op flows on a real pane in a test window: real keys, menus and
//! dialogs, the in-memory daemon behind a client that records every request,
//! and a daemon listing that reads a scratch folder on disk. Nothing on disk
//! is changed: the in-memory daemon only edits its own rows.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use gpui::{div, point, px, Modifiers, TestAppContext, VisualTestContext};
use gpui::{IntoElement, ParentElement as _, Render, Styled as _};
use sd_native_model::adapters::dir::{Paging, EMPTY_RETRY};
use sd_native_model::live::LiveEvent;
use sd_native_model::session::SessionLink;
use sd_native_model::{ExplorerSession, Row, RowId, RowSource as _, WindowCx};
use sd_native_services::memory::{file, MemoryClient};
use sd_native_services::wire::{
	CreateFolderInput, CreateFolderOutput, Device, DirectoryListingInput, DirectoryListingOutput,
	EntryKind, Event, File, FileConflictResolution, FileCopyInput, FileDeleteInput,
	FileRenameInput, JobReceipt, LibraryInfo, OperatingSystem,
};
use sd_native_services::{Clients, ExplorerClient, FileOpsClient};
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
	/// Refuse every new folder with this message.
	refuse_folders: Mutex<Option<String>>,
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
	) -> Pin<Box<dyn Future<Output = gpui::Result<CreateFolderOutput>> + Send + 'async_trait>>
	where
		'life0: 'async_trait,
		Self: 'async_trait,
	{
		self.sent
			.lock()
			.unwrap()
			.push(Request::CreateFolder(input.clone()));
		if let Some(why) = self.refuse_folders.lock().unwrap().clone() {
			let refused = sd_native_services::Refused(why);
			return Box::pin(async { Err(refused.into()) });
		}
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

/// `path` on this device, as the daemon's rows address it. The in-memory
/// daemon matches whole paths, device included.
fn local(path: impl Into<PathBuf>) -> SdPath {
	on(THIS, path)
}

/// The daemon's listing of the scratch folder. As the daemon does, it names
/// this device's rows by its slug, whichever way the folder was asked for.
struct DiskDaemon;

type Answer<'a, T> = Pin<Box<dyn Future<Output = gpui::Result<T>> + Send + 'a>>;

fn list_disk(input: DirectoryListingInput) -> gpui::Result<DirectoryListingOutput> {
	let SdPath::Physical { device_slug, path } = &input.path else {
		return Err(std::io::Error::other("not a disk path").into());
	};
	let device = if device_slug == "local" {
		THIS
	} else {
		device_slug
	};
	let dir = on(device, path.clone());
	let mut files: Vec<File> = Vec::new();
	for entry in std::fs::read_dir(path)? {
		let entry = entry?;
		let name = entry.file_name().to_string_lossy().into_owned();
		if name.starts_with('.') && input.include_hidden != Some(true) {
			continue;
		}
		let metadata = entry.metadata()?;
		let kind = if metadata.is_dir() {
			EntryKind::Directory
		} else {
			EntryKind::File
		};
		let mut row = file(&dir, &name, kind);
		row.size = metadata.len();
		files.push(row);
	}
	files.sort_by_key(|file| file.name.to_lowercase());
	Ok(DirectoryListingOutput {
		total_count: files.len() as u32,
		files,
		has_more: false,
		awaiting_permission: false,
		next: None,
	})
}

impl ExplorerClient for DiskDaemon {
	fn directory_listing<'life0, 'async_trait>(
		&'life0 self,
		_library: RowId,
		input: DirectoryListingInput,
	) -> Answer<'async_trait, DirectoryListingOutput>
	where
		'life0: 'async_trait,
		Self: 'async_trait,
	{
		Box::pin(async move { list_disk(input) })
	}

	fn by_id<'life0, 'async_trait>(
		&'life0 self,
		_library: RowId,
		_file_id: RowId,
	) -> Answer<'async_trait, Option<File>>
	where
		'life0: 'async_trait,
		Self: 'async_trait,
	{
		Box::pin(async { Ok(None) })
	}

	fn local_path<'life0, 'async_trait>(&'life0 self, path: SdPath) -> Answer<'async_trait, PathBuf>
	where
		'life0: 'async_trait,
		Self: 'async_trait,
	{
		Box::pin(async move {
			match path {
				SdPath::Physical { path, .. } => Ok(path),
				_ => Err(std::io::Error::other("not a disk path").into()),
			}
		})
	}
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

/// The loaded rows the pane shows; none while it shows a notice.
fn rows_of(pane: &ExplorerPane, cx: &App) -> Vec<Row> {
	let (Some(source), None) = (&pane.source, pane.notice(cx)) else {
		return Vec::new();
	};
	let source = source.read(cx);
	(0..source.len())
		.filter_map(|index| source.row(index).cloned())
		.collect()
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
		refuse_folders: Mutex::default(),
	});
	let mut clients = Clients::from_one(memory.clone());
	clients.file_ops = recorder.clone();
	clients.explorer = Arc::new(DiskDaemon);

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
				explorer: Arc::new(DiskDaemon),
				search: Some(memory),
				events: None,
				group: None,
				paging: Paging::Whole,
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
			let ids: Vec<RowId> = rows_of(pane, cx)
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

	/// The rows on screen.
	fn names(&self) -> Vec<String> {
		self.pane.read_with(&self.cx, |pane, cx| {
			rows_of(pane, cx)
				.iter()
				.map(|row| row.name.to_string())
				.collect()
		})
	}

	fn notice(&self) -> Option<String> {
		self.pane.read_with(&self.cx, |pane, cx| {
			pane.notice(cx).map(|notice| notice.to_string())
		})
	}

	/// Fire every file command at whatever the pane shows, with `a.txt` on
	/// the clipboard, and check that none of them changes anything.
	fn assert_nothing_changes(&mut self) {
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
			MenuCommand::NewFolder,
		] {
			self.run(command);
			assert!(self.sent().is_empty(), "{} sent", command.id());
			assert!(!self.renaming());
			assert_eq!(self.clip(), Some(clip.clone()));
		}
	}

	/// [`Fixture::assert_nothing_changes`], on a pane with no rows that says
	/// why.
	fn assert_nothing_acts(&mut self) {
		self.assert_nothing_changes();
		assert_eq!(self.names(), Vec::<String>::new());
		assert_eq!(self.selected(), 0);
		assert!(self
			.pane
			.read_with(&self.cx, |pane, cx| pane.current_folder(cx).is_none()));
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

impl Fixture {
	fn cta_focused(&mut self) -> bool {
		let pane = self.pane.clone();
		self.cx
			.update(|window, cx| pane.read(cx).dialogs.read(cx).is_cta_focused(window))
	}
}

#[gpui::test]
fn enter_as_the_delete_dialog_opens_deletes_nothing(cx: &mut TestAppContext) {
	let mut f = fixture("enter-at-once", cx);
	f.select(&["a.txt"]);
	f.press(DELETE_KEYS);
	assert!(!f.cta_focused());
	f.press("enter");
	assert!(!f.dialog_open());
	assert!(f.sent().is_empty());
}

#[gpui::test]
fn the_keyboard_reaches_delete_and_presses_it(cx: &mut TestAppContext) {
	let mut f = fixture("keys-confirm", cx);
	let mut sent = 0;
	for (moves, press) in [
		(&["tab"][..], "enter"),
		(&["shift-tab"][..], "space"),
		(&["right"][..], "enter"),
		(&["tab", "tab", "tab"][..], "space"),
	] {
		f.select(&["a.txt"]);
		f.press(DELETE_KEYS);
		for key in moves {
			f.press(key);
		}
		assert!(f.cta_focused(), "{moves:?}");
		assert!(f.sent().len() == sent, "moving sends nothing");
		f.press(press);
		sent += 1;
		assert!(!f.dialog_open(), "{moves:?} {press}");
		assert_eq!(f.sent().len(), sent, "{moves:?} {press}");
		f.cx.run_until_parked();
	}
}

#[gpui::test]
fn moving_back_to_cancel_or_escaping_deletes_nothing(cx: &mut TestAppContext) {
	let mut f = fixture("keys-cancel", cx);
	f.select(&["a.txt"]);
	for keys in [
		&["tab", "tab", "enter"][..],
		&["shift-tab", "shift-tab", "space"][..],
		&["right", "left", "enter"][..],
		&["left", "space"][..],
		&["tab", "escape"][..],
		&["right", "escape"][..],
	] {
		f.press(DELETE_KEYS);
		assert!(f.dialog_open(), "{keys:?}");
		for key in keys {
			f.press(key);
		}
		assert!(!f.dialog_open(), "{keys:?}");
		assert!(f.sent().is_empty(), "{keys:?}");
	}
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
fn another_devices_folder_is_listed_and_read_only(cx: &mut TestAppContext) {
	// The path exists on this disk too: the slug alone tells them apart.
	let mut f = fixture_on(OTHER, devices(), "remote-build", cx);
	assert_eq!(f.names(), ["a.txt", "b.txt", "Docs"]);
	assert_eq!(f.notice(), None);
	f.assert_nothing_changes();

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
fn navigating_to_another_device_ends_a_rename(cx: &mut TestAppContext) {
	let mut f = fixture("remote-nav", cx);
	f.select(&["a.txt"]);
	f.press("enter");
	assert!(f.renaming());
	f.cx.simulate_input("changed");
	// The very same path, on the other device.
	f.go_to(on(OTHER, f.scratch.0.clone()));
	assert!(!f.renaming());
	f.assert_nothing_changes();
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
fn until_this_devices_slug_is_known_only_local_can_change(cx: &mut TestAppContext) {
	let mut f = fixture_on(THIS, Vec::new(), "no-slug", cx);
	assert_eq!(f.names().len(), 3);
	f.assert_nothing_changes();
	f.go_to(on("local", f.scratch.0.clone()));
	f.select(&["a.txt"]);
	f.press(TRASH_KEYS);
	assert_eq!(f.sent().len(), 1);

	// The next visit asks the daemon again.
	f.recorder.memory.set_devices(devices());
	f.go_to(on(THIS, f.scratch.0.clone()));
	f.select(&["b.txt"]);
	f.press(TRASH_KEYS);
	assert_eq!(f.sent().len(), 2);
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
	f.cx.update(|_, cx| pane.update(cx, |pane, cx| pane.reload(cx)));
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
			let rows = rows_of(pane, cx);
			let b = rows.iter().find(|row| row.name.as_ref() == "b.txt");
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
		let mut expected = vec![
			"Result unknown: move of 'a.txt' to the Trash",
			"Result unknown: rename of 'a.txt' to 'changed.txt'",
		];
		// With the runtime gone the folder cannot be read, so nothing is
		// pasted into it.
		if !dropped {
			expected.push("Result unknown: copy of 'b.txt'");
		}
		assert_eq!(titles, expected);
		for toast in &toasts {
			assert_eq!(toast.kind, ToastKind::Error);
			let body = toast.body.as_ref().expect("a body");
			assert!(body.contains("may have taken the request"), "{body}");
		}
		if !dropped {
			assert_eq!(f.names(), ["b.txt"], "the folder reloaded");
		}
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
	f.assert_nothing_changes();
	f.recorder.memory.set_online(true);
	f.recorder.memory.set_devices(devices());
	f.advance(DEVICE_RETRY[1]);
	f.select(&["a.txt"]);
	f.press(TRASH_KEYS);
	assert_eq!(f.sent().len(), 1);
}

#[gpui::test]
fn slug_lookups_stop_and_the_folder_stays_read_only(cx: &mut TestAppContext) {
	let mut f = fixture_on(THIS, Vec::new(), "slug-bound", cx);
	for wait in DEVICE_RETRY {
		f.advance(wait);
	}
	f.recorder.memory.set_devices(devices());
	f.advance(Duration::from_secs(600));
	f.assert_nothing_changes();
}

/// This device was renamed, and another now has the slug it had.
#[gpui::test]
fn a_slug_this_device_no_longer_has_is_read_only(cx: &mut TestAppContext) {
	let mut f = fixture_on(THIS, devices(), "renamed", cx);
	assert_eq!(f.names().len(), 3);
	f.go(&f.scratch.0.join("Docs"));
	let mut known = devices();
	known[0].slug = "mini".into();
	known[1].slug = THIS.into();
	f.recorder.memory.set_devices(known);
	f.go_to(on(THIS, f.scratch.0.clone()));
	f.assert_nothing_changes();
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
	f.assert_nothing_changes();

	// There, the old slug is another device's.
	let mut known = devices();
	known[0].slug = "mini".into();
	known[1].slug = THIS.into();
	f.recorder.memory.set_devices(known);
	f.recorder.memory.set_online(true);
	f.advance(DEVICE_RETRY[0]);
	f.assert_nothing_changes();

	f.go_to(on("mini", f.scratch.0.clone()));
	f.select(&["a.txt"]);
	f.press(TRASH_KEYS);
	assert_eq!(f.sent().len(), 1);
}

#[gpui::test]
fn the_pane_draws_the_sessions_rows_and_follows_its_sort(cx: &mut TestAppContext) {
	let mut f = fixture("sort", cx);
	let source = f
		.session
		.read_with(&f.cx, |session, _| session.source().cloned());
	assert_eq!(
		f.pane.read_with(&f.cx, |pane, _| pane.source.clone()),
		source
	);
	assert_eq!(f.names(), ["a.txt", "b.txt", "Docs"]);
	f.select(&["b.txt"]);
	// The top bar's button writes the field and notifies.
	f.session.update(&mut f.cx, |session, cx| {
		session.sort = DirectorySortBy::Size;
		cx.notify();
	});
	f.cx.run_until_parked();
	let sort = f.pane.read_with(&f.cx, |pane, cx| {
		pane.source
			.as_ref()
			.map(|s| s.read(cx).listing().shape().sort)
	});
	assert_eq!(sort, Some(DirectorySortBy::Size));
	assert_eq!(f.selected(), 1, "a sort keeps the selection");
}

#[gpui::test]
fn a_disconnected_pane_says_so_and_a_reconnect_lists_again(cx: &mut TestAppContext) {
	let mut f = fixture("disconnect", cx);
	f.select(&["a.txt"]);
	f.session
		.update(&mut f.cx, |session, cx| session.disconnect(cx));
	f.cx.run_until_parked();
	assert_eq!(f.notice().as_deref(), Some("No library is open"));
	assert_eq!(f.selected(), 0);
	f.assert_nothing_changes();
	f.session.update(&mut f.cx, |session, cx| {
		session.connect(
			SessionLink {
				library: LIBRARY,
				explorer: Arc::new(DiskDaemon),
				search: None,
				events: None,
				group: None,
				paging: Paging::Whole,
			},
			cx,
		)
	});
	f.cx.run_until_parked();
	assert_eq!(f.names(), ["a.txt", "b.txt", "Docs"]);
}

#[gpui::test]
fn live_changes_keep_the_selection_by_id(cx: &mut TestAppContext) {
	let mut f = fixture("live", cx);
	f.select(&["b.txt"]);
	let source = f
		.pane
		.read_with(&f.cx, |pane, _| pane.source.clone())
		.unwrap();
	let gone = file(&local(f.scratch.0.clone()), "a.txt", EntryKind::File).id;
	source.update(&mut f.cx, |source, cx| {
		source.apply_live(&LiveEvent::Removed(vec![gone]), cx)
	});
	f.cx.run_until_parked();
	assert_eq!(f.names(), ["b.txt", "Docs"]);
	assert_eq!(f.selected(), 1);
}

#[gpui::test]
fn an_empty_first_answer_fills_in(cx: &mut TestAppContext) {
	let mut f = fixture("fills", cx);
	let docs = f.scratch.0.join("Docs");
	f.go(&docs);
	assert_eq!(f.notice().as_deref(), Some("Loading\u{2026}"));
	std::fs::write(docs.join("late.txt"), "late").unwrap();
	f.advance(EMPTY_RETRY[0]);
	assert_eq!(f.names(), ["late.txt"]);
	assert_eq!(f.notice(), None);
}

/// A selected row that is not held stops every action, not just its own.
#[gpui::test]
fn no_action_runs_on_part_of_a_selection(cx: &mut TestAppContext) {
	let mut f = fixture("unloaded", cx);
	f.select(&["a.txt"]);
	let a = file(&local(f.scratch.0.clone()), "a.txt", EntryKind::File).id;
	f.pane.update(&mut f.cx, |pane, cx| {
		pane.selection.update(cx, |selection, _| {
			selection.select_ids([a, RowId::from_u128(999)]);
		})
	});
	f.press(TRASH_KEYS);
	f.press("secondary-c");
	assert!(f.sent().is_empty());
	assert_eq!(f.clip(), None);
}

gpui::actions!(native_inspector, [ToggleInspector]);

impl Fixture {
	fn folder_names(&self) -> Vec<String> {
		self.sent()
			.iter()
			.filter_map(|request| match request {
				Request::CreateFolder(input) => Some(input.name.clone()),
				_ => None,
			})
			.collect()
	}

	/// The name of the row under the rename field.
	fn renamed_row(&self) -> Option<String> {
		self.pane.read_with(&self.cx, |pane, cx| {
			let (field, _) = pane.renaming.as_ref()?;
			Some(field.read(cx).row().name.to_string())
		})
	}

	/// Let `seconds` pass in the steps the wait for a new row takes.
	fn pass(&mut self, seconds: u64) {
		for _ in 0..seconds * 10 {
			self.advance(Duration::from_millis(100));
		}
	}

	/// What the daemon would have done: the listing is read from disk.
	fn make_dir(&self, name: &str) {
		std::fs::create_dir(self.scratch.0.join(name)).unwrap();
	}
}

#[gpui::test]
fn new_folder_renames_the_folder_once_the_listing_has_it(cx: &mut TestAppContext) {
	let mut f = fixture("new-folder", cx);
	f.run(MenuCommand::NewFolder);
	let sent = f.sent();
	let [Request::CreateFolder(input)] = sent.as_slice() else {
		panic!("one createFolder, not {sent:?}");
	};
	assert_eq!(input.name, "Untitled Folder");
	assert_eq!(input.parent, local(f.scratch.0.clone()));
	assert!(input.items.is_empty());
	// Well after the reloads a file job gets.
	f.pass(3);
	assert!(!f.renaming(), "not listed yet");
	f.make_dir("Untitled Folder");
	f.pass(3);
	assert_eq!(f.renamed_row().as_deref(), Some("Untitled Folder"));
	assert_eq!(f.selected(), 1);
}

#[gpui::test]
fn a_folder_listed_too_late_is_not_renamed(cx: &mut TestAppContext) {
	let mut f = fixture("new-folder-late", cx);
	f.run(MenuCommand::NewFolder);
	f.pass(11);
	f.make_dir("Untitled Folder");
	f.pane.update(&mut f.cx, |pane, cx| pane.reload(cx));
	f.pass(1);
	assert!(!f.renaming());
}

#[gpui::test]
fn a_new_folder_the_user_has_left_is_not_renamed(cx: &mut TestAppContext) {
	let mut f = fixture("new-folder-left", cx);
	f.run(MenuCommand::NewFolder);
	let root = f.scratch.0.clone();
	f.go(&root.join("Docs"));
	f.make_dir("Untitled Folder");
	f.go(&root);
	f.pass(3);
	assert!(!f.renaming());
}

#[gpui::test]
fn a_selection_made_since_is_left_alone(cx: &mut TestAppContext) {
	let mut f = fixture("new-folder-selected", cx);
	f.run(MenuCommand::NewFolder);
	f.select(&["b.txt"]);
	f.make_dir("Untitled Folder");
	f.pass(3);
	assert!(!f.renaming());
	assert_eq!(f.selected(), 1);
}

#[gpui::test]
fn the_menu_bar_new_folder_skips_a_name_on_screen(cx: &mut TestAppContext) {
	let mut f = fixture("new-folder-menu", cx);
	f.make_dir("Untitled Folder");
	f.pane.update(&mut f.cx, |pane, cx| pane.reload(cx));
	f.cx.run_until_parked();
	f.cx.update(|window, cx| window.dispatch_action(Box::new(crate::ops::basics::NewFolder), cx));
	f.cx.run_until_parked();
	assert_eq!(f.folder_names(), ["Untitled Folder 2"]);
}

#[gpui::test]
fn a_name_taken_by_a_row_not_listed_moves_to_the_next(cx: &mut TestAppContext) {
	let mut f = fixture("new-folder-taken", cx);
	// The daemon has the name already, though the listing does not.
	let dir = local(f.scratch.0.clone());
	f.recorder.memory.set_folder(
		dir.clone(),
		vec![file(&dir, "Untitled Folder", EntryKind::Directory)],
	);
	f.run(MenuCommand::NewFolder);
	assert_eq!(f.folder_names(), ["Untitled Folder", "Untitled Folder 2"]);
	f.make_dir("Untitled Folder 2");
	f.pass(1);
	assert_eq!(f.renamed_row().as_deref(), Some("Untitled Folder 2"));
}

#[gpui::test]
fn a_refused_new_folder_says_so(cx: &mut TestAppContext) {
	let mut f = fixture("new-folder-refused", cx);
	*f.recorder.refuse_folders.lock().unwrap() = Some("Permission denied (os error 13)".into());
	f.run(MenuCommand::NewFolder);
	assert_eq!(
		f.folder_names(),
		["Untitled Folder"],
		"no other name is tried"
	);
	let toasts = f.toasts();
	assert!(
		toasts.iter().any(|toast| toast.kind == ToastKind::Error
			&& toast.title.as_ref() == "Could not create 'Untitled Folder'"),
		"{toasts:?}"
	);
	assert!(!f.renaming());
}

#[gpui::test]
fn new_folder_is_off_on_another_device(cx: &mut TestAppContext) {
	let mut f = fixture("new-folder-remote", cx);
	f.go_to(on(OTHER, f.scratch.0.clone()));
	f.run(MenuCommand::NewFolder);
	assert!(f.sent().is_empty());
}

/// The scratch folder a page at a time, as a daemon with paging answers.
struct PagedDisk;

impl ExplorerClient for PagedDisk {
	fn directory_listing<'life0, 'async_trait>(
		&'life0 self,
		_library: RowId,
		input: DirectoryListingInput,
	) -> Answer<'async_trait, DirectoryListingOutput>
	where
		'life0: 'async_trait,
		Self: 'async_trait,
	{
		Box::pin(async move {
			let start = input.offset.unwrap_or(0) as usize;
			let limit = input.limit.map_or(usize::MAX, |limit| limit as usize);
			let mut output = list_disk(input)?;
			output.files = output.files.into_iter().skip(start).take(limit).collect();
			// As core does on macOS, spell rows by the volume they are on.
			for file in &mut output.files {
				if let SdPath::Physical { path, .. } = &mut file.sd_path {
					*path = Path::new("/System/Volumes/Data").join(path.strip_prefix("/").unwrap());
				}
			}
			Ok(output)
		})
	}

	fn by_id<'life0, 'async_trait>(
		&'life0 self,
		_library: RowId,
		_file_id: RowId,
	) -> Answer<'async_trait, Option<File>>
	where
		'life0: 'async_trait,
		Self: 'async_trait,
	{
		Box::pin(async { Ok(None) })
	}

	fn local_path<'life0, 'async_trait>(
		&'life0 self,
		_path: SdPath,
	) -> Answer<'async_trait, PathBuf>
	where
		'life0: 'async_trait,
		Self: 'async_trait,
	{
		Box::pin(async { Err(std::io::Error::other("not used").into()) })
	}
}

#[gpui::test]
fn a_new_folder_beyond_the_loaded_pages_is_found_and_renamed(cx: &mut TestAppContext) {
	let mut f = fixture("new-folder-paged", cx);
	for n in 0..600 {
		std::fs::write(f.scratch.0.join(format!("c{n:03}")), "c").unwrap();
	}
	f.cx.update(|window, cx| {
		let mut window_cx = WindowCx::get(window, cx).unwrap().clone();
		window_cx.clients.explorer = Arc::new(PagedDisk);
		window_cx.install(window, cx);
	});
	f.session
		.update(&mut f.cx, |session, cx| session.disconnect(cx));
	f.cx.run_until_parked();
	f.session.update(&mut f.cx, |session, cx| {
		session.connect(
			SessionLink {
				library: LIBRARY,
				explorer: Arc::new(PagedDisk),
				search: None,
				events: None,
				group: None,
				paging: Paging::Paged,
			},
			cx,
		)
	});
	f.cx.run_until_parked();
	f.run(MenuCommand::NewFolder);
	f.make_dir("Untitled Folder");
	f.pass(5);
	assert_eq!(f.renamed_row().as_deref(), Some("Untitled Folder"));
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

#[gpui::test]
fn add_to_locations_tracks_the_folder_and_tells_the_sidebar(cx: &mut TestAppContext) {
	let mut f = fixture("add-location", cx);
	let mut events =
		f.cx.update(|window, cx| WindowCx::get(window, cx).unwrap().subscribe());
	f.select(&["Docs"]);
	f.run(MenuCommand::AddToLocations);
	let sidebar =
		f.cx.update(|window, cx| WindowCx::get(window, cx).unwrap().clients.sidebar.clone());
	let sources = crate::ops::tests::block_on(sidebar.sources(LIBRARY)).unwrap();
	let [source] = sources.as_slice() else {
		panic!("one source, not {sources:?}");
	};
	let docs = f.scratch.0.join("Docs");
	assert_eq!(source.root.as_deref(), docs.to_str());
	assert!(matches!(
		events.try_recv(),
		Ok(sd_native_services::wire::Event::ResourceChanged { resource_type, .. })
			if resource_type == "source"
	));
	assert!(docs.read_dir().unwrap().next().is_none(), "nothing written");
	assert!(f
		.toasts()
		.iter()
		.any(|t| t.title.as_ref() == "Added 'Docs' to Locations"));
}

#[gpui::test]
fn a_file_is_not_added_to_locations(cx: &mut TestAppContext) {
	let mut f = fixture("add-file", cx);
	f.select(&["a.txt"]);
	f.run(MenuCommand::AddToLocations);
	assert!(f.toasts().is_empty());
}

impl Fixture {
	fn hear(&mut self, event: Event) {
		self.cx.update(|window, cx| {
			let _ = WindowCx::get(window, cx).unwrap().events.send(event);
		});
		self.cx.run_until_parked();
	}

	fn titles(&self) -> Vec<String> {
		self.pane.read_with(&self.cx, |pane, _| {
			let log = pane.toast_log.borrow();
			log.iter().map(|toast| toast.title.to_string()).collect()
		})
	}
}

#[gpui::test]
fn a_file_job_says_how_it_ends_and_keeps_the_cut(cx: &mut TestAppContext) {
	let mut f = fixture("job-events", cx);
	f.select(&["a.txt"]);
	f.press("secondary-x");
	let cut = f.clip();
	f.go(&f.scratch.0.join("Docs"));
	f.press("secondary-v");
	f.cx.run_until_parked();
	let job = || ("j1".to_string(), "file_copy".to_string());
	let (job_id, job_type) = job();
	f.hear(Event::JobStarted { job_id, job_type });
	// What the job made shows once it ends.
	std::fs::write(f.scratch.0.join("Docs/a.txt"), "a").unwrap();
	let (job_id, job_type) = job();
	f.hear(Event::JobCompleted {
		job_id,
		job_type,
		output: None,
	});
	assert_eq!(f.names(), ["a.txt"]);
	assert_eq!(f.clip(), cut, "finished is not proof of success");
	let titles = f.titles();
	assert!(
		titles.ends_with(&[
			"Copying or moving files\u{2026}".to_string(),
			"Copy or move finished".to_string()
		]),
		"{titles:?}"
	);
}

#[gpui::test]
fn a_failed_job_says_so_and_other_jobs_are_not_told(cx: &mut TestAppContext) {
	let mut f = fixture("job-failed", cx);
	f.select(&["a.txt"]);
	f.press(TRASH_KEYS);
	f.cx.run_until_parked();
	let before = f.titles().len();
	f.hear(Event::JobStarted {
		job_id: "i".into(),
		job_type: "indexer".into(),
	});
	assert_eq!(f.titles().len(), before);
	f.hear(Event::JobFailed {
		job_id: "d".into(),
		job_type: "delete_files".into(),
		error: "Job failed".into(),
	});
	assert_eq!(
		f.titles().last().map(String::as_str),
		Some("Removal failed")
	);
}

#[gpui::test]
fn reveal_is_bound_to_command_shift_r(cx: &mut TestAppContext) {
	let mut f = fixture("reveal-key", cx);
	let bound = f.cx.update(|window, _| {
		window
			.bindings_for_action(&crate::ops::basics::RevealSelected)
			.len()
	});
	assert_eq!(bound, 1);
	// Nothing selected, so nothing to show. The test platform cannot reveal.
	f.press("secondary-shift-r");
	f.cx.run_until_parked();
}

/// The daemon lowercases `extension`; the name on disk keeps its case.
#[gpui::test]
fn renaming_keeps_an_uppercase_extension(cx: &mut TestAppContext) {
	let mut f = fixture("uppercase", cx);
	std::fs::write(f.scratch.0.join("IMG_1.JPG"), "x").unwrap();
	f.go(&f.scratch.0.join("Docs"));
	f.go(&f.scratch.0.clone());
	f.select(&["IMG_1.JPG"]);
	f.press("enter");
	assert!(f.renaming());
	// Nothing typed: nothing to send.
	f.press("enter");
	assert!(f.sent().is_empty(), "{:?}", f.sent());

	f.select(&["IMG_1.JPG"]);
	f.press("enter");
	f.cx.simulate_input("beach");
	f.press("enter");
	let sent = f.sent();
	assert!(
		matches!(sent.as_slice(), [Request::Rename(input)] if input.new_name == "beach.JPG"),
		"{sent:?}"
	);
}

/// Core completes a rename it refused, so "finished" carries the caveat.
#[gpui::test]
fn a_finished_rename_says_failures_are_not_reported(cx: &mut TestAppContext) {
	let mut f = fixture("rename-caveat", cx);
	f.select(&["a.txt"]);
	f.press("enter");
	f.cx.simulate_input("changed");
	f.press("enter");
	f.hear(Event::JobCompleted {
		job_id: "r".into(),
		job_type: "rename_files".into(),
		output: None,
	});
	let toasts = f.toasts();
	let last = toasts.last().expect("a toast");
	assert_eq!(last.title.as_ref(), "Rename finished");
	assert!(last
		.body
		.as_ref()
		.is_some_and(|b| b.contains("not reported")));
}

/// Only a permanent delete of a folder can leave it half gone.
#[gpui::test]
fn only_a_permanent_folder_delete_warns_of_lost_contents(cx: &mut TestAppContext) {
	let failed = serde_json::json!({"type": "FileDelete", "data":
		{"deleted_count": 0, "failed_count": 1, "skipped_count": 0, "total_bytes": 0}});
	for (case, row, keys, confirm, warns) in [
		(0, "Docs", DELETE_KEYS, &["tab", "enter"][..], true),
		(1, "a.txt", DELETE_KEYS, &["tab", "enter"][..], false),
		(2, "Docs", TRASH_KEYS, &["enter"][..], false),
	] {
		// A fresh daemon for each, so every request gets a receipt.
		let mut f = fixture(&format!("partial-delete-{case}"), cx);
		f.select(&[row]);
		f.press(keys);
		for key in confirm {
			f.press(key);
		}
		f.cx.run_until_parked();
		assert!(
			f.titles()
				.iter()
				.any(|title| title.starts_with("Requested ")),
			"{row} {keys}: {:?}",
			f.titles()
		);
		// The id of a permanent folder delete is kept from its receipt.
		let kept: Vec<String> = f.pane.read_with(&f.cx, |pane, _| {
			assert_eq!(pane.folder_deletes.unanswered, 0);
			pane.folder_deletes.jobs.iter().cloned().collect()
		});
		assert_eq!(kept.len(), usize::from(warns), "{row} {keys}");
		f.hear(Event::JobCompleted {
			job_id: kept.first().cloned().unwrap_or_else(|| "other".into()),
			job_type: "delete_files".into(),
			output: Some(failed.clone()),
		});
		let toasts = f.toasts();
		let body = toasts.last().and_then(|toast| toast.body.clone());
		let body = body.expect("a failure says more");
		assert_eq!(
			body.contains("may have lost"),
			warns,
			"{row} {keys}: {body}"
		);
		// A job that has ended is forgotten.
		f.pane.read_with(&f.cx, |pane, _| {
			assert!(pane.folder_deletes.jobs.is_empty())
		});
	}
}
