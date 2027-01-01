//! File operations: rename, trash and delete, copy and move, through the
//! daemon's existing `files.rename`, `files.delete` and `files.copy` ops and
//! nothing else (`docs/native/ui-reference/file-operations.md`).
//!
//! What may lose data is decided here, with no gpui in it, so it is tested
//! on its own:
//!
//! - Trash is the default; a permanent delete goes out only after its danger
//!   dialog resolves [`DialogResult::Confirmed`] ([`delete_if_confirmed`]).
//! - A copy or move never overwrites unless the user chose Replace in the
//!   conflict dialog: every [`copy_input`] names its conflict policy, and the
//!   policy without a choice is Skip, so a file that appears after the check
//!   is skipped. Core looks once more as it starts each item; it does not
//!   look again when it puts the finished copy in place.
//! - Replace covers only the items the conflict dialog named. The rest of the
//!   paste goes in a request of its own, under Skip.
//! - Replace never applies to an item whose name in the folder is a pasted
//!   item itself (pasting into the folder it is in) or a folder holding one
//!   (`/d/Docs/Docs` into `/d`): [`plan_paste`] gives those Keep both, apart
//!   from the dialog.
//! - A folder is never copied or moved into itself or a folder inside it;
//!   [`plan_paste`] refuses before anything is sent.
//!
//! The pane runs the flows: it opens the dialogs, sends the op on the daemon
//! runtime, shows the job toast and refetches.

pub mod basics;
pub mod dialogs;
pub mod flows;

use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{App, Window};

use sd_native_model::{Row, RowId, WindowCx};
use sd_native_services::wire::{
	FileConflictResolution, FileCopyInput, FileDeleteInput, FileRenameInput, JobReceipt, SdPath,
};
use sd_native_services::{CommandError, FileOpsClient};
use sd_native_ui::dialog::oneshot::Canceled;
use sd_native_ui::DialogResult;

/// What the user picked when pasted names are already in the folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConflictChoice {
	/// Leave the files that are there; the default (R-FOP-3).
	#[default]
	Skip,
	/// Copy beside them under a new name.
	KeepBoth,
	/// Overwrite what is there. Only ever from an explicit choice.
	Replace,
}

impl ConflictChoice {
	pub const ALL: [ConflictChoice; 3] = [
		ConflictChoice::Skip,
		ConflictChoice::KeepBoth,
		ConflictChoice::Replace,
	];

	pub fn label(self) -> &'static str {
		match self {
			ConflictChoice::Skip => "Skip existing files",
			ConflictChoice::KeepBoth => "Keep both (rename new files)",
			ConflictChoice::Replace => "Replace existing files",
		}
	}

	pub fn resolution(self) -> FileConflictResolution {
		match self {
			ConflictChoice::Skip => FileConflictResolution::Skip,
			ConflictChoice::KeepBoth => FileConflictResolution::AutoModifyName,
			ConflictChoice::Replace => FileConflictResolution::Overwrite,
		}
	}
}

/// `files.copy` of `sources` into `destination`. `choice` is what the
/// conflict dialog answered; without one the policy is Skip, so nothing is
/// ever overwritten unasked.
pub fn copy_input(
	sources: Vec<SdPath>,
	destination: SdPath,
	move_files: bool,
	choice: Option<ConflictChoice>,
) -> FileCopyInput {
	let choice = choice.unwrap_or_default();
	let mut input = FileCopyInput::new(sources, destination, move_files);
	input.overwrite = choice == ConflictChoice::Replace;
	input.on_conflict = Some(choice.resolution());
	input
}

/// `files.delete` of `paths`: to the trash unless `permanent`.
pub fn delete_input(paths: Vec<SdPath>, permanent: bool) -> FileDeleteInput {
	let mut input = FileDeleteInput::trash(paths);
	input.permanent = permanent;
	input
}

/// The incoming names already in the folder, case-insensitively as macOS's
/// default volume compares them, in incoming order.
pub fn collisions<'a>(
	existing: impl IntoIterator<Item = &'a str>,
	incoming: &[String],
) -> Vec<String> {
	let existing: HashSet<String> = existing.into_iter().map(str::to_lowercase).collect();
	incoming
		.iter()
		.filter(|name| existing.contains(&name.to_lowercase()))
		.cloned()
		.collect()
}

/// The parent folder of a physical path.
pub fn parent(path: &SdPath) -> Option<SdPath> {
	match path {
		SdPath::Physical { device_slug, path } => Some(SdPath::Physical {
			device_slug: device_slug.clone(),
			path: path.parent()?.to_path_buf(),
		}),
		_ => None,
	}
}

/// `path` with its symlinks resolved and any trailing slash or `.` gone, so
/// two spellings of one folder compare equal. A part that does not exist is
/// kept as written, under its nearest ancestor that does.
pub fn canonical(path: &Path) -> PathBuf {
	let path: PathBuf = path.components().collect();
	let mut rest = Vec::new();
	let mut base = path.as_path();
	loop {
		if let Ok(real) = std::fs::canonicalize(base) {
			return rest.iter().rev().fold(real, |real, part| real.join(part));
		}
		match (base.parent(), base.file_name()) {
			(Some(up), Some(name)) => {
				rest.push(name.to_owned());
				base = up;
			}
			_ => return path,
		}
	}
}

