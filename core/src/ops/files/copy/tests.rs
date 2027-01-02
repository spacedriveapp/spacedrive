//! What a copy or move does with links, special files and files it cannot
//! read: nothing may disappear from both sides, and nothing is left out
//! without being named.

mod merging;
mod resumed;
mod verifying;

use std::{path::Path, sync::mpsc, time::Duration};

use super::{
	input::CopyMethod,
	job::{FileCopyJob, MoveMode},
	metadata::CopyFileStatus,
	place::{assert_unlink_hook_ran, when_across_volumes, when_placing, when_unlinking},
};
use crate::{
	domain::{SdPath, SdPathBatch},
	infra::job::{
		database::jobs, error::JobError, handle::JobHandle, output::JobOutput, types::JobId,
	},
	ops::files::fixture::{Ended, Fixture},
};

/// A path on this device. `SdPath::local` would take the device's current
/// slug, which other tests in this process change.
fn here(path: &Path) -> SdPath {
	SdPath::physical("local".to_string(), path)
}

fn moving(from: &Path, to: &Path, method: CopyMethod) -> FileCopyJob {
	let mut job =
		FileCopyJob::new_move(SdPathBatch::new(vec![here(from)]), here(to), MoveMode::Move);
	job.options.copy_method = method;
	job
}

fn copying(from: &Path, to: &Path, method: CopyMethod) -> FileCopyJob {
	let mut job = FileCopyJob::new(SdPathBatch::new(vec![here(from)]), here(to));
	job.options.copy_method = method;
	job
}

async fn run(fixture: &Fixture, job: FileCopyJob, expected: Ended) -> JobOutput {
	run_reporting(fixture, job, expected).await.0
}

/// The output, and the error the job's file list shows for its one source.
async fn run_reporting(
	fixture: &Fixture,
	job: FileCopyJob,
	expected: Ended,
) -> (JobOutput, String) {
	let (output, job) = run_saving(fixture, job, expected).await;
	let error = job.job_metadata.files[0].error.clone().unwrap_or_default();
	(output, error)
}

/// How the job ended, and its row in the jobs database.
async fn ended(fixture: &Fixture, job: FileCopyJob) -> (Result<JobOutput, JobError>, jobs::Model) {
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
	let row = fixture
		.library
		.jobs()
		.database()
		.get_job(id)
		.await
		.expect("jobs database")
		.expect("job row");
	(waited, row)
}

/// The output, and the job as it was saved when it finished.
async fn run_saving(
	fixture: &Fixture,
	job: FileCopyJob,
	expected: Ended,
) -> (JobOutput, FileCopyJob) {
	let (waited, row) = ended(fixture, job).await;
	let id = row.id.parse::<uuid::Uuid>().map(JobId).expect("job id");
	let output = fixture.copy_output(id, waited, expected).await;
	let job = rmp_serde::from_slice(&row.state).expect("job state");
	(output, job)
}

fn names(folder: &Path) -> Vec<String> {
	let mut names: Vec<String> = std::fs::read_dir(folder)
		.expect("folder")
		.map(|entry| entry.expect("entry").file_name().into_string().unwrap())
		.collect();
	names.sort();
	names
}

fn there(path: &Path) -> bool {
	std::fs::symlink_metadata(path).is_ok()
}

#[cfg(unix)]
fn symlink(target: impl AsRef<Path>, at: &Path) {
	std::os::unix::fs::symlink(target, at).expect("symlink");
}

#[cfg(unix)]
fn fifo(at: &Path) {
	use std::os::unix::ffi::OsStrExt;

	let path = std::ffi::CString::new(at.as_os_str().as_bytes()).expect("path");
	assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0, "mkfifo");
}

/// A copy where every file fails did not copy anything: the job ends failed
/// and says why on its row, and the per-file errors stay readable.
#[tokio::test]
async fn a_copy_where_every_file_fails_ends_failed() {
	let fixture = Fixture::new().await;
	let from = fixture.source.join("a.txt");
	std::fs::write(&from, b"a").unwrap();
	when_unlinking(&from, |_| Err(std::io::ErrorKind::PermissionDenied.into()));

	let mut job = copying(&from, &fixture.destination, CopyMethod::Atomic);
	job.options.verify_checksum = true;
	let (waited, row) = ended(&fixture, job).await;

	assert_unlink_hook_ran(&from);
	assert!(waited.is_err(), "{waited:?}");
	assert_eq!(row.status, "failed");
	let error = row.error_message.clone().unwrap_or_default();
	assert!(error.contains("All 1 item failed"), "{error}");
	assert!(row.completed_at.is_some(), "no end time");
	let saved: FileCopyJob = rmp_serde::from_slice(&row.state).expect("job state");
	let entry = &saved.job_metadata.files[0];
	assert_eq!(entry.status, CopyFileStatus::Failed);
	assert!(
		error.ends_with(&entry.error.clone().unwrap_or_default()),
		"{error}"
	);
	assert!(there(&from), "a copy keeps its source");

	// What the transfer monitors read says the same.
	let id = row.id.parse::<uuid::Uuid>().expect("job id");
	let transfer = crate::service::file_sharing::TransferId::JobId {
		job_id: id,
		library_id: fixture.library.id(),
	};
	let status = fixture
		.core
		.services
		.file_sharing
		.get_transfer_status(&transfer)
		.await
		.expect("transfer status");
	assert!(
		matches!(
			status.state,
			crate::service::file_sharing::TransferState::Failed
		),
		"{:?}",
		status.state
	);
	assert_eq!(status.error.as_deref(), Some(error.as_str()));
}

