//! What a copy or move does with links, special files and files it cannot
//! read: nothing may disappear from both sides, and nothing is left out
//! without being named.

use std::{path::Path, time::Duration};

use super::{
	input::CopyMethod,
	job::{FileCopyJob, MoveMode},
	place::{assert_unlink_hook_ran, when_placing, when_unlinking},
};
use crate::{
	domain::{SdPath, SdPathBatch},
	infra::job::output::JobOutput,
	ops::files::fixture::Fixture,
};

fn moving(from: &Path, to: &Path, method: CopyMethod) -> FileCopyJob {
	let mut job = FileCopyJob::new_move(
		SdPathBatch::new(vec![SdPath::local(from)]),
		SdPath::local(to),
		MoveMode::Move,
	);
	job.options.copy_method = method;
	job
}

fn copying(from: &Path, to: &Path, method: CopyMethod) -> FileCopyJob {
	let mut job = FileCopyJob::new(
		SdPathBatch::new(vec![SdPath::local(from)]),
		SdPath::local(to),
	);
	job.options.copy_method = method;
	job
}

async fn run(fixture: &Fixture, job: FileCopyJob) -> JobOutput {
	run_reporting(fixture, job).await.0
}

/// The output, and the error the job's file list shows for its one source.
async fn run_reporting(fixture: &Fixture, job: FileCopyJob) -> (JobOutput, String) {
	let handle = fixture
		.library
		.jobs()
		.dispatch(job)
		.await
		.expect("dispatched");
	let id = handle.id();
	let output = tokio::time::timeout(Duration::from_secs(60), handle.wait())
		.await
		.expect("in time")
		.expect("completed");
	let saved = fixture
		.library
		.jobs()
		.database()
		.get_job(id)
		.await
		.expect("jobs database")
		.expect("job row");
	let job: FileCopyJob = rmp_serde::from_slice(&saved.state).expect("job state");
	let error = job.job_metadata.files[0].error.clone().unwrap_or_default();
	(output, error)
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
	let (output, error) = run_reporting(&fixture, job).await;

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
	let output = run(&fixture, job).await;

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
		let output = run(&fixture, job).await;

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
/// the folder is new or merges into one already there.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_copy_names_what_it_left_out() {
	for merging in [false, true] {
		let fixture = Fixture::new().await;
		let folder = fixture.source.join("f");
		std::fs::create_dir_all(&folder).unwrap();
		std::fs::write(folder.join("a.txt"), b"a").unwrap();
		symlink("missing", &folder.join("broken"));
		fifo(&folder.join("pipe"));
		let landed = fixture.destination.join("f");
		if merging {
			std::fs::create_dir_all(&landed).unwrap();
		}

		let job = copying(&folder, &fixture.destination, CopyMethod::Auto);
		let (output, error) = run_reporting(&fixture, job).await;

		assert!(
			matches!(
				output,
				JobOutput::FileCopy {
					failed_count: 1,
					..
				}
			),
			"{output:?}"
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
	let (output, error) = run_reporting(&fixture, job).await;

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
		let (output, error) = run_reporting(&fixture, job).await;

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
					..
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
	let output = run(&fixture, job).await;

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
		let mut input = FileCopyInput::new(vec![link.clone()], &to);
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
	let (output, error) = run_reporting(&fixture, job).await;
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
