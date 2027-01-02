//! A copy or move resumed under its own id, as after a restart: it replaces
//! nothing it put in place before the pause, lands where it started, and says
//! so when a copy differs from its source. Two folders named `F` move into one
//! place with Overwrite.

use std::path::{Path, PathBuf};

use sea_orm::{ActiveModelTrait, ActiveValue::Set};

use super::{super::action::FileConflictResolution, *};
use crate::{infra::job::database::jobs, ops::files::trash::diverted};

/// Send what the test would trash to temporary folders. On macOS the fixture
/// and a resumed job can each spell a folder with or without the data
/// volume's mount, so both are diverted.
fn divert(fixture: &Fixture) -> Vec<tempfile::TempDir> {
	let root = fixture.source.parent().unwrap();
	let plain = match root.strip_prefix("/System/Volumes/Data") {
		Ok(rest) => Path::new("/").join(rest),
		Err(_) => root.to_path_buf(),
	};
	let mut bins = vec![diverted::under(&plain)];
	let data = PathBuf::from(format!("/System/Volumes/Data{}", plain.display()));
	if cfg!(target_os = "macos") && data.exists() {
		bins.push(diverted::under(&data));
	}
	bins
}

fn trashed(bins: &[tempfile::TempDir]) -> usize {
	bins.iter()
		.map(|bin| std::fs::read_dir(bin.path()).unwrap().count())
		.sum()
}

fn write(path: &Path, bytes: &str) {
	std::fs::create_dir_all(path.parent().unwrap()).unwrap();
	std::fs::write(path, bytes).unwrap();
}

fn read(path: &Path) -> String {
	std::fs::read_to_string(path).unwrap_or_else(|error| format!("{}: {error}", path.display()))
}

fn overwriting(fixture: &Fixture, sources: &[&str], method: CopyMethod) -> FileCopyJob {
	let mut job = moving(&fixture.source, &fixture.destination, method);
	job.sources = SdPathBatch::new(
		sources
			.iter()
			.map(|source| here(&fixture.source.join(source)))
			.collect(),
	);
	job.options.overwrite = true;
	job
}

/// Pause `job` once `at` is in place, with the source at `pending` next.
async fn pause(
	fixture: &Fixture,
	job: FileCopyJob,
	at: &str,
	pending: usize,
) -> (JobId, FileCopyJob) {
	let at = fixture.destination.join(at);
	let handle = interrupt_at(fixture, job, &at, Ask::Pause).await;
	// The run ends before its state is read: one saved on the way also has
	// later sources pending.
	tokio::time::timeout(Duration::from_secs(60), async {
		while handle.output.lock().await.is_none() {
			tokio::task::yield_now().await;
		}
	})
	.await
	.expect("the paused run ends");
	let saved = saved_by_pause(fixture, &handle, pending).await;
	(handle.id(), saved)
}

/// Close the library and open it again, and wait for the resumed job.
async fn restart(fixture: &Fixture, id: JobId) -> FileCopyJob {
	let (library, path) = (fixture.library.id(), fixture.library.path().to_path_buf());
	let core = &fixture.core;
	core.libraries.close_library(library).await.unwrap();
	let library = core
		.libraries
		.open_library(&path, core.context.clone())
		.await
		.unwrap();
	tokio::time::timeout(Duration::from_secs(60), async {
		loop {
			let row = library.jobs().database().get_job(id).await;
			let row = row.expect("jobs database").expect("job row");
			assert_ne!(row.status, "failed", "{:?}", row.error_message);
			if row.status == "completed" {
				break rmp_serde::from_slice(&row.state).expect("job state");
			}
			tokio::task::yield_now().await;
		}
	})
	.await
	.expect("the resumed job finishes")
}

/// Replace the job's saved state, as another build or a kill would leave it.
async fn rewrite(fixture: &Fixture, id: JobId, saved: &FileCopyJob) {
	let row = jobs::ActiveModel {
		id: Set(id.to_string()),
		state: Set(rmp_serde::to_vec(saved).unwrap()),
		..Default::default()
	};
	let database = fixture.library.jobs().database();
	row.update(database.conn()).await.unwrap();
}

