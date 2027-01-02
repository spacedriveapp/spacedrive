//! What the delete job refuses, that it counts only what it removed, and that a
//! copy goes only while the file that stays still holds its content on disk.
//!
//! Every deletion here is permanent and beneath a temporary directory, so
//! nothing reaches the trash.

use std::{
	path::{Path, PathBuf},
	time::Duration,
};

use futures::future::join_all;
use sd_store::file::FileKind;
use serde_json::json;
use uuid::Uuid;

use super::{
	preflight::CLOUD_UNSUPPORTED, DeleteJob, DeleteMode, DeleteTargets, Duplicates,
	FileDeleteAction, FileDeleteInput, Keep,
};
use crate::{
	domain::SdPath,
	infra::{
		action::{preflight::Validation, LibraryAction},
		api::Caller,
		daemon::rpc::execute_json_operation_with_context,
		job::{
			database::{checkpoint, jobs},
			output::JobOutput,
			traits::Job,
			types::{JobId, JobStatus},
		},
	},
	ops::{
		files::fixture::{Entry, Fixture, T},
		paths::compare::{CompareBy, CompareCursor, CompareSet, Comparison},
	},
	volume::backend::CloudServiceType,
};

mod trashed;

const ELSEWHERE: &str = "on another device";

/// A path on this device. `SdPath::local` stores the process-wide device slug,
/// which other tests change.
fn local(path: impl Into<PathBuf>) -> SdPath {
	SdPath::physical("local".to_string(), path)
}

fn remote(path: &str) -> SdPath {
	SdPath::physical("another-device".to_string(), path)
}

fn cloud() -> SdPath {
	SdPath::Cloud {
		service: CloudServiceType::S3,
		identifier: "bucket".to_string(),
		path: "file.txt".to_string(),
	}
}

fn paths(paths: Vec<SdPath>) -> DeleteTargets {
	DeleteTargets::Paths { paths }
}

fn permanent(targets: DeleteTargets) -> FileDeleteInput {
	FileDeleteInput {
		targets,
		permanent: true,
		recursive: true,
	}
}

/// Two copies of one content, on disk and in the index.
async fn fixture() -> Fixture {
	let fixture = Fixture::new().await;
	let file = FileKind::File;
	let tree: [Entry<'_>; 2] = [
		("a.txt", file, 4, T, Some("h"), None, None),
		("b.txt", file, 4, T, Some("h"), None, None),
	];
	fixture.materialize(&fixture.source, &tree);
	fixture.index(&fixture.source, &tree).await;
	fixture
}

fn both_survive(fixture: &Fixture) {
	for name in ["a.txt", "b.txt"] {
		assert!(fixture.source.join(name).exists(), "{name} was touched");
	}
}

/// Run the job without the action or its validation: the deleted and failed
/// counts of a job that completed, or the error of one that failed.
async fn run(
	fixture: &Fixture,
	targets: DeleteTargets,
	mode: DeleteMode,
) -> Result<(usize, usize), String> {
	let jobs = fixture.library.jobs();
	let handle = jobs
		.dispatch(DeleteJob::new(targets, mode))
		.await
		.expect("dispatched");
	let id = handle.id();
	tokio::time::timeout(Duration::from_secs(30), async {
		match handle.wait().await {
			Ok(JobOutput::FileDelete {
				deleted_count,
				failed_count,
				..
			}) => Ok((deleted_count, failed_count)),
			Ok(other) => panic!("not a delete output: {other:?}"),
			// The status settles just before the message is stored.
			Err(_) => loop {
				let info = jobs.get_job_info(id.0).await.expect("job info");
				if let Some(message) = info.and_then(|info| info.error_message) {
					break Err(message);
				}
				tokio::task::yield_now().await;
			},
		}
	})
	.await
	.expect("in time")
}

async fn refused(fixture: &Fixture, targets: DeleteTargets, why: &str) {
	let error = run(fixture, targets, DeleteMode::Permanent)
		.await
		.expect_err("the job reported success");
	assert!(error.contains(why), "{error}");
}