fn physical_path(path: &SdPath) -> Option<&Path> {
	match path {
		SdPath::Physical { path, .. } => Some(path),
		_ => None,
	}
}

/// Whether `dest` is `source` or inside it, by whole components of their
/// canonical paths: `/a/foo` holds `/a/foo/sub` but not `/a/foobar`.
pub fn is_within(dest: &Path, source: &Path) -> bool {
	canonical(dest).starts_with(canonical(source))
}

/// Whether `path` sits directly in `folder`. Paths only: the pane names its
/// folder by the local device, its rows by the daemon's device slug.
pub fn is_in_folder(path: &SdPath, folder: &SdPath) -> bool {
	match (
		physical_path(path).and_then(Path::parent),
		physical_path(folder),
	) {
		(Some(up), Some(folder)) => canonical(up) == canonical(folder),
		_ => false,
	}
}

/// What a paste does, decided before anything is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PastePlan {
	/// Into a pasted folder itself or one inside it: nothing is sent.
	Refused(&'static str),
	/// A move of items that are all in the folder already: nothing to do.
	AlreadyHere,
	Send(Box<PasteBatches>),
}

/// A paste split by what the conflict dialog may decide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasteBatches {
	pub destination: SdPath,
	/// Items the user's conflict choice applies to.
	pub chosen: Vec<SdPath>,
	/// The names in `chosen` already in the folder. The dialog asks about
	/// these alone; none means no dialog.
	pub clashes: Vec<String>,
	/// The items of `chosen` that `clashes` names: all Replace may cover.
	pub named: Vec<SdPath>,
	/// Items whose name in the folder is one of the pasted items itself (a
	/// copy into the folder it is in, or anything sharing a name with one)
	/// or a folder holding one (`/d/Docs/Docs` into `/d`). Replace there
	/// would trash a source, so these are always Keep both, whatever the
	/// dialog answered (as Finder duplicates), and the dialog never asks.
	pub keep_both: Vec<SdPath>,
}

impl PasteBatches {
	/// The `files.copy` requests for `choice`: one per batch that has items.
	/// `choice` never reaches `keep_both`, and Replace reaches only `named`:
	/// a file that turned up at another item's name since the dialog was
	/// built is one the user was never asked about.
	pub fn inputs(&self, move_files: bool, choice: Option<ConflictChoice>) -> Vec<FileCopyInput> {
		let mut batches = if choice == Some(ConflictChoice::Replace) {
			let (named, rest) = self
				.chosen
				.iter()
				.cloned()
				.partition(|path| self.named.contains(path));
			vec![(named, choice), (rest, None)]
		} else {
			vec![(self.chosen.clone(), choice)]
		};
		batches.push((self.keep_both.clone(), Some(ConflictChoice::KeepBoth)));
		batches
			.into_iter()
			.filter(|(sources, _)| !sources.is_empty())
			.map(|(sources, choice)| {
				copy_input(sources, self.destination.clone(), move_files, choice)
			})
			.collect()
	}
}

/// Plan pasting `paths` (named `names`, in the same order) into
/// `destination`, whose rows are named `existing`.
///
/// - A folder never goes into itself or a folder inside it.
/// - An item already in `destination` collides with itself: a copy keeps
///   both, a move leaves it where it is. Neither is ever offered Replace,
///   nor is any other item whose name is one of theirs.
/// - An item whose name in `destination` is a folder holding a pasted item
///   is never offered Replace either: copied or moved, it keeps both, under
///   a new name.
pub fn plan_paste<'a>(
	paths: &[SdPath],
	names: &[String],
	existing: impl IntoIterator<Item = &'a str>,
	destination: &SdPath,
	move_files: bool,
) -> PastePlan {
	if let Some(dest) = physical_path(destination) {
		if paths
			.iter()
			.filter_map(physical_path)
			.any(|source| is_within(dest, source))
		{
			return PastePlan::Refused(if move_files {
				"Can't move a folder into itself"
			} else {
				"Can't copy a folder into itself"
			});
		}
	}
	let here: Vec<bool> = paths
		.iter()
		.map(|path| is_in_folder(path, destination))
		.collect();
	if move_files && here.iter().all(|here| *here) {
		return PastePlan::AlreadyHere;
	}
	let here_names: HashSet<String> = names
		.iter()
		.zip(&here)
		.filter(|(_, here)| **here)
		.map(|(name, _)| name.to_lowercase())
		.collect();
	// Whether `destination/<name>` is a pasted item or a folder holding one,
	// as `is_within` compares: Replace would trash it, and the source with
	// it, before the copy.
	let holds_a_source = |name: &str| {
		physical_path(destination).is_some_and(|dest| {
			let target = dest.join(name);
			paths
				.iter()
				.filter_map(physical_path)
				.any(|source| is_within(source, &target))
		})
	};
	let (mut chosen, mut chosen_names, mut keep_both) = (Vec::new(), Vec::new(), Vec::new());
	for ((path, name), here) in paths.iter().zip(names).zip(&here) {
		if *here {
			// Moving an item into the folder it is in does nothing.
			if !move_files {
				keep_both.push(path.clone());
			}
		} else if here_names.contains(&name.to_lowercase()) || holds_a_source(name) {
			keep_both.push(path.clone());
		} else {
			chosen.push(path.clone());
			chosen_names.push(name.clone());
		}
	}
	let clashes = collisions(existing, &chosen_names);
	let named = chosen
		.iter()
		.zip(&chosen_names)
		.filter(|(_, name)| clashes.contains(name))
		.map(|(path, _): (&SdPath, _)| path.clone())
		.collect();
	PastePlan::Send(Box::new(PasteBatches {
		destination: destination.clone(),
		clashes,
		named,
		chosen,
		keep_both,
	}))
}

