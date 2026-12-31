use std::{path::Path, time::Duration};

use super::*;
use crate::{
	domain::{SdPath, SdPathBatch},
	infra::job::output::JobOutput,
	ops::files::{
		copy::{
			action::FileConflictResolution,
			job::{FileCopyJob, MoveMode},
			metadata::CopyFileStatus,
		},
		fixture::Fixture,
		merge::{FileMergeInput, FolderMergeJob, MergeConflictPolicy},
	},
};

/// Not `SdPath::local`: other tests in this process change the device's slug.
fn here(path: &Path) -> SdPath {
	SdPath::physical("local".to_string(), path)
}

fn job(from: &Path, to: &Path, moving: bool, policy: FileConflictResolution) -> FileCopyJob {
	let sources = SdPathBatch::new(vec![here(from)]);
	let mut job = if moving {
		FileCopyJob::new_move(sources, here(to), MoveMode::Move)
	} else {
		FileCopyJob::new(sources, here(to))
	};
	job.options.conflict_resolution = Some(policy);
	job
}

/// What the job did and failed at, and how it reports its one source.
async fn run(fixture: &Fixture, job: FileCopyJob) -> (usize, usize, CopyFileStatus, String) {
	let jobs = fixture.library.jobs();
	let handle = jobs.dispatch(job).await.expect("dispatched");
	let id = handle.id();
	let output = tokio::time::timeout(Duration::from_secs(60), handle.wait())
		.await
		.expect("in time")
		.expect("completed");
	let (done, failed) = match output {
		JobOutput::FileMove {
			moved_count,
			failed_count,
			..
		} => (moved_count, failed_count),
		JobOutput::FileCopy {
			copied_count,
			failed_count,
			..
		} => (copied_count, failed_count),
		other => panic!("not a copy output: {other:?}"),
	};
	let row = jobs.database().get_job(id).await.expect("jobs database");
	let saved: FileCopyJob =
		rmp_serde::from_slice(&row.expect("job row").state).expect("job state");
	let entry = &saved.job_metadata.files[0];
	let error = entry.error.clone().unwrap_or_default();
	(done, failed, entry.status.clone(), error)
}

async fn assert_refused(fixture: &Fixture, job: FileCopyJob) {
	let before = tree(&fixture.source);
	let (done, failed, status, error) = run(fixture, job).await;
	assert_eq!(tree(&fixture.source), before, "files changed");
	assert_eq!((done, failed), (0, 1), "{error}");
	assert_eq!(status, CopyFileStatus::Failed);
	assert!(error.contains("into itself"), "{error}");
}

/// Every path beneath `folder`, with the bytes of files. Links are not
/// followed.
fn tree(folder: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
	let mut found = Vec::new();
	let mut folders = vec![folder.to_path_buf()];
	while let Some(folder) = folders.pop() {
		for entry in std::fs::read_dir(&folder).expect("folder") {
			let entry = entry.expect("entry");
			let kind = entry.file_type().expect("kind");
			if kind.is_dir() {
				folders.push(entry.path());
			}
			let bytes = kind
				.is_file()
				.then(|| std::fs::read(entry.path()).expect("file"));
			found.push((entry.path(), bytes));
		}
	}
	found.sort();
	found
}

/// `into`, with a file, a folder with a file, and an empty folder.
fn populate(parent: &Path) -> PathBuf {
	let into = parent.join("into");
	std::fs::create_dir_all(into.join("sub")).unwrap();
	std::fs::create_dir(into.join("empty")).unwrap();
	std::fs::write(into.join("a.txt"), b"a").unwrap();
	std::fs::write(into.join("sub/b.txt"), b"b").unwrap();
	into
}

#[cfg(unix)]
fn symlink(target: &Path, at: &Path) {
	std::os::unix::fs::symlink(target, at).expect("symlink");
}

#[tokio::test]
async fn a_folder_moved_to_its_own_parent_with_skip_is_refused() {
	let fixture = Fixture::new().await;
	let into = populate(&fixture.source);
	let job = job(&into, &fixture.source, true, FileConflictResolution::Skip);
	assert_refused(&fixture, job).await;
}

#[tokio::test]
async fn a_folder_moved_to_its_own_parent_with_overwrite_is_refused() {
	let fixture = Fixture::new().await;
	let into = populate(&fixture.source);
	let policy = FileConflictResolution::Overwrite;
	let job = job(&into, &fixture.source, true, policy);
	assert_refused(&fixture, job).await;
}

