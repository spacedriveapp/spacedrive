//! A file that takes the destination's name after the job checked it, made
//! by a hook that runs right before the item is put in place.

use std::{
	path::{Path, PathBuf},
	sync::Mutex,
	time::Duration,
};

use crate::{
	common::utils::strip_windows_extended_prefix,
	domain::{SdPath, SdPathBatch},
	infra::job::{
		journal::Effect,
		output::JobOutput,
		traits::{Job, JobHandler},
		types::JobId,
	},
	ops::files::{
		copy::{
			action::FileConflictResolution,
			input::CopyMethod,
			job::{CopyOptions, FileCopyJob, MoveMode},
		},
		fixture::{Ended, Fixture},
		merge::{
			job::{FolderMergeJob, MergeOutput, MergeResult},
			FileMergeInput, MergeConflictPolicy,
		},
		plan::SkipReason,
		rename::RenameJob,
	},
};

#[cfg(unix)]
use crate::ops::files::trash;

type Hook = Box<dyn FnOnce(&Path) + Send>;

static HOOKS: Mutex<Vec<(PathBuf, Hook)>> = Mutex::new(Vec::new());

/// Run `hook` once, right before something is put at `to`.
pub(crate) fn when_placing(to: &Path, hook: impl FnOnce(&Path) + Send + 'static) {
	let to = strip_windows_extended_prefix(to.to_path_buf());
	HOOKS.lock().unwrap().push((to, Box::new(hook)));
}

pub(crate) fn before_placing(to: &Path) {
	let wanted = strip_windows_extended_prefix(to.to_path_buf());
	let hook = {
		let mut hooks = HOOKS.lock().unwrap();
		hooks
			.iter()
			.position(|(path, _)| *path == wanted)
			.map(|at| hooks.remove(at).1)
	};
	if let Some(hook) = hook {
		hook(to);
	}
}

/// Nothing is ever put at a source, so it shares the hooks set with
/// [`when_placing`].
pub(crate) fn before_reading(from: &Path) {
	before_placing(from);
}

static ACROSS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Make a merge into `destination` act as one across volumes: its leaves are
/// copied and their sources removed, not renamed into place.
pub(crate) fn when_across_volumes(destination: &Path) {
	ACROSS
		.lock()
		.unwrap()
		.push(strip_windows_extended_prefix(destination.to_path_buf()));
}

pub(crate) fn across_volumes(destination: &Path) -> bool {
	let wanted = strip_windows_extended_prefix(destination.to_path_buf());
	ACROSS.lock().unwrap().iter().any(|path| *path == wanted)
}

type UnlinkHook = Box<dyn FnOnce(&Path) -> std::io::Result<()> + Send>;

static UNLINK_HOOKS: Mutex<Vec<(PathBuf, UnlinkHook)>> = Mutex::new(Vec::new());

/// Run `hook` once, after an item has its new name and right before `from`,
/// its old one, is removed. An error stands in for one from the removal.
pub(crate) fn when_unlinking(
	from: &Path,
	hook: impl FnOnce(&Path) -> std::io::Result<()> + Send + 'static,
) {
	let from = strip_windows_extended_prefix(from.to_path_buf());
	UNLINK_HOOKS.lock().unwrap().push((from, Box::new(hook)));
}

pub(crate) fn before_unlinking(from: &Path) -> std::io::Result<()> {
	let wanted = strip_windows_extended_prefix(from.to_path_buf());
	let hook = {
		let mut hooks = UNLINK_HOOKS.lock().unwrap();
		hooks
			.iter()
			.position(|(path, _)| *path == wanted)
			.map(|at| hooks.remove(at).1)
	};
	hook.map_or(Ok(()), |hook| hook(from))
}

/// A copy never removes its source, so it shares the hooks set with
/// [`when_unlinking`].
pub(crate) fn before_verifying(from: &Path) -> std::io::Result<()> {
	before_unlinking(from)
}

