//! Merges paused through the job manager and resumed as after a restart: the
//! library is closed and opened again. Whatever would be trashed goes to a
//! temporary folder.

use std::{
	collections::BTreeMap,
	path::{Path, PathBuf},
	sync::Arc,
	time::Duration,
};

use sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait};

use super::{
	job::{hold, Cursor, Resume},
	FileMergeInput, FolderMergeJob, MergeConflictPolicy, MergeOutcome, MergeOutput, MergeResult,
};
use crate::{
	domain::{SdPath, SdPathBatch},
	infra::job::{database::checkpoint, handle::JobHandle, output::JobOutput, types::JobId},
	library::Library,
	ops::files::{copy::when_placing, fixture::Fixture, plan::ConflictKind, trash::diverted},
};

async fn soon<T>(what: impl std::future::Future<Output = T>) -> T {
	tokio::time::timeout(Duration::from_secs(60), what)
		.await
		.expect("in time")
}

fn write(path: &Path, bytes: &str) {
	std::fs::create_dir_all(path.parent().unwrap()).unwrap();
	std::fs::write(path, bytes).unwrap();
}

fn read(path: &Path) -> String {
	std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Every file beneath `folder` and what it holds.
fn files(folder: &Path) -> BTreeMap<String, String> {
	let mut found = BTreeMap::new();
	let mut stack = vec![folder.to_path_buf()];
	while let Some(at) = stack.pop() {
		for entry in std::fs::read_dir(at).unwrap() {
			let path = entry.unwrap().path();
			if path.is_dir() {
				stack.push(path);
			} else {
				let name = path.strip_prefix(folder).unwrap().display().to_string();
				found.insert(name.replace('\\', "/"), read(&path));
			}
		}
	}
	found
}

fn tree(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
	entries
		.iter()
		.map(|(name, bytes)| (name.to_string(), bytes.to_string()))
		.collect()
}

fn set_modified(path: &Path, seconds: u64) {
	let file = std::fs::File::options().write(true).open(path).unwrap();
	let at = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds);
	file.set_modified(at).unwrap();
}

/// More files than a checkpoint takes: `f00` on, each holding its name.
fn numbered_files(count: usize) -> Vec<String> {
	(0..count).map(|n| format!("f{n:02}.txt")).collect()
}

/// A merge of folders in the fixture, paused and resumed.
struct Merge {
	fixture: Fixture,
	library: Arc<Library>,
	bins: Vec<tempfile::TempDir>,
	id: Option<JobId>,
}

/// A run held before an entry.
struct Held {
	handle: JobHandle,
	release: tokio::sync::oneshot::Sender<()>,
}

impl Merge {
	async fn new() -> Self {
		let fixture = Fixture::new().await;
		let root = fixture.source.parent().unwrap();
		// On macOS the fixture and a resumed job can each spell a folder with
		// or without the data volume's mount, so both are diverted.
		let plain = match root.strip_prefix("/System/Volumes/Data") {
			Ok(rest) => Path::new("/").join(rest),
			Err(_) => root.to_path_buf(),
		};
		let mut bins = vec![diverted::under(&plain)];
		let data = PathBuf::from(format!("/System/Volumes/Data{}", plain.display()));
		if cfg!(target_os = "macos") && data.exists() {
			bins.push(diverted::under(&data));
		}
		let library = fixture.library.clone();
		Self {
			fixture,
			library,
			bins,
			id: None,
		}
	}

	fn source(&self, name: &str) -> PathBuf {
		self.fixture.source.join(name)
	}

	fn destination(&self) -> &Path {
		&self.fixture.destination
	}

	fn trashed(&self) -> usize {
		self.bins
			.iter()
			.map(|bin| std::fs::read_dir(bin.path()).unwrap().count())
			.sum()
	}

	fn job(&self, sources: &[&str]) -> FolderMergeJob {
		// Not `SdPath::local`: other tests in this process change the
		// device's slug.
		let here = |path: &Path| SdPath::physical("local".to_string(), path);
		FolderMergeJob::new(FileMergeInput {
			sources: SdPathBatch::new(
				sources
					.iter()
					.map(|source| here(&self.source(source)))
					.collect(),
			),
			destination: here(self.destination()),
			on_conflict: MergeConflictPolicy::Skip,
			consume_sources: false,
			remove_extras: false,
		})
	}

