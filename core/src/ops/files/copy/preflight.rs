//! Whether and how a copy or move would run, and what would exist after.
//!
//! Each source is written at its own name in the destination, or at the
//! destination itself when there is one source and the destination is a new
//! name. A folder source plans like a merge into that place: the same engine
//! sorts every path beneath it, so a copy onto an existing folder shows the
//! files it would replace instead of silently merging. A move plans the same
//! way with the source consumed, since that is the end state whether
//! the volume renames in place or the job copies and deletes; validation
//! says which, as on one volume the records keep their identity.

use std::path::{Path, PathBuf};

use super::{
	action::{FileConflictResolution, FileCopyAction},
	database::CopyDatabaseQuery,
	input::FileCopyInput,
	job::landing,
	paths,
	routing::{crosses_devices, CopyStrategyRouter},
};
use crate::{
	domain::SdPath,
	infra::action::{
		error::ActionError,
		preflight::{
			ExecutionFacts, Finding, PreviewContext, PreviewableAction, ValidatedAction, Validation,
		},
	},
	ops::files::{
		merge::MergeConflictPolicy,
		plan::{ChangeKind, FsPlan, ReplaceReason, SkipReason},
		planner::Planner,
	},
};

pub const NO_SOURCES: &str = "copy.no_sources";
pub const CROSS_DEVICE: &str = "copy.cross_device";
pub const SOURCE_MISSING: &str = "copy.source_missing";
pub const DESTINATION_MISSING: &str = "copy.destination_missing";
pub const CYCLE: &str = "copy.cycle";
pub const FOLDER_COLLISION: &str = "copy.folder_collision";
pub const SPACE: &str = "copy.space";
pub const ATOMIC: &str = "move.atomic";
pub const IDENTITY_LOSS: &str = "move.identity_loss";

impl ValidatedAction for FileCopyAction {
	async fn validate(
		input: &FileCopyInput,
		ctx: &PreviewContext,
	) -> Result<Validation, ActionError> {
		validate(input, ctx).await
	}
}

impl PreviewableAction for FileCopyAction {
	type Plan = FsPlan;

	async fn preview(input: FileCopyInput, ctx: &PreviewContext) -> Result<FsPlan, ActionError> {
		preview(&input, ctx).await
	}
}

crate::register_validate!(FileCopyAction, "files.copy");
crate::register_preview!(FileCopyAction, "files.copy");

/// The sources that are folders and hold the destination, so that writing
/// into the destination would write into the folder being read.
///
/// This is the one cycle check: the preflight reports it as a finding and
/// `files.copy` refuses it when the action is built, so no client can start a
/// copy that recurses. A move shares it, because a streaming move copies
/// before it deletes.
///
/// Both sides are normalized and canonicalized, so `..`, symlinks, a trailing
/// separator or `/` in a Windows path cannot hide a cycle, then compared by
/// path component, so `/a/foo` into `/a/foobar` is not one. On Windows the
/// comparison ignores case and matches a verbatim `\\?\` path to its plain
/// form. A destination that does not exist yet is resolved
/// through its nearest existing parent. Only paths on this device are checked:
/// a source or destination on another device or in the cloud is copied
/// through a transfer rather than read from this filesystem, and cannot hold
/// the destination here. A source that is missing is left to the callers'
/// own missing-source errors.
///
/// A copy follows a link, so a link to a folder is a folder source. A move
/// takes the link itself, as the job does, so a link is never a folder
/// source there: moving a link into the folder it points at reads nothing
/// beneath the destination. The destination is resolved through links
/// either way, so a link at the destination cannot hide a cycle.
pub(super) fn cyclic_sources(
	sources: &[SdPath],
	destination: &SdPath,
	moving: bool,
) -> Vec<SdPath> {
	let Some(destination) = destination.as_local_path() else {
		return Vec::new();
	};
	let destination = resolve(&paths::normalize(destination));
	sources
		.iter()
		.filter(|source| {
			let Some(path) = source.as_local_path() else {
				return false;
			};
			let path = paths::normalize(path);
			let meta = if moving {
				std::fs::symlink_metadata(&path)
			} else {
				std::fs::metadata(&path)
			};
			let is_folder = meta.is_ok_and(|meta| meta.is_dir());
			is_folder
				&& std::fs::canonicalize(&path)
					.is_ok_and(|canonical| paths::is_within(&destination, &canonical))
		})
		.cloned()
		.collect()
}

/// [`cyclic_sources`] on the blocking pool. Its filesystem calls block, so an
/// async caller must not make them on an executor thread.
async fn cyclic_sources_off_thread(
	sources: &[SdPath],
	destination: &SdPath,
	moving: bool,
) -> Result<Vec<SdPath>, ActionError> {
	let (sources, destination) = (sources.to_vec(), destination.clone());
	tokio::task::spawn_blocking(move || cyclic_sources(&sources, &destination, moving))
		.await
		.map_err(|error| ActionError::Internal(format!("cycle check did not finish: {error}")))
}

