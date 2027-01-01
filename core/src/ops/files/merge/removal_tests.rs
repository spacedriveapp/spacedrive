//! What a merge refuses, and what it checks again before removing anything.
//! Folders are swapped from the existing test hooks, and whatever would be
//! trashed goes to a temporary folder.

use std::{path::Path, time::Duration};

use super::{FileMergeInput, FolderMergeJob, MergeConflictPolicy, MergeOutput, MergeResult};
use crate::{
	domain::{SdPath, SdPathBatch},
	infra::job::output::JobOutput,
	ops::files::{fixture::Fixture, trash::diverted},
};

/// Not `SdPath::local`: other tests in this process change the device's slug.
fn here(path: &Path) -> SdPath {
	SdPath::physical("local".to_string(), path)
}

fn input(sources: &[&Path], destination: &Path) -> FileMergeInput {
	FileMergeInput {
		sources: SdPathBatch::new(sources.iter().map(|source| here(source)).collect()),
		destination: here(destination),
		on_conflict: MergeConflictPolicy::Skip,
		consume_sources: false,
		remove_extras: false,
	}
}

/// The merge's output, or the reason it failed. Dispatched directly, past
/// the checks the action makes.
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

fn write(path: &Path, bytes: &str) {
	std::fs::create_dir_all(path.parent().unwrap()).unwrap();
	std::fs::write(path, bytes).unwrap();
}