	/// Dispatch `job` and pause it when it comes to `at`.
	async fn pause_at(&mut self, job: FolderMergeJob, at: &Path) {
		let (reached, _release) = hold::at(at);
		let handle = soon(self.library.jobs().dispatch(job)).await.unwrap();
		self.id = Some(handle.id());
		soon(reached).await.expect("reached");
		self.stop(&handle).await;
	}

	/// Pause through the job manager and wait for the run to end: the pause
	/// answers as soon as the job has taken it.
	async fn stop(&self, handle: &JobHandle) {
		soon(self.library.jobs().pause_job(handle.id()))
			.await
			.expect("paused");
		soon(async {
			while handle.output.lock().await.is_none() {
				tokio::task::yield_now().await;
			}
		})
		.await;
	}

	/// Close the library, change what should change while it is closed, and
	/// open it again, holding the resumed run at `at`.
	async fn restart(&mut self, at: &Path, meanwhile: impl FnOnce()) -> Held {
		let (id, path) = (self.library.id(), self.library.path().to_path_buf());
		let core = &self.fixture.core;
		soon(core.libraries.close_library(id)).await.unwrap();
		meanwhile();
		let (reached, release) = hold::at(at);
		self.library = soon(core.libraries.open_library(&path, core.context.clone()))
			.await
			.unwrap();
		soon(reached).await.expect("resumed");
		let handle = self.library.jobs().get_job(self.id.unwrap()).await;
		Held {
			handle: handle.expect("running"),
			release,
		}
	}

	async fn pause(&self, held: Held) {
		self.stop(&held.handle).await;
	}

	/// The merge's output, or the reason it failed.
	async fn finish(&self, held: Held) -> Result<MergeOutput, String> {
		held.release.send(()).unwrap();
		match soon(held.handle.wait()).await {
			Ok(JobOutput::Custom(value)) => {
				Ok(serde_json::from_value(value).expect("merge output"))
			}
			Ok(other) => panic!("not a merge output: {other:?}"),
			// The reason is saved after the job ends, with nothing to wait on.
			Err(_) => {
				soon(async {
					loop {
						let row = self.library.jobs().database().get_job(held.handle.id());
						let row = row.await.expect("database").expect("job row");
						if let Some(error) = row.error_message {
							break Err(error);
						}
						tokio::task::yield_now().await;
					}
				})
				.await
			}
		}
	}

	/// Put `saved` in place of the checkpoint, or take it away.
	async fn set_checkpoint(&self, saved: Option<Resume>) {
		let db = self.library.jobs().database();
		let id = self.id.unwrap().to_string();
		checkpoint::Entity::delete_by_id(id.clone())
			.exec(db.conn())
			.await
			.unwrap();
		if let Some(saved) = saved {
			checkpoint::ActiveModel {
				job_id: Set(id),
				checkpoint_data: Set(rmp_serde::to_vec(&saved).unwrap()),
				created_at: Set(chrono::Utc::now()),
			}
			.insert(db.conn())
			.await
			.unwrap();
		}
	}
}

/// Each leaf has one outcome.
fn assert_once(output: &MergeOutput) {
	let mut seen = std::collections::HashSet::new();
	for outcome in &output.outcomes {
		assert!(
			seen.insert((outcome.source, &outcome.path)),
			"twice: {outcome:?}"
		);
	}
}