/// A move where every source fails keeps every source, and ends failed.
#[cfg(unix)]
#[tokio::test]
async fn a_move_where_every_source_fails_keeps_them_all() {
	let fixture = Fixture::new().await;
	let pipes = [fixture.source.join("one"), fixture.source.join("two")];
	for pipe in &pipes {
		fifo(pipe);
	}
	let mut job = FileCopyJob::new_move(
		SdPathBatch::new(pipes.iter().map(|pipe| here(pipe)).collect()),
		here(&fixture.destination),
		MoveMode::Move,
	);
	job.options.copy_method = CopyMethod::Streaming;
	let (waited, row) = ended(&fixture, job).await;

	assert!(waited.is_err(), "{waited:?}");
	assert_eq!(row.status, "failed");
	let error = row.error_message.clone().unwrap_or_default();
	assert!(error.contains("All 2 items failed"), "{error}");
	for pipe in &pipes {
		assert!(there(pipe), "{} is gone", pipe.display());
	}
	assert!(names(&fixture.destination).is_empty());
	let saved: FileCopyJob = rmp_serde::from_slice(&row.state).expect("job state");
	assert!(saved
		.job_metadata
		.files
		.iter()
		.all(|entry| entry.status == CopyFileStatus::Failed));
}

/// A move of a folder whose files landed, with one entry that cannot be
/// copied, moved part of it: the job is completed, and names the failure.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_move_that_lands_files_and_leaves_one_out_completes() {
	let fixture = Fixture::new().await;
	let folder = fixture.source.join("f");
	std::fs::create_dir_all(&folder).unwrap();
	for name in ["a", "b", "c"] {
		std::fs::write(folder.join(name), name).unwrap();
	}
	fifo(&folder.join("pipe"));

	let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
	let (waited, row) = ended(&fixture, job).await;

	let output = waited.expect("files landed, so the job completed");
	assert_eq!(row.status, "completed");
	assert_eq!(row.error_message, None);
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
	let landed = fixture.destination.join("f");
	for name in ["a", "b", "c"] {
		assert_eq!(std::fs::read(landed.join(name)).unwrap(), name.as_bytes());
		assert!(
			there(&folder.join(name)),
			"the source of a part keeps {name}"
		);
	}
	assert!(there(&folder.join("pipe")));
	let saved: FileCopyJob = rmp_serde::from_slice(&row.state).expect("job state");
	let entry = &saved.job_metadata.files[0];
	assert_eq!(entry.status, CopyFileStatus::Failed);
	assert!(entry.error.as_deref().unwrap_or_default().contains("pipe"));
}

/// A move of an empty folder and something that cannot be copied: the folder
/// moved, so the job is completed.
#[cfg(unix)]
#[tokio::test]
async fn a_move_of_an_empty_folder_and_an_uncopyable_entry_completes() {
	let fixture = Fixture::new().await;
	let empty = fixture.source.join("empty");
	let pipe = fixture.source.join("pipe");
	std::fs::create_dir_all(&empty).unwrap();
	fifo(&pipe);

	let mut job = FileCopyJob::new_move(
		SdPathBatch::new(vec![here(&empty), here(&pipe)]),
		here(&fixture.destination),
		MoveMode::Move,
	);
	job.options.copy_method = CopyMethod::Streaming;
	let (waited, row) = ended(&fixture, job).await;

	let output = waited.expect("a folder moved, so the job completed");
	assert_eq!(row.status, "completed");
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
	assert!(fixture.destination.join("empty").is_dir());
	assert!(!there(&empty), "the empty folder was moved");
	assert!(there(&pipe), "the pipe stays");
	assert_eq!(names(&fixture.destination), ["empty"]);
}

/// A job that took something and failed at the rest is still completed: it
/// reports the failures in its output.
#[cfg(unix)]
#[tokio::test]
async fn a_copy_where_some_files_fail_still_completes() {
	let fixture = Fixture::new().await;
	let folder = fixture.source.join("f");
	std::fs::create_dir_all(&folder).unwrap();
	std::fs::write(folder.join("a.txt"), b"a").unwrap();
	fifo(&folder.join("pipe"));

	let job = copying(&folder, &fixture.destination, CopyMethod::Auto);
	let (waited, row) = ended(&fixture, job).await;

	let output = waited.expect("a partial failure completes");
	assert!(
		matches!(
			output,
			JobOutput::FileCopy {
				copied_count: 1,
				failed_count: 1,
				..
			}
		),
		"{output:?}"
	);
	assert_eq!(row.status, "completed");
	assert_eq!(row.error_message, None);
}