/// Refuse a request whose destination is, or sits inside, one of its folder
/// sources. This is the shared check for every async caller that starts a
/// copy or move: `files.copy`'s execute, and `files.createFolder` with items,
/// which builds its own move job and never passes `files.copy`'s builder.
pub(in crate::ops::files) async fn refuse_cycle(
	sources: &[SdPath],
	destination: &SdPath,
	moving: bool,
) -> Result<(), ActionError> {
	match cyclic_sources_off_thread(sources, destination, moving)
		.await?
		.first()
	{
		Some(source) => Err(ActionError::InvalidInput(super::action::cycle_message(
			source,
		))),
		None => Ok(()),
	}
}

/// The sources of a move that sit on a different device from the
/// destination. A transfer copies and never removes the source on the other
/// end, so a move across devices would be a copy reported as a move.
///
/// Every source is checked, not only the first: a batch can mix devices. A
/// copy is never refused here, because a copy across devices runs as a
/// transfer. The job keeps its own per-item check as a backstop.
pub(super) fn cross_device_moves(
	sources: &[SdPath],
	destination: &SdPath,
	moving: bool,
) -> Vec<SdPath> {
	if !moving {
		return Vec::new();
	}
	sources
		.iter()
		.filter(|source| crosses_devices(source, destination))
		.cloned()
		.collect()
}

/// Refuse a move with a source on another device than its destination, before
/// a job is queued. The shared check for the builder, the preflight and
/// `files.copy`'s execute, so no caller starts a move the job would fail item
/// by item.
pub(in crate::ops::files) fn refuse_cross_device_move(
	sources: &[SdPath],
	destination: &SdPath,
	moving: bool,
) -> Result<(), ActionError> {
	match cross_device_moves(sources, destination, moving).first() {
		Some(source) => Err(ActionError::InvalidInput(
			super::action::cross_device_move_message(source),
		)),
		None => Ok(()),
	}
}

/// A path as the filesystem spells it: canonical where it exists, and the
/// canonical nearest existing ancestor plus the names beneath it where it
/// does not.
///
/// A `..` is resolved against the name before it, as the OS would, rather
/// than dropped: the ancestor search pops a trailing `..` and cancels the
/// next missing name against it, so what is left to try is a real path. A
/// symlink in the part that exists is therefore still followed, which a
/// purely lexical fold of the whole path would skip.
fn resolve(path: &Path) -> PathBuf {
	use std::path::Component;
	let mut missing = Vec::new();
	let mut cancelled = 0usize;
	let mut existing = path.to_path_buf();
	loop {
		if let Ok(mut canonical) = std::fs::canonicalize(&existing) {
			// Dots the missing names did not absorb climb out of the part
			// that exists.
			for _ in 0..cancelled {
				canonical.pop();
			}
			return missing
				.iter()
				.rev()
				.fold(canonical, |resolved, name| resolved.join(name));
		}
		match existing.components().next_back() {
			Some(Component::Normal(name)) => {
				if cancelled > 0 {
					cancelled -= 1;
				} else {
					missing.push(name.to_os_string());
				}
			}
			Some(Component::ParentDir) => cancelled += 1,
			Some(Component::CurDir) => {}
			// A root or prefix that cannot be canonicalized, or nothing
			// left: nothing on disk anchors the rest, so keep it as spelled.
			_ => {
				let mut resolved = existing;
				for _ in 0..cancelled {
					resolved.push("..");
				}
				return missing
					.iter()
					.rev()
					.fold(resolved, |resolved, name| resolved.join(name));
			}
		}
		existing.pop();
	}
}

/// Where each source is written: at its own name in the destination, or at the
/// destination itself for one source given a new name. This is the job's own
/// rule, so the preview and the copy land each source at the same path.
async fn targets(input: &FileCopyInput) -> Vec<(SdPath, PathBuf)> {
	let count = input.sources.paths.len();
	let mut out = Vec::with_capacity(count);
	for source in &input.sources.paths {
		let Some(path) = source.as_local_path() else {
			continue;
		};
		let name = path.file_name().unwrap_or_default();
		let target = landing(&input.destination, name, count).await;
		if let Some(target) = target.as_local_path() {
			out.push((source.clone(), target.to_path_buf()));
		}
	}
	out
}

