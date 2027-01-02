//! A move resumed under its own id, as after a restart, replaces nothing it
//! put in place before the pause. Two folders named `F` move into one place
//! with Overwrite.

use std::path::{Path, PathBuf};

use sea_orm::{ActiveModelTrait, ActiveValue::Set};

use super::*;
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
		let row = jobs::ActiveModel {
			id: Set(id.to_string()),
			state: Set(rmp_serde::to_vec(&saved).unwrap()),
			..Default::default()
		};
		let database = fixture.library.jobs().database();
		row.update(database.conn()).await.unwrap();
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
