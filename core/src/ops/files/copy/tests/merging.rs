//! A move that merges into a folder already there: a source item goes only
//! once its copy is known to be in place, and what stays is named and counted.
//! Streaming on one volume stands in for a move across volumes.

use super::*;
use crate::{
	infra::{
		action::preflight::PreviewableAction,
		job::journal::{Effect, Recorded},
	},
	ops::files::{
		merge::{FileMergeInput, FolderMergeJob, MergeConflictPolicy, MergeOutput, MergeResult},
		plan::ConflictKind,
		undo::{FileUndoAction, FileUndoInput},
	},
};

/// `f` at the source with these files, and an empty `f` to merge it into.
fn merging(fixture: &Fixture, files: &[&str]) -> (std::path::PathBuf, std::path::PathBuf) {
	let folder = fixture.source.join("f");
	let landed = fixture.destination.join("f");
	std::fs::create_dir(&landed).unwrap();
	for name in files {
		let at = folder.join(name);
		std::fs::create_dir_all(at.parent().unwrap()).unwrap();
		std::fs::write(at, b"12").unwrap();
	}
	(folder, landed)
}

async fn run_with_id(fixture: &Fixture, job: FileCopyJob, expected: Ended) -> (JobId, JobOutput) {
	let handle = fixture.library.jobs().dispatch(job).await.unwrap();
	let id = handle.id();
	let waited = tokio::time::timeout(Duration::from_secs(60), handle.wait())
		.await
		.expect("in time");
	let output = fixture.copy_output(id, waited, expected).await;
	(id, output)
}

async fn journal(fixture: &Fixture, job: JobId) -> Vec<Recorded> {
	let jobs = fixture.library.jobs();
	jobs.database().journal(job).await.expect("journal")
}

#[track_caller]
fn assert_moved(output: &JobOutput, moved: usize, failed: usize, bytes: u64) {
	assert!(
		matches!(
			output,
			JobOutput::FileMove {
				moved_count,
				failed_count,
				total_bytes,
			} if (*moved_count, *failed_count, *total_bytes) == (moved, failed, bytes)
		),
		"{output:?}"
	);
}

#[tokio::test]
async fn an_ordinary_merging_move_empties_its_source() {
	for method in [CopyMethod::Auto, CopyMethod::Streaming] {
		let fixture = Fixture::new().await;
		let (folder, landed) = merging(&fixture, &["a.txt", "same.txt", "sub/b.txt"]);
		std::fs::write(landed.join("same.txt"), b"12").unwrap();
		std::fs::write(landed.join("theirs.txt"), b"theirs").unwrap();

		let job = moving(&folder, &fixture.destination, method);
		let (id, output) = run_with_id(&fixture, job, Ended::Completed).await;

		assert_moved(&output, 2, 0, 4);
		assert!(!there(&folder), "the source stays");
		assert_eq!(names(&landed), ["a.txt", "same.txt", "sub", "theirs.txt"]);
		assert_eq!(std::fs::read(landed.join("sub/b.txt")).unwrap(), b"12");
		let moves = journal(&fixture, id)
			.await
			.into_iter()
			.filter(|recorded| matches!(recorded.effect, Effect::Moved { .. }))
			.count();
		assert_eq!(moves, 2);
	}
}

/// Changed while it was copied, or right before its removal.
#[tokio::test]
async fn a_merging_move_keeps_a_file_that_changes() {
	for during_copy in [true, false] {
		let fixture = Fixture::new().await;
		let (folder, landed) = merging(&fixture, &["a.txt", "b.txt"]);
		let file = folder.join("a.txt");
		if during_copy {
			let file = file.clone();
			when_placing(&landed.join("a.txt"), move |_| {
				std::fs::write(file, b"written later").unwrap()
			});
		} else {
			when_unlinking(&file, |file| std::fs::write(file, b"written later"));
		}

		let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
		let (output, error) = run_reporting(&fixture, job, Ended::Completed).await;

		assert_unlink_hook_ran(&file);
		assert_eq!(std::fs::read(&file).expect("kept"), b"written later");
		assert!(error.contains("a.txt"), "not named: {error}");
		assert!(error.contains("changed after it was copied"), "{error}");
		assert_moved(&output, 1, 1, 2);
		assert_eq!(names(&folder), ["a.txt"]);
	}
}