#[tokio::test]
async fn a_path_on_another_device_fails_the_job() {
	let fixture = fixture().await;
	refused(&fixture, paths(vec![remote("/a.txt")]), ELSEWHERE).await;
}

#[tokio::test]
async fn a_mixed_selection_is_refused_whole() {
	let fixture = fixture().await;
	let file = local(fixture.source.join("a.txt"));
	for selection in [
		vec![file.clone(), remote("/a.txt")],
		vec![remote("/a.txt"), file],
	] {
		refused(&fixture, paths(selection), ELSEWHERE).await;
		both_survive(&fixture);
	}
}

#[tokio::test]
async fn a_cloud_path_fails_the_job() {
	let fixture = fixture().await;
	let file = local(fixture.source.join("a.txt"));
	for selection in [vec![cloud()], vec![file, cloud()]] {
		refused(&fixture, paths(selection), "cloud").await;
		both_survive(&fixture);
	}
}

/// The action refuses before it queues a job, for a caller in this process
/// that never went through the wire's validation.
#[tokio::test]
async fn the_action_refuses_without_validation() {
	let fixture = fixture().await;
	let file = local(fixture.source.join("a.txt"));
	for (path, why) in [(remote("/a.txt"), ELSEWHERE), (cloud(), "cloud")] {
		let error = FileDeleteAction::from_input(permanent(paths(vec![file.clone(), path])))
			.expect("an action")
			.execute(fixture.library.clone(), fixture.core.context.clone())
			.await
			.expect_err("a job was queued");
		assert!(error.to_string().contains(why), "{error}");
	}
	both_survive(&fixture);
}

/// Over the wire the registered validation answers, with its findings.
#[tokio::test]
async fn the_wire_refuses_with_findings() {
	let fixture = fixture().await;
	let file = local(fixture.source.join("a.txt"));
	for (path, why) in [(remote("/a.txt"), ELSEWHERE), (cloud(), "cloud")] {
		let error = execute_json_operation_with_context(
			"action:files.delete.input",
			Some(fixture.library.id()),
			json!(permanent(paths(vec![file.clone(), path.clone()]))),
			&fixture.core.context,
			Caller::Local,
			None,
		)
		.await
		.expect_err("a job was queued");
		let validation = Validation::from_refusal(&error).expect("findings");
		assert!(
			validation.errors().any(
				|finding| finding.path.as_ref() == Some(&path) && finding.message.contains(why)
			),
			"{:?}",
			validation.findings
		);
	}
	both_survive(&fixture);
}

/// A content path names whichever copy this device holds. It is resolved in
/// the job, and nothing goes when any path of the selection is refused.
#[tokio::test]
async fn a_content_path_is_checked_with_the_rest() {
	let fixture = fixture().await;
	let store = fixture
		.core
		.context
		.volume_index()
		.store_for(&fixture.source)
		.await
		.expect("store");
	let content_id = sd_store::read::entry_by_path(store.db().pool(), "a.txt")
		.await
		.expect("lookup")
		.expect("indexed")
		.content_uuid
		.expect("content");
	let content = SdPath::Content { content_id };
	let unheld = SdPath::Content {
		content_id: Uuid::new_v4(),
	};

	refused(
		&fixture,
		paths(vec![content.clone(), remote("/a.txt")]),
		ELSEWHERE,
	)
	.await;
	refused(
		&fixture,
		paths(vec![content.clone(), unheld]),
		"Failed to resolve path",
	)
	.await;
	both_survive(&fixture);

	assert_eq!(
		run(&fixture, paths(vec![content]), DeleteMode::Permanent).await,
		Ok((1, 0))
	);
	let left = ["a.txt", "b.txt"]
		.iter()
		.filter(|name| fixture.source.join(name).exists())
		.count();
	assert_eq!(left, 1);
}

