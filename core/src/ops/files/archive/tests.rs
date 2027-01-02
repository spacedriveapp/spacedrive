//! An archive round trip in both formats, with a folder collision, a path
//! escape refused, and an extract resumed at its entry.

use std::{
	path::{Path, PathBuf},
	sync::{
		atomic::{AtomicBool, Ordering},
		Arc, Mutex,
	},
	time::{Duration, Instant},
};

use sd_store::file::FileKind;
use tokio::sync::mpsc::UnboundedReceiver;

use super::{
	input::{ArchiveFormat, FileArchiveInput, FileExtractInput},
	job::{ArchiveJob, ExtractJob},
	preflight::{ESCAPE, EXISTS},
	FileArchiveAction, FileExtractAction,
};
use crate::{
	domain::SdPath,
	infra::{
		action::preflight::{PreviewableAction, ValidatedAction},
		job::{
			journal::Effect,
			manager::JobManager,
			output::JobOutput,
			resume_tests::expect_interrupt,
			types::{JobId, JobStatus},
		},
	},
	ops::files::{
		fixture::{Fixture, T},
		merge::MergeConflictPolicy,
		plan::{ChangeKind, ConflictKind, PlanBasis},
		trash::diverted,
	},
	volume::spelling::index_spelling,
};

const BOUND: Duration = Duration::from_secs(120);

type CheckpointHook = Box<dyn FnOnce(JobId) + Send>;
type EntryHook = Box<dyn FnOnce(&AtomicBool) + Send>;

static CHECKPOINT_HOOKS: Mutex<Vec<(PathBuf, CheckpointHook)>> = Mutex::new(Vec::new());
static ENTRY_HOOKS: Mutex<Vec<(PathBuf, EntryHook)>> = Mutex::new(Vec::new());

/// A resumed job's paths come back from its saved state in the index's
/// spelling, so the spelling does not count.
fn take_hook<H>(hooks: &Mutex<Vec<(PathBuf, H)>>, path: &Path) -> Option<H> {
	let mut hooks = hooks.lock().unwrap();
	let path = index_spelling(path);
	let at = hooks
		.iter()
		.position(|(wanted, _)| index_spelling(wanted) == path)?;
	Some(hooks.swap_remove(at).1)
}

pub(super) fn before_checkpoint(archive: &Path, job: JobId) {
	if let Some(hook) = take_hook(&CHECKPOINT_HOOKS, archive) {
		hook(job);
	}
}

pub(super) fn before_entry(path: &Path, cancel: &AtomicBool) {
	if let Some(hook) = take_hook(&ENTRY_HOOKS, path) {
		hook(cancel);
	}
}

async fn wait(handle: crate::infra::job::handle::JobHandle) -> serde_json::Value {
	let output = tokio::time::timeout(Duration::from_secs(60), handle.wait())
		.await
		.expect("in time")
		.expect("completed");
	let JobOutput::Custom(value) = output else {
		panic!("not a custom output: {output:?}");
	};
	value
}

