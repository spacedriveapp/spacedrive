//! What merging a folder into one already there came to, for the copy job.
//!
//! The merge says what it did with each item. A move is also judged by what is
//! still at the source, which may have gained something since.

use std::{
	collections::HashSet,
	io,
	path::{Path, PathBuf},
};

use super::job::CopyError;
use crate::ops::files::{
	merge::{job::MergeOutcome, MergeResult},
	plan::{ConflictKind, SkipReason},
};

/// What earlier runs of a copy put into a folder that was there before the
/// job, which the resumed run reads again.
#[derive(Default)]
pub(super) struct Earlier {
	pub(super) placed: HashSet<PathBuf>,
	/// How many of them are already counted as copied.
	pub(super) counted: usize,
	/// No other source lands in the same folder, so `placed` is this one's.
	pub(super) only_source: bool,
}

#[derive(Default)]
pub(super) struct MergedFolder {
	pub(super) copied: usize,
	pub(super) skipped: usize,
	pub(super) bytes: u64,
	pub(super) failed: Vec<CopyError>,
	/// Items a move left at the source on purpose, because the destination
	/// has something else with their name.
	pub(super) kept: Vec<String>,
	/// A file was written at the destination, whether or not its source could
	/// be removed, so a move counts none of it as moved.
	pub(super) landed: bool,
}

impl MergedFolder {
	/// `made_folder` says this job made the destination folder before it was
	/// interrupted. The copies in there are then its own, and an item that
	/// differs from its copy changed since, which nobody chose to skip. The
	/// same goes for the files `earlier` runs copied.
	pub(super) async fn of(
		outcomes: &[MergeOutcome],
		source: &Path,
		destination: &Path,
		is_move: bool,
		made_folder: bool,
		mut earlier: Earlier,
	) -> Self {
		let mut merged = Self::default();
		let mut accounted_for = HashSet::new();
		for outcome in outcomes {
			let from = source.join(&outcome.path);
			let to = destination.join(&outcome.path);
			let stayed = is_move && tokio::fs::symlink_metadata(&from).await.is_ok();
			merged.landed |= match &outcome.result {
				MergeResult::Copied { .. } | MergeResult::Replaced { .. } => true,
				MergeResult::Failed { .. } => outcome.copy_kept,
				_ => false,
			};
			let ours = earlier.placed.contains(&to);
			let changed = made_folder || (ours && earlier.only_source);
			let error = match &outcome.result {
				MergeResult::CreatedDirectory | MergeResult::MergedInto => continue,
				MergeResult::Copied { bytes } | MergeResult::Replaced { bytes } if !stayed => {
					merged.copied += 1;
					merged.bytes += bytes;
					continue;
				}
				MergeResult::Skipped {
					reason: SkipReason::DuplicateConfirmed,
				} if made_folder && !stayed => {
					merged.copied += 1;
					merged.bytes += match tokio::fs::symlink_metadata(&to).await {
						Ok(meta) if meta.is_file() => meta.len(),
						_ => 0,
					};
					continue;
				}
				// Counted when it was copied.
				MergeResult::Skipped {
					reason: SkipReason::DuplicateConfirmed,
				} if ours && earlier.counted > 0 && !stayed => {
					earlier.counted -= 1;
					continue;
				}
				MergeResult::Skipped {
					reason: SkipReason::Policy,
				} if changed => "it differs from the copy at the destination, so both were kept".to_string(),
				MergeResult::Conflict {
					kind: ConflictKind::Sources,
				} if ours && earlier.only_source => {
					"it differs from the copy at the destination, so both were kept".to_string()
				}
				MergeResult::Skipped {
					reason: SkipReason::Policy,
				} if stayed => {
					merged.skipped += 1;
					merged.kept.push(outcome.path.clone());
					accounted_for.insert(PathBuf::from(&outcome.path));
					continue;
				}
				MergeResult::Skipped { .. } if !stayed => {
					merged.skipped += 1;
					continue;
				}
				MergeResult::Copied { .. }
				| MergeResult::Replaced { .. }
				| MergeResult::Skipped { .. } => "it is still at the source".to_string(),
				MergeResult::Failed { error } => error.clone(),
				MergeResult::Conflict {
					kind: ConflictKind::Sources,
				} => super::own::taken_by_own(&to).to_string(),
				MergeResult::Conflict { .. } => {
					"something of another kind has its name at the destination".to_string()
				}
			};
			accounted_for.insert(PathBuf::from(&outcome.path));
			merged.failed.push(CopyError {
				source: from,
				destination: to,
				error,
			});
		}

		if is_move {
			for path in left_in(source).await {
				if path.ancestors().any(|path| accounted_for.contains(path)) {
					continue;
				}
				let at = |folder: &Path| match path.as_os_str().is_empty() {
					true => folder.to_path_buf(),
					false => folder.join(&path),
				};
				merged.failed.push(CopyError {
					source: at(source),
					destination: at(destination),
					error: "it is still at the source".to_string(),
				});
			}
		}
		merged
	}
}

/// Everything still in `folder` but the folders that hold something, spelled
/// as the merge spells its outcomes. An empty path is `folder` itself.
async fn left_in(folder: &Path) -> Vec<PathBuf> {
	let root = folder.to_path_buf();
	tokio::task::spawn_blocking(move || {
		let mut left = Vec::new();
		let mut folders = vec![root.clone()];
		while let Some(folder) = folders.pop() {
			let mut empty = true;
			match std::fs::read_dir(&folder) {
				Ok(entries) => {
					for entry in entries {
						empty = false;
						let Ok(entry) = entry else {
							// What it was is unknown, so the folder is left.
							left.push(folder.clone());
							continue;
						};
						if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
							folders.push(entry.path());
						} else {
							left.push(entry.path());
						}
					}
				}
				Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
				Err(_) => {}
			}
			if empty {
				left.push(folder);
			}
		}
		left.sort();
		left.iter()
			.map(|path| {
				let name = path.strip_prefix(&root).unwrap_or(path).to_string_lossy();
				PathBuf::from(name.replace(std::path::MAIN_SEPARATOR, "/"))
			})
			.collect()
	})
	.await
	// A scan that failed did not find the folder empty.
	.unwrap_or_else(|_| vec![PathBuf::new()])
}