async fn validate(input: &FileCopyInput, ctx: &PreviewContext) -> Result<Validation, ActionError> {
	let mut input = input.clone();
	paths::normalize_sources(&mut input);
	let input = &input;
	let mut findings = Vec::new();
	let mut facts = ExecutionFacts {
		executes_on: ctx.executes_on(),
		..Default::default()
	};
	if input.sources.paths.is_empty() {
		findings.push(Finding::error(NO_SOURCES, "nothing to copy"));
		return Ok(Validation { findings, facts });
	}

	// A move across devices cannot run, whichever source it is: say so for
	// each one, as the job would fail them one by one.
	for source in cross_device_moves(&input.sources.paths, &input.destination, input.move_files) {
		findings.push(Finding::error(CROSS_DEVICE, super::job::CROSS_DEVICE_MOVE).at(source));
	}

	if let Some(source) = input.sources.paths.first() {
		let (_, metadata) = CopyStrategyRouter::select_strategy_with_metadata(
			source,
			&input.destination,
			input.move_files,
			&input.copy_method,
			Some(ctx.volumes()),
		)
		.await;
		facts.strategy = Some(metadata.strategy_name);
		let crosses = input
			.sources
			.paths
			.iter()
			.any(|source| crosses_devices(source, &input.destination));
		if (metadata.is_cross_device || crosses) && !input.move_files {
			findings.push(Finding::info(
				CROSS_DEVICE,
				"runs across devices as a transfer; the plan cannot be read from this index",
			));
		}
	}

	let Some(destination) = input.destination.as_local_path() else {
		return Ok(Validation { findings, facts });
	};
	let destination = &paths::normalize(destination);
	let destination_exists = tokio::fs::metadata(destination).await.is_ok();
	if !destination_exists {
		let parent_exists = destination.parent().is_some_and(|parent| parent.exists());
		if input.sources.paths.len() > 1 || !parent_exists {
			findings.push(
				Finding::error(
					DESTINATION_MISSING,
					"the destination does not exist; several sources need an existing folder",
				)
				.at(input.destination.clone()),
			);
		}
	}

	let cyclic =
		cyclic_sources_off_thread(&input.sources.paths, &input.destination, input.move_files)
			.await?;
	let mut local = Vec::new();
	for source in &input.sources.paths {
		let Some(path) = source.as_local_path() else {
			continue;
		};
		match tokio::fs::symlink_metadata(path).await {
			Ok(meta) => {
				if cyclic.contains(source) {
					findings.push(
						Finding::error(CYCLE, "a folder cannot be copied into itself")
							.at(source.clone()),
					);
				}
				// A copy follows a link to a folder and merges it as one,
				// as the job does; a move takes the link itself.
				let is_dir = if input.move_files || !meta.is_symlink() {
					meta.is_dir()
				} else {
					tokio::fs::metadata(path)
						.await
						.is_ok_and(|meta| meta.is_dir())
				};
				local.push((source.clone(), path.to_path_buf(), is_dir));
			}
			Err(_) => findings.push(
				Finding::error(SOURCE_MISSING, "a source is not on this device right now")
					.at(source.clone()),
			),
		}
	}

	let keeps_both = input.on_conflict == Some(FileConflictResolution::AutoModifyName);
	for (source, target) in targets(input).await {
		let is_dir = local
			.iter()
			.any(|(known, _, is_dir)| *known == source && *is_dir);
		if is_dir
			&& tokio::fs::metadata(&target)
				.await
				.is_ok_and(|meta| meta.is_dir())
		{
			findings.push(
				Finding::info(
					FOLDER_COLLISION,
					if keeps_both {
						"a folder of that name is already there; this one is written beside it under a numbered name"
					} else {
						"a folder of that name is already there; the plan merges this one into it"
					},
				)
				.at(SdPath::local(target)),
			);
		}
	}

	// The arena keys its rollups by the volume's spelling of a path.
	let mut spelled = Vec::with_capacity(local.len());
	for (source, path, _) in &local {
		spelled.push(match ctx.volumes().locate_path(path).await {
			Some((_, path)) => SdPath::local(path),
			None => source.clone(),
		});
	}
	let estimates = CopyDatabaseQuery::new(ctx.index())
		.get_estimates_for_paths(&spelled)
		.await
		.ok();
	facts.estimated_files = estimates.as_ref().map(|estimate| estimate.file_count);
	facts.estimated_bytes = estimates.as_ref().map(|estimate| estimate.total_size);

	let destination_volume = ctx.volumes().volume_for_path(destination).await;
	if let (Some(volume), Some(estimate)) = (&destination_volume, &estimates) {
		facts.free_space_after = Some(volume.available_space as i64 - estimate.total_size as i64);
		if estimate.total_size > volume.available_space {
			findings.push(Finding::warning(
				SPACE,
				format!(
					"{} bytes to copy against {} free on the destination volume",
					estimate.total_size, volume.available_space
				),
			));
		}
	}

	if input.move_files && !local.is_empty() {
		let mut stranded = 0;
		let mut same = true;
		let mut known = true;
		for (source, path, _) in &local {
			match same_filesystem(path, destination).await {
				Some(true) => {}
				Some(false) => {
					same = false;
					stranded += assertions_beneath(ctx, source).await;
				}
				None => known = false,
			}
		}
		if known && same {
			findings.push(Finding::info(
				ATOMIC,
				"renamed in place on one volume; records keep their identity",
			));
		} else if stranded > 0 {
			findings.push(Finding::warning(
				IDENTITY_LOSS,
				format!(
					"{stranded} tag assertions on these records stay behind: across volumes a move writes new records at the destination"
				),
			));
		}
	}

	Ok(Validation { findings, facts })
}