/// A pipe cannot be copied, so the whole source folder stays and the move
/// reports the failure.
#[cfg(unix)]
#[tokio::test]
async fn a_streamed_folder_move_loses_nothing() {
	let fixture = Fixture::new().await;
	let folder = fixture.source.join("f");
	std::fs::create_dir_all(folder.join("sub")).unwrap();
	std::fs::write(folder.join("a.txt"), b"a").unwrap();
	std::fs::write(folder.join("sub/b.txt"), b"b").unwrap();
	symlink("a.txt", &folder.join("valid"));
	symlink("missing", &folder.join("sub/broken"));
	fifo(&folder.join("sub/pipe"));

	let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
	let (output, error) = run_reporting(&fixture, job, Ended::Completed).await;

	let landed = fixture.destination.join("f");
	let names = ["a.txt", "sub/b.txt", "valid", "sub/broken", "sub/pipe"];
	let missing_from = |sides: &[&Path]| -> Vec<&str> {
		names
			.into_iter()
			.filter(|name| !sides.iter().any(|side| there(&side.join(name))))
			.collect()
	};
	let lost = missing_from(&[&folder, &landed]);
	assert!(lost.is_empty(), "gone from both sides: {lost:?}");
	let left = missing_from(&[&folder]);
	assert!(left.is_empty(), "gone from the kept source: {left:?}");
	assert!(error.contains("sub/pipe"), "not named: {error}");
	assert!(
		matches!(
			output,
			JobOutput::FileMove {
				moved_count: 0,
				failed_count: 1,
				..
			}
		),
		"{output:?}"
	);
}

/// Links land as links with the same target, broken or not, and the source
/// goes once everything is across.
#[cfg(unix)]
#[tokio::test]
async fn a_streamed_folder_move_recreates_links() {
	let fixture = Fixture::new().await;
	let real = fixture.other.join("real");
	std::fs::create_dir_all(&real).unwrap();
	std::fs::write(real.join("kept.txt"), b"kept").unwrap();
	let folder = fixture.source.join("f");
	std::fs::create_dir_all(folder.join("sub")).unwrap();
	std::fs::write(folder.join("a.txt"), b"a").unwrap();
	symlink("a.txt", &folder.join("valid"));
	symlink(&real, &folder.join("folder"));
	symlink("../missing", &folder.join("sub/broken"));

	let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
	let output = run(&fixture, job, Ended::Completed).await;

	let landed = fixture.destination.join("f");
	for (name, target) in [
		("valid", Path::new("a.txt")),
		("folder", real.as_path()),
		("sub/broken", Path::new("../missing")),
	] {
		assert_eq!(
			std::fs::read_link(landed.join(name)).expect(name),
			target,
			"{name}"
		);
	}
	assert_eq!(std::fs::read(landed.join("a.txt")).unwrap(), b"a");
	assert!(!there(&folder), "the source stays after a full move");
	assert_eq!(std::fs::read(real.join("kept.txt")).unwrap(), b"kept");
	assert!(
		matches!(
			output,
			JobOutput::FileMove {
				moved_count: 4,
				failed_count: 0,
				..
			}
		),
		"{output:?}"
	);
}

/// By rename and by copy and delete.
#[cfg(unix)]
#[tokio::test]
async fn a_single_broken_link_moves() {
	for method in [CopyMethod::Atomic, CopyMethod::Streaming, CopyMethod::Auto] {
		let fixture = Fixture::new().await;
		let link = fixture.source.join("broken");
		symlink("missing", &link);

		let job = moving(&link, &fixture.destination, method.clone());
		let output = run(&fixture, job, Ended::Completed).await;

		assert_eq!(
			std::fs::read_link(fixture.destination.join("broken")).expect("landed"),
			Path::new("missing"),
			"{method:?}"
		);
		assert!(!there(&link), "{method:?}: the source link stays");
		assert!(
			matches!(
				output,
				JobOutput::FileMove {
					moved_count: 1,
					failed_count: 0,
					..
				}
			),
			"{method:?}: {output:?}"
		);
	}
}