/// A merge that consumes, paused twice past a checkpoint: everything is
/// merged once and the counts are those of one run.
#[tokio::test]
async fn a_resumed_consuming_merge_merges_everything_left() {
	let mut merge = Merge::new().await;
	let from = merge.source("into");
	// Walked first, so its folder is pruned before the first pause.
	write(&from.join("a/one.txt"), "one");
	// Left at the source by the policy.
	write(&from.join("b.txt"), "ours");
	write(&merge.destination().join("b.txt"), "theirs");
	let names = numbered_files(75);
	for name in &names {
		write(&from.join(name), name);
	}
	let mut job = merge.job(&["into"]);
	job.input.consume_sources = true;

	merge.pause_at(job, &from.join(&names[68])).await;
	let held = merge.restart(&from.join(&names[70]), || {}).await;
	merge.pause(held).await;
	let held = merge.restart(&from.join(&names[72]), || {}).await;
	let output = merge.finish(held).await.expect("completed");

	let mut expected = tree(&[("a/one.txt", "one"), ("b.txt", "theirs")]);
	expected.extend(names.iter().map(|name| (name.clone(), name.clone())));
	assert_eq!(files(merge.destination()), expected);
	assert_eq!(files(&from), tree(&[("b.txt", "ours")]));
	assert_once(&output);
	assert_eq!(
		(output.copied, output.consumed, output.skipped_policy),
		(76, 76, 1)
	);
	assert_eq!(
		(
			output.created_directories,
			output.pruned_directories,
			output.failed
		),
		(1, 1, 0)
	);
	let bytes: usize = 3 + names.iter().map(String::len).sum::<usize>();
	assert_eq!(output.bytes, bytes as u64);
}

/// Under Keep both the 64th leaf, which the checkpoint ends on, is written to
/// a numbered name.
#[tokio::test]
async fn a_resumed_keep_both_merge_makes_no_second_copies() {
	for consume in [false, true] {
		let mut merge = Merge::new().await;
		let from = merge.source("into");
		let names = numbered_files(70);
		let mut expected = BTreeMap::new();
		for name in &names {
			write(&from.join(name), name);
			expected.insert(name.clone(), name.clone());
		}
		for n in [63, 65, 69] {
			write(&merge.destination().join(&names[n]), "theirs");
			expected.insert(names[n].clone(), "theirs".to_string());
			expected.insert(format!("f{n} (1).txt"), names[n].clone());
		}
		let mut job = merge.job(&["into"]);
		job.input.on_conflict = MergeConflictPolicy::KeepBoth;
		job.input.consume_sources = consume;

		merge.pause_at(job, &from.join(&names[67])).await;
		let held = merge.restart(&from.join(&names[68]), || {}).await;
		// The consumed leaf is gone, so the merge is past it by now.
		let output = merge.finish(held).await.expect("completed");

		assert_eq!(files(merge.destination()), expected, "consume: {consume}");
		assert_eq!(files(&from).len(), if consume { 0 } else { 70 });
		assert_once(&output);
		assert_eq!((output.copied, output.failed), (70, 0), "{consume}");
		assert_eq!(output.consumed, if consume { 70 } else { 0 });
	}
}

/// A checkpoint behind what was done, as a crash or a build that did not save
/// on a pause leaves it, including one that ends on a numbered name.
#[tokio::test]
async fn a_keep_both_merge_resumed_from_an_old_checkpoint_makes_no_second_copies() {
	for (consume, numbered) in [(false, false), (true, false), (false, true), (true, true)] {
		let mut merge = Merge::new().await;
		let from = merge.source("into");
		for name in ["a.txt", "b.txt", "c.txt"] {
			write(&from.join(name), name);
		}
		for name in ["a.txt", "b.txt"] {
			write(&merge.destination().join(name), "theirs");
		}
		let mut job = merge.job(&["into"]);
		job.input.on_conflict = MergeConflictPolicy::KeepBoth;
		job.input.consume_sources = consume;

		merge.pause_at(job, &from.join("c.txt")).await;
		let outcome = MergeOutcome {
			source: 0,
			path: "a (1).txt".to_string(),
			result: MergeResult::Copied { bytes: 5 },
			planned: None,
			diverged: false,
			copy_kept: false,
		};
		merge
			.set_checkpoint(Some(Resume {
				cursor: numbered.then(|| Cursor {
					source: 0,
					path: outcome.path.clone(),
				}),
				outcomes: numbered.then(|| outcome.clone()).into_iter().collect(),
			}))
			.await;
		let held = merge.restart(&from.join("c.txt"), || {}).await;
		let output = merge.finish(held).await.expect("completed");

		let case = format!("consume: {consume}, numbered: {numbered}");
		assert_eq!(
			files(merge.destination()),
			tree(&[
				("a (1).txt", "a.txt"),
				("a.txt", "theirs"),
				("b (1).txt", "b.txt"),
				("b.txt", "theirs"),
				("c.txt", "c.txt"),
			]),
			"{case}"
		);
		assert_eq!(files(&from).len(), if consume { 0 } else { 3 }, "{case}");
		assert_eq!(output.failed, 0, "{case}");
	}
}

