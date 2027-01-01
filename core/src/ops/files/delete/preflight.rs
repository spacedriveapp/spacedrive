//! Whether a deletion may run, and what would be gone.
//!
//! The warning only an indexed filesystem can give is the point of this
//! check: which of the files being deleted are the last copy of their bytes
//! anywhere in the library. A file's content is looked up by its sampled
//! hash across every store, and one holder in all of them means nothing else
//! has those bytes. For named files that count is cheap enough for
//! validation; for a comparison it is the preview's, which streams the set
//! and puts the flag on each row. A set of duplicates previews as the copies
//! that go beside the copy of each content that stays.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use super::{
	action::FileDeleteAction,
	duplicates::{duplicated_in, keeper_at, other_copies, size_of, surplus},
	input::{DeleteTargets, Duplicates, FileDeleteInput, Keep},
	trashed::{self, Role},
};
use crate::{
	domain::SdPath,
	infra::{
		action::{
			error::ActionError,
			preflight::{
				ExecutionFacts, Finding, PreviewContext, PreviewableAction, ValidatedAction,
				Validation,
			},
		},
		query::QueryError,
	},
	ops::{
		files::plan::{
			ChangeKind, FsPlan, FsPlanSummary, PlanBasis, PlanChanges, PlannedChange, SkipReason,
			StoreRevision,
		},
		paths::{
			compare::{CompareBy, Comparison, Folder, Keyed, Matcher, Side},
			reach::{every_store_in, Reach},
		},
	},
};

pub const REMOTE_ROOT: &str = "delete.remote_root";
pub const MISSING: &str = "delete.missing";
pub const CLOUD_UNSUPPORTED: &str = "delete.cloud_unsupported";
pub const UNTRACKED: &str = "delete.untracked";
pub const LAST_COPY: &str = "delete.last_copy";
pub const NO_SCOPE: &str = "delete.no_scope";
pub const UNHASHED: &str = "delete.unhashed";
pub const UNVERIFIED: &str = "delete.unverified";
pub const OVERLAP: &str = "delete.overlap";

const FILE_ELSEWHERE: &str = "a file is on another device; delete it there with --device";
const FOLDER_ELSEWHERE: &str = "a folder is on another device; delete there with --device";
const SCOPE_ELSEWHERE: &str = "the folder is on another device; delete there with --device";
const KEEPER_ELSEWHERE: &str = "a file to keep is on another device; delete there with --device";
const CLOUD_FILE: &str =
	"a cloud file cannot be deleted here yet; delete it with its cloud service";
const CLOUD_FOLDER: &str = "a cloud folder cannot be compared for deletion here yet";
const CLOUD_SCOPE: &str =
	"copies in a cloud folder cannot be deleted here yet; delete them with its cloud service";
const CLOUD_KEEPER: &str = "a cloud file cannot be the copy to keep yet; keep one on this device";

/// How many files a comparison preview records per last-copy lookup.
const BATCH: usize = 1000;

impl ValidatedAction for FileDeleteAction {
	async fn validate(
		input: &FileDeleteInput,
		ctx: &PreviewContext,
	) -> Result<Validation, ActionError> {
		validate(input, ctx).await
	}
}

impl PreviewableAction for FileDeleteAction {
	type Plan = FsPlan;

	async fn preview(input: FileDeleteInput, ctx: &PreviewContext) -> Result<FsPlan, ActionError> {
		preview(&input, ctx).await
	}
}

crate::register_validate!(FileDeleteAction, "files.delete");
crate::register_preview!(FileDeleteAction, "files.delete");

async fn validate(
	input: &FileDeleteInput,
	ctx: &PreviewContext,
) -> Result<Validation, ActionError> {
	let mut findings = Vec::new();
	let mut facts = ExecutionFacts {
		executes_on: ctx.executes_on(),
		strategy: Some(
			if input.permanent {
				"permanent"
			} else {
				"trash"
			}
			.to_string(),
		),
		..Default::default()
	};

	match &input.targets {
		DeleteTargets::Paths { paths } => {
			let mut named = Vec::new();
			for path in paths {
				if path.is_cloud() {
					findings.push(Finding::error(CLOUD_UNSUPPORTED, CLOUD_FILE).at(path.clone()));
					continue;
				}
				let Some(local) = path.as_local_path() else {
					findings.push(Finding::error(REMOTE_ROOT, FILE_ELSEWHERE).at(path.clone()));
					continue;
				};
				if tokio::fs::symlink_metadata(local).await.is_err() {
					findings.push(Finding::error(MISSING, "a file is not there").at(path.clone()));
					continue;
				}
				named.push(path.clone());
			}
			let files = indexed(ctx, &named).await;
			facts.estimated_files = Some(named.len() as u64);
			facts.estimated_bytes = Some(files.iter().map(|file| file.size).sum());
			let last = last_copies(
				ctx,
				files
					.iter()
					.filter_map(|file| file.sampled.clone())
					.collect(),
			)
			.await;
			let stranded = files
				.iter()
				.filter(|file| {
					file.sampled
						.as_ref()
						.is_some_and(|hash| last.contains(hash))
				})
				.count();
			if stranded > 0 {
				findings.push(Finding::warning(
					LAST_COPY,
					format!(
						"{stranded} of these files are the last copy of their content anywhere in your library"
					),
				));
			}
		}
		DeleteTargets::Comparison { comparison } => {
			for folder in [&comparison.a, &comparison.b] {
				if let Some(finding) = not_here(folder, FOLDER_ELSEWHERE, CLOUD_FOLDER) {
					findings.push(finding);
				} else if ctx.reach(folder).await.is_empty() {
					findings.push(
						Finding::error(
							UNTRACKED,
							"a folder is outside every tracked source; the comparison needs its index",
						)
						.at(folder.clone()),
					);
				}
			}
			findings.extend(overlapping(comparison).await);
		}
		DeleteTargets::Duplicates { duplicates } => {
			validate_duplicates(duplicates, ctx, &mut findings, &mut facts).await?;
		}
	}

	Ok(Validation { findings, facts })
}