/// A folder or a kept file on another device refuses the targets the job
/// derives from the index too.
#[tokio::test]
async fn derived_targets_on_another_device_are_refused() {
	let fixture = fixture().await;
	let source = local(&fixture.source);
	let keep = local(fixture.source.join("a.txt"));
	let duplicates = |scope, paths| DeleteTargets::Duplicates {
		duplicates: Duplicates {
			scope,
			keep: Keep::These { paths },
			min_size: None,
		},
	};
	for targets in [
		duplicates(None, vec![keep.clone(), remote("/a.txt")]),
		duplicates(Some(remote("/")), vec![keep]),
		DeleteTargets::Comparison {
			comparison: Comparison {
				a: source,
				b: remote("/"),
				by: CompareBy::Path,
				show: CompareSet::OnlyA,
				include_hidden: false,
			},
		},
	] {
		refused(&fixture, targets, ELSEWHERE).await;
		both_survive(&fixture);
	}
}

/// A cloud folder or kept file is refused as a cloud path, not as one on
/// another device, by the validation, the action and the job.
#[tokio::test]
async fn derived_targets_in_the_cloud_are_refused() {
	let fixture = fixture().await;
	let source = local(&fixture.source);
	let keep = local(fixture.source.join("a.txt"));
	let duplicates = |scope, paths| DeleteTargets::Duplicates {
		duplicates: Duplicates {
			scope,
			keep: Keep::These { paths },
			min_size: None,
		},
	};
	let comparison = |a, b| DeleteTargets::Comparison {
		comparison: Comparison {
			a,
			b,
			by: CompareBy::Path,
			show: CompareSet::OnlyA,
			include_hidden: false,
		},
	};
	for targets in [
		comparison(source.clone(), cloud()),
		comparison(cloud(), source),
		duplicates(Some(cloud()), vec![keep.clone()]),
		duplicates(None, vec![keep, cloud()]),
	] {
		let error = execute_json_operation_with_context(
			"action:files.delete.input",
			Some(fixture.library.id()),
			json!(permanent(targets.clone())),
			&fixture.core.context,
			Caller::Local,
			None,
		)
		.await
		.expect_err("a job was queued");
		let validation = Validation::from_refusal(&error).expect("findings");
		let about: Vec<_> = validation
			.errors()
			.filter(|finding| finding.path.as_ref() == Some(&cloud()))
			.collect();
		assert_eq!(about.len(), 1, "{:?}", validation.findings);
		assert_eq!(about[0].code, CLOUD_UNSUPPORTED);
		assert!(about[0].message.contains("cloud"), "{}", about[0].message);

		let error = FileDeleteAction::from_input(permanent(targets.clone()))
			.expect("an action")
			.execute(fixture.library.clone(), fixture.core.context.clone())
			.await
			.expect_err("a job was queued");
		assert!(error.to_string().contains("cloud"), "{error}");

		refused(&fixture, targets, "cloud").await;
		both_survive(&fixture);
	}
}

/// These paths use the "local" spelling of this device. The device slug is
/// covered by the content path test, since the job resolves to it.
#[tokio::test]
async fn local_files_are_deleted_and_counted() {
	let fixture = fixture().await;
	let selection = vec![
		local(fixture.source.join("a.txt")),
		local(fixture.source.join("b.txt")),
	];
	assert_eq!(
		run(&fixture, paths(selection), DeleteMode::Permanent).await,
		Ok((2, 0))
	);
	assert!(!fixture.source.join("a.txt").exists());
	assert!(!fixture.source.join("b.txt").exists());
}

/// A path that is neither a file nor a directory is removed, not only counted.
#[cfg(unix)]
#[tokio::test]
async fn a_named_pipe_counted_as_deleted_is_gone() {
	use std::os::unix::ffi::OsStrExt;

	fn make_pipe(at: &Path) {
		let at = std::ffi::CString::new(at.as_os_str().as_bytes()).expect("path");
		// SAFETY: `at` is a valid NUL-terminated path for the whole call.
		assert_eq!(unsafe { libc::mkfifo(at.as_ptr(), 0o600) }, 0);
	}

	let fixture = Fixture::new().await;
	let pipe = fixture.source.join("pipe");
	for mode in [DeleteMode::Permanent, DeleteMode::Secure] {
		make_pipe(&pipe);
		assert_eq!(
			run(&fixture, paths(vec![local(&pipe)]), mode).await,
			Ok((1, 0))
		);
		assert!(!pipe.exists());
	}
}

