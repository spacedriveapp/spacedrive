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
//!   is skipped, never replaced.
//!
//! The pane runs the flows: it opens the dialogs, sends the op on the daemon
//! runtime, shows the job toast and refetches.

pub mod dialogs;
pub mod flows;

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;

use gpui::{App, Window};

use sd_native_model::{Row, RowId, WindowCx};
use sd_native_services::wire::{
	FileConflictResolution, FileCopyInput, FileDeleteInput, FileRenameInput, JobReceipt, SdPath,
};
use sd_native_services::FileOpsClient;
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
) -> Result<Option<JobReceipt>, String> {
	match answer.await {
		Ok(DialogResult::Confirmed) => client
			.delete(library, input)
			.await
			.map(Some)
			.map_err(|error| error.to_string()),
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
	use std::pin::pin;
	use std::task::{Context, Poll, Waker};

	use sd_native_services::memory::{file, local, MemoryClient};
	use sd_native_services::wire::{EntryKind, LibraryInfo};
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
}