/// The first target this device cannot delete from, found from the paths
/// alone. The action and the job refuse on it, since only a dispatch over
/// the wire is validated first.
pub(super) fn out_of_reach(targets: &DeleteTargets) -> Option<Finding> {
	match targets {
		DeleteTargets::Paths { paths } => file_out_of_reach(paths),
		DeleteTargets::Comparison { comparison } => [&comparison.a, &comparison.b]
			.into_iter()
			.find_map(|folder| not_here(folder, FOLDER_ELSEWHERE, CLOUD_FOLDER)),
		DeleteTargets::Duplicates { duplicates } => duplicates
			.scope
			.as_ref()
			.and_then(|scope| not_here(scope, SCOPE_ELSEWHERE, CLOUD_SCOPE))
			.or_else(|| match &duplicates.keep {
				Keep::First => None,
				Keep::These { paths } => paths
					.iter()
					.find_map(|path| not_here(path, KEEPER_ELSEWHERE, CLOUD_KEEPER)),
			}),
	}
}

/// A refusal when the two folders of a comparison are one folder, or one is
/// inside the other. A file would then be matched with itself and removed as
/// its own copy. Folders are compared by canonical path and by file number,
/// so a link or another spelling of one folder counts. A folder that cannot
/// be checked is refused too.
pub(super) async fn overlapping(comparison: &Comparison) -> Option<Finding> {
	let (Some(a), Some(b)) = (comparison.a.as_local_path(), comparison.b.as_local_path()) else {
		return None;
	};
	let (a, b) = (a.to_path_buf(), b.to_path_buf());
	let checked = tokio::task::spawn_blocking(move || folders_overlap(&a, &b))
		.await
		.unwrap_or_else(|error| Err(std::io::Error::other(error)));
	let message = match checked {
		Ok(false) => return None,
		Ok(true) => "the folder to delete from and the folder to keep overlap, so a file would be matched with itself; name two separate folders".to_string(),
		Err(error) => format!(
			"could not check whether the two folders overlap, so nothing was deleted: {error}"
		),
	};
	Some(Finding::error(OVERLAP, message).at(comparison.a.clone()))
}

fn folders_overlap(a: &std::path::Path, b: &std::path::Path) -> std::io::Result<bool> {
	use crate::service::network::protocol::staged_receive::numbers;
	let (a, b) = (std::fs::canonicalize(a)?, std::fs::canonicalize(b)?);
	if a.starts_with(&b) || b.starts_with(&a) {
		return Ok(true);
	}
	aliased(&a, &b, &numbers)
}

/// Whether one of two canonical folders is the other, or inside it, under
/// another spelling. One folder can have two canonical paths, such as through
/// a macOS firmlink or a bind mount. `read` gives the `(volume, file)` numbers
/// of a path.
///
/// An alias of the outer folder is on the outer folder's volume, so an
/// ancestor on another volume cannot be it and is skipped, whatever file
/// number it reports. Where a file number cannot tell two folders apart
/// (zero, or all ones for an ID a filesystem does not keep) on the outer
/// folder, or on an ancestor sharing its volume, they are not assumed to be
/// separate: the check fails and the comparison is refused. So is a path
/// whose numbers cannot be read, as its volume is not known.
fn aliased(
	a: &std::path::Path,
	b: &std::path::Path,
	read: &dyn Fn(&std::path::Path) -> std::io::Result<(u64, u64)>,
) -> std::io::Result<bool> {
	use crate::service::network::protocol::staged_receive::identifies;
	let within = |inner: &std::path::Path, outer: &std::path::Path| -> std::io::Result<bool> {
		let unknown = |path: &std::path::Path| {
			std::io::Error::other(format!(
				"{} has no file number that tells it from another folder",
				path.display()
			))
		};
		let (outer_volume, outer_file) = read(outer)?;
		if !identifies(outer_file) {
			return Err(unknown(outer));
		}
		for ancestor in inner.ancestors() {
			let (volume, file) = read(ancestor)?;
			if volume != outer_volume {
				continue;
			}
			if !identifies(file) {
				return Err(unknown(ancestor));
			}
			if file == outer_file {
				return Ok(true);
			}
		}
		Ok(false)
	};
	Ok(within(a, b)? || within(b, a)?)
}