/// The copy is gone again by the time the source would be removed.
#[tokio::test]
async fn a_merging_move_keeps_a_file_whose_copy_is_gone() {
	let fixture = Fixture::new().await;
	let (folder, landed) = merging(&fixture, &["a.txt"]);
	let file = folder.join("a.txt");
	let copy = landed.join("a.txt");
	when_unlinking(&file, move |_| std::fs::remove_file(copy));

	let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
	let (output, error) = run_reporting(&fixture, job, Ended::Completed).await;

	assert_unlink_hook_ran(&file);
	assert_eq!(std::fs::read(&file).expect("the only copy"), b"12");
	assert!(error.contains("no matching copy"), "{error}");
	assert_moved(&output, 0, 1, 0);
}

fn consuming(fixture: &Fixture) -> FileMergeInput {
	FileMergeInput {
		sources: SdPathBatch::new(vec![here(&fixture.source)]),
		destination: here(&fixture.destination),
		on_conflict: MergeConflictPolicy::Skip,
		consume_sources: true,
		remove_extras: false,
	}
}

async fn run_merge(fixture: &Fixture, input: FileMergeInput) -> MergeOutput {
	let job = FolderMergeJob::new(input);
	let handle = fixture.library.jobs().dispatch(job).await.unwrap();
	let output = tokio::time::timeout(Duration::from_secs(60), handle.wait())
		.await
		.expect("in time")
		.expect("completed");
	let JobOutput::Custom(value) = output else {
		panic!("not a merge output: {output:?}");
	};
	serde_json::from_value(value).expect("a merge output")
}

/// The merge job itself reports a source it could not remove.
#[tokio::test]
async fn a_merge_counts_a_source_it_could_not_remove() {
	let fixture = Fixture::new().await;
	for side in [&fixture.source, &fixture.destination] {
		std::fs::write(side.join("same.txt"), b"12").unwrap();
	}
	let file = fixture.source.join("same.txt");
	when_unlinking(&file, |_| Err(std::io::ErrorKind::PermissionDenied.into()));

	let output = run_merge(&fixture, consuming(&fixture)).await;

	assert_unlink_hook_ran(&file);
	assert!(there(&file));
	assert_eq!((output.failed, output.consumed), (1, 0));
	assert_eq!(output.skipped_duplicates, 0);
	let MergeResult::Failed { error } = &output.outcomes[0].result else {
		panic!("{:?}", output.outcomes);
	};
	assert!(error.contains("same.txt"), "not named: {error}");
}

/// A file kept beside another at the destination lands under a numbered name,
/// and the failure to remove its source says where (`copied to <path>, but`).
/// What the job makes of that comes from the outcome, not from its text: the
/// file landed, so a move that did nothing else is not a failed one.
#[tokio::test]
async fn a_copy_kept_under_another_name_counts_as_landed_when_its_source_stays() {
	let fixture = Fixture::new().await;
	std::fs::write(fixture.source.join("a.txt"), b"source").unwrap();
	std::fs::write(fixture.destination.join("a.txt"), b"theirs").unwrap();
	let file = fixture.source.join("a.txt");
	when_unlinking(&file, |_| Err(std::io::ErrorKind::PermissionDenied.into()));
	// Renamed into place on one volume; across volumes it is copied, and
	// only then is the source removed.
	when_across_volumes(&fixture.destination);

	let mut input = consuming(&fixture);
	input.on_conflict = MergeConflictPolicy::KeepBoth;
	let output = run_merge(&fixture, input).await;

	assert_unlink_hook_ran(&file);
	assert!(there(&file));
	assert_eq!(
		std::fs::read(fixture.destination.join("a (1).txt")).expect("the copy landed"),
		b"source"
	);
	assert_eq!((output.failed, output.consumed), (1, 0));
	let outcome = &output.outcomes[0];
	let MergeResult::Failed { error } = &outcome.result else {
		panic!("{:?}", output.outcomes);
	};
	let at = fixture.destination.join("a (1).txt");
	assert!(
		error.starts_with(&format!("copied to {}, but ", at.display())),
		"the message is not the one this test is about: {error}"
	);
	assert!(outcome.copy_kept, "{outcome:?}");

	// What the copy job takes from those outcomes for a move.
	let merged = super::super::merged::MergedFolder::of(
		&output.outcomes,
		&fixture.source,
		&fixture.destination,
		true,
		false,
		Default::default(),
	)
	.await;
	assert!(merged.landed, "a copy that landed was not counted");
	assert_eq!((merged.copied, merged.failed.len()), (0, 1));
}

