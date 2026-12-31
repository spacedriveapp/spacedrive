//! What the delete job refuses, and that it counts only what it removed.
//!
//! Every deletion here is permanent and beneath a temporary directory, so
//! nothing reaches the trash.

use std::{path::PathBuf, time::Duration};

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
		job::output::JobOutput,
	},
	ops::{
		files::fixture::{Entry, Fixture, T},
		paths::compare::{CompareBy, CompareSet, Comparison},
	},
	volume::backend::CloudServiceType,
};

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
	use std::{os::unix::ffi::OsStrExt, path::Path};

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