/// Why a folder or a file to keep cannot be used on this device, if it cannot:
/// `cloud` for a cloud path, `elsewhere` for any other path that is not local.
fn not_here(path: &SdPath, elsewhere: &str, cloud: &str) -> Option<Finding> {
	if path.as_local_path().is_some() {
		return None;
	}
	let finding = if path.is_cloud() {
		Finding::error(CLOUD_UNSUPPORTED, cloud)
	} else {
		Finding::error(REMOTE_ROOT, elsewhere)
	};
	Some(finding.at(path.clone()))
}

/// The first of the named files that is in the cloud or on another device. A
/// content path passes: the job resolves it, then asks again.
pub(super) fn file_out_of_reach(paths: &[SdPath]) -> Option<Finding> {
	paths.iter().find_map(|path| {
		let finding = match path {
			SdPath::Cloud { .. } => Finding::error(CLOUD_UNSUPPORTED, CLOUD_FILE),
			SdPath::Physical { .. } if !path.is_local() => {
				Finding::error(REMOTE_ROOT, FILE_ELSEWHERE)
			}
			_ => return None,
		};
		Some(finding.at(path.clone()))
	})
}

/// A finding as an error message, with the path it is about.
pub(super) fn describe(finding: Finding) -> String {
	match finding.path {
		Some(path) => format!("{}: {path}", finding.message),
		None => finding.message,
	}
}

/// A scope that is tracked, chosen copies that are there and hashed, and
/// for chosen copies the count of what would go and how many pairs rest
/// on a sampled hash alone.
async fn validate_duplicates(
	duplicates: &Duplicates,
	ctx: &PreviewContext,
	findings: &mut Vec<Finding>,
	facts: &mut ExecutionFacts,
) -> Result<(), ActionError> {
	if let Some(scope) = &duplicates.scope {
		if let Some(finding) = not_here(scope, SCOPE_ELSEWHERE, CLOUD_SCOPE) {
			findings.push(finding);
		} else if ctx.reach(scope).await.is_empty() {
			findings.push(
				Finding::error(
					UNTRACKED,
					"the folder is outside every tracked source; finding copies needs its index",
				)
				.at(scope.clone()),
			);
		}
	}
	match &duplicates.keep {
		Keep::First => {
			if duplicates.scope.is_none() {
				findings.push(Finding::error(
					NO_SCOPE,
					"keeping the first copy needs a folder to look in",
				));
			}
		}
		Keep::These { paths } => {
			let mut kept = Vec::new();
			for path in paths {
				let Some(local) = path.as_local_path() else {
					findings.extend(not_here(path, KEEPER_ELSEWHERE, CLOUD_KEEPER));
					continue;
				};
				if tokio::fs::symlink_metadata(local).await.is_err() {
					findings.push(
						Finding::error(MISSING, "a file to keep is not there").at(path.clone()),
					);
					continue;
				}
				let chosen = std::slice::from_ref(path);
				if let Some(finding) =
					trashed::keeper_refused(ctx.volumes(), ctx.index(), chosen).await
				{
					findings.push(finding);
					continue;
				}
				match keeper_at(ctx.volumes(), ctx.index(), path).await {
					Some(file) if file.entry.sampled_hash.is_some() => kept.push(file),
					_ => findings.push(
						Finding::error(
							UNHASHED,
							"a file to keep has not been hashed yet, so its copies cannot be found",
						)
						.at(path.clone()),
					),
				}
			}
			let reaches = match &duplicates.scope {
				Some(scope) => ctx.reach(scope).await,
				None => every_store_in(ctx.index(), ctx.library().id()),
			};
			let hashes: Vec<String> = kept
				.iter()
				.filter_map(|file| file.entry.sampled_hash.clone())
				.collect();
			let kept_paths: HashSet<PathBuf> = kept.iter().map(|file| file.path.clone()).collect();
			let copies = other_copies(
				ctx.index(),
				&reaches,
				&hashes,
				&kept_paths,
				duplicates.min_size.unwrap_or(0),
			)
			.await
			.map_err(read_failed)?;
			let (copies, left) = trashed::set_aside(copies);
			if !left.is_empty() {
				findings.push(Finding::info(
					trashed::IN_TRASH,
					format!(
						"{} other copies are in the trash and are left there",
						left.len()
					),
				));
			}
			facts.estimated_files = Some(copies.len() as u64);
			facts.estimated_bytes = Some(copies.iter().map(|copy| size_of(&copy.entry)).sum());
			let unverified = copies
				.iter()
				.chain(kept.iter())
				.filter(|file| file.entry.integrity_hash.is_none())
				.count();
			if unverified > 0 {
				findings.push(Finding::info(
					UNVERIFIED,
					format!(
						"{unverified} of these copies match on a sampled hash alone; the job reads each in full before removing it"
					),
				));
			}
		}
	}
	Ok(())
}