async fn round_trip(format: ArchiveFormat) {
	let fixture = Fixture::new().await;
	let file = FileKind::File;
	let tree = [
		("a.txt", file, 4, T, Some("a"), None, None),
		("sub/b.txt", file, 3, T, Some("b"), None, None),
		("sub/deep/c.txt", file, 2, T, Some("c"), None, None),
	];
	fixture.materialize(&fixture.source, &tree);
	fixture.index(&fixture.source, &tree).await;
	let archive = fixture.other.join(format!("src.{}", format.extension()));

	let input = FileArchiveInput {
		sources: vec![SdPath::local(&fixture.source)],
		destination: SdPath::local(&archive),
		format,
		remove_sources: false,
	};
	let validation = FileArchiveAction::validate(&input, &fixture.preview())
		.await
		.expect("validated");
	assert!(!validation.refuses(), "{:?}", validation.findings);
	assert_eq!(validation.facts.estimated_files, Some(3));
	let plan = FileArchiveAction::preview(input.clone(), &fixture.preview())
		.await
		.expect("planned");
	assert_eq!(plan.summary.creates.files, 1);
	assert_eq!(plan.summary.creates.bytes, 9);

	let handle = fixture
		.library
		.jobs()
		.dispatch(ArchiveJob::new(input.clone()))
		.await
		.expect("dispatched");
	let job_id = handle.id();
	let output = wait(handle).await;
	assert_eq!(output["files"], 3);
	assert!(archive.exists());
	let partial: Vec<_> = std::fs::read_dir(&fixture.other)
		.expect("dir")
		.filter_map(|entry| entry.ok())
		.filter(|entry| entry.file_name().to_string_lossy().contains("sd-partial"))
		.collect();
	assert!(partial.is_empty(), "no temporary file is left behind");
	let journal = fixture
		.library
		.jobs()
		.database()
		.journal(job_id)
		.await
		.expect("journal");
	assert!(matches!(journal[0].effect, Effect::Created { .. }));

	// Writing again at the same name is refused.
	let validation = FileArchiveAction::validate(&input, &fixture.preview())
		.await
		.expect("validated");
	assert!(validation.errors().any(|finding| finding.code == EXISTS));

	// Extract into the destination, where a folder already holds one name
	// as a file and one file differs.
	let src_name = fixture
		.source
		.file_name()
		.expect("name")
		.to_string_lossy()
		.into_owned();
	std::fs::create_dir_all(fixture.destination.join(&src_name)).expect("dir");
	std::fs::write(fixture.destination.join(&src_name).join("a.txt"), b"old").expect("file");
	std::fs::create_dir_all(fixture.destination.join(&src_name).join("sub/b.txt"))
		.expect("dir in the way");

	let extract = FileExtractInput {
		archive: SdPath::local(&archive),
		destination: SdPath::local(&fixture.destination),
		on_conflict: MergeConflictPolicy::Overwrite,
		strip_components: 0,
	};
	let validation = FileExtractAction::validate(&extract, &fixture.preview())
		.await
		.expect("validated");
	assert!(!validation.refuses(), "{:?}", validation.findings);
	let plan = FileExtractAction::preview(extract.clone(), &fixture.preview())
		.await
		.expect("planned");
	assert!(matches!(plan.basis, PlanBasis::Archive { entries, .. } if entries >= 3));
	let at = |name: &str| {
		plan.changes
			.iter()
			.find(|change| {
				change.path.path().map(std::path::PathBuf::as_path)
					== Some(fixture.destination.join(&src_name).join(name).as_path())
			})
			.map(|change| change.change.clone())
	};
	assert!(matches!(at("a.txt"), Some(ChangeKind::Replace { .. })));
	assert_eq!(
		at("sub/b.txt"),
		Some(ChangeKind::Conflict {
			kind: ConflictKind::FileVsDirectory
		})
	);
	assert_eq!(at("sub/deep/c.txt"), Some(ChangeKind::Create { size: 2 }));

	let handle = fixture
		.library
		.jobs()
		.dispatch(ExtractJob::new(extract))
		.await
		.expect("dispatched");
	let output = wait(handle).await;
	assert_eq!(output["replaced"], 1, "{output}");
	assert_eq!(output["conflicts"], 1);
	assert_eq!(
		std::fs::read_to_string(fixture.destination.join(&src_name).join("a.txt"))
			.expect("replaced"),
		"xxxx"
	);
	assert_eq!(
		std::fs::read_to_string(fixture.destination.join(&src_name).join("sub/deep/c.txt"))
			.expect("created"),
		"xx"
	);
}

#[tokio::test]
async fn a_zip_round_trips_with_a_collision_and_a_replacement() {
	round_trip(ArchiveFormat::Zip).await;
}

#[tokio::test]
async fn a_tar_zstd_round_trips_with_a_collision_and_a_replacement() {
	round_trip(ArchiveFormat::TarZstd).await;
}