pub(crate) fn assert_unlink_hook_ran(from: &Path) {
	let from = strip_windows_extended_prefix(from.to_path_buf());
	let waiting = UNLINK_HOOKS
		.lock()
		.unwrap()
		.iter()
		.any(|(path, _)| *path == from);
	assert!(!waiting, "the unlink hook never ran");
}

/// Something else writes `theirs` at `to` right before the job gets there.
fn appears(to: &Path) {
	when_placing(to, |to| std::fs::write(to, b"theirs").expect("theirs"));
}

/// Every hook for a path beneath `root` ran, so the test tested something.
fn assert_hooks_ran(root: &Path) {
	let root = strip_windows_extended_prefix(root.to_path_buf());
	assert!(
		!HOOKS
			.lock()
			.unwrap()
			.iter()
			.any(|(path, _)| path.starts_with(&root)),
		"a hook never ran"
	);
}

async fn run<J>(fixture: &Fixture, job: J, expected: Ended) -> (JobId, JobOutput)
where
	J: Job + JobHandler + crate::infra::job::types::ErasedJob + crate::infra::job::traits::DynJob,
{
	let handle = fixture
		.library
		.jobs()
		.dispatch(job)
		.await
		.expect("dispatched");
	let id = handle.id();
	let waited = tokio::time::timeout(Duration::from_secs(60), handle.wait())
		.await
		.expect("in time");
	let output = fixture.copy_output(id, waited, expected).await;
	assert_hooks_ran(&fixture.destination);
	(id, output)
}

async fn journal(fixture: &Fixture, job: JobId) -> Vec<Effect> {
	fixture
		.library
		.jobs()
		.database()
		.journal(job)
		.await
		.expect("journal")
		.into_iter()
		.map(|recorded| recorded.effect)
		.collect()
}

/// The job journaled exactly these files as trashed, and the trash holds
/// their bytes.
#[cfg(unix)]
async fn assert_trashed(fixture: &Fixture, job: JobId, expected: &[&str]) {
	let locations: Vec<PathBuf> = journal(fixture, job)
		.await
		.into_iter()
		.filter_map(|effect| match effect {
			Effect::Trashed { to, .. } => to,
			Effect::Replaced { previous, .. } => previous,
			_ => None,
		})
		.collect();
	let mut trashed: Vec<String> = locations.iter().map(read).collect();
	trashed.sort();
	assert_eq!(trashed, expected);
	for location in &locations {
		trash::purge(location).await.expect("purged");
	}
}

/// The Recycle Bin holds files of these sizes from the destination. It is
/// asked directly because the journal does not always learn where an item
/// went on Windows. The items stay there: removing them could fail another
/// test that is listing the bin.
#[cfg(windows)]
async fn assert_trashed(fixture: &Fixture, _job: JobId, expected: &[&str]) {
	use ::trash::{os_limited, TrashItemSize};

	let from = strip_windows_extended_prefix(fixture.destination.clone());
	// The trash crate panics on a thread whose COM mode is already set, as
	// the test's own is, so a new thread asks.
	let (mut sizes, listed) = std::thread::spawn(move || {
		let items = os_limited::list().expect("listed");
		let sizes: Vec<u64> = items
			.iter()
			.filter(|item| item.original_parent == from)
			.map(
				|item| match os_limited::metadata(item).expect("metadata").size {
					TrashItemSize::Bytes(bytes) => bytes,
					TrashItemSize::Entries(_) => panic!("a folder: {item:?}"),
				},
			)
			.collect();
		(sizes, format!("from {}: {items:?}", from.display()))
	})
	.join()
	.expect("the bin was read");
	sizes.sort();
	let mut wanted: Vec<u64> = expected.iter().map(|bytes| bytes.len() as u64).collect();
	wanted.sort();
	assert_eq!(sizes, wanted, "{listed}");
}

fn job(
	fixture: &Fixture,
	name: &str,
	moving: bool,
	method: CopyMethod,
	on_conflict: FileConflictResolution,
) -> FileCopyJob {
	let sources = SdPathBatch::new(vec![SdPath::local(fixture.source.join(name))]);
	let destination = SdPath::local(&fixture.destination);
	let mut job = if moving {
		FileCopyJob::new_move(sources, destination, MoveMode::Move)
	} else {
		FileCopyJob::new(sources, destination).with_options(CopyOptions::default())
	};
	job.options.copy_method = method;
	job.options.conflict_resolution = Some(on_conflict);
	job
}