/// A link to a folder at the destination may lead anywhere.
#[cfg(unix)]
#[tokio::test]
async fn a_merge_does_not_write_through_a_link() {
	for move_files in [true, false] {
		let fixture = Fixture::new().await;
		let (folder, landed) = merging(&fixture, &["a.txt", "sub/b.txt"]);
		let outside = fixture.other.join("outside");
		std::fs::create_dir(&outside).unwrap();
		symlink(&outside, &landed.join("sub"));

		let job = match move_files {
			true => moving(&folder, &fixture.destination, CopyMethod::Auto),
			false => copying(&folder, &fixture.destination, CopyMethod::Auto),
		};
		let (output, error) = run_reporting(&fixture, job, Ended::Completed).await;

		assert!(names(&outside).is_empty(), "written outside");
		assert!(there(&folder.join("sub/b.txt")));
		assert!(landed.join("sub").is_symlink());
		assert!(there(&landed.join("a.txt")));
		assert!(error.contains("is a link"), "{error}");
		if move_files {
			assert_moved(&output, 1, 1, 2);
		}
	}
}

/// Whether `folder` could be made unreadable for this user.
#[cfg(unix)]
fn lock(folder: &Path) -> bool {
	chmod(folder, 0o000);
	let locked = std::fs::read_dir(folder).is_err();
	if !locked {
		eprintln!("SKIPPED: this user can read everything");
	}
	locked
}

#[cfg(unix)]
fn chmod(folder: &Path, mode: u32) {
	use std::os::unix::fs::PermissionsExt;
	std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// The rest is moved and journaled.
#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_folder_does_not_stop_a_merging_move() {
	let fixture = Fixture::new().await;
	let (folder, landed) = merging(&fixture, &["a.txt", "locked/b.txt", "z.txt"]);
	let locked = folder.join("locked");
	if !lock(&locked) {
		return;
	}

	let job = moving(&folder, &fixture.destination, CopyMethod::Auto);
	let handle = fixture.library.jobs().dispatch(job).await.unwrap();
	let id = handle.id();
	let ended = tokio::time::timeout(Duration::from_secs(60), handle.wait()).await;
	chmod(&locked, 0o755);

	let output = fixture
		.copy_output(id, ended.expect("in time"), Ended::Completed)
		.await;
	assert_moved(&output, 2, 1, 4);
	assert_eq!(names(&folder), ["locked"]);
	assert_eq!(names(&locked), ["b.txt"]);
	assert_eq!(names(&landed), ["a.txt", "z.txt"]);
	let moved: Vec<_> = journal(&fixture, id)
		.await
		.into_iter()
		.filter_map(|recorded| match recorded.effect {
			Effect::Moved { to, .. } => Some(to),
			_ => None,
		})
		.collect();
	assert_eq!(moved, [landed.join("a.txt"), landed.join("z.txt")]);
}

/// What an unreadable source folder holds is unknown, so a mirror removes
/// nothing.
#[cfg(unix)]
#[tokio::test]
async fn a_mirror_keeps_everything_when_a_source_folder_is_unreadable() {
	let fixture = Fixture::new().await;
	let locked = fixture.source.join("locked");
	for side in [&fixture.source, &fixture.destination] {
		std::fs::create_dir(side.join("locked")).unwrap();
		std::fs::write(side.join("locked/a.txt"), b"12").unwrap();
	}
	if !lock(&locked) {
		return;
	}
	let mut input = consuming(&fixture);
	input.consume_sources = false;
	input.remove_extras = true;

	let output = run_merge(&fixture, input).await;
	chmod(&locked, 0o755);

	assert_eq!((output.failed, output.removed_extras), (1, 0));
	assert!(there(&fixture.destination.join("locked/a.txt")));
}