/// Each way a job removes copies because another file holds their content.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
	KeepFirst,
	KeepThese,
	ByPath,
	ByContent,
}

const WAYS: [Way; 4] = [Way::KeepFirst, Way::KeepThese, Way::ByPath, Way::ByContent];

/// One file that stays and the copies that rely on it, on disk and indexed.
struct Copies {
	fixture: Fixture,
	targets: DeleteTargets,
	kept: PathBuf,
	copies: Vec<PathBuf>,
}

impl Copies {
	/// `read` says whether the index holds integrity hashes for the files.
	async fn new(way: Way, read: bool) -> Self {
		let fixture = Fixture::new().await;
		let hash = blake3::hash(b"xxxx").to_hex().to_string();
		let integrity = read.then_some(hash.as_str());
		let entry = |name: &'static str| (name, FileKind::File, 4, T, Some("h"), integrity, None);
		let (kept_in, copies_in) = match way {
			Way::KeepFirst | Way::KeepThese => (&fixture.source, &fixture.source),
			Way::ByPath | Way::ByContent => (&fixture.destination, &fixture.other),
		};
		let (kept, copies): (Vec<Entry<'_>>, Vec<Entry<'_>>) = match way {
			Way::ByPath => (vec![entry("a.txt")], vec![entry("a.txt")]),
			_ => (vec![entry("a.txt")], vec![entry("b.txt"), entry("c.txt")]),
		};
		fixture.materialize(kept_in, &kept);
		fixture.materialize(copies_in, &copies);
		if kept_in == copies_in {
			fixture
				.index(kept_in, &[kept.clone(), copies.clone()].concat())
				.await;
		} else {
			fixture.index(kept_in, &kept).await;
			fixture.index(copies_in, &copies).await;
		}

		let kept = kept_in.join("a.txt");
		let duplicates = |keep| DeleteTargets::Duplicates {
			duplicates: Duplicates {
				scope: Some(local(&fixture.source)),
				keep,
				min_size: None,
			},
		};
		let comparison = |by| DeleteTargets::Comparison {
			comparison: Comparison {
				a: local(&fixture.other),
				b: local(&fixture.destination),
				by,
				show: CompareSet::Both,
				include_hidden: false,
			},
		};
		let targets = match way {
			Way::KeepFirst => duplicates(Keep::First),
			Way::KeepThese => duplicates(Keep::These {
				paths: vec![local(&kept)],
			}),
			Way::ByPath => comparison(CompareBy::Path),
			Way::ByContent => comparison(CompareBy::Content),
		};
		let copies = copies.iter().map(|copy| copies_in.join(copy.0)).collect();
		Self {
			fixture,
			targets,
			kept,
			copies,
		}
	}

	async fn run(&self, mode: DeleteMode) -> (usize, usize) {
		run(&self.fixture, self.targets.clone(), mode)
			.await
			.expect("completed")
	}
}

/// Break the file that stays, then check that every copy survives a job that
/// reports each one as failed.
async fn copies_survive(damage: impl Fn(&Copies)) {
	let damage = &damage;
	join_all(WAYS.map(|way| async move {
		let set = Copies::new(way, true).await;
		damage(&set);
		let counts = set.run(DeleteMode::Permanent).await;
		for copy in &set.copies {
			assert!(
				std::fs::symlink_metadata(copy).is_ok(),
				"{way:?}: {} is gone",
				copy.display()
			);
		}
		assert_eq!(counts, (0, set.copies.len()), "{way:?}");
	}))
	.await;
}