/// Leave `saved` as a run killed after it journaled the source at `index`,
/// before it saved it, would.
fn unsave(saved: &mut FileCopyJob, index: usize) {
	saved.completed_indices.retain(|done| *done != index);
	saved.tallies.retain(|tally| tally.index != index);
	saved.job_metadata.files[index].status = CopyFileStatus::Copying;
}

/// The second `F` was refused the first one's `a.txt`, and both still exist.
fn assert_first_kept(fixture: &Fixture, job: &FileCopyJob, second: usize) {
	assert_eq!(read(&fixture.destination.join("F/a.txt")), "first");
	assert_eq!(read(&fixture.source.join("two/F/a.txt")), "second");
	let entry = &job.job_metadata.files[second];
	assert_eq!(entry.status, CopyFileStatus::Failed, "{entry:?}");
	let error = entry.error.as_deref().unwrap_or_default();
	assert!(error.contains("another item of this job"), "{error}");
}

/// The first folder landed whole before the pause. `forget` leaves the saved
/// job as an older build wrote it, without saying it made the folder.
async fn after_a_folder_landed_whole(method: CopyMethod, forget: bool) {
	let fixture = Fixture::new().await;
	let bins = divert(&fixture);
	write(&fixture.source.join("one/F/a.txt"), "first");
	write(&fixture.source.join("stop.txt"), "stop");
	write(&fixture.source.join("two/F/a.txt"), "second");

	let job = overwriting(&fixture, &["one/F", "stop.txt", "two/F"], method);
	let (id, mut saved) = pause(&fixture, job, "stop.txt", 2).await;
	assert_eq!(saved.completed_indices, [0, 1]);
	if forget {
		for tally in &mut saved.tallies {
			tally.made_folder = false;
		}
		rewrite(&fixture, id, &saved).await;
	}

	let job = restart(&fixture, id).await;

	assert_first_kept(&fixture, &job, 2);
	assert_eq!(trashed(&bins), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_move_spares_a_folder_it_renamed_into_place() {
	after_a_folder_landed_whole(CopyMethod::Auto, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_move_spares_a_folder_it_streamed_into_place() {
	after_a_folder_landed_whole(CopyMethod::Streaming, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_saved_by_an_older_build_spares_a_folder_it_placed() {
	after_a_folder_landed_whole(CopyMethod::Auto, true).await;
}

/// The first folder was merged into one already there. What it put there is
/// spared, and what was there before can still be replaced.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_move_spares_what_it_merged_into_a_folder() {
	let fixture = Fixture::new().await;
	let bins = divert(&fixture);
	write(&fixture.destination.join("F/a.txt"), "there before");
	write(&fixture.destination.join("F/keep.txt"), "there before");
	write(&fixture.source.join("one/F/a.txt"), "first");
	write(&fixture.source.join("stop.txt"), "stop");
	write(&fixture.source.join("two/F/a.txt"), "second");
	write(&fixture.source.join("two/F/keep.txt"), "second");

	let sources = ["one/F", "stop.txt", "two/F"];
	let job = overwriting(&fixture, &sources, CopyMethod::Streaming);
	let (id, saved) = pause(&fixture, job, "stop.txt", 2).await;
	assert_eq!(saved.completed_indices, [0, 1]);

	let job = restart(&fixture, id).await;

	assert_first_kept(&fixture, &job, 2);
	assert_eq!(read(&fixture.destination.join("F/keep.txt")), "second");
	// The two files that were there before the job, and nothing of its own.
	assert_eq!(trashed(&bins), 2);
}

/// The pause came in the middle of the first folder, which the resumed job
/// finishes by merging into what it had made.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_move_spares_a_folder_it_had_half_made() {
	let fixture = Fixture::new().await;
	let bins = divert(&fixture);
	// Files are listed before those in folders, so `a.txt` lands first.
	write(&fixture.source.join("one/F/a.txt"), "first");
	write(&fixture.source.join("one/F/sub/b.txt"), "b");
	write(&fixture.source.join("two/F/a.txt"), "second");

	let job = overwriting(&fixture, &["one/F", "two/F"], CopyMethod::Streaming);
	let (id, saved) = pause(&fixture, job, "F/a.txt", 0).await;
	assert!(saved.completed_indices.is_empty());
	assert!(there(&fixture.source.join("one/F/a.txt")), "not yet moved");
	assert!(!there(&fixture.destination.join("F/sub/b.txt")));

	let job = restart(&fixture, id).await;

	assert_first_kept(&fixture, &job, 1);
	assert_eq!(read(&fixture.destination.join("F/sub/b.txt")), "b");
	assert_eq!(trashed(&bins), 0);
}

/// The folder made for a new name is there by the time the job resumes, and
/// the job still puts its source there: not inside it, and not under a
/// numbered name beside it when both are to be kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_folder_job_keeps_its_new_name() {
	for (is_move, keep_both) in [(false, false), (true, false), (false, true), (true, true)] {
		let case = format!("move {is_move}, keep both {keep_both}");
		let fixture = Fixture::new().await;
		let _bins = divert(&fixture);
		write(&fixture.source.join("two/a.txt"), "a");

		let build = if is_move { moving } else { copying };
		let mut job = build(
			&fixture.source.join("two"),
			&fixture.destination.join("new"),
			CopyMethod::Streaming,
		);
		if keep_both {
			job.options.conflict_resolution = Some(FileConflictResolution::AutoModifyName);
		}
		let (id, _) = pause(&fixture, job, "new", 0).await;
		restart(&fixture, id).await;

		assert_eq!(names(&fixture.destination), ["new"], "{case}");
		let landed = fixture.destination.join("new");
		assert_eq!(names(&landed), ["a.txt"], "{case}");
		assert_eq!(there(&fixture.source.join("two")), !is_move, "{case}");
	}
}

/// A file edited during the pause, after it was copied, is named: whether the
/// job made its folder or was merging into one already there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_copy_names_a_file_edited_during_the_pause() {
	for (existing, overwrite) in [(false, false), (true, false), (true, true)] {
		let case = format!("existing {existing}, overwrite {overwrite}");
		let fixture = Fixture::new().await;
		let bins = divert(&fixture);
		write(&fixture.source.join("two/a.txt"), "a");
		write(&fixture.source.join("two/sub/b.txt"), "b");
		if existing {
			std::fs::create_dir(fixture.destination.join("two")).unwrap();
		}

		let mut job = copying(
			&fixture.source.join("two"),
			&fixture.destination,
			CopyMethod::Streaming,
		);
		job.options.overwrite = overwrite;
		let (id, _) = pause(&fixture, job, "two/a.txt", 0).await;
		write(&fixture.source.join("two/a.txt"), "edited");

		let job = restart(&fixture, id).await;

		assert_eq!(read(&fixture.destination.join("two/a.txt")), "a", "{case}");
		assert_eq!(read(&fixture.destination.join("two/sub/b.txt")), "b");
		let entry = &job.job_metadata.files[0];
		assert_eq!(entry.status, CopyFileStatus::Failed, "{case}: {entry:?}");
		let error = entry.error.as_deref().unwrap_or_default();
		assert!(error.contains("a.txt"), "{case}: {error}");
		assert!(
			error.contains("it differs from the copy"),
			"{case}: {error}"
		);
		assert_eq!(job.tallies[0].failed, 1, "{case}");
		assert_eq!(trashed(&bins), 0, "{case}");
	}
}

/// What the job copied before a pause is not also counted as skipped, and
/// what was there before it still is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_copy_does_not_skip_what_it_copied() {
	let fixture = Fixture::new().await;
	let _bins = divert(&fixture);
	write(&fixture.source.join("two/a.txt"), "a");
	write(&fixture.source.join("two/same.txt"), "same");
	write(&fixture.source.join("two/sub/b.txt"), "b");
	write(&fixture.destination.join("two/same.txt"), "same");

	let job = copying(
		&fixture.source.join("two"),
		&fixture.destination,
		CopyMethod::Streaming,
	);
	let (id, _) = pause(&fixture, job, "two/a.txt", 0).await;
	let job = restart(&fixture, id).await;

	let tally = &job.tallies[0];
	assert_eq!(
		(tally.copied, tally.skipped, tally.failed),
		(2, 1, 0),
		"{tally:?}"
	);
}

/// A source on another device is listed, so its failure is kept like any
/// other rather than tried again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_move_keeps_a_remote_source_failed() {
	let fixture = Fixture::new().await;
	let _bins = divert(&fixture);
	write(&fixture.source.join("stop.txt"), "stop");
	write(&fixture.source.join("b.txt"), "b");

	let mut job = overwriting(&fixture, &["stop.txt", "b.txt"], CopyMethod::Auto);
	job.sources.paths.insert(
		0,
		SdPath::physical("elsewhere".to_string(), fixture.source.join("far.txt")),
	);
	let (id, saved) = pause(&fixture, job, "stop.txt", 2).await;
	let before = saved.job_metadata.files[0].clone();
	assert_eq!(before.status, CopyFileStatus::Failed, "{before:?}");

	let job = restart(&fixture, id).await;

	let after = &job.job_metadata.files[0];
	assert_eq!(after.status, CopyFileStatus::Failed);
	assert_eq!(after.error, before.error);
	assert_eq!(job.job_metadata.files.len(), 3);
}