/// A source folder that can be listed but not searched: what it holds cannot
/// be looked up, so a mirror removes nothing.
#[cfg(unix)]
#[tokio::test]
async fn a_mirror_keeps_what_an_unsearchable_source_folder_holds() {
	let fixture = Fixture::new().await;
	let locked = fixture.source.join("locked");
	for side in [&fixture.source, &fixture.destination] {
		std::fs::create_dir(side.join("locked")).unwrap();
		std::fs::write(side.join("locked/a.txt"), b"12").unwrap();
	}
	chmod(&locked, 0o600);
	if std::fs::symlink_metadata(locked.join("a.txt")).is_ok() {
		chmod(&locked, 0o755);
		eprintln!("SKIPPED: this user can read everything");
		return;
	}
	let mut input = consuming(&fixture);
	input.consume_sources = false;
	input.remove_extras = true;

	let output = run_merge(&fixture, input).await;
	chmod(&locked, 0o755);

	assert!(there(&fixture.destination.join("locked/a.txt")));
	assert_eq!((output.failed, output.removed_extras), (1, 0));
}

/// The destination is a link back to the source, so each file would be its
/// own duplicate and be removed as one.
#[cfg(unix)]
#[tokio::test]
async fn a_merge_into_a_link_to_its_source_is_refused() {
	for policy in [MergeConflictPolicy::Skip, MergeConflictPolicy::KeepBoth] {
		let fixture = Fixture::new().await;
		let into = fixture.source.join("into");
		std::fs::create_dir(&into).unwrap();
		std::fs::write(into.join("b.txt"), b"12").unwrap();
		let link = fixture.other.join("into");
		symlink(&into, &link);
		let mut input = consuming(&fixture);
		input.sources = SdPathBatch::new(vec![here(&into)]);
		input.destination = here(&link);
		input.on_conflict = policy;

		let job = FolderMergeJob::new(input);
		let handle = fixture.library.jobs().dispatch(job).await.unwrap();
		let ended = tokio::time::timeout(Duration::from_secs(60), handle.wait())
			.await
			.expect("in time");

		assert_eq!(std::fs::read(into.join("b.txt")).expect("kept"), b"12");
		// The job fails as a whole, so nothing is counted as a duplicate.
		assert!(ended.is_err(), "{ended:?}");
		// The reason is saved after the job ends, with nothing to wait on.
		let database = fixture.library.jobs().database();
		let error = tokio::time::timeout(Duration::from_secs(60), async {
			loop {
				let row = database.get_job(handle.id()).await.expect("jobs database");
				if let Some(error) = row.expect("job row").error_message {
					break error;
				}
				tokio::task::yield_now().await;
			}
		})
		.await
		.expect("the reason is saved");
		assert!(error.contains("into itself"), "{error}");
	}
}

/// After a retry that worked the destination has the only copy, in a folder
/// the first job made. Only planned: applying an undo can use the real trash.
#[tokio::test]
async fn undoing_a_failed_merging_move_leaves_the_retried_one_alone() {
	let fixture = Fixture::new().await;
	let (folder, landed) = merging(&fixture, &["a.txt", "sub/b.txt"]);
	for name in ["a.txt", "sub/b.txt"] {
		when_unlinking(&folder.join(name), |_| {
			Err(std::io::ErrorKind::PermissionDenied.into())
		});
	}

	let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
	let (first, output) = run_with_id(&fixture, job, Ended::Completed).await;
	assert_moved(&output, 0, 2, 0);
	let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
	run(&fixture, job, Ended::Completed).await;
	assert!(!there(&folder), "the retry moved everything");

	let input = FileUndoInput {
		job: first.0,
		effects: None,
	};
	let plan = FileUndoAction::preview(input, &fixture.preview())
		.await
		.expect("planned");
	assert!(plan.changes.is_empty(), "{:?}", plan.changes);
	assert!(there(&landed.join("sub/b.txt")));
}

/// Move `f` with the request waiting when the copy of `a.txt` begins.
async fn interrupt_reading_a(fixture: &Fixture, ask: Ask) -> JobHandle {
	let (folder, _) = merging(fixture, &["a.txt", "b.txt"]);
	let reading = folder.join("a.txt");
	interrupt_moving(fixture, &["f"], reading.to_str().unwrap(), ask).await
}