/// How far [`send_all`] got. `requested` is queued, not done.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sent {
	/// The items of the requests the daemon took.
	pub requested: Vec<SdPath>,
	/// The items of the request it refused, and its message.
	pub refused: Option<(Vec<SdPath>, String)>,
	/// The items of the request it gave no answer to, and why. It may have
	/// taken them.
	pub unconfirmed: Option<(Vec<SdPath>, String)>,
	/// The items of the requests after either, which were never sent.
	pub unsent: Vec<SdPath>,
}

/// Send `inputs` in order, stopping at the first the daemon refuses or does
/// not answer.
pub async fn send_all(
	client: Arc<dyn FileOpsClient>,
	library: RowId,
	inputs: Vec<FileCopyInput>,
) -> Sent {
	let mut sent = Sent::default();
	for input in inputs {
		let paths = input.sources.paths.clone();
		if sent.refused.is_some() || sent.unconfirmed.is_some() {
			sent.unsent.extend(paths);
			continue;
		}
		match client.copy(library, input).await {
			Ok(_) => sent.requested.extend(paths),
			Err(error) => match error.into() {
				CommandError::Refused(why) => sent.refused = Some((paths, why)),
				CommandError::Unconfirmed(why) => sent.unconfirmed = Some((paths, why)),
			},
		}
	}
	sent
}

/// The names of `paths`, quoted: the first few, then how many more.
pub fn names_label(paths: &[SdPath]) -> String {
	let names: Vec<String> = paths
		.iter()
		.map(|path| match physical_path(path).and_then(Path::file_name) {
			Some(name) => name.to_string_lossy().into_owned(),
			None => path.to_string(),
		})
		.collect();
	quoted_names(&names, 3)
}

/// `names`, quoted: the first `shown`, then how many more.
pub fn quoted_names(names: &[String], shown: usize) -> String {
	let mut label = names
		.iter()
		.take(shown)
		.map(|name| format!("'{name}'"))
		.collect::<Vec<_>>()
		.join(", ");
	if names.len() > shown {
		label.push_str(&format!(" and {} more", names.len() - shown));
	}
	label
}

pub fn is_physical(row: &Row) -> bool {
	matches!(row.sd_path, SdPath::Physical { .. })
}

/// The delete dialog's title, R-FOP-15: `Trash 'name'`, `Trash N items`,
/// `Delete 'name'`, `Delete N items`.
pub fn delete_title(names: &[&str], permanent: bool) -> String {
	let verb = if permanent { "Delete" } else { "Trash" };
	match names {
		[one] => format!("{verb} '{one}'"),
		many => format!("{verb} {} items", many.len()),
	}
}

/// "'name'" for one item, "N items" otherwise.
pub fn items_label(names: &[&str]) -> String {
	match names {
		[one] => format!("'{one}'"),
		many => format!("{} items", many.len()),
	}
}

/// What committing an inline rename does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameOutcome {
	/// Nothing to send: empty or unchanged (R-FOP-10).
	Cancel,
	/// Send `files.rename` with this full name.
	Rename(String),
	/// A name the daemon would refuse; the field stays open.
	Invalid(&'static str),
}

/// The new name for a row named `original` whose stem field reads `stem`.
/// The extension is not in the field (R-FOP-9) and is put back here.
pub fn rename_outcome(stem: &str, ext: Option<&str>, original: &str) -> RenameOutcome {
	let stem = stem.trim();
	if stem.is_empty() {
		return RenameOutcome::Cancel;
	}
	if stem.contains('/') || stem.contains('\0') {
		return RenameOutcome::Invalid("A name cannot contain \"/\"");
	}
	if stem == "." || stem == ".." {
		return RenameOutcome::Invalid("That name is reserved");
	}
	let name = match ext {
		Some(ext) if !ext.is_empty() => format!("{stem}.{ext}"),
		_ => stem.to_string(),
	};
	if name == original {
		RenameOutcome::Cancel
	} else {
		RenameOutcome::Rename(name)
	}
}

/// The part of `name` the rename field edits: everything before the
/// extension the row carries.
pub fn stem<'a>(name: &'a str, ext: Option<&str>) -> &'a str {
	match ext {
		Some(ext) if !ext.is_empty() => name
			.strip_suffix(ext)
			.and_then(|rest| rest.strip_suffix('.'))
			.filter(|stem| !stem.is_empty())
			.unwrap_or(name),
		_ => name,
	}
}

/// `files.rename` of `row` to `new_name`.
pub fn rename_input(row: &Row, new_name: String) -> FileRenameInput {
	FileRenameInput {
		target: row.sd_path.clone(),
		new_name,
	}
}