/// Two sources hold different files of one name, and the merge is paused
/// between them: what the first put there is not replaced by the second. Files
/// that were there before the merge still are.
async fn placed_before_the_pause_stays(policy: MergeConflictPolicy) {
	// A copy may be dated when it was made, so the second source's files are
	// dated after any test run.
	const NEWEST: u64 = 2_000_000_000;
	// The second pair is one file where the volume ignores case, the third
	// where it ignores the Unicode form.
	let names = [
		("a.txt", "a.txt"),
		("Case.txt", "case.txt"),
		("\u{e9}.txt", "e\u{301}.txt"),
		("replaced.txt", "replaced.txt"),
	];
	for consume in [true, false] {
		let case = format!("{policy:?}, consume: {consume}");
		let mut merge = Merge::new().await;
		let (first, second) = (merge.source("first"), merge.source("second"));
		let destination = merge.destination().to_path_buf();
		let put = |path: PathBuf, bytes: &str, age: u64| {
			write(&path, bytes);
			set_modified(&path, age);
		};
		put(destination.join("replaced.txt"), "there before", 0);
		put(destination.join("sub/theirs.txt"), "there before", 0);
		put(first.join("sub/ours.txt"), "ours", 1);
		put(second.join("sub/theirs.txt"), "second", NEWEST);
		for (one, other) in names {
			put(first.join(one), "first", 1);
			put(second.join(other), "the second", NEWEST);
		}
		let mut job = merge.job(&["first", "second"]);
		job.input.on_conflict = policy;
		job.input.consume_sources = consume;

		merge.pause_at(job, &second.join("a.txt")).await;
		let clashing: Vec<&str> = (names.iter().map(|(_, other)| *other))
			.filter(|other| destination.join(other).exists())
			.collect();
		let held = merge.restart(&second.join("a.txt"), || {}).await;
		let output = merge.finish(held).await.expect("completed");

		for (one, other) in names {
			assert_eq!(read(&destination.join(one)), "first", "{case}: {one}");
			let clashes = clashing.contains(&other);
			if !clashes {
				assert_eq!(read(&destination.join(other)), "the second", "{case}");
			}
			let left = second.join(other).exists();
			assert_eq!(left, clashes || !consume, "{case}: {other}");
		}
		assert_eq!(read(&destination.join("sub/theirs.txt")), "second");
		// Only the two files that were there before the merge.
		assert_eq!(merge.trashed(), 2, "{case}");
		let refused = (output.outcomes.iter())
			.filter(|outcome| {
				outcome.source == 1
					&& outcome.result
						== MergeResult::Conflict {
							kind: ConflictKind::Sources,
						}
			})
			.count();
		assert_eq!(refused, clashing.len(), "{case}");
		assert_eq!((output.replaced, output.failed), (2, 0), "{case}");
		assert_once(&output);
	}
}

#[tokio::test]
async fn a_resumed_overwrite_does_not_replace_what_it_placed_before_the_pause() {
	placed_before_the_pause_stays(MergeConflictPolicy::Overwrite).await;
}

#[tokio::test]
async fn a_resumed_keep_newer_does_not_replace_what_it_placed_before_the_pause() {
	placed_before_the_pause_stays(MergeConflictPolicy::KeepNewer).await;
}