/// A move killed after it moved sources and before it saved them knows those
/// the journal proves, and says plainly what it does not know about the rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_killed_before_saving_knows_what_it_moved() {
	let fixture = Fixture::new().await;
	let _bins = divert(&fixture);
	write(&fixture.source.join("a.txt"), "a");
	write(&fixture.source.join("F/in.txt"), "in");
	write(&fixture.source.join("edited.txt"), "edited");
	write(&fixture.source.join("stop.txt"), "stop");
	write(&fixture.source.join("gone.txt"), "gone");
	// `F` is merged, and so journaled item by item.
	std::fs::create_dir(fixture.destination.join("F")).unwrap();

	let sources = ["a.txt", "F", "edited.txt", "stop.txt", "gone.txt"];
	let job = overwriting(&fixture, &sources, CopyMethod::Streaming);
	let (id, mut saved) = pause(&fixture, job, "stop.txt", 4).await;
	for index in 0..3 {
		unsave(&mut saved, index);
	}
	rewrite(&fixture, id, &saved).await;
	// No longer what the journal says was put there.
	write(&fixture.destination.join("edited.txt"), "changed since");
	// Nothing moved this one.
	std::fs::remove_file(fixture.source.join("gone.txt")).unwrap();

	let job = restart(&fixture, id).await;

	let files = &job.job_metadata.files;
	for (index, copied) in [(0, 1), (1, 1)] {
		assert_eq!(
			files[index].status,
			CopyFileStatus::Completed,
			"{:?}",
			files[index]
		);
		let tally = job.tallies.iter().find(|tally| tally.index == index);
		assert_eq!(tally.map(|tally| tally.copied), Some(copied), "{index}");
		assert!(job.completed_indices.contains(&index));
	}
	for index in [2, 4] {
		let entry = &files[index];
		assert_eq!(entry.status, CopyFileStatus::Failed, "{entry:?}");
		let error = entry.error.as_deref().unwrap_or_default();
		assert!(error.contains("nothing shows that this job"), "{error}");
		assert!(!job.completed_indices.contains(&index));
	}
	assert_eq!(read(&fixture.destination.join("a.txt")), "a");
	assert_eq!(read(&fixture.destination.join("F/in.txt")), "in");
}