async fn preview(input: &FileCopyInput, ctx: &PreviewContext) -> Result<FsPlan, ActionError> {
	let mut input = input.clone();
	paths::normalize_sources(&mut input);
	let input = &input;
	refuse_cross_device_move(&input.sources.paths, &input.destination, input.move_files)?;
	if input.destination.as_local_path().is_none() {
		return Err(ActionError::InvalidInput(
			"the destination is not on this device".into(),
		));
	}
	let policy = match input.on_conflict {
		Some(FileConflictResolution::Overwrite) => MergeConflictPolicy::Overwrite,
		Some(FileConflictResolution::AutoModifyName) => MergeConflictPolicy::KeepBoth,
		_ if input.overwrite => MergeConflictPolicy::Overwrite,
		_ => MergeConflictPolicy::Skip,
	};
	let mut planner = Planner::new(ctx, policy, false);

	for (source, target) in targets(input).await {
		let Some(path) = source.as_local_path() else {
			return Err(ActionError::InvalidInput(format!(
				"{source} is not on this device; its plan cannot be read from this index"
			)));
		};
		let meta = tokio::fs::symlink_metadata(path).await.map_err(|_| {
			ActionError::InvalidInput(format!("{source} is not on this device right now"))
		})?;
		// A copy follows a link, as the job does: a link to a folder plans
		// as its target's files and a link to a file as that file. A move
		// takes the link itself.
		let (source, meta) = if meta.is_symlink() && !input.move_files {
			match (
				tokio::fs::metadata(path).await,
				tokio::fs::canonicalize(path).await,
			) {
				(Ok(followed), Ok(target)) => (SdPath::local(target), followed),
				_ => (source, meta),
			}
		} else {
			(source, meta)
		};
		let existing = tokio::fs::symlink_metadata(&target).await.ok();
		// Keeping both writes the source beside whatever holds its name, so
		// the plan is a create at the numbered name, as the job writes it.
		let (target, existing) = if existing.is_some() && policy == MergeConflictPolicy::KeepBoth {
			(planner.unique_name(&target).await, None)
		} else {
			(target, existing)
		};

		if meta.is_dir() {
			match existing {
				Some(there) if there.is_dir() => {
					planner
						.pair(&source, &SdPath::local(&target), input.move_files)
						.await?;
				}
				Some(_) => planner.note(
					target,
					ChangeKind::Conflict {
						kind: crate::ops::files::plan::ConflictKind::FileVsDirectory,
					},
					0,
				),
				None => {
					planner.note(target.clone(), ChangeKind::CreateDirectory, 0);
					planner
						.pair(&source, &SdPath::local(&target), input.move_files)
						.await?;
				}
			}
			continue;
		}

		let size = meta.len();
		let change = match existing {
			None if input.move_files => ChangeKind::Move { from: source },
			None => ChangeKind::Create { size },
			Some(there) if there.is_dir() => ChangeKind::Conflict {
				kind: crate::ops::files::plan::ConflictKind::FileVsDirectory,
			},
			Some(there) => match policy {
				MergeConflictPolicy::Overwrite => ChangeKind::Replace {
					existing_size: there.len(),
					incoming_size: size,
					reason: ReplaceReason::Overwrite,
				},
				_ => ChangeKind::Skip {
					reason: SkipReason::Policy,
				},
			},
		};
		planner.note(target, change, size);
	}

	Ok(ctx.plans().retain(planner.finish()))
}

/// Whether two paths sit on one filesystem as the OS sees it, which is what
/// decides whether a move is a rename. A destination that does not exist
/// yet answers for the nearest parent that does.
async fn same_filesystem(a: &Path, b: &Path) -> Option<bool> {
	Some(filesystem_of(a).await? == filesystem_of(b).await?)
}

async fn filesystem_of(path: &Path) -> Option<u64> {
	let mut path = path.to_path_buf();
	loop {
		match tokio::fs::metadata(&path).await {
			Ok(meta) => {
				#[cfg(unix)]
				{
					use std::os::unix::fs::MetadataExt;
					return Some(meta.dev());
				}
				#[cfg(not(unix))]
				{
					use std::hash::{Hash, Hasher};
					let _ = meta;
					let mut hasher = std::collections::hash_map::DefaultHasher::new();
					path.components().next()?.hash(&mut hasher);
					return Some(hasher.finish());
				}
			}
			Err(_) => path = path.parent()?.to_path_buf(),
		}
	}
}

/// How many tag assertions stand on records under a source root.
async fn assertions_beneath(ctx: &PreviewContext, source: &SdPath) -> i64 {
	let mut count = 0;
	for reach in ctx.reach(source).await {
		let Some(db) = ctx.index().read_store(reach.source.id).await else {
			continue;
		};
		count += sd_store::read::assertions_beneath(db.pool(), &reach.scope)
			.await
			.unwrap_or(0);
	}
	count
}

#[cfg(test)]
mod tests {

	/// `..` in a path that does not exist is resolved against the name
	/// before it, and a link in the part that exists is still followed.
	mod resolving {
		use super::super::{cyclic_sources, resolve};
		use crate::domain::SdPath;

		fn root() -> (tempfile::TempDir, std::path::PathBuf) {
			let dir = tempfile::tempdir().expect("tempdir");
			let root = dir.path().canonicalize().expect("canonical root");
			std::fs::create_dir_all(root.join("foo/sub")).expect("foo/sub");
			std::fs::create_dir_all(root.join("foobar")).expect("foobar");
			(dir, root)
		}

		#[test]
		fn a_dot_dot_after_a_missing_name_cancels_that_name() {
			let (_dir, root) = root();
			assert_eq!(
				resolve(&root.join("foo/missing/../new")),
				root.join("foo/new")
			);
			assert_eq!(
				resolve(&root.join("foo/a/b/../../c/../d")),
				root.join("foo/d")
			);
			// Several `..` climb out of the existing part too.
			assert_eq!(
				resolve(&root.join("foo/missing/../../foobar/new")),
				root.join("foobar/new")
			);
		}