/// A copy keeps its source anyway, but still says what it left out, whether
/// the folder is new or merges into one already there. The merge gets a link
/// in place of the file: it copies a file through `SdPath::local`, which reads
/// the device slug other tests in this process change.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_copy_names_what_it_left_out() {
	for merging in [false, true] {
		let fixture = Fixture::new().await;
		let folder = fixture.source.join("f");
		std::fs::create_dir_all(&folder).unwrap();
		if merging {
			symlink("missing", &folder.join("a.txt"));
		} else {
			std::fs::write(folder.join("a.txt"), b"a").unwrap();
		}
		symlink("missing", &folder.join("broken"));
		fifo(&folder.join("pipe"));
		fifo(&folder.join("pipe2"));
		let landed = fixture.destination.join("f");
		if merging {
			std::fs::create_dir_all(&landed).unwrap();
		}

		let job = copying(&folder, &fixture.destination, CopyMethod::Auto);
		let (output, error) = run_reporting(&fixture, job, Ended::Completed).await;

		assert!(
			matches!(
				output,
				JobOutput::FileCopy {
					copied_count: 2,
					failed_count: 2,
					total_bytes,
				} if total_bytes == u64::from(!merging)
			),
			"merging {merging}: {output:?}"
		);
		assert!(error.contains("pipe"), "not named: {error}");
		assert_eq!(names(&landed), ["a.txt", "broken"]);
		assert_eq!(
			std::fs::read_link(landed.join("broken")).unwrap(),
			Path::new("missing")
		);
	}
}

/// One file that cannot be read keeps the source, and the rest is copied.
#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_file_keeps_the_source_of_a_move() {
	use std::os::unix::fs::PermissionsExt;

	let fixture = Fixture::new().await;
	let folder = fixture.source.join("f");
	std::fs::create_dir_all(&folder).unwrap();
	std::fs::write(folder.join("a.txt"), b"a").unwrap();
	let secret = folder.join("secret.txt");
	std::fs::write(&secret, b"secret").unwrap();
	std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000)).unwrap();
	if std::fs::File::open(&secret).is_ok() {
		eprintln!("SKIPPED: this user can read everything");
		return;
	}

	let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
	let (output, error) = run_reporting(&fixture, job, Ended::Completed).await;

	assert_eq!(names(&folder), ["a.txt", "secret.txt"]);
	assert_eq!(names(&fixture.destination.join("f")), ["a.txt"]);
	assert!(error.contains("secret.txt"), "not named: {error}");
	assert!(
		matches!(
			output,
			JobOutput::FileMove {
				moved_count: 0,
				failed_count: 1,
				..
			}
		),
		"{output:?}"
	);
}

/// A file added to the source, or changed there, after the copy read it is
/// not in the copy, so nothing is removed.
#[tokio::test]
async fn a_source_that_changes_during_a_move_is_kept() {
	for changed in ["late.txt", "a.txt"] {
		let fixture = Fixture::new().await;
		let folder = fixture.source.join("f");
		std::fs::create_dir_all(&folder).unwrap();
		std::fs::write(folder.join("a.txt"), b"a").unwrap();
		let at = folder.join(changed);
		when_placing(&fixture.destination.join("f").join("a.txt"), move |_| {
			std::fs::write(at, b"written later").unwrap();
		});

		let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
		let (output, error) = run_reporting(&fixture, job, Ended::Completed).await;

		assert_eq!(
			std::fs::read(folder.join(changed)).expect("kept"),
			b"written later"
		);
		assert!(there(&folder.join("a.txt")), "removed in part");
		assert!(error.contains(changed), "not named: {error}");
		assert!(
			matches!(
				output,
				JobOutput::FileMove {
					moved_count: 0,
					failed_count: 1,
					total_bytes: 0,
				}
			),
			"{output:?}"
		);
	}
}

/// A copy that cannot be read back to verify it leaves no partial file.
#[tokio::test]
async fn a_failed_verification_leaves_no_partial_file() {
	let fixture = Fixture::new().await;
	let from = fixture.source.join("a.txt");
	std::fs::write(&from, b"a").unwrap();
	when_unlinking(&from, |_| Err(std::io::ErrorKind::PermissionDenied.into()));

	let mut job = copying(&from, &fixture.destination, CopyMethod::Atomic);
	job.options.verify_checksum = true;
	let output = run(&fixture, job, Ended::Failed).await;

	assert_unlink_hook_ran(&from);
	assert!(
		matches!(
			output,
			JobOutput::FileCopy {
				copied_count: 0,
				failed_count: 1,
				..
			}
		),
		"{output:?}"
	);
	assert!(names(&fixture.destination).is_empty(), "a partial was left");
}

/// The action accepts a broken link to move, and still refuses to copy one.
#[cfg(unix)]
#[test]
fn a_broken_link_can_be_moved_but_not_copied() {
	use super::{action::FileCopyAction, input::FileCopyInput};
	use crate::infra::action::LibraryAction;

	let dir = tempfile::tempdir().expect("tempdir");
	let root = dir.path().canonicalize().expect("root");
	let link = root.join("broken");
	symlink("missing", &link);
	let to = root.join("to");
	std::fs::create_dir(&to).unwrap();
	for move_files in [true, false] {
		let mut input = FileCopyInput::new(Vec::new(), &to);
		input.sources = SdPathBatch::new(vec![here(&link)]);
		input.destination = here(&to);
		input.move_files = move_files;
		let built = <FileCopyAction as LibraryAction>::from_input(input);
		assert_eq!(built.is_ok(), move_files, "{built:?}");
	}
}