/// A copy killed after it journaled a file and before it saved it finds its
/// own file when resumed. One that differs by then is still not replaced.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_copy_killed_before_saving_accepts_only_an_identical_file() {
	for changed in [false, true] {
		let fixture = Fixture::new().await;
		let bins = divert(&fixture);
		write(&fixture.source.join("a.txt"), "a");
		write(&fixture.source.join("stop.txt"), "stop");
		write(&fixture.source.join("c.txt"), "c");

		let sources = ["a.txt", "stop.txt", "c.txt"];
		let mut job = overwriting(&fixture, &sources, CopyMethod::Streaming);
		job.options.delete_after_copy = false;
		job.options.move_mode = None;
		let (id, mut saved) = pause(&fixture, job, "stop.txt", 2).await;
		unsave(&mut saved, 0);
		rewrite(&fixture, id, &saved).await;
		if changed {
			write(&fixture.source.join("a.txt"), "edited");
		}

		let job = restart(&fixture, id).await;

		let entry = &job.job_metadata.files[0];
		let expected = if changed {
			CopyFileStatus::Failed
		} else {
			CopyFileStatus::Completed
		};
		assert_eq!(entry.status, expected, "changed {changed}: {entry:?}");
		assert_eq!(job.completed_indices.contains(&0), !changed);
		assert_eq!(read(&fixture.destination.join("a.txt")), "a");
		assert_eq!(trashed(&bins), 0, "changed {changed}");
	}
}
