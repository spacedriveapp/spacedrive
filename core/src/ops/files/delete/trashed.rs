//! Files that are already in a trash folder, in a deletion of copies.
//!
//! Emptying the trash removes them, so one never stands for another file: it
//! is not the copy that stays, whichever way that copy is chosen. A set of
//! duplicates leaves them where they are, too. The index can hold them, since a
//! source may keep everything its walk reads or have been walked before a rule
//! kept a trash folder out, so this is decided from each file's path.
//! [`super::verify`] asks again before it removes anything.

use std::collections::{HashMap, HashSet};

use super::duplicates::keeper_at;
use crate::{
	domain::SdPath,
	infra::{action::preflight::Finding, query::QueryResult},
	ops::{
		files::trash::is_in_trash,
		indexing::VolumeIndex,
		paths::compare::{CompareBy, CompareSet, Comparison, Keyed, Matcher, Sorted},
	},
	volume::VolumeManager,
};

pub const IN_TRASH: &str = "delete.in_trash";

/// What a set of duplicates does with one holder of a content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
	/// The copy that stays.
	Stays,
	/// A copy of the one that stays.
	Goes,
	/// In a trash folder, so neither.
	Trashed,
}

/// A refusal for the first of the files chosen to stay that is in a trash
/// folder, by the path given or by where its source holds it.
pub(super) async fn keeper_refused(
	volumes: &VolumeManager,
	index: &VolumeIndex,
	paths: &[SdPath],
) -> Option<Finding> {
	for path in paths {
		let named = path.as_local_path().is_some_and(is_in_trash);
		if named
			|| keeper_at(volumes, index, path)
				.await
				.is_some_and(|file| is_in_trash(&file.path))
		{
			return Some(
				Finding::error(
					IN_TRASH,
					"a file to keep is in the trash; restore it first or keep another copy",
				)
				.at(path.clone()),
			);
		}
	}
	None
}

/// The files outside every trash folder, then those in one.
pub(super) fn set_aside(files: Vec<Keyed>) -> (Vec<Keyed>, Vec<Keyed>) {
	files.into_iter().partition(|file| !is_in_trash(&file.path))
}

/// The files that can stand for `contents`, as [`Matcher::holders`] answers,
/// with a file outside the trash for each content row that has one. A trashed
/// file is still listed, last, so that a copy left in place because of it can
/// say so.
pub(super) async fn holders(matcher: &Matcher<'_>, contents: &[String]) -> QueryResult<Vec<Keyed>> {
	let (mut holders, trashed) = set_aside(matcher.holders(contents).await?);
	if trashed.is_empty() {
		return Ok(holders);
	}
	let row = |file: &Keyed| (file.root.clone(), file.entry.content_uuid);
	let mut represented: HashSet<_> = holders.iter().map(row).collect();
	let contents: HashSet<String> = trashed
		.iter()
		.filter_map(|file| file.entry.sampled_hash.clone())
		.collect();
	let contents: Vec<String> = contents.into_iter().collect();
	let (copies, _) = set_aside(matcher.copies(&contents).await?);
	holders.extend(
		copies
			.into_iter()
			.filter(|copy| represented.insert(row(copy))),
	);
	holders.extend(trashed);
	Ok(holders)
}

/// A batch of A's files in the set a comparison deletes, as the job will treat
/// them: those that go, and those left in place because their only copy in B
/// is in the trash.
pub(super) async fn split(
	matcher: &Matcher<'_>,
	comparison: &Comparison,
	batch: Vec<Sorted>,
) -> QueryResult<(Vec<Keyed>, Vec<Keyed>)> {
	let (mut go, mut stay) = (Vec::new(), Vec::new());
	let by_content = comparison.by == CompareBy::Content;
	let mut held: HashMap<String, Vec<Keyed>> = HashMap::new();
	if comparison.show == CompareSet::Both && by_content {
		let contents: Vec<String> = batch
			.iter()
			.filter_map(|sorted| sorted.a.as_ref()?.entry.sampled_hash.clone())
			.collect();
		for holder in holders(matcher, &contents).await? {
			if let Some(sampled) = holder.entry.sampled_hash.clone() {
				held.entry(sampled).or_default().push(holder);
			}
		}
	}
	for sorted in batch {
		let Some(file) = sorted.a else { continue };
		let stranded = if comparison.show != CompareSet::Both {
			// Nothing stands for the files of the other sets.
			false
		} else if by_content {
			let holders = file
				.entry
				.sampled_hash
				.as_ref()
				.and_then(|sampled| held.get(sampled))
				.map_or(&[][..], Vec::as_slice);
			only_trashed(&file, holders)
		} else {
			sorted.b.is_some_and(|copy| is_in_trash(&copy.path))
		};
		if stranded {
			stay.push(file);
		} else {
			go.push(file);
		}
	}
	Ok((go, stay))
}

/// Whether some holder of a file's content is in the trash, and none outside
/// it may hold the same bytes by what the index has read.
fn only_trashed(file: &Keyed, holders: &[Keyed]) -> bool {
	let may_stand = |holder: &Keyed| {
		!is_in_trash(&holder.path)
			&& match (&file.entry.integrity_hash, &holder.entry.integrity_hash) {
				(Some(ours), Some(theirs)) => ours == theirs,
				_ => true,
			}
	};
	holders.iter().any(|holder| is_in_trash(&holder.path)) && !holders.iter().any(may_stand)
}