/// A merge that cannot make a folder at the destination keeps the source's,
/// even an empty one.
#[cfg(unix)]
#[tokio::test]
async fn a_merging_move_keeps_a_folder_it_cannot_make() {
	use std::os::unix::fs::PermissionsExt;

	let fixture = Fixture::new().await;
	let folder = fixture.source.join("f");
	std::fs::create_dir_all(folder.join("empty")).unwrap();
	let landed = fixture.destination.join("f");
	std::fs::create_dir_all(&landed).unwrap();
	std::fs::set_permissions(&landed, std::fs::Permissions::from_mode(0o555)).unwrap();
	if std::fs::create_dir(landed.join("probe")).is_ok() {
		eprintln!("SKIPPED: this user can write everywhere");
		return;
	}

	let job = moving(&folder, &fixture.destination, CopyMethod::Auto);
	let (output, error) = run_reporting(&fixture, job, Ended::Failed).await;
	std::fs::set_permissions(&landed, std::fs::Permissions::from_mode(0o755)).unwrap();

	assert!(there(&folder.join("empty")), "the folder is gone");
	assert!(error.contains("empty"), "not named: {error}");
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

/// A file that changes after the whole source was checked, right before its
/// own removal, is not removed.
#[tokio::test]
async fn a_file_that_changes_right_before_its_removal_is_kept() {
	let fixture = Fixture::new().await;
	let folder = fixture.source.join("f");
	std::fs::create_dir_all(&folder).unwrap();
	let file = folder.join("a.txt");
	std::fs::write(&file, b"a").unwrap();
	when_unlinking(&file, |file| std::fs::write(file, b"written later"));

	let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
	let (_, error) = run_reporting(&fixture, job, Ended::Completed).await;

	assert_unlink_hook_ran(&file);
	assert_eq!(std::fs::read(&file).expect("kept"), b"written later");
	assert!(error.contains("the source was not removed"), "{error}");
}

/// The error does not claim the source is whole when part of it is gone.
#[tokio::test]
async fn a_source_removed_in_part_is_reported_as_such() {
	let fixture = Fixture::new().await;
	let folder = fixture.source.join("f");
	let sub = folder.join("sub");
	std::fs::create_dir_all(&sub).unwrap();
	std::fs::write(sub.join("a.txt"), b"a").unwrap();
	when_unlinking(&sub, |sub| std::fs::write(sub.join("late.txt"), b"late"));

	let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
	let (_, error) = run_reporting(&fixture, job, Ended::Completed).await;

	assert_unlink_hook_ran(&sub);
	assert_eq!(names(&sub), ["late.txt"]);
	assert!(
		error.contains("the source was not fully removed"),
		"{error}"
	);
}

/// Two names for one file: removing the first changes the inode of the
/// second, which is not a change to the source.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_with_hard_links_moves() {
	let fixture = Fixture::new().await;
	let folder = fixture.source.join("f");
	std::fs::create_dir_all(&folder).unwrap();
	std::fs::write(folder.join("a.txt"), b"a").unwrap();
	std::fs::hard_link(folder.join("a.txt"), folder.join("b.txt")).unwrap();

	let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
	let (_, error) = run_reporting(&fixture, job, Ended::Completed).await;

	assert!(!there(&folder), "the source stays: {error}");
	assert_eq!(names(&fixture.destination.join("f")), ["a.txt", "b.txt"]);
}

/// After a failed move and a retry that worked, the destination is the only
/// copy, so undoing the failed one must not plan to touch it. Only planned:
/// applying an undo can use the real trash.
#[cfg(unix)]
#[tokio::test]
async fn undoing_a_failed_move_leaves_the_retried_one_alone() {
	use crate::{
		infra::action::preflight::PreviewableAction,
		ops::files::undo::{FileUndoAction, FileUndoInput},
	};

	for left_out in [true, false] {
		let fixture = Fixture::new().await;
		let folder = fixture.source.join("f");
		std::fs::create_dir_all(&folder).unwrap();
		let file = folder.join("a.txt");
		std::fs::write(&file, b"a").unwrap();
		let pipe = folder.join("pipe");
		if left_out {
			fifo(&pipe);
		} else {
			when_unlinking(&file, |_| Err(std::io::ErrorKind::PermissionDenied.into()));
		}

		let job = moving(&folder, &fixture.destination, CopyMethod::Streaming);
		let handle = fixture.library.jobs().dispatch(job).await.unwrap();
		let first = handle.id();
		let output = fixture
			.copy_output(first, handle.wait().await, Ended::Completed)
			.await;
		assert!(
			matches!(
				output,
				JobOutput::FileMove {
					moved_count: 0,
					failed_count: 1,
					..
				}
			),
			"{output:?}"
		);
		assert!(there(&file), "the first move kept its source");

		if left_out {
			std::fs::remove_file(&pipe).unwrap();
		}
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
		assert!(
			plan.changes.is_empty(),
			"left out {left_out}: {:?}",
			plan.changes
		);
		assert!(there(&fixture.destination.join("f/a.txt")));
	}
}