#[tokio::test]
async fn unchanged_copies_are_deleted_and_counted() {
	let cases = WAYS.into_iter().flat_map(|way| {
		[
			(way, true, DeleteMode::Permanent),
			(way, false, DeleteMode::Permanent),
			(way, true, DeleteMode::Secure),
		]
	});
	join_all(cases.map(|(way, read, mode)| async move {
		let case = format!("{way:?} read={read} {mode:?}");
		let set = Copies::new(way, read).await;
		assert_eq!(set.run(mode).await, (set.copies.len(), 0), "{case}");
		assert_eq!(std::fs::read(&set.kept).expect("kept"), b"xxxx", "{case}");
		assert!(set.copies.iter().all(|copy| !copy.exists()), "{case}");
	}))
	.await;
}

#[tokio::test]
async fn copies_survive_when_the_kept_file_is_missing() {
	copies_survive(|set| std::fs::remove_file(&set.kept).expect("removed")).await;
}

#[tokio::test]
async fn copies_survive_when_the_kept_file_was_overwritten() {
	copies_survive(|set| std::fs::write(&set.kept, b"yyyy").expect("written")).await;
}

#[tokio::test]
async fn copies_survive_when_the_kept_file_became_a_folder() {
	copies_survive(|set| {
		std::fs::remove_file(&set.kept).expect("removed");
		std::fs::create_dir(&set.kept).expect("folder");
	})
	.await;
}

/// The link leads to a separate file with the right content, so only its being
/// a link is wrong.
#[cfg(unix)]
#[tokio::test]
async fn copies_survive_when_the_kept_file_became_a_link() {
	copies_survive(|set| {
		let elsewhere = set.fixture.source.parent().expect("root").join("elsewhere");
		std::fs::rename(&set.kept, &elsewhere).expect("moved");
		std::os::unix::fs::symlink(&elsewhere, &set.kept).expect("link");
	})
	.await;
}

#[tokio::test]
async fn copies_survive_when_they_are_hard_links_to_the_kept_file() {
	copies_survive(|set| {
		for copy in &set.copies {
			std::fs::remove_file(copy).expect("removed");
			std::fs::hard_link(&set.kept, copy).expect("hard link");
		}
	})
	.await;
}

#[cfg(unix)]
#[tokio::test]
async fn copies_survive_when_the_kept_file_cannot_be_read() {
	use std::os::unix::fs::PermissionsExt;

	// SAFETY: `geteuid` has no preconditions.
	if unsafe { libc::geteuid() } == 0 {
		eprintln!("skipped: root reads every file");
		return;
	}
	copies_survive(|set| {
		std::fs::set_permissions(&set.kept, std::fs::Permissions::from_mode(0o000))
			.expect("permissions");
	})
	.await;
}

/// The changed copy stays and the others still go.
#[tokio::test]
async fn a_changed_copy_survives() {
	join_all(WAYS.map(|way| async move {
		let set = Copies::new(way, true).await;
		std::fs::write(&set.copies[0], b"yyyy").expect("written");
		let counts = set.run(DeleteMode::Permanent).await;
		let left = std::fs::read(&set.copies[0]).expect("copy");
		assert_eq!(left, b"yyyy", "{way:?}");
		assert_eq!(counts, (set.copies.len() - 1, 1), "{way:?}");
		assert!(set.copies[1..].iter().all(|copy| !copy.exists()), "{way:?}");
		assert!(set.kept.exists(), "{way:?}");
	}))
	.await;
}

/// Resume a job whose checkpoint is past `b.txt`, as after a restart.
async fn resume_past_b(set: &Copies) {
	resume_past(&set.fixture, &set.targets, "", "b.txt").await;
}