async fn preview(input: &FileDeleteInput, ctx: &PreviewContext) -> Result<FsPlan, ActionError> {
	let device = crate::device::get_current_device_slug();
	let mut summary = FsPlanSummary::default();
	let mut changes = PlanChanges::default();
	let mut revisions: Vec<StoreRevision> = Vec::new();

	match &input.targets {
		DeleteTargets::Paths { paths } => {
			let files = indexed(ctx, paths).await;
			let last = last_copies(
				ctx,
				files
					.iter()
					.filter_map(|file| file.sampled.clone())
					.collect(),
			)
			.await;
			for file in files {
				let change = ChangeKind::Delete {
					last_copy: file
						.sampled
						.as_ref()
						.is_some_and(|hash| last.contains(hash)),
				};
				summary.count(&change, file.size);
				changes.push(PlannedChange {
					path: file.path,
					change,
				});
			}
		}
		DeleteTargets::Comparison { comparison } => {
			let (mut a, mut b) = (
				folder(ctx, &comparison.a, comparison.include_hidden).await?,
				folder(ctx, &comparison.b, comparison.include_hidden).await?,
			);
			for (source, revision) in a
				.revisions()
				.await
				.map_err(read_failed)?
				.into_iter()
				.chain(b.revisions().await.map_err(read_failed)?)
			{
				if !revisions.iter().any(|known| known.source == source) {
					revisions.push(StoreRevision { source, revision });
				}
			}
			let mut matcher = match comparison.by {
				CompareBy::Path => Matcher::by_path(&mut a, &mut b),
				CompareBy::Content => Matcher::by_content(&mut a, &b, Side::A),
			};
			// The last-copy lookup is one query per batch across every
			// store, so the stream is recorded in batches rather than per file.
			let mut batch = Vec::new();
			loop {
				let next = matcher.next().await.map_err(read_failed)?;
				let drained = next.is_none();
				if let Some(sorted) = next.filter(|sorted| sorted.set == comparison.show) {
					batch.push(sorted);
				}
				if batch.len() >= BATCH || (drained && !batch.is_empty()) {
					let (go, stay) =
						trashed::split(&matcher, comparison, std::mem::take(&mut batch))
							.await
							.map_err(read_failed)?;
					for file in stay {
						let change = ChangeKind::Skip {
							reason: SkipReason::InTrash,
						};
						summary.count(&change, size_of(&file.entry));
						changes.push(PlannedChange {
							path: SdPath::Physical {
								device_slug: device.clone(),
								path: file.path,
							},
							change,
						});
					}
					record_batch(ctx, &device, go, &mut summary, &mut changes).await;
				}
				if drained {
					break;
				}
			}
		}
		DeleteTargets::Duplicates { duplicates } => {
			let reaches = match &duplicates.scope {
				Some(scope) => ctx.reach(scope).await,
				None => every_store_in(ctx.index(), ctx.library().id()),
			};
			if reaches.is_empty() {
				return Err(ActionError::InvalidInput(
					"the folder is not in a tracked source".to_string(),
				));
			}
			for reach in &reaches {
				let Some(db) = ctx.index().read_store(reach.source.id).await else {
					continue;
				};
				let revision = db.revision().await.map_err(store_failed)?;
				if !revisions
					.iter()
					.any(|known| known.source == reach.source.id)
				{
					revisions.push(StoreRevision {
						source: reach.source.id,
						revision: revision.value,
					});
				}
			}
			let min_size = duplicates.min_size.unwrap_or(0);
			let mut note = |file: Keyed, role: Role| {
				let size = size_of(&file.entry);
				let change = match role {
					Role::Stays => ChangeKind::Skip {
						reason: SkipReason::Policy,
					},
					Role::Goes => ChangeKind::Delete { last_copy: false },
					Role::Trashed => ChangeKind::Skip {
						reason: SkipReason::InTrash,
					},
				};
				summary.count(&change, size);
				changes.push(PlannedChange {
					path: SdPath::Physical {
						device_slug: device.clone(),
						path: file.path,
					},
					change,
				});
			};
			match &duplicates.keep {
				Keep::First => {
					let duplicated = duplicated_in(ctx.index(), &reaches, min_size)
						.await
						.map_err(read_failed)?;
					for (file, role) in surplus(ctx.index(), &reaches, &duplicated)
						.await
						.map_err(read_failed)?
					{
						note(file, role);
					}
				}
				Keep::These { paths } => {
					if let Some(finding) =
						trashed::keeper_refused(ctx.volumes(), ctx.index(), paths).await
					{
						return Err(ActionError::InvalidInput(describe(finding)));
					}
					let mut kept = Vec::new();
					for path in paths {
						if let Some(file) = keeper_at(ctx.volumes(), ctx.index(), path).await {
							if file.entry.sampled_hash.is_some() {
								kept.push(file);
							}
						}
					}
					let hashes: Vec<String> = kept
						.iter()
						.filter_map(|file| file.entry.sampled_hash.clone())
						.collect();
					let kept_paths: HashSet<PathBuf> =
						kept.iter().map(|file| file.path.clone()).collect();
					let copies =
						other_copies(ctx.index(), &reaches, &hashes, &kept_paths, min_size)
							.await
							.map_err(read_failed)?;
					for file in kept {
						note(file, Role::Stays);
					}
					let (copies, left) = trashed::set_aside(copies);
					for file in copies {
						note(file, Role::Goes);
					}
					for file in left {
						note(file, Role::Trashed);
					}
				}
			}
		}
	}

	let (changes, truncated) = changes.finish();
	Ok(ctx.plans().retain(FsPlan {
		handle: None,
		basis: PlanBasis::Index { revisions },
		roots: Vec::new(),
		summary,
		changes,
		truncated,
	}))
}