/// What to ask of a job while it is in the middle of a source.
#[derive(Clone, Copy)]
enum Ask {
	Pause,
	Cancel,
}

/// Move `one.txt`, the folder `two` and `three.txt`, with the request waiting
/// at the first check after `two` was made at the destination.
async fn interrupt_during_two(fixture: &Fixture, ask: Ask) -> JobHandle {
	std::fs::write(fixture.source.join("one.txt"), b"1").unwrap();
	std::fs::create_dir(fixture.source.join("two")).unwrap();
	std::fs::write(fixture.source.join("two/a.txt"), b"a").unwrap();
	std::fs::write(fixture.source.join("three.txt"), b"3").unwrap();
	interrupt_moving(fixture, &["one.txt", "two", "three.txt"], "two", ask).await
}

/// Move `names`, with the request waiting at the first check after `at` was
/// put at the destination.
async fn interrupt_moving(fixture: &Fixture, names: &[&str], at: &str, ask: Ask) -> JobHandle {
	let mut job = moving(&fixture.source, &fixture.destination, CopyMethod::Streaming);
	job.sources = SdPathBatch::new(
		names
			.iter()
			.map(|name| here(&fixture.source.join(name)))
			.collect(),
	);
	interrupt_at(fixture, job, &fixture.destination.join(at), ask).await
}

/// Run `job`, with the request waiting at the first check after `at` was put
/// at the destination.
async fn interrupt_at(fixture: &Fixture, job: FileCopyJob, at: &Path, ask: Ask) -> JobHandle {
	let (id_tx, id_rx) = mpsc::channel::<JobId>();
	let library = fixture.library.clone();
	when_placing(at, move |_| {
		tokio::task::block_in_place(|| {
			let id = id_rx.recv().expect("job id");
			let (asked_tx, asked_rx) = mpsc::channel();
			// The request is sent by a task of its own and answered only once
			// the job sees it. On a runtime with nothing else to do, letting
			// the tasks take turns gets it sent before the job goes on.
			std::thread::spawn(move || {
				tokio::runtime::Builder::new_current_thread()
					.enable_all()
					.build()
					.expect("runtime")
					.block_on(async move {
						let asking = tokio::spawn(async move {
							match ask {
								Ask::Pause => library.jobs().pause_job(id).await,
								Ask::Cancel => library.jobs().cancel_job(id).await,
							}
						});
						for _ in 0..1000 {
							tokio::task::yield_now().await;
						}
						asked_tx.send(()).expect("the job waits");
						let _ = asking.await;
					});
			});
			asked_rx.recv().expect("asked");
		});
	});

	let handle = fixture.library.jobs().dispatch(job).await.unwrap();
	id_tx.send(handle.id()).expect("the hook waits");
	handle
}