/// Resume a job whose checkpoint is past the file `name` in `directory`.
async fn resume_past(fixture: &Fixture, targets: &DeleteTargets, directory: &str, name: &str) {
	use sea_orm::{ActiveModelTrait, Set};

	let manager = fixture.library.jobs();
	let database = manager.database();
	let id = JobId::new();
	let job = DeleteJob::new(targets.clone(), DeleteMode::Permanent);
	jobs::ActiveModel {
		id: Set(id.to_string()),
		name: Set(DeleteJob::NAME.to_string()),
		state: Set(rmp_serde::to_vec(&job).expect("state")),
		status: Set(JobStatus::Paused.to_string()),
		priority: Set(0),
		created_at: Set(chrono::Utc::now()),
		..Default::default()
	}
	.insert(database.conn())
	.await
	.expect("job");
	checkpoint::ActiveModel {
		job_id: Set(id.to_string()),
		checkpoint_data: Set(rmp_serde::to_vec(&CompareCursor {
			directory: directory.to_string(),
			name: name.to_string(),
		})
		.expect("cursor")),
		created_at: Set(chrono::Utc::now()),
	}
	.insert(database.conn())
	.await
	.expect("checkpoint");

	manager.resume_job(id).await.expect("resumed");
	let status = tokio::time::timeout(Duration::from_secs(30), async {
		loop {
			let info = manager.get_job_info(id.0).await.expect("job info");
			if let Some(info) = info.filter(|info| info.status.is_terminal()) {
				break info.status;
			}
			tokio::task::yield_now().await;
		}
	})
	.await
	.expect("in time");
	assert_eq!(status, JobStatus::Completed);
}

/// A resumed job checks the file that stays again, though its earlier run may
/// have read it.
#[tokio::test]
async fn a_resumed_job_checks_the_kept_file() {
	let cases = [Way::KeepFirst, Way::ByContent]
		.into_iter()
		.flat_map(|way| [(way, false), (way, true)]);
	join_all(cases.map(|(way, changed)| async move {
		let set = Copies::new(way, true).await;
		if changed {
			std::fs::write(&set.kept, b"yyyy").expect("written");
		}
		resume_past_b(&set).await;
		let case = format!("{way:?} changed={changed}");
		assert!(
			set.copies[0].exists(),
			"{case}: b.txt was before the cursor"
		);
		assert_eq!(set.copies[1].exists(), changed, "{case}");
	}))
	.await;
}

/// Every file named to keep stays, even when two of them hold one content:
/// of three identical files with two kept, in any order and whether the copy
/// goes to the trash or for good, only the third goes, and the job removes
/// nothing the preview did not show going.
#[tokio::test]
async fn every_file_named_to_keep_stays() {
	use crate::infra::action::preflight::PreviewableAction;
	use crate::ops::files::plan::ChangeKind;
	use std::collections::HashSet;

	let names = ["a.txt", "b.txt", "c.txt"];
	let mut cases = Vec::new();
	for first in names {
		for second in names {
			if first == second {
				continue;
			}
			for trash in [false, true] {
				cases.push((first, second, trash));
			}
		}
	}
	join_all(cases.into_iter().map(|(first, second, trash)| async move {
		let case = format!("keep {first} {second} trash={trash}");
		let third = names
			.into_iter()
			.find(|name| *name != first && *name != second)
			.expect("a third");
		let fixture = Fixture::new().await;
		let file = FileKind::File;
		let tree: Vec<Entry<'_>> = names
			.iter()
			.map(|name| (*name, file, 4, T, Some("h"), None, None))
			.collect();
		fixture.materialize(&fixture.source, &tree);
		fixture.index(&fixture.source, &tree).await;
		let _bin = trash.then(|| crate::ops::files::trash::diverted::under(&fixture.source));

		let targets = DeleteTargets::Duplicates {
			duplicates: Duplicates {
				scope: Some(local(&fixture.source)),
				keep: Keep::These {
					paths: vec![
						local(fixture.source.join(first)),
						local(fixture.source.join(second)),
					],
				},
				min_size: None,
			},
		};
		let input = FileDeleteInput {
			targets: targets.clone(),
			permanent: !trash,
			recursive: true,
		};
		let plan = <FileDeleteAction as PreviewableAction>::preview(input, &fixture.preview())
			.await
			.expect("planned");
		let previewed: HashSet<PathBuf> = plan
			.changes
			.iter()
			.filter(|change| matches!(change.change, ChangeKind::Delete { .. }))
			.filter_map(|change| change.path.path().cloned())
			.collect();
		assert_eq!(
			previewed,
			HashSet::from([fixture.source.join(third)]),
			"{case}"
		);

		let mode = if trash {
			DeleteMode::Trash
		} else {
			DeleteMode::Permanent
		};
		let counts = run(&fixture, targets, mode).await.expect("completed");
		let removed: HashSet<PathBuf> = names
			.iter()
			.map(|name| fixture.source.join(name))
			.filter(|path| !path.exists())
			.collect();
		assert_eq!(
			removed,
			HashSet::from([fixture.source.join(third)]),
			"{case}"
		);
		assert!(removed.is_subset(&previewed), "{case}");
		assert_eq!(counts, (1, 0), "{case}");
		for kept in [first, second] {
			assert_eq!(
				std::fs::read(fixture.source.join(kept)).expect("kept"),
				b"xxxx",
				"{case}: {kept}"
			);
		}
	}))
	.await;
}