		#[test]
		fn a_dot_dot_that_ends_the_path_is_resolved() {
			let (_dir, root) = root();
			assert_eq!(resolve(&root.join("foo/missing/..")), root.join("foo"));
		}

		#[test]
		fn a_missing_destination_with_dot_dot_is_checked_against_the_source() {
			let (_dir, root) = root();
			let foo = SdPath::local(root.join("foo"));
			// Lands in foo/new once the `..` is folded.
			let cyclic = cyclic_sources(
				std::slice::from_ref(&foo),
				&SdPath::local(root.join("foo/missing/../new")),
				false,
			);
			assert_eq!(cyclic, vec![foo.clone()]);
			// Lands in foobar/new: not inside foo.
			let cyclic = cyclic_sources(
				std::slice::from_ref(&foo),
				&SdPath::local(root.join("foo/missing/../../foobar/new")),
				false,
			);
			assert!(cyclic.is_empty(), "{cyclic:?}");
		}

		#[cfg(unix)]
		#[test]
		fn a_link_before_a_missing_dot_dot_is_still_followed() {
			let (_dir, root) = root();
			// foobar/link -> foo/sub, so foobar/link/missing/../new is
			// foo/sub/new. Folding the whole path by name would give
			// foobar/link/new and miss the cycle.
			std::os::unix::fs::symlink(root.join("foo/sub"), root.join("foobar/link"))
				.expect("symlink");
			let foo = SdPath::local(root.join("foo"));
			let destination = SdPath::local(root.join("foobar/link/missing/../new"));
			assert_eq!(
				resolve(&root.join("foobar/link/missing/../new")),
				root.join("foo/sub/new")
			);
			assert_eq!(
				cyclic_sources(std::slice::from_ref(&foo), &destination, false),
				vec![foo.clone()]
			);
			// A move of a real folder resolves the destination the same way.
			assert_eq!(
				cyclic_sources(std::slice::from_ref(&foo), &destination, true),
				vec![foo]
			);
		}

		#[cfg(unix)]
		#[test]
		fn a_symlinked_folder_source_is_a_folder_source() {
			let (_dir, root) = root();
			// foobar/linked -> foo, copied into foo/sub: the copy follows
			// the link, so it reads foo while writing into it.
			std::os::unix::fs::symlink(root.join("foo"), root.join("foobar/linked"))
				.expect("symlink");
			let linked = SdPath::local(root.join("foobar/linked"));
			let cyclic = cyclic_sources(
				std::slice::from_ref(&linked),
				&SdPath::local(root.join("foo/sub")),
				false,
			);
			assert_eq!(cyclic, vec![linked.clone()]);
			// A move takes the link itself, which holds nothing beneath it.
			let cyclic = cyclic_sources(
				std::slice::from_ref(&linked),
				&SdPath::local(root.join("foo/sub")),
				true,
			);
			assert!(cyclic.is_empty(), "{cyclic:?}");
		}
	}
	use sd_store::file::FileKind;

	use super::*;
	use crate::{
		domain::SdPathBatch,
		infra::action::preflight::Severity,
		ops::files::{
			copy::input::CopyMethod,
			fixture::{Fixture, T},
			plan::{ChangeKind, SkipReason},
		},
	};

	fn input(sources: &[&std::path::Path], destination: &std::path::Path) -> FileCopyInput {
		FileCopyInput {
			sources: SdPathBatch {
				paths: sources.iter().map(|path| SdPath::local(path)).collect(),
			},
			destination: SdPath::local(destination),
			overwrite: false,
			verify_checksum: false,
			preserve_timestamps: true,
			move_files: false,
			copy_method: CopyMethod::Auto,
			on_conflict: None,
		}
	}