fn assert_stopped_at_two(fixture: &Fixture) {
	assert_eq!(names(&fixture.source), ["three.txt", "two"]);
	assert_eq!(names(&fixture.source.join("two")), ["a.txt"]);
	assert!(there(&fixture.destination.join("one.txt")));
	assert!(!there(&fixture.destination.join("three.txt")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_during_a_source_keeps_it_and_all_later_ones() {
	let fixture = Fixture::new().await;
	let handle = interrupt_during_two(&fixture, Ask::Cancel).await;
	let ended = tokio::time::timeout(Duration::from_secs(60), handle.wait())
		.await
		.expect("in time");
	assert!(matches!(ended, Err(JobError::Interrupted)), "{ended:?}");
	assert_stopped_at_two(&fixture);
}

/// The job as the pause saved it, once it did, with the source at `pending`
/// interrupted.
async fn saved_by_pause(fixture: &Fixture, handle: &JobHandle, pending: usize) -> FileCopyJob {
	// The state is saved after the job stops, with nothing to wait on.
	tokio::time::timeout(Duration::from_secs(60), async {
		loop {
			let row = fixture.library.jobs().database().get_job(handle.id()).await;
			let state = row.expect("jobs database").expect("job row").state;
			let job: FileCopyJob = rmp_serde::from_slice(&state).expect("job state");
			let status = job.job_metadata.files.get(pending).map(|file| &file.status);
			// Every source is pending at first, so the job must have stopped.
			if status == Some(&CopyFileStatus::Pending)
				&& handle.status() == crate::infra::job::types::JobStatus::Paused
				&& (pending == 0
					|| job.job_metadata.files[pending - 1].status != CopyFileStatus::Pending)
			{
				break job;
			}
			tokio::task::yield_now().await;
		}
	})
	.await
	.expect("the interrupted source is saved as pending")
}

/// The state saved by a pause takes the interrupted source up again, as
/// neither done nor failed, and does not trip over the source already moved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pause_during_a_source_resumes_with_it() {
	let fixture = Fixture::new().await;
	let handle = interrupt_during_two(&fixture, Ask::Pause).await;

	let saved = saved_by_pause(&fixture, &handle, 1).await;
	assert_eq!(saved.completed_indices, [0]);
	assert_stopped_at_two(&fixture);
	assert!(saved.job_metadata.files[1].error.is_none());

	let (output, _) = run_reporting(&fixture, saved, Ended::Completed).await;
	assert!(
		matches!(
			output,
			JobOutput::FileMove {
				failed_count: 0,
				..
			}
		),
		"{output:?}"
	);
	assert!(names(&fixture.source).is_empty());
	assert_eq!(names(&fixture.destination), ["one.txt", "three.txt", "two"]);
	assert_eq!(names(&fixture.destination.join("two")), ["a.txt"]);
}

/// A source that failed before a pause is still reported as failed after it,
/// with its error, and is not tried again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_move_still_reports_an_earlier_failure() {
	let fixture = Fixture::new().await;
	let one = fixture.source.join("one.txt");
	when_unlinking(&one, |_| Err(std::io::ErrorKind::PermissionDenied.into()));
	let handle = interrupt_during_two(&fixture, Ask::Pause).await;
	let saved = saved_by_pause(&fixture, &handle, 1).await;
	assert_unlink_hook_ran(&one);
	let before = saved.job_metadata.files[0].clone();
	assert_eq!(before.status, CopyFileStatus::Failed);
	// Landed before the pause, as far as the resumed job can tell.
	std::fs::write(fixture.destination.join("two/a.txt"), b"a").unwrap();

	let (output, job) = run_saving(&fixture, saved, Ended::Completed).await;

	let after = &job.job_metadata.files[0];
	assert_eq!(after.status, CopyFileStatus::Failed);
	assert_eq!(after.error, before.error);
	assert!(
		matches!(
			output,
			JobOutput::FileMove {
				moved_count: 2,
				failed_count: 1,
				total_bytes: 2,
			}
		),
		"{output:?}"
	);
	assert_eq!(names(&fixture.source), ["one.txt"]);
}

/// A resumed move counts what it moved before the pause, although none of it
/// is at the source anymore, and the files of the interrupted folder that had
/// already landed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_move_counts_everything_it_moved() {
	let fixture = Fixture::new().await;
	std::fs::create_dir_all(fixture.source.join("five/sub")).unwrap();
	for name in ["a", "b", "c", "sub/d", "sub/e"] {
		std::fs::write(fixture.source.join("five").join(name), b"12").unwrap();
	}
	std::fs::create_dir(fixture.source.join("two")).unwrap();
	std::fs::write(fixture.source.join("three.txt"), b"1").unwrap();
	let landed = ["two/a.txt", "two/b.txt"];
	for name in landed {
		std::fs::write(fixture.source.join(name), b"123").unwrap();
	}
	let sources = ["five", "two", "three.txt"];
	let handle = interrupt_moving(&fixture, &sources, "two", Ask::Pause).await;
	let saved = saved_by_pause(&fixture, &handle, 1).await;
	for name in landed {
		std::fs::write(fixture.destination.join(name), b"123").unwrap();
	}

	let (output, job) = run_saving(&fixture, saved, Ended::Completed).await;

	assert!(
		matches!(
			output,
			JobOutput::FileMove {
				moved_count: 8,
				failed_count: 0,
				total_bytes: 17,
			}
		),
		"{output:?}"
	);
	for file in &job.job_metadata.files {
		assert_eq!(file.status, CopyFileStatus::Completed, "{file:?}");
	}
	assert!(names(&fixture.source).is_empty());
}

/// The same when the pause comes in the middle of a merge into a folder that
/// was there before the job. Links, so that no file is copied by the merge.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_merge_counts_what_it_moved_before_the_pause() {
	let fixture = Fixture::new().await;
	std::fs::create_dir(fixture.source.join("two")).unwrap();
	std::fs::create_dir(fixture.destination.join("two")).unwrap();
	symlink("missing", &fixture.source.join("two/a"));
	symlink("missing", &fixture.source.join("two/b"));
	let handle = interrupt_moving(&fixture, &["two"], "two/a", Ask::Pause).await;
	let saved = saved_by_pause(&fixture, &handle, 0).await;
	assert_eq!(names(&fixture.source.join("two")), ["b"]);

	let (output, job) = run_saving(&fixture, saved, Ended::Completed).await;

	assert!(
		matches!(
			output,
			JobOutput::FileMove {
				moved_count: 2,
				failed_count: 0,
				..
			}
		),
		"{output:?}"
	);
	assert_eq!(job.job_metadata.files[0].status, CopyFileStatus::Completed);
	assert!(!there(&fixture.source.join("two")));
	assert_eq!(names(&fixture.destination.join("two")), ["a", "b"]);
}