/// A comparison whose two folders overlap would match each file with itself.
/// Validation and the job dispatched without it both refuse it, whether the
/// folders are one, one is inside the other, or one is a link to the other,
/// and the only copy of a file survives.
#[tokio::test]
async fn overlapping_folders_are_refused() {
	use super::preflight::OVERLAP;
	use crate::infra::action::preflight::ValidatedAction;

	let fixture = Fixture::new().await;
	let file = FileKind::File;
	let tree: [Entry<'_>; 2] = [
		("keep/unique.txt", file, 6, T, Some("u"), None, None),
		("loose.txt", file, 5, T, Some("l"), None, None),
	];
	fixture.materialize(&fixture.source, &tree);
	fixture.index(&fixture.source, &tree).await;
	let source = fixture.source.clone();
	let keep = source.join("keep");
	let link = fixture.other.join("alias");
	#[cfg(unix)]
	std::os::unix::fs::symlink(&source, &link).expect("link");

	let mut pairs = vec![
		("S with S/keep", source.clone(), keep.clone()),
		("S with itself", source.clone(), source.clone()),
		("S/keep with S", keep.clone(), source.clone()),
	];
	#[cfg(unix)]
	pairs.push(("S with a link to S", source.clone(), link.clone()));
	for (case, a, b) in pairs {
		let targets = DeleteTargets::Comparison {
			comparison: Comparison {
				a: local(&a),
				b: local(&b),
				by: CompareBy::Content,
				show: CompareSet::Both,
				include_hidden: false,
			},
		};
		let validation = <FileDeleteAction as ValidatedAction>::validate(
			&permanent(targets.clone()),
			&fixture.preview(),
		)
		.await
		.expect("validated");
		assert!(
			validation.errors().any(|finding| finding.code == OVERLAP),
			"{case}: {:?}",
			validation.findings
		);
		refused(&fixture, targets, "overlap").await;
		assert_eq!(
			std::fs::read(keep.join("unique.txt")).expect(case),
			b"xxxxxx",
			"{case}"
		);
		assert!(source.join("loose.txt").exists(), "{case}");
	}
}

/// Two separate folders still compare.
#[tokio::test]
async fn separate_folders_are_not_refused_as_overlapping() {
	use super::preflight::OVERLAP;
	use crate::infra::action::preflight::ValidatedAction;

	let fixture = Fixture::new().await;
	let targets = DeleteTargets::Comparison {
		comparison: Comparison {
			a: local(&fixture.source),
			b: local(&fixture.destination),
			by: CompareBy::Content,
			show: CompareSet::Both,
			include_hidden: false,
		},
	};
	let validation =
		<FileDeleteAction as ValidatedAction>::validate(&permanent(targets), &fixture.preview())
			.await
			.expect("validated");
	assert!(
		!validation
			.findings
			.iter()
			.any(|finding| finding.code == OVERLAP),
		"{:?}",
		validation.findings
	);
}