/// Send `input` only once `answer` says Confirmed. Dismissing the dialog,
/// or the dialog going away, sends nothing.
pub async fn delete_if_confirmed(
	client: Arc<dyn FileOpsClient>,
	library: RowId,
	input: FileDeleteInput,
	answer: impl Future<Output = Result<DialogResult, Canceled>>,
) -> Result<Option<JobReceipt>, CommandError> {
	match answer.await {
		Ok(DialogResult::Confirmed) => client
			.delete(library, input)
			.await
			.map(Some)
			.map_err(CommandError::from),
		Ok(DialogResult::Dismissed) | Err(Canceled) => Ok(None),
	}
}

/// Where a window's file ops go: its library, through its file-ops client.
#[derive(Clone)]
pub struct OpTarget {
	pub library: RowId,
	pub client: Arc<dyn FileOpsClient>,
}

impl OpTarget {
	/// The window's target, or why there is none.
	pub fn of(window: &Window, cx: &App) -> Result<OpTarget, &'static str> {
		let window_cx =
			WindowCx::get(window, cx).ok_or("This window is not connected to a daemon")?;
		Ok(OpTarget {
			library: window_cx.library_id.ok_or("No library is open")?,
			client: window_cx.clients.file_ops.clone(),
		})
	}
}

#[cfg(test)]
pub(crate) mod tests {
	use std::pin::{pin, Pin};
	use std::sync::Mutex;
	use std::task::{Context, Poll, Waker};

	use sd_native_services::memory::{file, local, MemoryClient};
	use sd_native_services::wire::{CreateFolderInput, CreateFolderOutput, EntryKind, LibraryInfo};
	use sd_native_services::Clients;
	use sd_native_ui::dialog::oneshot;

	use super::*;