/// A numbered copy fails, and the source has an item of its own by that
/// number, which the resumed merge still takes.
async fn failed_numbered_copy_stands_for_no_other(inside: &str) {
	for consume in [true, false] {
		let case = format!("{inside}, consume: {consume}");
		let mut merge = Merge::new().await;
		let from = merge.source("into");
		write(&from.join("a"), "ours");
		write(&from.join(inside), "its own");
		write(&merge.destination().join("a"), "theirs");
		let mut job = merge.job(&["into"]);
		job.input.on_conflict = MergeConflictPolicy::KeepBoth;
		job.input.consume_sources = consume;

		// Whichever is about to be renamed into place is gone by then: the
		// file itself when it is moved, its partial copy when it is not.
		let (leaf, aside) = (from.join("a"), merge.fixture.other.join("a"));
		let (gone, kept) = (leaf.clone(), aside.clone());
		when_placing(&merge.destination().join("a (1)"), move |at| {
			std::fs::rename(gone, kept).unwrap();
			for entry in std::fs::read_dir(at.parent().unwrap()).unwrap() {
				let path = entry.unwrap().path();
				if path.extension().is_some_and(|end| end == "sdpart") {
					std::fs::remove_file(path).unwrap();
				}
			}
		});
		merge.pause_at(job, &from.join("a (1)")).await;
		std::fs::rename(aside, leaf).expect("the copy failed");
		assert_eq!(files(merge.destination()), tree(&[("a", "theirs")]));
		let held = merge.restart(&from.join("a (1)"), || {}).await;
		let output = merge.finish(held).await.expect("completed");

		assert_eq!(
			files(merge.destination()),
			tree(&[("a", "theirs"), (inside, "its own")]),
			"{case}"
		);
		let left = match consume {
			true => tree(&[("a", "ours")]),
			false => tree(&[("a", "ours"), (inside, "its own")]),
		};
		assert_eq!(files(&from), left, "{case}");
		assert_once(&output);
		assert_eq!((output.copied, output.failed), (1, 1), "{case}");
		let failed = (output.outcomes.iter())
			.find(|outcome| matches!(outcome.result, MergeResult::Failed { .. }));
		assert_eq!(failed.expect("failed").path, "a", "{case}");
	}
}

#[tokio::test]
async fn a_failed_numbered_copy_does_not_stand_for_another_file() {
	failed_numbered_copy_stands_for_no_other("a (1)").await;
}

#[tokio::test]
async fn a_failed_numbered_copy_does_not_stand_for_a_folder() {
	failed_numbered_copy_stands_for_no_other("a (1)/in.txt").await;
}

/// The leaf a copy stopped after is removed while it is paused.
#[tokio::test]
async fn a_resumed_copy_does_not_need_the_leaf_it_stopped_after() {
	let mut merge = Merge::new().await;
	let from = merge.source("into");
	for name in ["a.txt", "b.txt", "c.txt"] {
		write(&from.join(name), name);
	}

	merge
		.pause_at(merge.job(&["into"]), &from.join("c.txt"))
		.await;
	let gone = from.join("b.txt");
	let held = merge
		.restart(&from.join("c.txt"), || std::fs::remove_file(gone).unwrap())
		.await;
	let output = merge.finish(held).await.expect("completed");

	assert_eq!(read(&merge.destination().join("c.txt")), "c.txt");
	assert_once(&output);
	assert_eq!(output.copied, 3);
}

/// A mirror paused before `at`, changed while closed, and resumed.
async fn resumed_mirror(
	merge: &mut Merge,
	sources: &[&str],
	at: PathBuf,
	resumed_at: PathBuf,
	meanwhile: impl FnOnce(),
) -> MergeOutput {
	write(&merge.destination().join("extra.txt"), "extra");
	let mut job = merge.job(sources);
	job.input.remove_extras = true;
	merge.pause_at(job, &at).await;
	let held = merge.restart(&resumed_at, meanwhile).await;
	let output = merge.finish(held).await.expect("completed");
	assert_eq!(merge.trashed(), 0);
	assert_eq!(output.removed_extras, 0);
	assert_eq!(read(&merge.destination().join("extra.txt")), "extra");
	output
}

#[tokio::test]
async fn a_resumed_mirror_keeps_what_an_emptied_first_source_held() {
	let mut merge = Merge::new().await;
	let (first, second) = (merge.source("first"), merge.source("second"));
	write(&first.join("a.txt"), "a");
	write(&second.join("b.txt"), "b");
	write(&second.join("c.txt"), "c");
	let aside = merge.fixture.other.join("a.txt");
	let gone = first.join("a.txt");

	resumed_mirror(
		&mut merge,
		&["first", "second"],
		second.join("c.txt"),
		second.join("b.txt"),
		|| std::fs::rename(gone, aside).unwrap(),
	)
	.await;

	assert_eq!(read(&merge.destination().join("a.txt")), "a");
}