/// An entry that would land outside the destination refuses the extract,
/// and stripping a component lands the rest one level up.
#[tokio::test]
async fn an_escaping_entry_is_refused_and_components_strip() {
	let fixture = Fixture::new().await;
	let archive = fixture.other.join("bad.zip");
	{
		let file = std::fs::File::create(&archive).expect("file");
		let mut writer = zip::ZipWriter::new(file);
		let options = zip::write::SimpleFileOptions::default();
		writer.start_file("top/inner.txt", options).expect("entry");
		std::io::Write::write_all(&mut writer, b"in").expect("bytes");
		writer.start_file("../escape.txt", options).expect("entry");
		std::io::Write::write_all(&mut writer, b"out").expect("bytes");
		writer.finish().expect("finished");
	}
	let extract = FileExtractInput {
		archive: SdPath::local(&archive),
		destination: SdPath::local(&fixture.destination),
		on_conflict: MergeConflictPolicy::Skip,
		strip_components: 0,
	};
	let validation = FileExtractAction::validate(&extract, &fixture.preview())
		.await
		.expect("validated");
	assert!(validation.errors().any(|finding| finding.code == ESCAPE));

	let stripped = FileExtractInput {
		strip_components: 1,
		..extract
	};
	let plan = FileExtractAction::preview(stripped, &fixture.preview())
		.await
		.expect("planned");
	assert!(plan.changes.iter().any(|change| {
		change.path.path().map(std::path::PathBuf::as_path)
			== Some(fixture.destination.join("inner.txt").as_path())
			&& matches!(change.change, ChangeKind::Create { .. })
	}));
}

/// A resumed extract starts at the entry it reached and writes the rest.
#[tokio::test]
async fn a_resumed_extract_continues_at_its_entry() {
	let fixture = Fixture::new().await;
	let archive = fixture.other.join("many.zip");
	{
		let file = std::fs::File::create(&archive).expect("file");
		let mut writer = zip::ZipWriter::new(file);
		let options = zip::write::SimpleFileOptions::default();
		for index in 0..6 {
			writer
				.start_file(format!("f{index}.txt"), options)
				.expect("entry");
			std::io::Write::write_all(&mut writer, format!("{index}").as_bytes()).expect("bytes");
		}
		writer.finish().expect("finished");
	}
	let mut job = ExtractJob::new(FileExtractInput {
		archive: SdPath::local(&archive),
		destination: SdPath::local(&fixture.destination),
		on_conflict: MergeConflictPolicy::Skip,
		strip_components: 0,
	});
	// The first three entries were written before the interruption.
	for index in 0..3 {
		std::fs::write(fixture.destination.join(format!("f{index}.txt")), b"kept").expect("file");
	}
	job.next = 3;
	let handle = fixture
		.library
		.jobs()
		.dispatch(job)
		.await
		.expect("dispatched");
	let output = wait(handle).await;
	assert_eq!(output["extracted"], 3, "{output}");
	for index in 0..3 {
		assert_eq!(
			std::fs::read_to_string(fixture.destination.join(format!("f{index}.txt"))).unwrap(),
			"kept",
			"entries before the cursor are left as they were"
		);
	}
	for index in 3..6 {
		assert_eq!(
			std::fs::read_to_string(fixture.destination.join(format!("f{index}.txt"))).unwrap(),
			index.to_string()
		);
	}
}

/// An extract asked for by a paired device writes the files and leaves the
/// links out; one asked for here writes both.
#[cfg(unix)]
#[tokio::test]
async fn a_peers_extract_leaves_links_out() {
	use crate::infra::{action::LibraryAction, api::Caller};

	let fixture = Fixture::new().await;
	let archive = fixture.other.join("linked.tar.zst");
	{
		let file = std::fs::File::create(&archive).expect("file");
		let encoder = zstd::stream::write::Encoder::new(file, 0).expect("encoder");
		let mut builder = tar::Builder::new(encoder);
		let mut link = tar::Header::new_gnu();
		link.set_entry_type(tar::EntryType::Symlink);
		link.set_size(0);
		builder
			.append_link(&mut link, "link", &fixture.other)
			.expect("link");
		let mut plain = tar::Header::new_gnu();
		plain.set_size(1);
		plain.set_mode(0o644);
		builder
			.append_data(&mut plain, "a.txt", &b"a"[..])
			.expect("entry");
		let encoder = builder.into_inner().expect("archive");
		encoder.finish().expect("finished");
	}
	for (caller, folder, links) in [
		(Caller::Peer(uuid::Uuid::now_v7()), "peer", false),
		(Caller::Local, "local", true),
	] {
		let destination = fixture.destination.join(folder);
		let action = FileExtractAction::from_input(FileExtractInput {
			archive: SdPath::local(&archive),
			destination: SdPath::local(&destination),
			on_conflict: MergeConflictPolicy::Skip,
			strip_components: 0,
		})
		.expect("input");
		caller
			.scope(action.execute(fixture.library.clone(), fixture.core.context.clone()))
			.await
			.expect("dispatched");
		// The link comes first in the archive, so the file settles both.
		let started = std::time::Instant::now();
		while std::fs::read(destination.join("a.txt")).ok().as_deref() != Some(b"a") {
			assert!(started.elapsed() < Duration::from_secs(60), "{folder}");
			tokio::time::sleep(Duration::from_millis(50)).await;
		}
		let made = destination.join("link").symlink_metadata().is_ok();
		assert_eq!(made, links, "{folder}");
	}
}