/// A named file as its store knows it.
struct Indexed {
	path: SdPath,
	size: u64,
	sampled: Option<String>,
}

/// What the index knows of each named local file: its size and the sampled
/// hash its content is keyed by. A file the index does not hold is listed
/// with what the filesystem says of it and no content to look up.
async fn indexed(ctx: &PreviewContext, paths: &[SdPath]) -> Vec<Indexed> {
	let mut files = Vec::with_capacity(paths.len());
	for path in paths {
		let Some(local) = path.as_local_path() else {
			continue;
		};
		let mut found = None;
		for reach in ctx.reach(path).await {
			if !reach.prefix.is_empty() {
				continue;
			}
			let Some(db) = ctx.index().read_store(reach.source.id).await else {
				continue;
			};
			if let Ok(Some(entry)) = sd_store::read::entry_by_path(db.pool(), &reach.scope).await {
				found = Some(Indexed {
					path: path.clone(),
					size: entry.size.unwrap_or(0).max(0) as u64,
					sampled: entry.sampled_hash,
				});
				break;
			}
		}
		files.push(
			found.unwrap_or(Indexed {
				path: path.clone(),
				size: tokio::fs::symlink_metadata(local)
					.await
					.map(|meta| meta.len())
					.unwrap_or(0),
				sampled: None,
			}),
		);
	}
	files
}

/// Which of `hashes` one record in the whole library holds: the contents a
/// deletion would remove the last copy of.
pub(crate) async fn last_copies(ctx: &PreviewContext, hashes: Vec<String>) -> HashSet<String> {
	if hashes.is_empty() {
		return HashSet::new();
	}
	let mut holders: HashMap<String, i64> = HashMap::new();
	for reach in every_store_in(ctx.index(), ctx.library().id()) {
		let Some(db) = ctx.index().read_store(reach.source.id).await else {
			continue;
		};
		if let Ok(counts) = sd_store::read::content_holders(db.pool(), &hashes).await {
			for (hash, count) in counts {
				*holders.entry(hash).or_default() += count;
			}
		}
	}
	hashes
		.into_iter()
		.filter(|hash| holders.get(hash).copied().unwrap_or(0) <= 1)
		.collect()
}

/// One side of the comparison, open to stream.
async fn folder(
	ctx: &PreviewContext,
	path: &SdPath,
	include_hidden: bool,
) -> Result<Folder, ActionError> {
	let reached: Vec<Reach> = ctx.reach(path).await;
	if reached.is_empty() {
		return Err(ActionError::InvalidInput(format!(
			"{path} is not in a tracked source"
		)));
	}
	Folder::open(ctx.index(), reached, include_hidden, None)
		.await
		.map_err(read_failed)
}

/// Note a batch of files the comparison sorted into the deleted set, each
/// flagged when it is the last copy of its content.
async fn record_batch(
	ctx: &PreviewContext,
	device: &str,
	batch: Vec<Keyed>,
	summary: &mut FsPlanSummary,
	changes: &mut PlanChanges,
) {
	let hashes: Vec<String> = batch
		.iter()
		.filter_map(|file| file.entry.sampled_hash.clone())
		.collect();
	let last = last_copies(ctx, hashes).await;
	for file in batch {
		let size = file.entry.size.unwrap_or(0).max(0) as u64;
		let change = ChangeKind::Delete {
			last_copy: file
				.entry
				.sampled_hash
				.as_ref()
				.is_some_and(|hash| last.contains(hash)),
		};
		summary.count(&change, size);
		changes.push(PlannedChange {
			path: SdPath::Physical {
				device_slug: device.to_string(),
				path: file.path,
			},
			change,
		});
	}
}