fn done(output: &JobOutput) -> usize {
	match output {
		JobOutput::FileCopy { copied_count, .. } => *copied_count,
		JobOutput::FileMove { moved_count, .. } => *moved_count,
		other => panic!("not a copy output: {other:?}"),
	}
}

fn read(path: impl AsRef<Path>) -> String {
	let path = path.as_ref();
	std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn names(folder: &Path) -> Vec<String> {
	let mut names: Vec<String> = std::fs::read_dir(folder)
		.expect("folder")
		.map(|entry| entry.expect("entry").file_name().into_string().unwrap())
		.collect();
	names.sort();
	names
}

async fn skips(moving: bool, method: CopyMethod) {
	let fixture = Fixture::new().await;
	std::fs::write(fixture.source.join("a.txt"), b"mine").unwrap();
	let to = fixture.destination.join("a.txt");
	appears(&to);

	let job = job(
		&fixture,
		"a.txt",
		moving,
		method,
		FileConflictResolution::Skip,
	);
	let (id, output) = run(&fixture, job, Ended::Completed).await;

	assert_eq!(
		read(&to),
		"theirs",
		"the file that appeared was overwritten"
	);
	assert_eq!(read(fixture.source.join("a.txt")), "mine");
	assert_eq!(names(&fixture.destination), ["a.txt"]);
	assert_eq!(done(&output), 0, "a skip was counted: {output:?}");
	assert!(journal(&fixture, id).await.is_empty());
}

async fn keeps_both(moving: bool, method: CopyMethod) {
	let fixture = Fixture::new().await;
	std::fs::write(fixture.source.join("a.txt"), b"mine").unwrap();
	let to = fixture.destination.join("a.txt");
	appears(&to);

	let job = job(
		&fixture,
		"a.txt",
		moving,
		method,
		FileConflictResolution::AutoModifyName,
	);
	let (id, output) = run(&fixture, job, Ended::Completed).await;

	assert_eq!(
		read(&to),
		"theirs",
		"the file that appeared was overwritten"
	);
	let beside = fixture.destination.join("a (1).txt");
	assert_eq!(read(&beside), "mine");
	assert_eq!(names(&fixture.destination), ["a (1).txt", "a.txt"]);
	assert_eq!(fixture.source.join("a.txt").exists(), !moving);
	assert_eq!(done(&output), 1);
	match journal(&fixture, id).await.as_slice() {
		[Effect::Created { path, .. }] if !moving => assert_eq!(*path, beside),
		[Effect::Moved { to, .. }] if moving => assert_eq!(*to, beside),
		other => panic!("{other:?}"),
	}
}

#[tokio::test]
async fn a_fast_copy_skips_a_file_that_appears() {
	skips(false, CopyMethod::Atomic).await;
}

#[tokio::test]
async fn a_streamed_copy_skips_a_file_that_appears() {
	skips(false, CopyMethod::Streaming).await;
}

#[tokio::test]
async fn a_same_volume_move_skips_a_file_that_appears() {
	skips(true, CopyMethod::Atomic).await;
}

#[tokio::test]
async fn a_streamed_move_skips_a_file_that_appears() {
	skips(true, CopyMethod::Streaming).await;
}

#[tokio::test]
async fn a_fast_copy_keeps_both_when_a_file_appears() {
	keeps_both(false, CopyMethod::Atomic).await;
}

#[tokio::test]
async fn a_streamed_copy_keeps_both_when_a_file_appears() {
	keeps_both(false, CopyMethod::Streaming).await;
}

#[tokio::test]
async fn a_same_volume_move_keeps_both_when_a_file_appears() {
	keeps_both(true, CopyMethod::Atomic).await;
}

#[tokio::test]
async fn a_streamed_move_keeps_both_when_a_file_appears() {
	keeps_both(true, CopyMethod::Streaming).await;
}

/// The numbered name the job chose is taken too: the next number is used,
/// not a number on top of a number.
#[tokio::test]
async fn keep_both_takes_the_next_number() {
	let fixture = Fixture::new().await;
	std::fs::write(fixture.source.join("a.txt"), b"mine").unwrap();
	std::fs::write(fixture.destination.join("a.txt"), b"old").unwrap();
	appears(&fixture.destination.join("a (1).txt"));

	let job = job(
		&fixture,
		"a.txt",
		false,
		CopyMethod::Atomic,
		FileConflictResolution::AutoModifyName,
	);
	run(&fixture, job, Ended::Completed).await;

	assert_eq!(read(fixture.destination.join("a.txt")), "old");
	assert_eq!(read(fixture.destination.join("a (1).txt")), "theirs");
	assert_eq!(read(fixture.destination.join("a (2).txt")), "mine");
}

/// Replace moves the first file to the trash. A second one that takes its
/// name is not that file, so it goes to the trash too.
#[tokio::test]
async fn replace_trashes_the_file_it_really_replaces() {
	let fixture = Fixture::new().await;
	std::fs::write(fixture.source.join("a.txt"), b"mine").unwrap();
	let to = fixture.destination.join("a.txt");
	std::fs::write(&to, b"old").unwrap();
	appears(&to);

	let job = job(
		&fixture,
		"a.txt",
		false,
		CopyMethod::Streaming,
		FileConflictResolution::Overwrite,
	);
	let (id, _) = run(&fixture, job, Ended::Completed).await;

	assert_eq!(read(&to), "mine");
	assert_trashed(&fixture, id, &["old", "theirs"]).await;
}

/// A file that appears inside the folder being copied is left alone, and a
/// move then keeps its source, which still holds the only copy.
#[tokio::test]
async fn a_file_that_appears_inside_a_moving_folder_keeps_the_source() {
	let fixture = Fixture::new().await;
	std::fs::create_dir_all(fixture.source.join("f")).unwrap();
	std::fs::write(fixture.source.join("f/a.txt"), b"mine").unwrap();
	std::fs::write(fixture.source.join("f/b.txt"), b"b").unwrap();
	let to = fixture.destination.join("f/a.txt");
	appears(&to);

	let job = job(
		&fixture,
		"f",
		true,
		CopyMethod::Streaming,
		FileConflictResolution::Skip,
	);
	let (_, output) = run(&fixture, job, Ended::Completed).await;

	assert_eq!(read(&to), "theirs");
	assert_eq!(read(fixture.source.join("f/a.txt")), "mine");
	assert_eq!(read(fixture.destination.join("f/b.txt")), "b");
	assert_eq!(names(&fixture.destination.join("f")), ["a.txt", "b.txt"]);
	assert!(
		matches!(
			output,
			JobOutput::FileMove {
				failed_count: 1,
				..
			}
		),
		"{output:?}"
	);
}

/// A folder that appears is not mixed with the one being copied.
#[tokio::test]
async fn a_folder_copy_keeps_both_when_a_folder_appears() {
	let fixture = Fixture::new().await;
	std::fs::create_dir_all(fixture.source.join("f")).unwrap();
	std::fs::write(fixture.source.join("f/a.txt"), b"mine").unwrap();
	let to = fixture.destination.join("f");
	when_placing(&to, |to| {
		std::fs::create_dir(to).unwrap();
		std::fs::write(to.join("a.txt"), b"theirs").unwrap();
	});

	let job = job(
		&fixture,
		"f",
		false,
		CopyMethod::Streaming,
		FileConflictResolution::AutoModifyName,
	);
	run(&fixture, job, Ended::Completed).await;

	assert_eq!(read(to.join("a.txt")), "theirs");
	assert_eq!(read(fixture.destination.join("f (1)/a.txt")), "mine");
	assert_eq!(names(&fixture.destination), ["f", "f (1)"]);
}

/// A link moved by copying is put in place the same way as a file.
#[cfg(unix)]
#[tokio::test]
async fn a_streamed_link_move_applies_the_policy() {
	for on_conflict in [
		FileConflictResolution::Skip,
		FileConflictResolution::AutoModifyName,
	] {
		let fixture = Fixture::new().await;
		let link = fixture.source.join("link");
		let target = fixture.other.join("target");
		std::fs::write(&target, b"target").unwrap();
		std::os::unix::fs::symlink(&target, &link).unwrap();
		let to = fixture.destination.join("link");
		appears(&to);

		let job = job(&fixture, "link", true, CopyMethod::Streaming, on_conflict);
		run(&fixture, job, Ended::Completed).await;

		assert_eq!(read(&to), "theirs");
		if on_conflict == FileConflictResolution::Skip {
			assert!(link.is_symlink(), "the source link stays");
			assert_eq!(names(&fixture.destination), ["link"]);
		} else {
			assert!(!link.is_symlink());
			assert!(fixture.destination.join("link (1)").is_symlink());
			assert_eq!(names(&fixture.destination), ["link", "link (1)"]);
		}
	}
}

/// Move a link by copying it, with `meanwhile` run once the new link is in
/// place and right before the source link is removed. Answers with the source,
/// the destination and whether the job counted the link as moved.
#[cfg(unix)]
async fn link_move(
	expected: Ended,
	meanwhile: impl FnOnce(&Path, &Path) -> std::io::Result<()> + Send + 'static,
) -> (Fixture, PathBuf, PathBuf, bool) {
	let fixture = Fixture::new().await;
	let link = fixture.source.join("link");
	let target = fixture.other.join("target");
	std::fs::write(&target, b"target").unwrap();
	std::os::unix::fs::symlink(&target, &link).unwrap();
	let to = fixture.destination.join("link");
	let at = to.clone();
	when_unlinking(&link, move |link| {
		assert!(at.is_symlink(), "placed first");
		meanwhile(link, &at)
	});
	let job = job(
		&fixture,
		"link",
		true,
		CopyMethod::Streaming,
		FileConflictResolution::Skip,
	);
	let (_, output) = run(&fixture, job, expected).await;
	assert_unlink_hook_ran(&link);
	let JobOutput::FileMove {
		moved_count,
		failed_count,
		..
	} = output
	else {
		panic!("not a move output: {output:?}");
	};
	assert_eq!(moved_count + failed_count, 1);
	(fixture, link, to, moved_count == 1)
}

#[cfg(unix)]
fn unlink_fails() -> std::io::Result<()> {
	Err(std::io::ErrorKind::PermissionDenied.into())
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_that_vanishes_before_its_removal_is_moved() {
	let (_fixture, link, to, moved) =
		link_move(Ended::Completed, |link, _| std::fs::remove_file(link)).await;
	assert!(to.is_symlink(), "the only link");
	assert_eq!(read(&to), "target");
	assert!(!link.is_symlink());
	assert!(moved);
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_that_cannot_be_removed_takes_back_only_the_new_one() {
	let (_fixture, link, to, moved) = link_move(Ended::Failed, |_, _| unlink_fails()).await;
	assert!(!moved);
	assert!(link.is_symlink());
	assert!(!to.is_symlink());
}

/// Another program's file or link at the new name stays, even a link with the
/// same target.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_link_move_leaves_what_replaced_the_new_link() {
	let (_fixture, link, to, moved) = link_move(Ended::Failed, |_, to| {
		std::fs::remove_file(to)?;
		std::fs::write(to, b"theirs")?;
		unlink_fails()
	})
	.await;
	assert!(!moved);
	assert!(link.is_symlink());
	assert_eq!(read(&to), "theirs");

	let (_fixture, link, to, moved) = link_move(Ended::Failed, |_, to| {
		// Made before the old one goes, so its number cannot be reused.
		let other = to.with_file_name("other");
		std::os::unix::fs::symlink(std::fs::read_link(to)?, &other)?;
		std::fs::rename(&other, to)?;
		unlink_fails()
	})
	.await;
	assert!(!moved);
	assert!(link.is_symlink());
	assert!(to.is_symlink());
}

/// A removal can work and still answer with an error.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_link_move_keeps_the_only_link() {
	let (_fixture, link, to, moved) = link_move(Ended::Completed, |link, _| {
		std::fs::remove_file(link)?;
		unlink_fails()
	})
	.await;
	assert!(!moved);
	assert!(!link.is_symlink());
	assert!(to.is_symlink());
}

async fn merge(policy: MergeConflictPolicy, consume: bool) -> (Fixture, MergeOutput) {
	let fixture = Fixture::new().await;
	std::fs::write(fixture.source.join("a.txt"), b"mine").unwrap();
	let to = fixture.destination.join("a.txt");
	appears(&to);
	let input = FileMergeInput {
		sources: SdPathBatch::new(vec![SdPath::local(&fixture.source)]),
		destination: SdPath::local(&fixture.destination),
		on_conflict: policy,
		consume_sources: consume,
		remove_extras: false,
	};
	let (_, output) = run(&fixture, FolderMergeJob::new(input), Ended::Completed).await;
	let JobOutput::Custom(value) = output else {
		panic!("not a merge output: {output:?}");
	};
	assert_eq!(
		read(&to),
		"theirs",
		"the file that appeared was overwritten"
	);
	(
		fixture,
		serde_json::from_value(value).expect("merge output"),
	)
}

#[tokio::test]
async fn a_merge_skips_a_file_that_appears() {
	for consume in [false, true] {
		let (fixture, output) = merge(MergeConflictPolicy::Skip, consume).await;
		assert_eq!(read(fixture.source.join("a.txt")), "mine");
		assert_eq!(names(&fixture.destination), ["a.txt"]);
		assert_eq!(
			output.outcomes[0].result,
			MergeResult::Skipped {
				reason: SkipReason::Policy
			}
		);
	}
}

#[tokio::test]
async fn a_merge_keeps_both_when_a_file_appears() {
	for consume in [false, true] {
		let (fixture, output) = merge(MergeConflictPolicy::KeepBoth, consume).await;
		assert_eq!(read(fixture.destination.join("a (1).txt")), "mine");
		assert_eq!(names(&fixture.destination), ["a (1).txt", "a.txt"]);
		assert_eq!(fixture.source.join("a.txt").exists(), !consume);
		assert_eq!(output.outcomes[0].path, "a (1).txt");
	}
}

/// Keep newer sets the older file aside, but a file that then appears was
/// never compared, so it stays and the source stays too.
#[tokio::test]
async fn a_keep_newer_merge_leaves_a_file_that_appears() {
	let fixture = Fixture::new().await;
	std::fs::write(fixture.source.join("a.txt"), b"mine").unwrap();
	let to = fixture.destination.join("a.txt");
	std::fs::write(&to, b"old").unwrap();
	std::fs::File::options()
		.write(true)
		.open(&to)
		.unwrap()
		.set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
		.unwrap();
	appears(&to);

	let input = FileMergeInput {
		sources: SdPathBatch::new(vec![SdPath::local(&fixture.source)]),
		destination: SdPath::local(&fixture.destination),
		on_conflict: MergeConflictPolicy::KeepNewer,
		consume_sources: true,
		remove_extras: false,
	};
	let (id, _) = run(&fixture, FolderMergeJob::new(input), Ended::Completed).await;

	assert_eq!(
		read(&to),
		"theirs",
		"the file that appeared was overwritten"
	);
	assert_eq!(read(fixture.source.join("a.txt")), "mine");
	assert_trashed(&fixture, id, &["old"]).await;
}

/// Changing only the case of a name still works where the filesystem says
/// the new name is already taken, by the file itself.
#[tokio::test]
async fn a_case_only_rename_still_works() {
	let fixture = Fixture::new().await;
	let from = fixture.source.join("a.txt");
	std::fs::write(&from, b"mine").unwrap();
	run(
		&fixture,
		RenameJob::named(SdPath::local(&from), "A.txt".to_string()),
		Ended::Completed,
	)
	.await;
	assert_eq!(names(&fixture.source), ["A.txt"]);
	assert_eq!(read(fixture.source.join("A.txt")), "mine");
}