fn assert_nothing_moved(fixture: &Fixture) {
	assert_eq!(names(&fixture.source.join("f")), ["a.txt", "b.txt"]);
	assert!(names(&fixture.destination.join("f")).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_during_a_file_stops_a_merging_move() {
	let fixture = Fixture::new().await;
	let handle = interrupt_reading_a(&fixture, Ask::Cancel).await;
	let ended = tokio::time::timeout(Duration::from_secs(60), handle.wait())
		.await
		.expect("in time");
	assert!(matches!(ended, Err(JobError::Interrupted)), "{ended:?}");
	assert_nothing_moved(&fixture);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pause_during_a_file_resumes_a_merging_move_with_it() {
	let fixture = Fixture::new().await;
	let handle = interrupt_reading_a(&fixture, Ask::Pause).await;
	let saved = saved_by_pause(&fixture, &handle, 0).await;
	assert_nothing_moved(&fixture);

	let output = run(&fixture, saved, Ended::Completed).await;
	assert_moved(&output, 2, 0, 4);
	assert!(!there(&fixture.source.join("f")));
	assert_eq!(names(&fixture.destination.join("f")), ["a.txt", "b.txt"]);
}

/// Moves `a.txt` from two folders with Overwrite, or the folders `f` holding
/// one each. The second would replace what the first left at the destination.
#[tokio::test]
async fn a_move_does_not_replace_what_it_just_moved() {
	for name in ["a.txt", "f/a.txt"] {
		for method in [CopyMethod::Auto, CopyMethod::Streaming] {
			let fixture = Fixture::new().await;
			for (side, bytes) in [(&fixture.source, b"one"), (&fixture.other, b"two")] {
				let at = side.join(name);
				std::fs::create_dir_all(at.parent().unwrap()).unwrap();
				std::fs::write(at, bytes).unwrap();
			}
			let top = &name[..name.find('/').unwrap_or(name.len())];
			let mut job = moving(&fixture.source.join(top), &fixture.destination, method);
			job.sources.paths.push(here(&fixture.other.join(top)));
			job.options.overwrite = true;

			let (output, job) = run_saving(&fixture, job, Ended::Completed).await;

			let read = |side: &Path| std::fs::read(side.join(name)).expect("kept");
			assert_eq!(read(&fixture.destination), b"one");
			assert_eq!(read(&fixture.other), b"two");
			assert!(!there(&fixture.source.join(top)));
			let error = job.job_metadata.files[1].error.as_deref();
			let error = error.unwrap_or_default();
			assert!(error.contains("another item of this job"), "{error}");
			assert_moved(&output, 1, 1, 3);
		}
	}
}

/// A folder holding two names that the destination takes for one. A rename of
/// the first copy to the second name stands in for such a volume.
#[tokio::test]
async fn a_folder_move_keeps_names_the_destination_takes_for_one() {
	let fixture = Fixture::new().await;
	let folder = fixture.source.join("f");
	let landed = fixture.destination.join("f");
	std::fs::create_dir(&folder).unwrap();
	for (name, other) in [("a.txt", "b.txt"), ("b.txt", "a.txt")] {
		std::fs::write(folder.join(name), name).unwrap();
		let other = landed.join(other);
		// The items come in no fixed order, and the first finds no other.
		when_placing(&landed.join(name), move |at| {
			if there(&other) {
				std::fs::rename(&other, at).unwrap();
			}
		});
	}
	let mut job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
	job.options.overwrite = true;

	let (output, error) = run_reporting(&fixture, job, Ended::Completed).await;

	for name in ["a.txt", "b.txt"] {
		assert_eq!(std::fs::read(folder.join(name)).unwrap(), name.as_bytes());
	}
	assert!(error.contains("another item of this job"), "{error}");
	assert_moved(&output, 0, 1, 0);
}

#[tokio::test]
async fn a_merge_of_two_sources_reports_a_name_both_have() {
	let fixture = Fixture::new().await;
	std::fs::write(fixture.source.join("a.txt"), b"one").unwrap();
	std::fs::write(fixture.other.join("a.txt"), b"two").unwrap();
	let mut input = consuming(&fixture);
	input.sources.paths.push(here(&fixture.other));
	input.on_conflict = MergeConflictPolicy::Overwrite;

	let output = run_merge(&fixture, input).await;

	assert_eq!(
		(output.copied, output.conflicts, output.replaced),
		(1, 1, 0)
	);
	assert_eq!(
		output.outcomes[1].result,
		MergeResult::Conflict {
			kind: ConflictKind::Sources
		}
	);
	let read = |side: &Path| std::fs::read(side.join("a.txt")).expect("kept");
	assert_eq!(read(&fixture.destination), b"one");
	assert_eq!(read(&fixture.other), b"two");
}