fn read_failed(error: QueryError) -> ActionError {
	ActionError::Internal(error.to_string())
}

fn store_failed(error: sd_store::Error) -> ActionError {
	ActionError::Internal(error.to_string())
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use sd_store::file::FileKind;

	use super::*;
	use crate::{
		infra::job::output::JobOutput,
		ops::{
			files::{
				delete::job::{DeleteJob, DeleteMode},
				fixture::{Entry, Fixture, T},
			},
			paths::compare::{CompareSet, Comparison},
		},
	};

	/// Four files of three contents: `x.jpg` twice, `y.jpg` twice under one
	/// folder, and one file nothing else holds.
	fn duplicated_tree() -> [Entry<'static>; 5] {
		let file = FileKind::File;
		[
			("a/x.jpg", file, 4, T, Some("h1"), None, None),
			("b/x.jpg", file, 4, T, Some("h1"), None, None),
			("c/y.jpg", file, 3, T, Some("h2"), None, None),
			("c/z.jpg", file, 3, T, Some("h2"), None, None),
			("d/only.jpg", file, 5, T, Some("u"), None, None),
		]
	}

	/// A file-number reader over a table of paths. A path not in the table
	/// cannot be read.
	fn reader<'a>(
		table: &'a [(&'a str, (u64, u64))],
	) -> impl Fn(&std::path::Path) -> std::io::Result<(u64, u64)> + 'a {
		move |path| {
			table
				.iter()
				.find(|(name, _)| std::path::Path::new(name) == path)
				.map(|&(_, numbers)| numbers)
				.ok_or_else(|| std::io::Error::other("unreadable"))
		}
	}

	fn aliased_with(table: &[(&str, (u64, u64))]) -> std::io::Result<bool> {
		aliased(
			std::path::Path::new("/keep/inner"),
			std::path::Path::new("/delete"),
			&reader(table),
		)
	}

	/// An ancestor on another volume cannot be an alias of the outer folder,
	/// so its file number, even one that tells nothing, does not refuse.
	#[test]
	fn an_unnumbered_ancestor_on_another_volume_passes() {
		for file in [0, u64::MAX] {
			let table = [
				("/delete", (1, 50)),
				("/keep/inner", (2, 70)),
				("/keep", (2, file)),
				("/", (2, 2)),
			];
			assert!(!aliased_with(&table).expect("checked"), "file {file}");
		}
	}

	/// An ancestor on the outer folder's volume that has no usable number
	/// could be the outer folder, so the check is refused.
	#[test]
	fn an_unnumbered_ancestor_on_the_same_volume_refuses() {
		for file in [0, u64::MAX] {
			let table = [
				("/delete", (1, 50)),
				("/keep/inner", (1, 70)),
				("/keep", (1, file)),
				("/", (1, 2)),
			];
			assert!(aliased_with(&table).is_err(), "file {file}");
		}
	}

	/// An outer folder whose number tells nothing is refused, on whatever
	/// volume the ancestors are.
	#[test]
	fn an_unnumbered_outer_folder_refuses() {
		for file in [0, u64::MAX] {
			let table = [
				("/delete", (1, file)),
				("/keep/inner", (2, 70)),
				("/keep", (2, 60)),
				("/", (2, 2)),
			];
			assert!(aliased_with(&table).is_err(), "file {file}");
		}
	}

	/// A path whose numbers cannot be read has no known volume and is refused.
	#[test]
	fn an_unreadable_ancestor_refuses() {
		let table = [
			("/delete", (1, 50)),
			("/keep/inner", (2, 70)),
			("/", (2, 2)),
		];
		assert!(aliased_with(&table).is_err());
	}

	/// An ancestor with the outer folder's volume and file number is the
	/// outer folder under another spelling.
	#[test]
	fn an_ancestor_with_the_outer_identity_overlaps() {
		let table = [
			("/delete", (1, 50)),
			("/keep/inner", (1, 70)),
			("/keep", (1, 50)),
			("/", (1, 2)),
		];
		assert!(aliased_with(&table).expect("checked"));
	}

	/// The same file number on another volume is another folder.
	#[test]
	fn the_same_file_number_on_another_volume_is_not_the_folder() {
		let table = [
			("/delete", (1, 50)),
			("/keep/inner", (2, 70)),
			("/keep", (2, 50)),
			("/", (2, 2)),
		];
		assert!(!aliased_with(&table).expect("checked"));
	}

	/// Two real folders still overlap when one is in the other.
	#[test]
	fn a_folder_inside_another_overlaps() {
		let root = tempfile::tempdir().expect("tempdir");
		let inner = root.path().join("inner");
		std::fs::create_dir(&inner).expect("create");
		assert!(folders_overlap(root.path(), &inner).expect("checked"));
	}

	fn change_at(plan: &FsPlan, path: &std::path::Path) -> Option<ChangeKind> {
		plan.changes
			.iter()
			.find(|change| change.path.path().map(PathBuf::as_path) == Some(path))
			.map(|change| change.change.clone())
	}

	async fn run(fixture: &Fixture, targets: DeleteTargets) -> usize {
		let handle = fixture
			.library
			.jobs()
			.dispatch(DeleteJob::new(targets, DeleteMode::Permanent))
			.await
			.expect("dispatched");
		let output = tokio::time::timeout(Duration::from_secs(30), handle.wait())
			.await
			.expect("in time")
			.expect("completed");
		match output {
			JobOutput::FileDelete { deleted_count, .. } => deleted_count,
			other => panic!("not a delete output: {other:?}"),
		}
	}

	/// Of each duplicated content beneath the folder the first copy in walk
	/// order stays, previewed as kept, and the job removes the rest after
	/// reading them.
	#[tokio::test]
	async fn the_first_copy_stays_and_the_others_go() {
		let fixture = Fixture::new().await;
		let tree = duplicated_tree();
		fixture.materialize(&fixture.source, &tree);
		fixture.index(&fixture.source, &tree).await;

		let targets = DeleteTargets::Duplicates {
			duplicates: Duplicates {
				scope: Some(SdPath::local(&fixture.source)),
				keep: Keep::First,
				min_size: None,
			},
		};
		let input = delete(targets.clone());
		let validation = validate(&input, &fixture.preview())
			.await
			.expect("validated");
		assert!(!validation.refuses(), "{:?}", validation.findings);

		let plan = preview(&input, &fixture.preview()).await.expect("planned");
		let kept = ChangeKind::Skip {
			reason: SkipReason::Policy,
		};
		let gone = ChangeKind::Delete { last_copy: false };
		assert_eq!(
			change_at(&plan, &fixture.source.join("a/x.jpg")),
			Some(kept.clone())
		);
		assert_eq!(
			change_at(&plan, &fixture.source.join("b/x.jpg")),
			Some(gone.clone())
		);
		assert_eq!(
			change_at(&plan, &fixture.source.join("c/y.jpg")),
			Some(kept)
		);
		assert_eq!(
			change_at(&plan, &fixture.source.join("c/z.jpg")),
			Some(gone)
		);
		assert_eq!(change_at(&plan, &fixture.source.join("d/only.jpg")), None);
		assert_eq!(plan.summary.deletes.files, 2);
		assert_eq!(plan.summary.deletes.bytes, 7);
		assert_eq!(plan.summary.skips.policy.files, 2);

		assert_eq!(run(&fixture, targets).await, 2);
		for (path, present) in [
			("a/x.jpg", true),
			("b/x.jpg", false),
			("c/y.jpg", true),
			("c/z.jpg", false),
			("d/only.jpg", true),
		] {
			assert_eq!(fixture.source.join(path).exists(), present, "{path}");
		}
	}

	/// Chosen copies stay wherever they are, every other copy of their
	/// content goes, and a copy that is not hashed cannot be chosen.
	#[tokio::test]
	async fn chosen_copies_stay() {
		let fixture = Fixture::new().await;
		let tree = duplicated_tree();
		fixture.materialize(&fixture.source, &tree);
		fixture.index(&fixture.source, &tree).await;

		let keep = SdPath::local(fixture.source.join("b/x.jpg"));
		let targets = DeleteTargets::Duplicates {
			duplicates: Duplicates {
				scope: None,
				keep: Keep::These {
					paths: vec![keep.clone()],
				},
				min_size: None,
			},
		};
		let input = delete(targets.clone());
		let validation = validate(&input, &fixture.preview())
			.await
			.expect("validated");
		assert!(!validation.refuses(), "{:?}", validation.findings);
		assert_eq!(validation.facts.estimated_files, Some(1));
		assert_eq!(validation.facts.estimated_bytes, Some(4));
		assert!(validation
			.findings
			.iter()
			.any(|finding| finding.code == UNVERIFIED));

		let plan = preview(&input, &fixture.preview()).await.expect("planned");
		assert_eq!(
			change_at(&plan, &fixture.source.join("b/x.jpg")),
			Some(ChangeKind::Skip {
				reason: SkipReason::Policy
			})
		);
		assert_eq!(
			change_at(&plan, &fixture.source.join("a/x.jpg")),
			Some(ChangeKind::Delete { last_copy: false })
		);
		assert_eq!(plan.changes.len(), 2);

		assert_eq!(run(&fixture, targets).await, 1);
		assert!(!fixture.source.join("a/x.jpg").exists());
		assert!(fixture.source.join("b/x.jpg").exists());
		assert!(
			fixture.source.join("c/z.jpg").exists(),
			"untouched content stays"
		);

		std::fs::write(fixture.source.join("d/fresh.jpg"), b"fresh").expect("file");
		let unhashed = delete(DeleteTargets::Duplicates {
			duplicates: Duplicates {
				scope: None,
				keep: Keep::These {
					paths: vec![SdPath::local(fixture.source.join("d/fresh.jpg"))],
				},
				min_size: None,
			},
		});
		let validation = validate(&unhashed, &fixture.preview())
			.await
			.expect("validated");
		assert!(validation.errors().any(|finding| finding.code == UNHASHED));
	}

	fn delete(targets: DeleteTargets) -> FileDeleteInput {
		FileDeleteInput {
			targets,
			permanent: false,
			recursive: true,
		}
	}

	/// The last copy of a content anywhere in the library is counted in the
	/// warning and flagged on its row; a content held elsewhere is not.
	#[tokio::test]
	async fn the_last_copy_is_warned_of_and_flagged() {
		let fixture = Fixture::new().await;
		let file = FileKind::File;
		let source = [
			("unique.txt", file, 6, T, Some("u"), None, None),
			("same.txt", file, 4, T, Some("s"), None, None),
		];
		let other = [("same.txt", file, 4, T, Some("s"), None, None)];
		fixture.materialize(&fixture.source, &source);
		fixture.index(&fixture.source, &source).await;
		fixture.materialize(&fixture.destination, &other);
		fixture.index(&fixture.destination, &other).await;

		let unique = SdPath::local(fixture.source.join("unique.txt"));
		let same = SdPath::local(fixture.source.join("same.txt"));
		let input = delete(DeleteTargets::Paths {
			paths: vec![unique.clone(), same.clone()],
		});
		let validation = validate(&input, &fixture.preview())
			.await
			.expect("validated");
		assert!(!validation.refuses(), "{:?}", validation.findings);
		let warning = validation
			.findings
			.iter()
			.find(|finding| finding.code == LAST_COPY)
			.expect("the last copy is warned of");
		assert!(
			warning.message.starts_with("1 of these files"),
			"{}",
			warning.message
		);
		assert_eq!(validation.facts.estimated_files, Some(2));
		assert_eq!(validation.facts.estimated_bytes, Some(10));

		let plan = preview(&input, &fixture.preview()).await.expect("planned");
		let flag = |path: &SdPath| {
			plan.changes
				.iter()
				.find(|change| &change.path == path)
				.map(|change| change.change.clone())
		};
		assert_eq!(flag(&unique), Some(ChangeKind::Delete { last_copy: true }));
		assert_eq!(flag(&same), Some(ChangeKind::Delete { last_copy: false }));
		assert_eq!(plan.summary.deletes.files, 2);
		assert_eq!(plan.summary.deletes.bytes, 10);

		let gone = delete(DeleteTargets::Paths {
			paths: vec![SdPath::local(fixture.source.join("gone.txt"))],
		});
		let validation = validate(&gone, &fixture.preview())
			.await
			.expect("validated");
		assert!(validation.errors().any(|finding| finding.code == MISSING));
	}

	/// A comparison target previews exactly the set it names, from the
	/// index, with each row's flag.
	#[tokio::test]
	async fn a_comparison_previews_the_set_it_names() {
		let fixture = Fixture::new().await;
		let file = FileKind::File;
		let source = [
			("unique.txt", file, 6, T, Some("u"), None, None),
			("same.txt", file, 4, T, Some("s"), None, None),
		];
		let other = [("same.txt", file, 4, T, Some("s"), None, None)];
		fixture.index(&fixture.source, &source).await;
		fixture.index(&fixture.destination, &other).await;

		let input = delete(DeleteTargets::Comparison {
			comparison: Comparison {
				a: SdPath::local(&fixture.source),
				b: SdPath::local(&fixture.destination),
				by: CompareBy::Path,
				show: CompareSet::Both,
				include_hidden: false,
			},
		});
		let validation = validate(&input, &fixture.preview())
			.await
			.expect("validated");
		assert!(!validation.refuses(), "{:?}", validation.findings);

		let plan = preview(&input, &fixture.preview()).await.expect("planned");
		assert_eq!(plan.changes.len(), 1);
		assert_eq!(
			plan.changes[0].path,
			SdPath::local(fixture.source.join("same.txt"))
		);
		assert_eq!(
			plan.changes[0].change,
			ChangeKind::Delete { last_copy: false }
		);
		let PlanBasis::Index { revisions } = &plan.basis else {
			panic!("not read from the index: {:?}", plan.basis);
		};
		assert_eq!(revisions.len(), 2, "both stores are named");

		let untracked = delete(DeleteTargets::Comparison {
			comparison: Comparison {
				a: SdPath::local(&fixture.source),
				b: SdPath::local(std::env::temp_dir().join("nowhere-tracked")),
				by: CompareBy::Path,
				show: CompareSet::Both,
				include_hidden: false,
			},
		});
		let validation = validate(&untracked, &fixture.preview())
			.await
			.expect("validated");
		assert!(validation.errors().any(|finding| finding.code == UNTRACKED));
	}
}