/// Dispatched directly, past the check the action makes.
#[tokio::test]
async fn a_folder_moved_or_copied_inside_itself_is_refused() {
	for moving in [true, false] {
		for policy in [
			FileConflictResolution::Skip,
			FileConflictResolution::AutoModifyName,
		] {
			let fixture = Fixture::new().await;
			let into = populate(&fixture.source);
			let job = job(&into, &into.join("sub"), moving, policy);
			assert_refused(&fixture, job).await;
		}
	}
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_moved_to_its_own_parent_through_a_link_is_refused() {
	let fixture = Fixture::new().await;
	populate(&fixture.source);
	let link = fixture.other.join("link");
	symlink(&fixture.source, &link);
	let job = job(
		&link.join("into"),
		&fixture.source,
		true,
		FileConflictResolution::Skip,
	);
	assert_refused(&fixture, job).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_merged_with_itself_through_a_link_is_refused() {
	let fixture = Fixture::new().await;
	let into = populate(&fixture.source);
	let link = fixture.other.join("link");
	symlink(&into, &link);
	let before = tree(&fixture.source);

	let handle = fixture
		.library
		.jobs()
		.dispatch(FolderMergeJob::new(FileMergeInput {
			sources: SdPathBatch::new(vec![here(&into)]),
			destination: here(&link),
			on_conflict: MergeConflictPolicy::Skip,
			consume_sources: true,
			remove_extras: false,
		}))
		.await
		.expect("dispatched");
	let ended = tokio::time::timeout(Duration::from_secs(60), handle.wait())
		.await
		.expect("in time");

	assert_eq!(tree(&fixture.source), before, "files changed");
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

#[tokio::test]
async fn a_folder_moves_to_a_sibling_folder() {
	let fixture = Fixture::new().await;
	let into = populate(&fixture.source);
	let sibling = fixture.source.join("into-too");
	std::fs::create_dir(&sibling).unwrap();

	let job = job(&into, &sibling, true, FileConflictResolution::Skip);
	let (done, failed, status, error) = run(&fixture, job).await;

	assert_eq!((done, failed), (2, 0), "{error}");
	assert_eq!(status, CopyFileStatus::Completed);
	assert!(!into.exists());
	assert_eq!(std::fs::read(sibling.join("into/sub/b.txt")).unwrap(), b"b");
}

/// Beside the original on a copy, and as its new name on a move.
#[tokio::test]
async fn keep_both_in_the_same_parent_takes_a_numbered_name() {
	for moving in [false, true] {
		let fixture = Fixture::new().await;
		let into = populate(&fixture.source);
		let policy = FileConflictResolution::AutoModifyName;
		let job = job(&into, &fixture.source, moving, policy);
		let (done, failed, _, error) = run(&fixture, job).await;

		assert_eq!((done, failed), (2, 0), "{error}");
		let numbered = fixture.source.join("into (1)");
		assert_eq!(std::fs::read(numbered.join("a.txt")).unwrap(), b"a");
		assert_eq!(std::fs::read(numbered.join("sub/b.txt")).unwrap(), b"b");
		assert_eq!(into.exists(), !moving);
	}
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_moves_into_the_folder_it_points_at() {
	let fixture = Fixture::new().await;
	let into = populate(&fixture.source);
	let link = fixture.other.join("link");
	symlink(&into, &link);

	let job = job(&link, &into, true, FileConflictResolution::Skip);
	let (done, failed, _, error) = run(&fixture, job).await;

	assert_eq!((done, failed), (1, 0), "{error}");
	assert_eq!(std::fs::read_link(into.join("link")).unwrap(), into);
	assert!(std::fs::symlink_metadata(&link).is_err());
	assert_eq!(std::fs::read(into.join("a.txt")).unwrap(), b"a");
}

#[tokio::test]
async fn a_landing_path_is_resolved_before_it_is_compared() {
	let dir = tempfile::tempdir().unwrap();
	let into = populate(dir.path());
	for landing in [
		into.clone(),
		into.join("sub/.."),
		into.join("missing/deeper"),
		dir.path().join("into/../into/sub/new"),
	] {
		let refused = refuse_folder_in_itself(&into, &landing).await;
		assert!(refused.is_err(), "{}", landing.display());
	}
	for landing in ["into (1)", "into-too/new", "new/into"] {
		let landing = dir.path().join(landing);
		assert_eq!(refuse_folder_in_itself(&into, &landing).await, Ok(()));
	}
	let gone = refuse_folder_in_itself(&dir.path().join("gone"), &into).await;
	assert!(gone.is_err(), "a source that cannot be read was allowed");
}

/// The data volume's mount and its firmlinks name the same folders.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_folder_with_two_canonical_paths_is_recognized() {
	let dir = tempfile::tempdir().unwrap();
	let root = dir.path().canonicalize().unwrap();
	let into = populate(&root);
	let alias = Path::new("/System/Volumes/Data").join(into.strip_prefix("/").unwrap());
	assert!(alias.is_dir(), "no alias at {}", alias.display());
	for landing in [alias.clone(), alias.join("new")] {
		let error = refuse_folder_in_itself(&into, &landing).await.unwrap_err();
		assert!(error.contains("into itself"), "{error}");
	}
}

#[cfg(unix)]
#[tokio::test]
async fn a_landing_path_that_cannot_be_read_is_refused() {
	use std::os::unix::fs::PermissionsExt;

	let dir = tempfile::tempdir().unwrap();
	let into = populate(dir.path());
	symlink(Path::new("missing"), &dir.path().join("broken"));
	let broken = dir.path().join("broken/new");
	assert!(refuse_folder_in_itself(&into, &broken).await.is_err());

	let closed = dir.path().join("closed");
	std::fs::create_dir_all(closed.join("inner")).unwrap();
	std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
	let readable = std::fs::metadata(closed.join("inner")).is_ok();
	let refused = refuse_folder_in_itself(&into, &closed.join("inner/new")).await;
	std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
	if readable {
		eprintln!("SKIPPED: this user can read everything");
		return;
	}
	let error = refused.unwrap_err();
	assert!(error.contains("could not check"), "{error}");
}

/// Only the check itself is called: a job that replaced a file with itself
/// would use the real trash if the check failed.
#[tokio::test]
async fn a_file_is_its_own_entry_but_not_a_hard_link_elsewhere() {
	let dir = tempfile::tempdir().unwrap();
	let into = populate(dir.path());
	let file = into.join("a.txt");
	let own = into.join("sub/../a.txt");
	assert!(refuse_file_on_itself(&file, &file).await.is_err());
	assert!(refuse_file_on_itself(&file, &own).await.is_err());
	let linked = into.join("sub/a.txt");
	std::fs::hard_link(&file, &linked).unwrap();
	assert_eq!(refuse_file_on_itself(&file, &linked).await, Ok(()));
}