fn read(path: &Path) -> String {
	std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Everything trashed from the fixture's folders lands here.
fn bin(fixture: &Fixture) -> tempfile::TempDir {
	diverted::under(fixture.source.parent().unwrap())
}

fn trashed(bin: &tempfile::TempDir) -> usize {
	std::fs::read_dir(bin.path()).unwrap().count()
}

#[tokio::test]
async fn a_source_the_job_cannot_take_refuses_the_whole_merge() {
	let fixture = Fixture::new().await;
	let bin = bin(&fixture);
	let local = fixture.source.join("local");
	let file = fixture.source.join("file");
	write(&local.join("new.txt"), "new");
	write(&file, "not a folder");
	write(&fixture.destination.join("only.txt"), "only copy");
	let elsewhere = SdPath::physical("elsewhere".to_string(), &fixture.other);

	for remove_extras in [true, false] {
		for (sources, why) in [
			(vec![elsewhere.clone()], "not on this device"),
			(vec![here(&local), elsewhere.clone()], "not on this device"),
			(vec![here(&local), here(&file)], "not a folder"),
			(vec![], "At least one source"),
		] {
			let mut input = input(&[], &fixture.destination);
			input.sources.paths = sources;
			input.remove_extras = remove_extras;
			let ended = merge(&fixture, input).await;

			assert_eq!(trashed(&bin), 0, "{why}");
			assert_eq!(read(&fixture.destination.join("only.txt")), "only copy");
			assert!(!fixture.destination.join("new.txt").exists(), "{why}");
			let error = ended.expect_err("refused");
			assert!(error.contains(why), "{error}");
		}
	}
}

#[cfg(unix)]
mod swapped {
	use std::path::PathBuf;

	use super::*;
	use crate::ops::files::copy::{assert_unlink_hook_ran, when_placing, when_unlinking};

	/// Move `folder` aside and put a link to `target` at its name.
	fn swap(folder: &Path, target: &Path) {
		let mut aside = folder.as_os_str().to_owned();
		aside.push(".aside");
		std::fs::rename(folder, PathBuf::from(aside)).unwrap();
		std::os::unix::fs::symlink(target, folder).unwrap();
	}

	fn set_modified(path: &Path, at: std::time::SystemTime) {
		let file = std::fs::File::options().write(true).open(path).unwrap();
		file.set_modified(at).unwrap();
	}

	/// A consuming merge of `src/into` into `dst`, each with `sub/a.txt`.
	struct Pair {
		fixture: Fixture,
		from: PathBuf,
		to: PathBuf,
		bin: tempfile::TempDir,
	}

	impl Pair {
		async fn new(source: &str, destination: Option<&str>) -> Self {
			let fixture = Fixture::new().await;
			let bin = bin(&fixture);
			let from = fixture.source.join("into/sub/a.txt");
			let to = fixture.destination.join("sub/a.txt");
			write(&from, source);
			std::fs::create_dir_all(to.parent().unwrap()).unwrap();
			if let Some(bytes) = destination {
				write(&to, bytes);
			}
			Self {
				fixture,
				from,
				to,
				bin,
			}
		}

		/// The destination's folder becomes a link to the source's.
		fn swap_back(&self) -> impl FnOnce() + Send + 'static {
			let folder = self.to.parent().unwrap().to_path_buf();
			let target = self.from.parent().unwrap().to_path_buf();
			move || swap(&folder, &target)
		}

		async fn run(&self, policy: MergeConflictPolicy) -> MergeOutput {
			let into = self.fixture.source.join("into");
			let mut input = input(&[&into], &self.fixture.destination);
			input.on_conflict = policy;
			input.consume_sources = true;
			merge(&self.fixture, input).await.expect("completed")
		}

		/// The source file stayed, and the job says so.
		fn assert_kept(&self, output: &MergeOutput, bytes: &str, why: &str) {
			assert_eq!(read(&self.from), bytes);
			assert_eq!(trashed(&self.bin), 0);
			let leaf = output.outcomes.iter().find(|leaf| leaf.path == "sub/a.txt");
			let result = &leaf.expect("a.txt").result;
			assert!(
				matches!(result, MergeResult::Failed { error } if error.contains(why)),
				"{result:?}"
			);
			assert_eq!(
				(output.failed, output.consumed, output.copied),
				(1, 0, 0),
				"{result:?}"
			);
		}
	}

	/// Both files are read through the source once the folder is a link, so
	/// they agree. With one modification time, only asking what the two paths
	/// name tells that the duplicate is the source itself.
	#[tokio::test]
	async fn a_folder_swapped_during_hashing_does_not_remove_the_source() {
		let pair = Pair::new("new!", Some("old!")).await;
		let at = std::fs::metadata(&pair.from).unwrap().modified().unwrap();
		set_modified(&pair.to, at);
		let swap_back = pair.swap_back();
		when_placing(&pair.from, move |_| swap_back());

		let output = pair.run(MergeConflictPolicy::Skip).await;

		assert!(pair.to.parent().unwrap().is_symlink(), "never swapped");
		pair.assert_kept(&output, "new!", "now the file at the destination");
	}

	#[tokio::test]
	async fn a_folder_swapped_before_a_replacement_does_not_trash_the_source() {
		let pair = Pair::new("new", Some("older")).await;
		let swap_back = pair.swap_back();
		when_unlinking(&pair.to, move |_| {
			swap_back();
			Ok(())
		});

		let output = pair.run(MergeConflictPolicy::Overwrite).await;

		assert_unlink_hook_ran(&pair.to);
		pair.assert_kept(&output, "new", "into itself");
	}

	/// The duplicate changes after the comparison and keeps its size.
	#[tokio::test]
	async fn a_duplicate_that_changed_since_it_was_compared_keeps_the_source() {
		let pair = Pair::new("same", Some("same")).await;
		let to = pair.to.clone();
		when_unlinking(&pair.from, move |_| {
			std::fs::write(&to, "else").unwrap();
			set_modified(&to, std::time::UNIX_EPOCH);
			Ok(())
		});

		let output = pair.run(MergeConflictPolicy::Skip).await;

		assert_unlink_hook_ran(&pair.from);
		pair.assert_kept(&output, "same", "changed after the two were compared");
	}

	/// The folder is a link by the time the file is renamed into it, so the
	/// new name is the old one.
	#[tokio::test]
	async fn a_folder_swapped_before_a_rename_is_not_counted_as_copied() {
		for policy in [MergeConflictPolicy::Skip, MergeConflictPolicy::Overwrite] {
			let pair = Pair::new("only", None).await;
			let swap_back = pair.swap_back();
			when_placing(&pair.to, move |_| swap_back());

			let output = pair.run(policy).await;

			assert!(pair.to.parent().unwrap().is_symlink(), "never swapped");
			pair.assert_kept(&output, "only", "into itself");
		}
	}

	/// A mirror of `src/into` into `dst`, which holds two extras.
	struct Mirrored {
		fixture: Fixture,
		into: PathBuf,
		bin: tempfile::TempDir,
	}

	impl Mirrored {
		async fn new() -> Self {
			let fixture = Fixture::new().await;
			let bin = bin(&fixture);
			let into = fixture.source.join("into");
			write(&into.join("precious.txt"), "precious");
			write(&fixture.destination.join("extra.txt"), "extra");
			write(&fixture.destination.join("old/precious.txt"), "older");
			Self { fixture, into, bin }
		}

		async fn run(&self) -> Result<MergeOutput, String> {
			let mut input = input(&[&self.into], &self.fixture.destination);
			input.remove_extras = true;
			merge(&self.fixture, input).await
		}
	}

	#[tokio::test]
	async fn a_destination_swapped_before_the_sweep_removes_nothing() {
		let mirrored = Mirrored::new().await;
		let destination = mirrored.fixture.destination.clone();
		let (folder, target) = (destination.clone(), mirrored.fixture.source.clone());
		when_unlinking(&destination, move |_| {
			swap(&folder, &target);
			Ok(())
		});

		let ended = mirrored.run().await;

		assert_unlink_hook_ran(&destination);
		assert_eq!(trashed(&mirrored.bin), 0);
		assert_eq!(read(&mirrored.into.join("precious.txt")), "precious");
		let error = ended.expect_err("stopped");
		assert!(error.contains("nothing was removed"), "{error}");
	}

	/// The folder listed as `dst/old` leads into the source by the time its
	/// file is removed.
	#[tokio::test]
	async fn a_folder_swapped_during_the_sweep_does_not_trash_a_source_file() {
		let mirrored = Mirrored::new().await;
		let extra = mirrored.fixture.destination.join("old/precious.txt");
		let (folder, target) = (
			mirrored.fixture.destination.join("old"),
			mirrored.into.clone(),
		);
		when_unlinking(&extra, move |_| {
			swap(&folder, &target);
			Ok(())
		});

		let ended = mirrored.run().await;

		assert_unlink_hook_ran(&extra);
		assert_eq!(read(&mirrored.into.join("precious.txt")), "precious");
		let error = ended.expect_err("stopped");
		assert!(error.contains("not the folder that was listed"), "{error}");
	}

	#[tokio::test]
	async fn a_source_that_cannot_be_checked_stops_the_sweep() {
		let mirrored = Mirrored::new().await;
		let extra = mirrored.fixture.destination.join("extra.txt");
		let (source, aside) = (mirrored.into.clone(), mirrored.fixture.other.join("aside"));
		when_unlinking(&extra, move |_| {
			std::fs::rename(source, aside).unwrap();
			Ok(())
		});

		let ended = mirrored.run().await;

		assert_unlink_hook_ran(&extra);
		assert_eq!(read(&extra), "extra");
		let error = ended.expect_err("stopped");
		assert!(error.contains("could not check"), "{error}");
	}

	/// A stat that fails for another reason than a missing name does not
	/// make the destination's file an extra.
	#[tokio::test]
	async fn a_source_entry_that_cannot_be_read_during_the_sweep_is_not_absent() {
		use std::os::unix::fs::PermissionsExt;

		let mirrored = Mirrored::new().await;
		write(&mirrored.into.join("sub/kept.txt"), "kept");
		let closed = mirrored.into.join("sub");
		let folder = closed.clone();
		let destination = mirrored.fixture.destination.clone();
		when_unlinking(&destination, move |_| {
			std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000))
		});

		let ended = mirrored.run().await;

		let readable = std::fs::metadata(closed.join("kept.txt")).is_ok();
		std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
		assert_unlink_hook_ran(&destination);
		if readable {
			eprintln!("SKIPPED: this user can read everything");
			return;
		}
		assert_eq!(read(&destination.join("sub/kept.txt")), "kept");
		let error = ended.expect_err("stopped");
		assert!(error.contains("could not check"), "{error}");
	}
}