const ENTRIES: usize = 200;
/// The entry the writer is held at, past the first checkpoint.
const HELD: usize = 100;

/// An extract whose writer is held partway, until it is told to stop or the
/// test gives up on that.
struct HeldExtract {
	fixture: Fixture,
	bin: tempfile::TempDir,
	job: ExtractJob,
	archive: PathBuf,
	/// Sent when the writer is at the held entry.
	held: std::sync::mpsc::Receiver<()>,
	/// Whether the writer was told to stop while it was held.
	stopped: Arc<AtomicBool>,
	let_go: Arc<AtomicBool>,
}

impl HeldExtract {
	/// Every name in the archive is already at the destination. The last
	/// `failing` entries up to the held one cannot be written.
	async fn new(on_conflict: MergeConflictPolicy, failing: usize) -> Self {
		let fixture = Fixture::new().await;
		let bin = diverted::under(fixture.destination.parent().unwrap());
		let input = FileExtractInput {
			archive: SdPath::local(fixture.other.join("many.zip")),
			destination: SdPath::local(&fixture.destination),
			on_conflict,
			strip_components: 0,
		};
		let archive = input.archive.as_local_path().unwrap().to_path_buf();
		let file = std::fs::File::create(&archive).expect("file");
		let mut writer = zip::ZipWriter::new(file);
		for index in 0..ENTRIES {
			let name = format!("{index:03}.txt");
			writer
				.start_file(&name, zip::write::SimpleFileOptions::default())
				.expect("entry");
			std::io::Write::write_all(&mut writer, name.as_bytes()).expect("bytes");
			std::fs::write(fixture.destination.join(&name), b"old").expect("old file");
		}
		writer.finish().expect("finished");

		for index in HELD + 1 - failing.max(1)..HELD {
			fail_entry(&fixture, index);
		}
		let held = match on_conflict {
			MergeConflictPolicy::KeepBoth => format!("{HELD:03} (1).txt"),
			_ => format!("{HELD:03}.txt"),
		};
		let held = input.destination.as_local_path().unwrap().join(held);
		let stopped = Arc::new(AtomicBool::new(false));
		let let_go = Arc::new(AtomicBool::new(false));
		let (held_tx, held_rx) = std::sync::mpsc::channel();
		let hook = {
			let (stopped, let_go) = (stopped.clone(), let_go.clone());
			let held = held.clone();
			move |cancel: &AtomicBool| {
				if failing > 0 {
					std::fs::create_dir(&held).expect("in the way");
				}
				let _ = held_tx.send(());
				let started = Instant::now();
				while !let_go.load(Ordering::SeqCst) && started.elapsed() < BOUND {
					if cancel.load(Ordering::SeqCst) {
						stopped.store(true, Ordering::SeqCst);
						return;
					}
					std::thread::yield_now();
				}
			}
		};
		ENTRY_HOOKS.lock().unwrap().push((held, Box::new(hook)));
		Self {
			fixture,
			bin,
			job: ExtractJob::new(input),
			archive,
			held: held_rx,
			stopped,
			let_go,
		}
	}
}