/// As when a drive mounted inside a source goes and leaves its mount point.
#[tokio::test]
async fn a_resumed_mirror_keeps_what_an_emptied_folder_held() {
	let mut merge = Merge::new().await;
	let from = merge.source("into");
	write(&from.join("drive/x.txt"), "x");
	write(&from.join("z.txt"), "z");
	let aside = merge.fixture.other.join("x.txt");
	let gone = from.join("drive/x.txt");

	resumed_mirror(
		&mut merge,
		&["into"],
		from.join("z.txt"),
		from.join("z.txt"),
		|| std::fs::rename(gone, aside).unwrap(),
	)
	.await;

	assert_eq!(read(&merge.destination().join("drive/x.txt")), "x");
}

/// Paused before the first periodic checkpoint. A build that wrote none there
/// left only the journal.
#[tokio::test]
async fn a_mirror_resumed_before_its_first_checkpoint_keeps_extras() {
	for older_build in [false, true] {
		let mut merge = Merge::new().await;
		let from = merge.source("into");
		write(&from.join("a.txt"), "a");
		write(&from.join("b.txt"), "b");
		write(&merge.destination().join("extra.txt"), "extra");
		let mut job = merge.job(&["into"]);
		job.input.remove_extras = true;

		merge.pause_at(job, &from.join("b.txt")).await;
		if older_build {
			merge.set_checkpoint(None).await;
		}
		let (gone, aside) = (from.clone(), merge.fixture.other.join("aside"));
		let held = merge
			.restart(&from.join("new.txt"), || {
				std::fs::rename(&gone, aside).unwrap();
				write(&gone.join("new.txt"), "new");
			})
			.await;
		let output = merge.finish(held).await.expect("completed");

		assert_eq!(merge.trashed(), 0, "older build: {older_build}");
		assert_eq!(output.removed_extras, 0);
		assert_eq!(read(&merge.destination().join("a.txt")), "a");
		assert_eq!(read(&merge.destination().join("extra.txt")), "extra");
	}
}

/// Paused between two removals: the one already made is still counted.
#[tokio::test]
async fn a_mirror_paused_while_removing_extras_removes_no_more() {
	let mut merge = Merge::new().await;
	let from = merge.source("into");
	write(&from.join("a.txt"), "a");
	write(&merge.destination().join("extra.txt"), "extra");
	// A folder's files are listed after those above it.
	write(&merge.destination().join("old/deeper.txt"), "deeper");
	let mut job = merge.job(&["into"]);
	job.input.remove_extras = true;

	let next = merge.destination().join("old/deeper.txt");
	merge.pause_at(job, &next).await;
	assert_eq!(merge.trashed(), 1);
	let late = from.join("late.txt");
	let held = merge.restart(&late, || write(&late, "late")).await;
	// Listed but gone when its turn comes, so it fails.
	std::fs::remove_file(&late).unwrap();
	let output = merge.finish(held).await.expect("completed");

	assert_eq!(merge.trashed(), 1);
	assert_eq!(output.removed_extras, 1);
	assert_eq!(read(&next), "deeper");
	assert_eq!((output.copied, output.failed), (1, 1));
	let result = &output.outcomes.last().expect("late.txt").result;
	assert!(
		matches!(result, MergeResult::Failed { error } if error.contains("no more extras were removed")),
		"{result:?}"
	);
}

#[tokio::test]
async fn a_resumed_merge_that_cannot_start_does_not_say_nothing_was_merged() {
	let mut merge = Merge::new().await;
	let (first, second) = (merge.source("first"), merge.source("second"));
	write(&first.join("a.txt"), "a");
	write(&second.join("b.txt"), "b");
	let job = merge.job(&["first", "second"]);

	merge.pause_at(job, &second.join("b.txt")).await;
	let (id, path) = (merge.library.id(), merge.library.path().to_path_buf());
	let core = &merge.fixture.core;
	soon(core.libraries.close_library(id)).await.unwrap();
	std::fs::remove_dir_all(&second).unwrap();
	std::fs::write(&second, "not a folder now").unwrap();
	merge.library = soon(core.libraries.open_library(&path, core.context.clone()))
		.await
		.unwrap();

	// It fails before it comes to any entry there would be to hold it at.
	let error = soon(async {
		loop {
			let row = merge.library.jobs().database().get_job(merge.id.unwrap());
			if let Some(error) = row.await.unwrap().unwrap().error_message {
				break error;
			}
			tokio::task::yield_now().await;
		}
	})
	.await;
	assert!(error.contains("nothing more was merged"), "{error}");
}