	/// Drive a future that never waits on I/O, as the in-memory client's are.
	pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
		let mut future = pin!(future);
		let mut cx = Context::from_waker(Waker::noop());
		loop {
			if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
				return value;
			}
		}
	}

	const LIBRARY: RowId = RowId::from_u128(7);

	fn scratch() -> (Arc<MemoryClient>, Clients, SdPath) {
		let dir = local("/tmp/sd123-scratch");
		let memory = Arc::new(MemoryClient::online(vec![LibraryInfo {
			id: LIBRARY,
			name: "Scratch".into(),
		}]));
		memory.set_folder(
			dir.clone(),
			vec![
				file(&dir, "a.txt", EntryKind::File),
				file(&dir, "Docs", EntryKind::Directory),
			],
		);
		let clients = Clients::from_one(memory.clone());
		(memory, clients, dir)
	}

	fn names_in(clients: &Clients, dir: &SdPath) -> Vec<String> {
		let input = sd_native_services::wire::DirectoryListingInput {
			path: dir.clone(),
			limit: None,
			include_hidden: Some(true),
			sort_by: sd_native_services::wire::DirectorySortBy::Name,
			folders_first: Some(false),
			overlay: None,
			offset: None,
			after: None,
		};
		let mut names: Vec<String> = block_on(clients.explorer.directory_listing(LIBRARY, input))
			.expect("listing")
			.files
			.into_iter()
			.map(|file| file.name)
			.collect();
		names.sort();
		names
	}

	#[test]
	fn cancelling_the_permanent_delete_dialog_deletes_nothing() {
		let (memory, clients, dir) = scratch();
		let target = file(&dir, "a.txt", EntryKind::File).sd_path;
		let input = delete_input(vec![target], true);
		assert!(input.permanent);

		// Escape, Cancel or the scrim: the dialog resolves Dismissed.
		let (sender, answer) = oneshot::channel();
		sender.send(DialogResult::Dismissed);
		let sent = block_on(delete_if_confirmed(
			clients.file_ops.clone(),
			LIBRARY,
			input.clone(),
			answer,
		))
		.expect("no error");
		assert_eq!(sent, None);
		assert_eq!(names_in(&clients, &dir), ["Docs", "a.txt"]);
		assert!(memory.trash().is_empty());

		// The dialog dropped without an answer sends nothing either.
		let (sender, answer) = oneshot::channel::<DialogResult>();
		drop(sender);
		let sent = block_on(delete_if_confirmed(
			clients.file_ops.clone(),
			LIBRARY,
			input.clone(),
			answer,
		))
		.expect("no error");
		assert_eq!(sent, None);
		assert_eq!(names_in(&clients, &dir), ["Docs", "a.txt"]);

		// Only Confirmed deletes, and permanently: not into the trash.
		let (sender, answer) = oneshot::channel();
		sender.send(DialogResult::Confirmed);
		let sent = block_on(delete_if_confirmed(
			clients.file_ops.clone(),
			LIBRARY,
			input,
			answer,
		))
		.expect("deleted");
		assert!(sent.is_some());
		assert_eq!(names_in(&clients, &dir), ["Docs"]);
		assert!(memory.trash().is_empty());
	}

	#[test]
	fn trash_is_the_default_delete() {
		let path = SdPath::Physical {
			device_slug: "local".into(),
			path: "/tmp/x".into(),
		};
		let input = delete_input(vec![path.clone()], false);
		assert!(!input.permanent);
		assert_eq!(input, FileDeleteInput::trash(vec![path]));
	}

	#[test]
	fn a_copy_never_overwrites_unless_replace_was_chosen() {
		let dest = local("/tmp/dest");
		for (choice, overwrite, policy) in [
			(None, false, FileConflictResolution::Skip),
			(
				Some(ConflictChoice::Skip),
				false,
				FileConflictResolution::Skip,
			),
			(
				Some(ConflictChoice::KeepBoth),
				false,
				FileConflictResolution::AutoModifyName,
			),
			(
				Some(ConflictChoice::Replace),
				true,
				FileConflictResolution::Overwrite,
			),
		] {
			for move_files in [false, true] {
				let input = copy_input(vec![local("/tmp/a")], dest.clone(), move_files, choice);
				assert_eq!(input.overwrite, overwrite, "{choice:?}");
				assert_eq!(input.on_conflict, Some(policy), "{choice:?}");
				assert_eq!(input.move_files, move_files);
			}
		}
		assert_eq!(ConflictChoice::default(), ConflictChoice::Skip);
	}

	#[test]
	fn collisions_compare_names_without_case() {
		let existing = ["a.txt", "Docs", "b.png"];
		let incoming = vec!["A.TXT".to_string(), "c.txt".into(), "docs".into()];
		assert_eq!(collisions(existing, &incoming), ["A.TXT", "docs"]);
		assert!(collisions(existing, &["new.txt".to_string()]).is_empty());
	}

	#[test]
	fn titles_name_one_item_and_count_many() {
		assert_eq!(delete_title(&["a.jpg"], false), "Trash 'a.jpg'");
		assert_eq!(delete_title(&["a", "b", "c"], false), "Trash 3 items");
		assert_eq!(delete_title(&["a.jpg"], true), "Delete 'a.jpg'");
		assert_eq!(delete_title(&["a", "b"], true), "Delete 2 items");
	}

	#[test]
	fn rename_keeps_the_extension_and_cancels_empty_or_unchanged() {
		assert_eq!(
			rename_outcome("  ", Some("jpg"), "a.jpg"),
			RenameOutcome::Cancel
		);
		assert_eq!(
			rename_outcome("a", Some("jpg"), "a.jpg"),
			RenameOutcome::Cancel
		);
		assert_eq!(
			rename_outcome(" beach ", Some("jpg"), "a.jpg"),
			RenameOutcome::Rename("beach.jpg".into())
		);
		assert_eq!(
			rename_outcome("Photos 2", None, "Photos"),
			RenameOutcome::Rename("Photos 2".into())
		);
		assert!(matches!(
			rename_outcome("a/b", None, "a"),
			RenameOutcome::Invalid(_)
		));
		assert!(matches!(
			rename_outcome("..", None, "a"),
			RenameOutcome::Invalid(_)
		));
	}

	#[test]
	fn the_stem_is_the_name_before_its_extension() {
		assert_eq!(stem("beach.jpg", Some("jpg")), "beach");
		assert_eq!(stem("archive.tar.gz", Some("gz")), "archive.tar");
		assert_eq!(stem("Photos", None), "Photos");
		// A dot file whose whole name is the "extension" keeps its name.
		assert_eq!(stem(".jpg", Some("jpg")), ".jpg");
	}

	#[test]
	fn a_physical_path_has_a_parent() {
		assert_eq!(parent(&local("/tmp/a/b.txt")), Some(local("/tmp/a")));
	}

	type Reply<'a> = Pin<Box<dyn Future<Output = gpui::Result<JobReceipt>> + Send + 'a>>;

	/// The in-memory daemon, recording every `files.copy` and playing core's
	/// Overwrite: whatever is in the way goes to the trash first, sources
	/// included, as the self-collision bug did.
	struct Recorder {
		memory: Arc<MemoryClient>,
		copies: Mutex<Vec<FileCopyInput>>,
	}

	impl Recorder {
		fn new(memory: Arc<MemoryClient>) -> Arc<Recorder> {
			Arc::new(Recorder {
				memory,
				copies: Mutex::new(Vec::new()),
			})
		}

		fn copies(&self) -> Vec<FileCopyInput> {
			self.copies.lock().unwrap().clone()
		}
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
			self.copies.lock().unwrap().push(input.clone());
			let memory = self.memory.clone();
			Box::pin(async move {
				if input.overwrite || input.on_conflict == Some(FileConflictResolution::Overwrite) {
					let (Some(dest), SdPath::Physical { device_slug, .. }) =
						(physical_path(&input.destination), &input.destination)
					else {
						unreachable!("physical destinations only");
					};
					for source in &input.sources.paths {
						let Some(name) = physical_path(source).and_then(Path::file_name) else {
							continue;
						};
						let in_the_way = SdPath::Physical {
							device_slug: device_slug.clone(),
							path: dest.join(name),
						};
						// Nothing there is fine: the delete just fails.
						let _ = memory
							.delete(library, FileDeleteInput::trash(vec![in_the_way]))
							.await;
					}
				}
				memory.copy(library, input).await
			})
		}
	}

	/// What the pane does with a plan: send its batches, or nothing.
	fn run(
		recorder: &Arc<Recorder>,
		plan: &PastePlan,
		move_files: bool,
		choice: Option<ConflictChoice>,
	) -> Option<Result<(), String>> {
		match plan {
			PastePlan::Send(batches) => {
				let inputs = batches.inputs(move_files, choice);
				let sent = block_on(send_all(recorder.clone(), LIBRARY, inputs));
				Some(sent.refused.map_or(Ok(()), |(_, error)| Err(error)))
			}
			PastePlan::Refused(_) | PastePlan::AlreadyHere => None,
		}
	}

	fn names(list: &[&str]) -> Vec<String> {
		list.iter().map(|name| name.to_string()).collect()
	}

	#[test]
	fn copying_into_its_own_folder_never_offers_or_sends_replace() {
		let (memory, clients, dir) = scratch();
		let recorder = Recorder::new(memory.clone());
		let paths = vec![
			file(&dir, "a.txt", EntryKind::File).sd_path,
			file(&dir, "Docs", EntryKind::Directory).sd_path,
		];
		let pasted = names(&["a.txt", "Docs"]);
		let existing = names_in(&clients, &dir);
		let plan = plan_paste(
			&paths,
			&pasted,
			existing.iter().map(String::as_str),
			&dir,
			false,
		);
		let PastePlan::Send(batches) = &plan else {
			panic!("a copy into its own folder goes through: {plan:?}");
		};
		// Every name collides with itself, and no dialog asks about any.
		assert!(batches.clashes.is_empty(), "no dialog, so no Replace");
		assert!(batches.chosen.is_empty());
		assert_eq!(batches.keep_both, paths);

		// Even a Replace from somewhere never reaches them.
		for choice in [None, Some(ConflictChoice::Replace)] {
			for input in batches.inputs(false, choice) {
				assert!(!input.overwrite, "{choice:?}");
				assert_eq!(
					input.on_conflict,
					Some(FileConflictResolution::AutoModifyName)
				);
			}
		}
		assert_eq!(run(&recorder, &plan, false, None), Some(Ok(())));
		let sent = recorder.copies();
		assert_eq!(sent.len(), 1);
		assert!(!sent[0].overwrite);
		assert_eq!(sent[0].sources.paths, paths);
		// The originals survive beside their copies; nothing was trashed.
		assert_eq!(names_in(&clients, &dir), ["Docs", "Docs", "a.txt", "a.txt"]);
		assert!(memory.trash().is_empty());

		// The one request the bug sent, on a fresh folder: it trashes the
		// originals and then fails, with nothing left to copy.
		let (memory, clients, dir) = scratch();
		let recorder = Recorder::new(memory.clone());
		let old = copy_input(paths, dir.clone(), false, Some(ConflictChoice::Replace));
		assert!(block_on(recorder.copy(LIBRARY, old)).is_err());
		assert_eq!(memory.trash().len(), 2);
		assert!(names_in(&clients, &dir).is_empty());
	}

	#[test]
	fn replace_in_a_mixed_paste_never_reaches_an_item_already_there() {
		let (memory, clients, dir) = scratch();
		let other = local("/tmp/sd123-other");
		memory.set_folder(
			other.clone(),
			vec![
				file(&other, "a.txt", EntryKind::File),
				file(&other, "b.txt", EntryKind::File),
			],
		);
		memory.set_folder(
			dir.clone(),
			vec![
				file(&dir, "a.txt", EntryKind::File),
				file(&dir, "Docs", EntryKind::Directory),
				file(&dir, "b.txt", EntryKind::File),
			],
		);
		let here = file(&dir, "a.txt", EntryKind::File).sd_path;
		let other_a = file(&other, "a.txt", EntryKind::File).sd_path;
		let other_b = file(&other, "b.txt", EntryKind::File).sd_path;
		let existing = names_in(&clients, &dir);

		// Copy: the item already here, one sharing its name, and a genuine
		// clash with b.txt.
		let paths = vec![here.clone(), other_a.clone(), other_b.clone()];
		let plan = plan_paste(
			&paths,
			&names(&["a.txt", "a.txt", "b.txt"]),
			existing.iter().map(String::as_str),
			&dir,
			false,
		);
		let PastePlan::Send(batches) = &plan else {
			panic!("{plan:?}");
		};
		assert_eq!(
			batches.clashes,
			["b.txt"],
			"the dialog asks about b.txt alone"
		);
		assert_eq!(batches.chosen, std::slice::from_ref(&other_b));
		assert_eq!(batches.keep_both, [here.clone(), other_a.clone()]);

		let recorder = Recorder::new(memory.clone());
		assert_eq!(
			run(&recorder, &plan, false, Some(ConflictChoice::Replace)),
			Some(Ok(()))
		);
		for input in recorder.copies() {
			if input.overwrite {
				assert_eq!(input.sources.paths, std::slice::from_ref(&other_b));
			} else {
				assert_eq!(
					input.on_conflict,
					Some(FileConflictResolution::AutoModifyName)
				);
			}
		}
		// Only the b.txt that was really in the way was replaced.
		let trashed: Vec<SdPath> = memory.trash().into_iter().map(|f| f.sd_path).collect();
		assert_eq!(trashed, [file(&dir, "b.txt", EntryKind::File).sd_path]);

		// Cut: the item already here stays put and is in no request at all.
		let recorder = Recorder::new(memory.clone());
		let plan = plan_paste(
			&[here.clone(), other_b.clone()],
			&names(&["a.txt", "b.txt"]),
			existing.iter().map(String::as_str),
			&dir,
			true,
		);
		let PastePlan::Send(batches) = &plan else {
			panic!("{plan:?}");
		};
		assert!(batches.keep_both.is_empty());
		assert_eq!(batches.chosen, [other_b]);
		run(&recorder, &plan, true, Some(ConflictChoice::Replace));
		assert!(recorder
			.copies()
			.iter()
			.all(|input| !input.sources.paths.contains(&here)));
	}

	#[test]
	fn a_move_of_items_all_here_is_a_no_op() {
		let dir = local("/tmp/sd123-scratch");
		let plan = plan_paste(
			&[file(&dir, "a.txt", EntryKind::File).sd_path],
			&names(&["a.txt"]),
			["a.txt"],
			&dir,
			true,
		);
		assert_eq!(plan, PastePlan::AlreadyHere);
	}

	/// Plan a paste of `source` into `dest` both ways, through the recorder.
	fn into(source: &str, dest: &str) -> (PastePlan, PastePlan, Vec<FileCopyInput>) {
		let (memory, _, _) = scratch();
		let recorder = Recorder::new(memory);
		let source = local(source);
		let name = physical_path(&source)
			.and_then(Path::file_name)
			.map(|name| name.to_string_lossy().into_owned())
			.unwrap_or_default();
		let plans = [false, true].map(|move_files| {
			let plan = plan_paste(
				std::slice::from_ref(&source),
				std::slice::from_ref(&name),
				[],
				&local(dest),
				move_files,
			);
			run(&recorder, &plan, move_files, None);
			plan
		});
		let [copy, cut] = plans;
		(copy, cut, recorder.copies())
	}

	#[test]
	fn a_folder_never_goes_into_itself_or_inside_itself() {
		for dest in [
			"/sd123-none/a/foo/sub",
			"/sd123-none/a/foo/sub/deeper",
			"/sd123-none/a/foo",
			"/sd123-none/a/foo/",
			"/sd123-none/a/foo/./sub/",
		] {
			let (copy, cut, sent) = into("/sd123-none/a/foo", dest);
			assert_eq!(
				copy,
				PastePlan::Refused("Can't copy a folder into itself"),
				"{dest}"
			);
			assert_eq!(
				cut,
				PastePlan::Refused("Can't move a folder into itself"),
				"{dest}"
			);
			assert!(sent.is_empty(), "nothing reaches the daemon for {dest}");
		}
		// A trailing slash on the source is the same folder.
		let (copy, _, sent) = into("/sd123-none/a/foo/", "/sd123-none/a/foo/sub");
		assert!(matches!(copy, PastePlan::Refused(_)));
		assert!(sent.is_empty());
	}

	#[test]
	fn a_sibling_sharing_a_name_prefix_goes_through() {
		let (copy, cut, sent) = into("/sd123-none/a/foo", "/sd123-none/a/foobar");
		assert!(matches!(copy, PastePlan::Send(_)), "{copy:?}");
		assert!(matches!(cut, PastePlan::Send(_)), "{cut:?}");
		assert_eq!(sent.len(), 2);
		assert!(sent.iter().all(|input| !input.overwrite));
	}

	/// `/d` holding `Docs`, which holds another `Docs` with `f.txt` in it, and
	/// `/x` holding an unrelated `Docs` and a `b.txt` that clashes in `/d`.
	fn nested_docs() -> (Arc<MemoryClient>, Clients, SdPath, SdPath) {
		let (memory, clients, _) = scratch();
		let d = local("/sd123-none/d");
		let outer = file(&d, "Docs", EntryKind::Directory).sd_path;
		let inner = file(&outer, "Docs", EntryKind::Directory).sd_path;
		let x = local("/sd123-none/x");
		memory.set_folder(
			d.clone(),
			vec![
				file(&d, "Docs", EntryKind::Directory),
				file(&d, "b.txt", EntryKind::File),
			],
		);
		memory.set_folder(
			outer.clone(),
			vec![file(&outer, "Docs", EntryKind::Directory)],
		);
		memory.set_folder(inner.clone(), vec![file(&inner, "f.txt", EntryKind::File)]);
		memory.set_folder(
			x.clone(),
			vec![
				file(&x, "Docs", EntryKind::Directory),
				file(&x, "b.txt", EntryKind::File),
			],
		);
		(memory, clients, d, inner)
	}

	/// `/d/Docs` and what is inside it are all still there, none trashed.
	fn assert_outer_docs_survive(memory: &MemoryClient, clients: &Clients, d: &SdPath) {
		let outer = file(d, "Docs", EntryKind::Directory).sd_path;
		let inner = file(&outer, "Docs", EntryKind::Directory).sd_path;
		assert!(names_in(clients, d).contains(&"Docs".to_string()));
		assert_eq!(names_in(clients, &inner), ["f.txt"]);
		let trashed: Vec<SdPath> = memory.trash().into_iter().map(|f| f.sd_path).collect();
		assert!(
			!trashed.contains(&outer),
			"the source's own folder was trashed"
		);
		assert!(
			trashed.iter().all(|path| !physical_path(path)
				.zip(physical_path(&outer))
				.is_some_and(|(path, outer)| path.starts_with(outer))),
			"something inside the source's folder was trashed: {trashed:?}"
		);
	}

	/// Paste `/d/Docs/Docs` into `/d`, the clash being its own parent, for
	/// `move_files` with every answer the dialog could give.
	fn paste_into_the_sources_grandparent(move_files: bool) {
		for choice in [
			None,
			Some(ConflictChoice::Skip),
			Some(ConflictChoice::Replace),
		] {
			let (memory, clients, d, inner) = nested_docs();
			let recorder = Recorder::new(memory.clone());
			let existing = names_in(&clients, &d);
			let plan = plan_paste(
				std::slice::from_ref(&inner),
				&names(&["Docs"]),
				existing.iter().map(String::as_str),
				&d,
				move_files,
			);
			let PastePlan::Send(batches) = &plan else {
				panic!("the paste goes through: {plan:?}");
			};
			assert!(
				batches.clashes.is_empty(),
				"the dialog never offers Replace"
			);
			assert!(batches.chosen.is_empty());
			assert_eq!(batches.keep_both, std::slice::from_ref(&inner));

			assert_eq!(run(&recorder, &plan, move_files, choice), Some(Ok(())));
			let sent = recorder.copies();
			assert_eq!(sent.len(), 1);
			for input in &sent {
				assert!(!input.overwrite, "{choice:?}");
				assert_eq!(
					input.on_conflict,
					Some(FileConflictResolution::AutoModifyName),
					"{choice:?}"
				);
			}
			assert_outer_docs_survive(&memory, &clients, &d);
			assert!(memory.trash().is_empty(), "{choice:?}");
			let outer = file(&d, "Docs", EntryKind::Directory).sd_path;
			if move_files {
				// The inner Docs moved out beside its old parent, renamed.
				assert_eq!(names_in(&clients, &outer), Vec::<String>::new());
			} else {
				assert_eq!(names_in(&clients, &outer), ["Docs"]);
			}
		}
	}

	#[test]
	fn copying_onto_a_sources_parent_never_offers_or_sends_replace() {
		paste_into_the_sources_grandparent(false);
	}

	#[test]
	fn moving_onto_a_sources_parent_never_offers_or_sends_replace() {
		paste_into_the_sources_grandparent(true);
	}

	#[test]
	fn a_clash_with_any_sources_ancestor_keeps_both_and_others_still_ask() {
		for move_files in [false, true] {
			let (memory, clients, d, inner) = nested_docs();
			let x = local("/sd123-none/x");
			let x_docs = file(&x, "Docs", EntryKind::Directory).sd_path;
			let x_b = file(&x, "b.txt", EntryKind::File).sd_path;
			let deep = file(&inner, "f.txt", EntryKind::File).sd_path;
			// `/x/Docs` is unrelated, but its name in `/d` holds `f.txt`.
			let paths = vec![x_docs.clone(), x_b.clone(), deep.clone()];
			let existing = names_in(&clients, &d);
			let plan = plan_paste(
				&paths,
				&names(&["Docs", "b.txt", "f.txt"]),
				existing.iter().map(String::as_str),
				&d,
				move_files,
			);
			let PastePlan::Send(batches) = &plan else {
				panic!("{plan:?}");
			};
			assert_eq!(batches.clashes, ["b.txt"], "Docs is never asked about");
			assert_eq!(batches.chosen, [x_b.clone(), deep]);
			assert_eq!(batches.keep_both, [x_docs]);

			let recorder = Recorder::new(memory.clone());
			assert_eq!(
				run(&recorder, &plan, move_files, Some(ConflictChoice::Replace)),
				Some(Ok(()))
			);
			for input in recorder.copies() {
				if input.overwrite {
					// Not `f.txt`, which the dialog never named (SD-234).
					assert_eq!(input.sources.paths, std::slice::from_ref(&x_b));
				}
			}
			// `/d/Docs` is still in `/d`, still holding the inner `Docs`, and
			// only the b.txt really in the way went to the trash.
			let outer = file(&d, "Docs", EntryKind::Directory).sd_path;
			assert!(names_in(&clients, &d).contains(&"Docs".to_string()));
			assert_eq!(names_in(&clients, &outer), ["Docs"]);
			let trashed: Vec<SdPath> = memory.trash().into_iter().map(|f| f.sd_path).collect();
			assert_eq!(trashed, [file(&d, "b.txt", EntryKind::File).sd_path]);
		}
	}

	#[cfg(unix)]
	#[test]
	fn a_symlink_into_the_folder_counts_as_inside_it() {
		/// Removes the folder even when an assertion fails.
		struct Scratch(PathBuf);
		impl Drop for Scratch {
			fn drop(&mut self) {
				let _ = std::fs::remove_dir_all(&self.0);
			}
		}

		let root = std::env::temp_dir().join(format!("sd123-link-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&root);
		let _scratch = Scratch(root.clone());
		std::fs::create_dir_all(root.join("foo/sub")).unwrap();
		std::fs::create_dir_all(root.join("foobar")).unwrap();
		std::os::unix::fs::symlink(root.join("foo/sub"), root.join("link")).unwrap();
		let at = |part: &str| root.join(part).to_string_lossy().into_owned();

		let (copy, cut, sent) = into(&at("foo"), &at("link"));
		assert!(matches!(copy, PastePlan::Refused(_)), "{copy:?}");
		assert!(matches!(cut, PastePlan::Refused(_)), "{cut:?}");
		assert!(sent.is_empty());
		// Into the link's own target folder, through the link.
		let (copy, _, sent) = into(&at("foo"), &at("link/.."));
		assert!(matches!(copy, PastePlan::Refused(_)), "{copy:?}");
		assert!(sent.is_empty());
		// The real sibling still goes through.
		let (copy, _, sent) = into(&at("foo"), &at("foobar"));
		assert!(matches!(copy, PastePlan::Send(_)), "{copy:?}");
		assert_eq!(sent.len(), 2);
	}
}