/// A file edited at the source during a pause, after it had landed, stays
/// there, and the move says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_move_names_a_file_edited_during_the_pause() {
	let fixture = Fixture::new().await;
	let handle = interrupt_during_two(&fixture, Ask::Pause).await;
	let saved = saved_by_pause(&fixture, &handle, 1).await;
	let landed = fixture.destination.join("two/a.txt");
	std::fs::write(&landed, b"a").unwrap();
	let edited = fixture.source.join("two/a.txt");
	std::fs::write(&edited, b"edited").unwrap();

	let (output, job) = run_saving(&fixture, saved, Ended::Completed).await;

	assert_eq!(std::fs::read(&edited).expect("kept"), b"edited");
	assert_eq!(std::fs::read(&landed).expect("kept"), b"a");
	let two = &job.job_metadata.files[1];
	assert_eq!(two.status, CopyFileStatus::Failed);
	let error = two.error.as_deref().unwrap_or_default();
	assert!(error.contains("a.txt"), "not named: {error}");
	assert!(
		matches!(
			output,
			JobOutput::FileMove {
				moved_count: 2,
				failed_count: 1,
				total_bytes: 2,
			}
		),
		"{output:?}"
	);
}

/// A merging move that leaves a file because the destination has another by
/// that name did what was asked: nothing failed, but the folder is still there
/// and the job says why.
#[tokio::test]
async fn a_merging_move_says_what_it_skipped() {
	let fixture = Fixture::new().await;
	let folder = fixture.source.join("f");
	let landed = fixture.destination.join("f");
	for (at, bytes) in [(&folder, b"mine"), (&landed, b"your")] {
		std::fs::create_dir(at).unwrap();
		std::fs::write(at.join("differs.txt"), bytes).unwrap();
		std::fs::write(at.join("same.txt"), b"same").unwrap();
	}

	let job = moving(&folder, &fixture.destination, CopyMethod::Auto);
	let (output, job) = run_saving(&fixture, job, Ended::Completed).await;

	assert_eq!(names(&folder), ["differs.txt"]);
	assert_eq!(std::fs::read(landed.join("differs.txt")).unwrap(), b"your");
	let entry = &job.job_metadata.files[0];
	assert_eq!(entry.status, CopyFileStatus::Skipped);
	let note = entry.error.as_deref().unwrap_or_default();
	assert!(note.contains("differs.txt"), "not named: {note}");
	assert!(
		matches!(
			output,
			JobOutput::FileMove {
				moved_count: 0,
				failed_count: 0,
				..
			}
		),
		"{output:?}"
	);
}

/// A failed move that had set a file aside journals only that file, which can
/// go back once its name is free. The journal is written here and the undo
/// only planned, because replacing a file and applying an undo use the real
/// trash. A scratch file stands in for the one in the trash.
#[tokio::test]
async fn undoing_a_failed_replacing_move_waits_for_the_name() {
	use crate::{
		infra::job::journal::Effect,
		ops::files::undo::reverse::{reversals, Left, Step},
	};

	let fixture = Fixture::new().await;
	let file = fixture.source.join("a.txt");
	std::fs::write(&file, b"new").unwrap();
	when_unlinking(&file, |_| Err(std::io::ErrorKind::PermissionDenied.into()));
	let job = moving(&file, &fixture.destination, CopyMethod::Streaming);
	let handle = fixture.library.jobs().dispatch(job).await.unwrap();
	let id = handle.id();
	let _ = fixture
		.copy_output(id, handle.wait().await, Ended::Completed)
		.await;
	let landed = fixture.destination.join("a.txt");
	assert!(there(&file) && there(&landed), "the move kept its source");

	let previous = fixture.other.join("a.txt");
	std::fs::write(&previous, b"old").unwrap();
	let set_aside = Effect::trashed(landed.clone(), Some(previous.clone()), None);
	let jobs = fixture.library.jobs();
	jobs.database()
		.append_journal(id, &[set_aside])
		.await
		.expect("journaled");
	let journal = jobs.database().journal(id).await.expect("journal");
	assert_eq!(journal.len(), 1, "{journal:?}");

	let planned = reversals(&journal, None, None).await;
	assert_eq!(planned[0].outcome, Err(Left::Occupied));

	std::fs::remove_file(&landed).unwrap();
	let planned = reversals(&journal, None, None).await;
	assert_eq!(
		planned[0].outcome,
		Ok(Step::MoveBack {
			from: previous,
			to: landed,
			size: 0,
			etag: None,
		})
	);
}

/// The message a finished job leaves names its failures, for both outputs.
#[test]
fn a_finished_job_says_how_many_failed() {
	let message = |output: JobOutput| output.as_progress().expect("progress").to_string();
	let moved = message(JobOutput::FileMove {
		moved_count: 3,
		failed_count: 2,
		total_bytes: 0,
	});
	assert!(moved.contains("Moved 3 files, 2 failed"), "{moved}");
	let copied = message(JobOutput::FileCopy {
		copied_count: 3,
		failed_count: 2,
		total_bytes: 0,
	});
	assert!(copied.contains("Copied 3 files, 2 failed"), "{copied}");
}