	fn change_at<'a>(plan: &'a FsPlan, path: &std::path::Path) -> Option<&'a ChangeKind> {
		plan.changes
			.iter()
			.find(|change| change.path.path().map(PathBuf::as_path) == Some(path))
			.map(|change| &change.change)
	}

	/// A folder copied beside a folder of the same name plans a merge into
	/// it, file by file, and is refused when copied into itself.
	#[tokio::test]
	async fn a_folder_copy_plans_each_file_and_refuses_a_cycle() {
		let fixture = Fixture::new().await;
		let file = FileKind::File;
		let source = [
			("a.txt", file, 4, T, Some("a"), None, None),
			("same.txt", file, 2, T, Some("s"), None, None),
			("sub/b.txt", file, 3, T, Some("b"), None, None),
		];
		fixture.materialize(&fixture.source, &source);
		fixture.index(&fixture.source, &source).await;
		// The destination already holds a folder of the source's name with
		// one file in common.
		let name = fixture
			.source
			.file_name()
			.expect("name")
			.to_string_lossy()
			.into_owned();
		let target_dir = fixture.destination.join(&name);
		fixture.materialize(
			&target_dir,
			&[("same.txt", file, 2, T, Some("s"), None, None)],
		);
		let present = format!("{name}/same.txt");
		fixture
			.index(
				&fixture.destination,
				&[(present.as_str(), file, 2, T, Some("s"), None, None)],
			)
			.await;

		let copy = input(&[&fixture.source], &fixture.destination);
		let validation = validate(&copy, &fixture.preview())
			.await
			.expect("validated");
		assert!(!validation.refuses(), "{:?}", validation.findings);
		assert!(
			validation
				.findings
				.iter()
				.any(|finding| finding.code == FOLDER_COLLISION),
			"the collision is named"
		);
		assert_eq!(
			validation.facts.executes_on,
			crate::device::get_current_device_slug()
		);

		let plan = preview(&copy, &fixture.preview()).await.expect("planned");
		assert!(plan.handle.is_some(), "the plan is retained for browsing");
		assert_eq!(
			change_at(&plan, &target_dir.join("a.txt")),
			Some(&ChangeKind::Create { size: 4 })
		);
		assert_eq!(
			change_at(&plan, &target_dir.join("same.txt")),
			Some(&ChangeKind::Skip {
				reason: SkipReason::DuplicateCandidate
			})
		);
		assert_eq!(
			change_at(&plan, &target_dir.join("sub")),
			Some(&ChangeKind::CreateDirectory)
		);
		assert_eq!(
			change_at(&plan, &target_dir.join("sub/b.txt")),
			Some(&ChangeKind::Create { size: 3 })
		);
		assert_eq!(plan.summary.creates.files, 2);
		assert_eq!(plan.summary.creates.bytes, 7);
		assert_eq!(plan.roots.len(), 1);
		assert!(!plan.roots[0].consumes);

		let cycle = input(&[&fixture.source], &fixture.source.join("sub"));
		let validation = validate(&cycle, &fixture.preview())
			.await
			.expect("validated");
		assert!(validation.refuses());
		assert!(validation
			.errors()
			.any(|finding| finding.code == CYCLE
				&& finding.path == Some(SdPath::local(&fixture.source))));
	}

	/// A move on one volume is a rename that keeps identity, which the
	/// validation says; the plan consumes the source so both the source and
	/// the destination after the move show.
	#[tokio::test]
	async fn a_move_on_one_volume_is_atomic_and_consumes_its_source() {
		let fixture = Fixture::new().await;
		let file = FileKind::File;
		let source = [("a.txt", file, 4, T, Some("a"), None, None)];
		fixture.materialize(&fixture.source, &source);
		fixture.index(&fixture.source, &source).await;
		fixture.index(&fixture.destination, &[]).await;

		let mut moving = input(&[&fixture.source], &fixture.destination);
		moving.move_files = true;
		let validation = validate(&moving, &fixture.preview())
			.await
			.expect("validated");
		assert!(!validation.refuses(), "{:?}", validation.findings);
		let atomic = validation
			.findings
			.iter()
			.find(|finding| finding.code == ATOMIC)
			.expect("the rename is named");
		assert_eq!(atomic.severity, Severity::Info);
		assert!(!validation
			.findings
			.iter()
			.any(|finding| finding.code == IDENTITY_LOSS));

		let plan = preview(&moving, &fixture.preview()).await.expect("planned");
		assert!(plan.roots.iter().all(|root| root.consumes));
		assert_eq!(plan.summary.creates.files, 1);
	}

	/// A file or folder copied into its own directory with keep both is
	/// written beside the original under a numbered name, which is what a
	/// duplicate is.
	#[tokio::test]
	async fn a_duplicate_is_a_numbered_create_beside_the_original() {
		let fixture = Fixture::new().await;
		let file = FileKind::File;
		let tree = [
			("a.txt", file, 4, T, Some("a"), None, None),
			("sub/b.txt", file, 3, T, Some("b"), None, None),
		];
		fixture.materialize(&fixture.source, &tree);
		fixture.index(&fixture.source, &tree).await;

		let mut duplicate = input(&[&fixture.source.join("a.txt")], &fixture.source);
		duplicate.on_conflict = Some(FileConflictResolution::AutoModifyName);
		let plan = preview(&duplicate, &fixture.preview())
			.await
			.expect("planned");
		assert_eq!(
			change_at(&plan, &fixture.source.join("a (1).txt")),
			Some(&ChangeKind::Create { size: 4 })
		);
		assert_eq!(plan.summary.creates.files, 1);
		assert_eq!(plan.summary.skips.policy.files, 0);

		let mut folder = input(&[&fixture.source.join("sub")], &fixture.source);
		folder.on_conflict = Some(FileConflictResolution::AutoModifyName);
		let validation = validate(&folder, &fixture.preview())
			.await
			.expect("validated");
		let collision = validation
			.findings
			.iter()
			.find(|finding| finding.code == FOLDER_COLLISION)
			.expect("the collision is named");
		assert!(
			collision.message.contains("numbered name"),
			"{}",
			collision.message
		);
		let plan = preview(&folder, &fixture.preview()).await.expect("planned");
		let beside = fixture.source.join("sub (1)");
		assert_eq!(
			change_at(&plan, &beside),
			Some(&ChangeKind::CreateDirectory)
		);
		assert_eq!(
			change_at(&plan, &beside.join("b.txt")),
			Some(&ChangeKind::Create { size: 3 })
		);
		assert_eq!(plan.summary.creates.files, 1);
		assert_eq!(plan.summary.directories_created, 1);
	}

	/// A copy follows a link, so a link to a folder copied onto a folder of
	/// its name plans the merge the job runs, not a file-vs-folder conflict.
	/// A move takes the link itself, which the job refuses onto a folder, so
	/// its plan keeps the conflict.
	#[cfg(unix)]
	#[tokio::test]
	async fn a_copied_link_to_a_folder_plans_the_merge_the_job_runs() {
		let fixture = Fixture::new().await;
		let file = FileKind::File;
		let real = [("real/from-link.txt", file, 4, T, Some("l"), None, None)];
		fixture.materialize(&fixture.other, &real);
		fixture.index(&fixture.other, &real).await;
		let link = fixture.source.join("shared");
		std::os::unix::fs::symlink(fixture.other.join("real"), &link).expect("symlink");
		let there = [("shared/kept.txt", file, 2, T, Some("k"), None, None)];
		fixture.materialize(&fixture.destination, &there);
		fixture.index(&fixture.destination, &there).await;
		let shared = fixture.destination.join("shared");

		let copy = input(&[&link], &fixture.destination);
		let validation = validate(&copy, &fixture.preview())
			.await
			.expect("validated");
		assert!(!validation.refuses(), "{:?}", validation.findings);
		assert!(
			validation
				.findings
				.iter()
				.any(|finding| finding.code == FOLDER_COLLISION),
			"the collision is named: {:?}",
			validation.findings
		);
		let plan = preview(&copy, &fixture.preview()).await.expect("planned");
		assert!(
			!matches!(change_at(&plan, &shared), Some(ChangeKind::Conflict { .. })),
			"{:?}",
			plan.changes
		);
		assert_eq!(
			change_at(&plan, &shared.join("from-link.txt")),
			Some(&ChangeKind::Create { size: 4 })
		);

		let mut moving = copy.clone();
		moving.move_files = true;
		let plan = preview(&moving, &fixture.preview()).await.expect("planned");
		assert_eq!(
			change_at(&plan, &shared),
			Some(&ChangeKind::Conflict {
				kind: crate::ops::files::plan::ConflictKind::FileVsDirectory
			})
		);
	}

	/// A destination written with a trailing separator plans the same
	/// landing as the bare folder. On Windows it is also written in the
	/// verbatim `\\?\` form that `canonicalize` returns, where `/` is not a
	/// separator, so the `\\?\C:\...\dst/` and `\\?\C:\...\dst\` cases run
	/// end to end through validation and preview there.
	#[tokio::test]
	async fn a_destination_with_a_separator_suffix_plans_inside_the_folder() {
		let fixture = Fixture::new().await;
		let file = FileKind::File;
		let source = [("a.txt", file, 4, T, Some("a"), None, None)];
		fixture.materialize(&fixture.source, &source);
		fixture.index(&fixture.source, &source).await;
		fixture.index(&fixture.destination, &[]).await;

		let from = fixture.source.join("a.txt");
		let mut written = vec![format!("{}/", fixture.destination.display())];
		if cfg!(windows) {
			let verbatim = fixture.destination.canonicalize().expect("canonical");
			assert!(
				verbatim.to_string_lossy().starts_with(r"\\?\"),
				"{}",
				verbatim.display()
			);
			written.push(format!(r"{}\", fixture.destination.display()));
			written.push(format!("{}/", verbatim.display()));
			written.push(format!(r"{}\", verbatim.display()));
		}
		for written in written {
			let copy = input(&[&from], std::path::Path::new(&written));
			let validation = validate(&copy, &fixture.preview())
				.await
				.expect("validated");
			assert!(
				!validation.refuses(),
				"{written}: {:?}",
				validation.findings
			);
			let plan = preview(&copy, &fixture.preview()).await.expect("planned");
			// The landing is `dst\a.txt` in whichever spelling was written,
			// never an entry called `dst/`.
			let landed = paths::normalize(std::path::Path::new(&written)).join("a.txt");
			assert!(
				paths::is_within(&landed, &fixture.destination.join("a.txt")),
				"{written}: {}",
				landed.display()
			);
			assert_eq!(
				change_at(&plan, &landed),
				Some(&ChangeKind::Create { size: 4 }),
				"{written}: {:?}",
				plan.changes
			);
			assert_eq!(plan.summary.creates.files, 1, "{written}");
		}
	}

	/// A single file moved to a new name is one move in the plan, and a
	/// source that is not there is an error at its path.
	#[tokio::test]
	async fn a_file_move_is_one_move_and_a_missing_source_refuses() {
		let fixture = Fixture::new().await;
		let file = FileKind::File;
		let source = [("a.txt", file, 4, T, Some("a"), None, None)];
		fixture.materialize(&fixture.source, &source);
		fixture.index(&fixture.source, &source).await;

		let from = fixture.source.join("a.txt");
		let to = fixture.destination.join("renamed.txt");
		let mut moving = input(&[&from], &to);
		moving.move_files = true;
		let plan = preview(&moving, &fixture.preview()).await.expect("planned");
		assert_eq!(
			change_at(&plan, &to),
			Some(&ChangeKind::Move {
				from: SdPath::local(&from)
			})
		);
		assert_eq!(plan.summary.moves.files, 1);

		let missing = input(&[&fixture.source.join("gone.txt")], &fixture.destination);
		let validation = validate(&missing, &fixture.preview())
			.await
			.expect("validated");
		assert!(validation
			.errors()
			.any(|finding| finding.code == SOURCE_MISSING));
	}

	/// A path on another device. `SdPath::local` takes the process-wide slug,
	/// which other tests change, so the local side is spelled `local` too.
	fn elsewhere(path: &std::path::Path) -> SdPath {
		SdPath::physical("another-device".to_string(), path)
	}

	fn here(path: &std::path::Path) -> SdPath {
		SdPath::physical("local".to_string(), path)
	}

	/// A move from `sources` into `destination`, whatever device each is on.
	fn move_of(sources: Vec<SdPath>, destination: SdPath, moving: bool) -> FileCopyInput {
		FileCopyInput {
			sources: SdPathBatch { paths: sources },
			destination,
			overwrite: false,
			verify_checksum: false,
			preserve_timestamps: true,
			move_files: moving,
			copy_method: CopyMethod::Auto,
			on_conflict: None,
		}
	}

	/// A move with a source on another device is refused, naming why, wherever
	/// the batch is checked: the preflight's validation and plan, the builder, and
	/// `files.copy`'s execute, which queues no job. A copy of the same paths is
	/// still a transfer.
	#[tokio::test]
	async fn a_move_across_devices_is_refused_before_a_job_is_queued() {
		use crate::infra::action::LibraryAction;

		let fixture = Fixture::new().await;
		let file = FileKind::File;
		let tree = [("a.txt", file, 4, T, Some("a"), None, None)];
		fixture.materialize(&fixture.source, &tree);
		fixture.index(&fixture.source, &tree).await;
		fixture.index(&fixture.destination, &[]).await;
		let a = fixture.source.join("a.txt");
		let far = std::path::Path::new("/far/b.txt");

		// Several sources where only the later one is on another device, a
		// source on another device alone, and a local source to another device.
		let batches = [
			(vec![here(&a), elsewhere(far)], here(&fixture.destination)),
			(vec![elsewhere(far)], here(&fixture.destination)),
			(vec![here(&a)], elsewhere(&fixture.destination)),
		];
		let jobs_before = fixture
			.library
			.jobs()
			.list_jobs(None)
			.await
			.expect("jobs")
			.len();
		for (sources, destination) in batches {
			let moving = move_of(sources.clone(), destination.clone(), true);

			let validation = validate(&moving, &fixture.preview())
				.await
				.expect("validated");
			assert!(validation.refuses(), "{:?}", validation.findings);
			let refusal = validation
				.errors()
				.find(|finding| finding.code == CROSS_DEVICE)
				.expect("the cross-device move is an error");
			assert!(
				refusal.message.contains("another device"),
				"{}",
				refusal.message
			);
			assert!(refusal.path.is_some());

			let error = preview(&moving, &fixture.preview())
				.await
				.expect_err("a move across devices has no plan");
			let message = error.to_string();
			assert!(
				message.contains(CROSS_DEVICE) && message.contains("another device"),
				"{message}"
			);
			assert!(!message.contains("not on this device"), "{message}");

			let built = FileCopyAction::from_input(moving.clone())
				.expect_err("the builder accepted a move across devices");
			assert!(built.contains(CROSS_DEVICE), "{built}");

			// A hand-built action skips the builder.
			let action = FileCopyAction {
				sources: moving.sources.clone(),
				destination: moving.destination.clone(),
				options: moving.to_copy_options(),
				on_conflict: None,
			};
			let error = action
				.execute(fixture.library.clone(), fixture.core.context.clone())
				.await
				.expect_err("a job was queued");
			let message = error.to_string();
			assert!(
				message.contains(CROSS_DEVICE) && message.contains("another device"),
				"{message}"
			);
		}
		let jobs_after = fixture
			.library
			.jobs()
			.list_jobs(None)
			.await
			.expect("jobs")
			.len();
		assert_eq!(jobs_before, jobs_after, "a job was dispatched");
		assert!(a.exists(), "the source was touched");

		// The same paths as a copy are a transfer: validation passes and says so.
		for (sources, destination) in [
			(vec![here(&a), elsewhere(far)], here(&fixture.destination)),
			(vec![here(&a)], elsewhere(&fixture.destination)),
		] {
			let copying = move_of(sources, destination, false);
			let validation = validate(&copying, &fixture.preview())
				.await
				.expect("validated");
			assert!(!validation.refuses(), "{:?}", validation.findings);
			assert!(validation
				.findings
				.iter()
				.any(|finding| finding.code == CROSS_DEVICE && finding.severity == Severity::Info));
			FileCopyAction::from_input(copying).expect("a copy across devices builds");
		}
	}

	/// A move whose sources are all on the destination's device is not affected.
	#[test]
	fn a_move_on_one_device_is_not_a_cross_device_move() {
		let dir = std::path::Path::new("/tmp");
		let sources = [here(dir), SdPath::local(dir)];
		assert!(cross_device_moves(&sources, &here(dir), true).is_empty());
		let mixed = [here(dir), elsewhere(dir)];
		assert_eq!(
			cross_device_moves(&mixed, &here(dir), true),
			vec![elsewhere(dir)]
		);
		assert!(cross_device_moves(&mixed, &here(dir), false).is_empty());
		assert!(refuse_cross_device_move(&mixed, &here(dir), false).is_ok());
		assert!(refuse_cross_device_move(&mixed, &here(dir), true).is_err());
	}
}