/// Put a folder in the way of a Keep both entry as it is about to be written.
fn fail_entry(fixture: &Fixture, index: usize) {
	let path = fixture.destination.join(format!("{index:03} (1).txt"));
	let at = path.clone();
	let hook = move |_: &AtomicBool| std::fs::create_dir(at).expect("in the way");
	ENTRY_HOOKS.lock().unwrap().push((path, Box::new(hook)));
}

/// The names of the entries an extract reports as failed, in order.
fn failed_names(output: &serde_json::Value) -> Vec<String> {
	let failed = output["failed"].as_array().expect("failures");
	failed
		.iter()
		.map(|problem| {
			let path = Path::new(problem["path"].as_str().expect("path"));
			path.file_name().unwrap().to_string_lossy().into_owned()
		})
		.collect()
}

/// Have the extract wait for a pause after its next checkpoint, which it
/// reaches once the writer is `held`, if it is to be.
fn interrupt_at_checkpoint(
	archive: &Path,
	held: Option<std::sync::mpsc::Receiver<()>>,
) -> UnboundedReceiver<()> {
	let (reached_tx, reached_rx) = tokio::sync::mpsc::unbounded_channel();
	let hook = move |job| {
		if let Some(held) = held {
			tokio::task::block_in_place(|| held.recv_timeout(BOUND)).expect("held");
		}
		expect_interrupt(job);
		let _ = reached_tx.send(());
	};
	CHECKPOINT_HOOKS
		.lock()
		.unwrap()
		.push((archive.to_path_buf(), Box::new(hook)));
	reached_rx
}

async fn pause_once_reached(jobs: &JobManager, job: JobId, reached: &mut UnboundedReceiver<()>) {
	tokio::time::timeout(BOUND, reached.recv())
		.await
		.expect("in time")
		.expect("reached the checkpoint");
	tokio::time::timeout(BOUND, jobs.pause_job(job))
		.await
		.expect("in time")
		.expect("paused");
}

async fn resume(jobs: &JobManager, job: JobId) {
	tokio::time::timeout(BOUND, jobs.resume_job(job))
		.await
		.expect("in time")
		.expect("resumed");
}

