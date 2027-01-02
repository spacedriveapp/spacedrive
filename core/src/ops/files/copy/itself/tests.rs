use std::{path::Path, time::Duration};

use super::*;
use crate::service::network::protocol::staged_receive::identifies;
use crate::{
	domain::{SdPath, SdPathBatch},
	infra::job::output::JobOutput,
	ops::files::{
		copy::{
			action::FileConflictResolution,
			input::CopyMethod,
			job::{FileCopyJob, MoveMode},
			metadata::CopyFileStatus,
			place::when_placing,
		},
		fixture::{Ended, Fixture},
		merge::{FileMergeInput, FolderMergeJob, MergeConflictPolicy, MergeOutput, MergeResult},
		trash::diverted,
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
async fn run(
	fixture: &Fixture,
	job: FileCopyJob,
	expected: Ended,
) -> (usize, usize, CopyFileStatus, String) {
	let jobs = fixture.library.jobs();
	let handle = jobs.dispatch(job).await.expect("dispatched");
	let id = handle.id();
	let waited = tokio::time::timeout(Duration::from_secs(60), handle.wait())
		.await
		.expect("in time");
	let output = fixture.copy_output(id, waited, expected).await;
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
	let (done, failed, status, error) = run(fixture, job, Ended::Failed).await;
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
	let (done, failed, status, error) = run(&fixture, job, Ended::Completed).await;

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
		let (done, failed, _, error) = run(&fixture, job, Ended::Completed).await;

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
	let (done, failed, _, error) = run(&fixture, job, Ended::Completed).await;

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

/// The data volume's mount and its firmlinks name the same folders. Runs
/// only on a developer's Mac: no CI job runs this module on macOS.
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

fn merge_input(sources: &[&Path], destination: &Path) -> FileMergeInput {
	FileMergeInput {
		sources: SdPathBatch::new(sources.iter().map(|source| here(source)).collect()),
		destination: here(destination),
		on_conflict: MergeConflictPolicy::Skip,
		consume_sources: false,
		remove_extras: false,
	}
}

/// The merge's output, or the reason it failed.
async fn merge(fixture: &Fixture, input: FileMergeInput) -> Result<MergeOutput, String> {
	let jobs = fixture.library.jobs();
	let job = FolderMergeJob::new(input);
	let handle = jobs.dispatch(job).await.expect("dispatched");
	let ended = tokio::time::timeout(Duration::from_secs(60), handle.wait())
		.await
		.expect("in time");
	match ended {
		Ok(JobOutput::Custom(value)) => Ok(serde_json::from_value(value).expect("merge output")),
		Ok(other) => panic!("not a merge output: {other:?}"),
		// The reason is saved after the job ends, with nothing to wait on.
		Err(_) => tokio::time::timeout(Duration::from_secs(60), async {
			loop {
				let row = jobs
					.database()
					.get_job(handle.id())
					.await
					.expect("database");
				if let Some(error) = row.expect("job row").error_message {
					break Err(error);
				}
				tokio::task::yield_now().await;
			}
		})
		.await
		.expect("the reason is saved"),
	}
}

/// A destination folder that becomes a link back to the source after the
/// merge has gone into it, as a mount there would do without being a link.
#[cfg(unix)]
#[tokio::test]
async fn a_file_that_leads_back_to_itself_is_kept() {
	for through_copy_job in [false, true] {
		let fixture = Fixture::new().await;
		let sub = fixture.source.join("into/sub");
		std::fs::create_dir_all(&sub).unwrap();
		std::fs::write(sub.join("a.txt"), b"a").unwrap();
		std::fs::write(sub.join("b.txt"), b"b").unwrap();
		let landed = fixture.other.join("into/sub");
		std::fs::create_dir_all(&landed).unwrap();
		let (target, aside) = (sub.clone(), fixture.other.join("aside"));
		let at = landed.clone();
		when_placing(&landed.join("a.txt"), move |_| {
			std::fs::rename(&at, aside).unwrap();
			symlink(&target, &at);
		});

		let into = fixture.source.join("into");
		if through_copy_job {
			let mut job = job(&into, &fixture.other, true, FileConflictResolution::Skip);
			job.options.copy_method = CopyMethod::Streaming;
			let (_, failed, _, error) = run(&fixture, job, Ended::Failed).await;
			assert!(failed > 0, "{error}");
		} else {
			let mut input = merge_input(&[&into], &fixture.other.join("into"));
			input.consume_sources = true;
			let output = merge(&fixture, input).await.expect("completed");
			let b = output.outcomes.iter().find(|leaf| leaf.path == "sub/b.txt");
			let result = &b.expect("b.txt").result;
			assert!(
				matches!(result, MergeResult::Failed { error } if error.contains("into itself")),
				"{result:?}"
			);
		}

		assert!(landed.is_symlink(), "the folder was never swapped");
		assert_eq!(std::fs::read(sub.join("b.txt")).expect("b.txt"), b"b");
	}
}

/// The second source is the destination, so the first is not merged either.
#[cfg(unix)]
#[tokio::test]
async fn a_merge_checks_every_source_before_touching_the_first() {
	let fixture = Fixture::new().await;
	let into = populate(&fixture.source);
	let first = fixture.other.join("first");
	std::fs::create_dir(&first).unwrap();
	std::fs::write(first.join("x.txt"), b"x").unwrap();
	let link = fixture.other.join("link");
	symlink(&into, &link);
	let before = tree(&fixture.source);

	let input = merge_input(&[&first, &into], &link);
	let error = merge(&fixture, input).await.expect_err("refused");

	assert!(error.contains("into itself"), "{error}");
	assert_eq!(tree(&fixture.source), before, "files changed");
}

/// The second source is turned into a link to the destination while the
/// first is merged.
#[cfg(unix)]
#[tokio::test]
async fn a_merge_checks_a_source_again_when_its_turn_comes() {
	let fixture = Fixture::new().await;
	let first = fixture.source.join("first");
	let real = fixture.source.join("real");
	std::fs::create_dir(&first).unwrap();
	std::fs::create_dir(&real).unwrap();
	std::fs::write(first.join("a.txt"), b"a").unwrap();
	let second = fixture.source.join("second");
	symlink(&real, &second);
	let (link, destination) = (second.clone(), fixture.destination.clone());
	when_placing(&fixture.destination.join("a.txt"), move |_| {
		std::fs::remove_file(&link).unwrap();
		symlink(&destination, &link);
	});

	let input = merge_input(&[&first, &second], &fixture.destination);
	let error = merge(&fixture, input).await.expect_err("refused");

	assert!(error.contains("into itself"), "{error}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_mirror_into_a_folder_that_contains_its_source_is_refused() {
	for linked in [true, false] {
		let fixture = Fixture::new().await;
		let bin = diverted::under(fixture.source.parent().unwrap());
		let into = populate(&fixture.source);
		let destination = if linked {
			let link = fixture.other.join("link");
			symlink(&fixture.source, &link);
			link
		} else {
			fixture.source.clone()
		};
		let before = tree(&fixture.source);

		let mut input = merge_input(&[&into], &destination);
		input.remove_extras = true;
		let ended = merge(&fixture, input).await;

		assert_eq!(tree(&fixture.source), before, "files changed");
		assert_eq!(std::fs::read_dir(bin.path()).unwrap().count(), 0);
		let error = ended.expect_err("refused");
		assert!(error.contains("contains its source"), "{error}");
	}
}

/// Beside the source, a mirror still removes what the source does not hold.
#[tokio::test]
async fn a_mirror_beside_its_source_removes_extras() {
	let fixture = Fixture::new().await;
	let bin = diverted::under(fixture.destination.parent().unwrap());
	let into = populate(&fixture.source);
	std::fs::write(fixture.destination.join("extra.txt"), b"extra").unwrap();

	let mut input = merge_input(&[&into], &fixture.destination);
	input.remove_extras = true;
	let output = merge(&fixture, input).await.expect("completed");

	assert_eq!(output.removed_extras, 1);
	assert!(!fixture.destination.join("extra.txt").exists());
	assert_eq!(std::fs::read_dir(bin.path()).unwrap().count(), 1);
}

/// `other/a.txt` points at `src/a.txt`, directly or through a second link.
#[cfg(unix)]
#[tokio::test]
async fn a_link_does_not_replace_what_it_points_at() {
	for moving in [true, false] {
		for chained in [false, true] {
			let fixture = Fixture::new().await;
			let bin = diverted::under(fixture.source.parent().unwrap());
			let real = fixture.source.join("a.txt");
			std::fs::write(&real, b"a").unwrap();
			let mut link = fixture.other.join("a.txt");
			symlink(&real, &link);
			if chained {
				std::fs::create_dir(fixture.other.join("chain")).unwrap();
				let outer = fixture.other.join("chain/a.txt");
				symlink(Path::new("../a.txt"), &outer);
				link = outer;
			}

			let policy = FileConflictResolution::Overwrite;
			let job = job(&link, &fixture.source, moving, policy);
			let (done, failed, _, error) = run(&fixture, job, Ended::Failed).await;

			assert_eq!(std::fs::read_dir(bin.path()).unwrap().count(), 0);
			assert_eq!((done, failed), (0, 1), "{error}");
			assert!(error.contains("into itself"), "{error}");
			assert!(!real.is_symlink());
			assert_eq!(std::fs::read(&link).expect("still leads there"), b"a");
		}
	}
}

/// The same inside a merge, where only a link replaces a link.
#[cfg(unix)]
#[tokio::test]
async fn a_merged_link_does_not_replace_what_it_points_at() {
	let fixture = Fixture::new().await;
	let bin = diverted::under(fixture.destination.parent().unwrap());
	let folder = fixture.source.join("f");
	std::fs::create_dir(&folder).unwrap();
	std::fs::write(fixture.destination.join("real"), b"a").unwrap();
	let at = fixture.destination.join("l");
	symlink(&fixture.destination.join("real"), &at);
	symlink(&at, &folder.join("l"));

	let mut input = merge_input(&[&folder], &fixture.destination);
	input.on_conflict = MergeConflictPolicy::Overwrite;
	let output = merge(&fixture, input).await.expect("completed");

	assert_eq!(std::fs::read_dir(bin.path()).unwrap().count(), 0);
	assert_eq!((output.failed, output.replaced), (1, 0));
	assert_eq!(std::fs::read(&at).expect("still leads there"), b"a");
}

#[tokio::test]
async fn two_sources_with_one_name_replace_nothing() {
	let fixture = Fixture::new().await;
	let bin = diverted::under(fixture.destination.parent().unwrap());
	let files = [
		(fixture.source.join("a.txt"), "one"),
		(fixture.other.join("a.txt"), "two"),
		(fixture.destination.join("a.txt"), "old"),
	];
	for (file, bytes) in &files {
		std::fs::write(file, bytes).unwrap();
	}

	let policy = FileConflictResolution::Overwrite;
	let mut job = job(&files[0].0, &fixture.destination, true, policy);
	job.sources.paths.push(here(&files[1].0));
	let (done, failed, _, error) = run(&fixture, job, Ended::Failed).await;

	assert_eq!(std::fs::read_dir(bin.path()).unwrap().count(), 0);
	assert_eq!((done, failed), (0, 2), "{error}");
	for (file, bytes) in &files {
		assert_eq!(std::fs::read_to_string(file).expect("kept"), *bytes);
	}
}

#[test]
fn a_file_number_that_identifies_nothing_refuses_only_what_could_be_one_folder() {
	let at = |volume, file| Number {
		volume,
		file,
		root: false,
	};
	let root = |volume, file| Number {
		root: true,
		..at(volume, file)
	};
	let same = |a, b| same_number(a, b).ok();

	assert_eq!(same(at(1, 7), at(1, 7)), Some(true));
	assert_eq!(same(at(1, 7), at(2, 7)), Some(false));
	// An unnumbered share and a numbered local disk.
	assert_eq!(same(at(1, 0), at(2, 7)), Some(false));
	assert_eq!(same(at(1, u64::MAX), at(1, 7)), Some(false));
	assert_eq!(same(at(1, u64::MAX), at(2, u64::MAX)), Some(false));
	assert_eq!(same(at(1, u64::MAX), at(1, u64::MAX)), None);
	assert_eq!(same(at(1, 0), at(1, 0)), None);
	assert_eq!(same(at(1, 0), at(2, 0)), None);
	assert_eq!(same(at(1, 0), root(1, 0)), None);
	assert_eq!(same(root(1, 0), root(1, 0)), Some(true));
}

/// A link may spell its target in another case than the volume holds it.
#[cfg(unix)]
#[tokio::test]
async fn a_link_that_spells_its_target_in_another_case_is_followed() {
	let dir = tempfile::tempdir().unwrap();
	let real = dir.path().join("a.txt");
	std::fs::write(&real, b"a").unwrap();
	let link = dir.path().join("link");
	symlink(&dir.path().join("A.TXT"), &link);
	// Only a volume that takes the two names for one can lead back.
	let one_name = link.exists();
	let refused = refuse_replacing_own_target(&link, &real).await;
	assert_eq!(refused.is_err(), one_name, "{refused:?}");
}

/// One name in two Unicode forms, which APFS and HFS+ take for one name and
/// most other filesystems for two.
#[cfg(unix)]
const COMPOSED: &str = "\u{e9}.txt";
#[cfg(unix)]
const DECOMPOSED: &str = "e\u{301}.txt";

/// A link may spell its target in another Unicode form, or with the other
/// sharp s, than the volume holds it. Only the check is called, so nothing
/// can reach the trash. No CI job runs this module on macOS, so the real case
/// runs only on a developer's Mac.
#[cfg(unix)]
#[tokio::test]
async fn a_link_that_spells_its_target_in_another_unicode_form_is_followed() {
	for (held, spelled) in [(COMPOSED, DECOMPOSED), ("\u{df}.txt", "\u{1e9e}.txt")] {
		let dir = tempfile::tempdir().unwrap();
		let (src, other) = (dir.path().join("src"), dir.path().join("other"));
		std::fs::create_dir(&src).unwrap();
		std::fs::create_dir(&other).unwrap();
		let real = src.join(held);
		std::fs::write(&real, b"a").unwrap();
		if src.join(spelled).exists() {
			eprintln!("this volume takes {held} and {spelled} for one name");
		} else {
			eprintln!("this volume keeps {held} and {spelled}: a hard link stands in");
			std::fs::hard_link(&real, src.join(spelled)).unwrap();
		}
		let link = other.join(held);
		symlink(&src.join(spelled), &link);

		let error = refuse_replacing_own_target(&link, &real).await.unwrap_err();
		assert!(error.contains("into itself"), "{error}");
	}
}

/// Where files are not numbered, what the folder lists tells one entry under
/// two spellings from two entries.
#[test]
fn without_file_numbers_the_folder_listing_tells_one_entry_from_two() {
	let dir = tempfile::tempdir().unwrap();
	let root = dir.path().canonicalize().unwrap();
	let (held, spelled) = (root.join("a.txt"), root.join("A.TXT"));
	std::fs::write(&held, b"a").unwrap();
	if !spelled.exists() {
		std::fs::write(&spelled, b"b").unwrap();
	}
	let unnumbered = |_: &Path| None;
	let lists =
		|names: &'static [&str]| move |_: &Path| Ok(names.iter().map(|name| name.into()).collect());
	let ask =
		|target: &Path, names| same_entry_on(target, &held, unnumbered, lists(names)).unwrap();

	assert!(ask(&spelled, &["a.txt"]), "one name for the volume");
	assert!(!ask(&spelled, &["a.txt", "A.TXT"]), "two entries");
	assert!(ask(&held, &["a.txt"]), "the name as written");
	assert!(!ask(&root.join("b.txt"), &["a.txt"]), "another name");
	// A spelling that leads nowhere is not the entry.
	std::fs::create_dir(root.join("sub")).unwrap();
	assert!(!ask(&root.join("sub/A.TXT"), &["a.txt"]), "another folder");
	// Numbers, where there are some, still decide without a listing.
	let numbered = |path: &Path| Some((1, if path == held.as_path() { 7 } else { 8 }));
	let listing = |_: &Path| -> io::Result<Vec<OsString>> { panic!("no listing needed") };
	assert!(!same_entry_on(&spelled, &held, numbered, listing).unwrap());
}

#[test]
fn a_file_number_of_zero_or_all_ones_identifies_nothing() {
	assert!(identifies(7));
	assert!(!identifies(0));
	assert!(!identifies(u64::MAX));
}

/// Two files are not one because their names differ only in Unicode form.
#[cfg(unix)]
#[tokio::test]
async fn different_files_named_in_two_unicode_forms_are_not_one() {
	let dir = tempfile::tempdir().unwrap();
	let (src, other) = (dir.path().join("src"), dir.path().join("other"));
	std::fs::create_dir(&src).unwrap();
	std::fs::create_dir(&other).unwrap();
	let landing = src.join(COMPOSED);
	std::fs::write(&landing, b"a").unwrap();

	let mut targets = vec![other.join(DECOMPOSED)];
	let beside = src.join(DECOMPOSED);
	if beside.exists() {
		// CI runs this on Linux, where the case below must not be skipped.
		assert!(
			!cfg!(target_os = "linux"),
			"this volume takes both spellings for one name"
		);
		eprintln!("this volume takes both spellings for one name: tested across folders only");
		assert_eq!(identity(&beside), identity(&landing));
	} else {
		targets.push(beside);
	}
	for (at, target) in targets.iter().enumerate() {
		std::fs::write(target, b"b").unwrap();
		let link = dir.path().join(format!("link{at}"));
		symlink(target, &link);
		let allowed = refuse_replacing_own_target(&link, &landing).await;
		assert_eq!(allowed, Ok(()), "{}", target.display());
	}
}

/// A move to another device is refused rather than run as a copy that
/// reports a move: the source keeps every byte and the job says why.
#[tokio::test]
async fn a_move_to_another_device_is_refused() {
	let fixture = Fixture::new().await;
	let into = populate(&fixture.source);
	let sources = SdPathBatch::new(vec![here(&into)]);
	let remote = SdPath::physical("another-device".to_string(), "/remote/dst/");
	let mut job = FileCopyJob::new_move(sources, remote, MoveMode::Move);
	job.options.conflict_resolution = Some(FileConflictResolution::Skip);
	let before = tree(&fixture.source);
	let (done, failed, status, error) = run(&fixture, job, Ended::Failed).await;
	assert_eq!(tree(&fixture.source), before, "files changed");
	assert_eq!((done, failed), (0, 1), "{error}");
	assert_eq!(status, CopyFileStatus::Failed);
	assert_eq!(error, crate::ops::files::copy::job::CROSS_DEVICE_MOVE);
}