/// Pause an extract between an entry and the checkpoint after it, resume it,
/// and check that every entry was written once, or reported if it is one of
/// the `failing` last ones before the pause.
async fn pause_at_the_checkpoint(on_conflict: MergeConflictPolicy, failing: usize) {
	let HeldExtract {
		fixture,
		bin,
		job,
		archive,
		held,
		stopped,
		let_go,
	} = HeldExtract::new(on_conflict, failing).await;
	let mut reached = interrupt_at_checkpoint(&archive, Some(held));
	let jobs = fixture.library.jobs();
	let handle = jobs.dispatch(job).await.expect("dispatched");
	pause_once_reached(jobs, handle.id(), &mut reached).await;
	let writer_stopped = stopped.load(Ordering::SeqCst);
	let_go.store(true, Ordering::SeqCst);
	resume(jobs, handle.id()).await;
	let output = wait(handle.clone()).await;

	let read = |name: String| std::fs::read_to_string(fixture.destination.join(name));
	let count = |folder: &Path| std::fs::read_dir(folder).expect("folder").count();
	let keeps_both = on_conflict == MergeConflictPolicy::KeepBoth;
	let (at_destination, in_trash) = if keeps_both {
		(2 * ENTRIES, 0)
	} else {
		(ENTRIES, ENTRIES)
	};
	assert_eq!(count(&fixture.destination), at_destination, "{output}");
	assert_eq!(count(bin.path()), in_trash);
	for index in 0..ENTRIES {
		let name = format!("{index:03}.txt");
		if (HELD + 1 - failing..=HELD).contains(&index) {
			continue;
		}
		if keeps_both {
			assert_eq!(read(name.clone()).expect("kept"), "old");
			assert_eq!(read(format!("{index:03} (1).txt")).expect("written"), name);
		} else {
			assert_eq!(read(name.clone()).expect("written"), name);
		}
	}
	for item in std::fs::read_dir(bin.path()).expect("bin") {
		let item = item.expect("item").path();
		assert_eq!(std::fs::read(item).expect("trashed"), b"old");
	}
	let journal = jobs.database().journal(handle.id()).await.expect("journal");
	assert_eq!(
		journal.len(),
		ENTRIES - failing,
		"each entry is recorded once"
	);
	let expected: Vec<String> = (HELD + 1 - failing..=HELD)
		.map(|index| format!("{index:03} (1).txt"))
		.collect();
	assert_eq!(failed_names(&output), expected, "{output}");
	// The held entry was dealt with before the writer stopped.
	assert_eq!(output["extracted"], ENTRIES - HELD - 1, "{output}");
	assert!(writer_stopped, "the writer outlived the paused run");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_extract_paused_at_a_checkpoint_keeps_both_once() {
	pause_at_the_checkpoint(MergeConflictPolicy::KeepBoth, 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_extract_paused_at_a_checkpoint_overwrites_once() {
	pause_at_the_checkpoint(MergeConflictPolicy::Overwrite, 0).await;
}

/// An entry that failed right before the pause is not tried again under
/// another name, and is still reported.
#[tokio::test(flavor = "multi_thread")]
async fn an_extract_paused_after_a_failed_entry_moves_past_it() {
	pause_at_the_checkpoint(MergeConflictPolicy::KeepBoth, 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_extract_paused_after_several_failed_entries_reports_them_all() {
	pause_at_the_checkpoint(MergeConflictPolicy::KeepBoth, 5).await;
}

/// Entries that failed in different runs are each reported once.
#[tokio::test(flavor = "multi_thread")]
async fn an_extract_paused_twice_reports_each_failed_entry_once() {
	// Written by the second run, before its first checkpoint.
	const LATER: usize = HELD + 20;

	let extract = HeldExtract::new(MergeConflictPolicy::KeepBoth, 1).await;
	fail_entry(&extract.fixture, LATER);
	let jobs = extract.fixture.library.jobs();

	let mut reached = interrupt_at_checkpoint(&extract.archive, Some(extract.held));
	let handle = jobs.dispatch(extract.job).await.expect("dispatched");
	pause_once_reached(jobs, handle.id(), &mut reached).await;
	let mut reached = interrupt_at_checkpoint(&extract.archive, None);
	resume(jobs, handle.id()).await;
	pause_once_reached(jobs, handle.id(), &mut reached).await;
	resume(jobs, handle.id()).await;
	let output = wait(handle.clone()).await;

	let expected = [HELD, LATER].map(|index| format!("{index:03} (1).txt"));
	assert_eq!(failed_names(&output), expected, "{output}");
	let journal = jobs.database().journal(handle.id()).await.expect("journal");
	assert_eq!(journal.len(), ENTRIES - expected.len());
}

/// A checkpoint that cannot be saved fails the job, after its writer stops.
#[tokio::test(flavor = "multi_thread")]
async fn an_extract_that_cannot_save_its_checkpoint_stops_its_writer() {
	use sea_orm::ConnectionTrait;

	let held = HeldExtract::new(MergeConflictPolicy::KeepBoth, 0).await;
	let library = held.fixture.library.clone();
	let runtime = tokio::runtime::Handle::current();
	let writer_held = held.held;
	CHECKPOINT_HOOKS.lock().unwrap().push((
		held.archive,
		Box::new(move |_| {
			tokio::task::block_in_place(|| {
				writer_held.recv_timeout(BOUND).expect("held");
				let db = library.jobs().database().conn();
				runtime
					.block_on(db.execute_unprepared("DROP TABLE job_checkpoints"))
					.expect("dropped");
			});
		}),
	));
	let jobs = held.fixture.library.jobs();
	let handle = jobs.dispatch(held.job).await.expect("dispatched");
	let result = tokio::time::timeout(BOUND, handle.wait())
		.await
		.expect("in time");
	let writer_stopped = held.stopped.load(Ordering::SeqCst);
	held.let_go.store(true, Ordering::SeqCst);
	assert!(result.is_err(), "{result:?}");
	assert_eq!(handle.status(), JobStatus::Failed);
	assert!(writer_stopped, "the writer outlived the failed run");
}
