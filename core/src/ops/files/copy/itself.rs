//! Refusing an item that would land on itself.
//!
//! A folder that lands on or inside itself would be read, written and, on a
//! move, removed at the same time. The jobs ask here, with the final path,
//! before they touch anything. Whatever cannot be read is refused.
//!
//! Folders are told apart by canonical path, then by volume and file number.
//! The answer holds for the moment it is given, so a job asks again right
//! before it removes anything.
//! Two cases get past both: one folder seen through two mounts that report
//! different device numbers, and a bind mount of a subfolder of the source
//! somewhere outside it.

use std::{
	ffi::OsString,
	io,
	path::{Component, Path, PathBuf},
};

use super::paths;
use crate::service::network::protocol::staged_receive::{identity, numbers};

/// Links followed from a source before giving up.
const MAX_LINKS: usize = 40;

/// Refuse a folder whose landing path is the folder itself or is inside it.
/// `source` is followed when it is a link, so this is not for a link that is
/// moved as a link.
pub(crate) async fn refuse_folder_in_itself(source: &Path, landing: &Path) -> Result<(), String> {
	refuse(source, landing, "folder", folder_lands_in_itself).await
}

/// Refuse a file or link whose landing path is its own directory entry. A
/// hard link to it elsewhere is another entry. Names are compared as written,
/// so `a.txt` landing on `A.txt`, or on the same name in another Unicode form,
/// is allowed in the same folder, even on a volume that takes them for one
/// name.
pub(crate) async fn refuse_file_on_itself(source: &Path, landing: &Path) -> Result<(), String> {
	refuse(source, landing, "file", file_lands_on_itself).await
}

/// Before `landing` is replaced by `source`: refuse what
/// [`refuse_file_on_itself`] does, and also a link that leads to `landing`,
/// directly or through other links. Replacing it would set aside what the
/// link points at and leave the link pointing nowhere or at itself.
pub(crate) async fn refuse_replacing_own_target(
	source: &Path,
	landing: &Path,
) -> Result<(), String> {
	refuse(source, landing, "file", file_leads_to_landing).await
}

/// For the thread about to remove `source` because `landing` holds it:
/// [`refuse_file_on_itself`] once more. A filesystem that does not number its
/// folders cannot tell two of them apart by number; a copy the job `wrote` is
/// a file of its own there, and anything else is kept.
pub(super) fn refuse_removing_itself(source: &Path, landing: &Path, wrote: bool) -> io::Result<()> {
	match file_lands_on_itself(&paths::normalize(source), &paths::normalize(landing)) {
		Ok(false) => Ok(()),
		Ok(true) => Err(io::Error::other("it is now the file at the destination")),
		Err(error) if wrote && error.kind() == io::ErrorKind::Unsupported => Ok(()),
		Err(error) => Err(error),
	}
}

/// Before `source` is renamed to `landing`: refuse a landing that has become
/// its own directory entry. A free name is no one's entry. Where folders
/// cannot be told apart by number the rename goes ahead: it replaces nothing,
/// and a replacement there was refused before it got this far.
pub(super) fn refuse_renaming_onto_itself(source: &Path, landing: &Path) -> io::Result<()> {
	match std::fs::symlink_metadata(landing) {
		Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
		Err(error) => return Err(error),
		Ok(_) => {}
	}
	match file_lands_on_itself(&paths::normalize(source), &paths::normalize(landing)) {
		Ok(false) => Ok(()),
		Ok(true) => Err(io::Error::other(format!(
			"{} cannot be moved onto or into itself",
			source.display()
		))),
		Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(()),
		Err(error) => Err(error),
	}
}

/// For a merge that removes what no source holds: refuse a destination that
/// contains the source, which would put the source's own files among the
/// extras.
pub(crate) async fn refuse_mirror_over_source(
	source: &Path,
	destination: &Path,
) -> Result<(), String> {
	match ask(source, destination, holds_source).await {
		Ok(false) => Ok(()),
		Ok(true) => Err(format!(
			"a merge that removes extras cannot write into a folder that contains its source: {} is inside {}",
			source.display(),
			destination.display()
		)),
		Err(error) => Err(format!(
			"could not check whether {} is inside {}, so nothing was touched: {error}",
			source.display(),
			destination.display()
		)),
	}
}

async fn ask(
	source: &Path,
	landing: &Path,
	check: fn(&Path, &Path) -> io::Result<bool>,
) -> io::Result<bool> {
	let (from, to) = (paths::normalize(source), paths::normalize(landing));
	tokio::task::spawn_blocking(move || check(&from, &to))
		.await
		.unwrap_or_else(|error| Err(io::Error::other(error)))
}

async fn refuse(
	source: &Path,
	landing: &Path,
	kind: &str,
	check: fn(&Path, &Path) -> io::Result<bool>,
) -> Result<(), String> {
	match ask(source, landing, check).await {
		Ok(false) => Ok(()),
		Ok(true) => Err(format!(
			"a {kind} cannot be moved or copied onto or into itself: {} would land at {}",
			source.display(),
			landing.display()
		)),
		Err(error) => Err(format!(
			"could not check whether {} would land in itself at {}, so it was left alone: {error}",
			source.display(),
			landing.display()
		)),
	}
}

/// Whether the source, or the entry naming it, is in `destination`.
fn holds_source(source: &Path, destination: &Path) -> io::Result<bool> {
	if folder_lands_in_itself(destination, source)? {
		return Ok(true);
	}
	match source.parent() {
		Some(parent) => folder_lands_in_itself(destination, parent),
		None => Ok(false),
	}
}

fn folder_lands_in_itself(source: &Path, landing: &Path) -> io::Result<bool> {
	let source = std::fs::canonicalize(source)?;
	let landing = nearest_existing(landing)?;
	if paths::is_within(&landing, &source) {
		return Ok(true);
	}
	// One folder can have two canonical paths, such as through a macOS
	// firmlink or a bind mount.
	for ancestor in landing.ancestors() {
		if same_folder(&source, ancestor)? {
			return Ok(true);
		}
	}
	Ok(false)
}

fn file_lands_on_itself(source: &Path, landing: &Path) -> io::Result<bool> {
	let (Some(from), Some(to)) = (source.parent(), landing.parent()) else {
		return Ok(source == landing);
	};
	if source.file_name() != landing.file_name() {
		return Ok(false);
	}
	same_folder(&std::fs::canonicalize(from)?, &nearest_existing(to)?)
}

fn file_leads_to_landing(source: &Path, landing: &Path) -> io::Result<bool> {
	if file_lands_on_itself(source, landing)? {
		return Ok(true);
	}
	let mut at = source.to_path_buf();
	for _ in 0..MAX_LINKS {
		match std::fs::symlink_metadata(&at) {
			Ok(meta) if meta.is_symlink() => {}
			Ok(_) => return Ok(false),
			Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
			Err(error) => return Err(error),
		}
		let target = std::fs::read_link(&at)?;
		at = at.parent().unwrap_or(Path::new("")).join(target);
		if same_entry(&at, landing)? {
			return Ok(true);
		}
	}
	Err(io::Error::other("too many links to follow"))
}

/// Whether a link's target is the directory entry at `landing`. A target may
/// spell the name in another case or Unicode form than the volume holds it, so
/// names that differ only in those are told apart by file number, and where
/// there are no numbers, by what the folder lists.
fn same_entry(target: &Path, landing: &Path) -> io::Result<bool> {
	same_entry_on(target, landing, identity, listed)
}

/// The names `folder` lists.
fn listed(folder: &Path) -> io::Result<Vec<OsString>> {
	std::fs::read_dir(folder)?
		.map(|entry| entry.map(|entry| entry.file_name()))
		.collect()
}

/// [`same_entry`] on a volume that answers with `number` and `names`.
fn same_entry_on(
	target: &Path,
	landing: &Path,
	number: impl Fn(&Path) -> Option<(u64, u64)>,
	names: impl Fn(&Path) -> io::Result<Vec<OsString>>,
) -> io::Result<bool> {
	let (Some(ours), Some(theirs)) = (target.file_name(), landing.file_name()) else {
		return Ok(false);
	};
	if ours != theirs && paths::folded(ours) != paths::folded(theirs) {
		return Ok(false);
	}
	let numbers = match ours == theirs {
		true => None,
		false => number(target).zip(number(landing)),
	};
	if numbers.is_some_and(|(ours, theirs)| ours != theirs) {
		return Ok(false);
	}
	let (Some(from), Some(to)) = (target.parent(), landing.parent()) else {
		return Ok(false);
	};
	let from = match std::fs::canonicalize(from) {
		Ok(from) => from,
		Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
		Err(error) => return Err(error),
	};
	let to = nearest_existing(to)?;
	if !same_folder(&from, &to)? {
		return Ok(false);
	}
	if ours == theirs || numbers.is_some() {
		return Ok(true);
	}
	for path in [target, landing] {
		match std::fs::symlink_metadata(path) {
			Ok(_) => {}
			Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
			Err(error) => return Err(error),
		}
	}
	// Both spellings lead somewhere. They are two entries only when the
	// folder lists each of them; otherwise the volume took one for the other.
	let names = names(&to)?;
	Ok(![ours, theirs]
		.iter()
		.all(|name| names.iter().any(|listed| listed == name)))
}

/// What tells one folder from another.
#[derive(Debug, Clone, Copy)]
struct Number {
	volume: u64,
	file: u64,
	root: bool,
}

/// Whether two canonical paths name one folder.
fn same_folder(a: &Path, b: &Path) -> io::Result<bool> {
	if a == b {
		return Ok(true);
	}
	match (number(a)?, number(b)?) {
		(Some(ours), Some(theirs)) => same_number(ours, theirs),
		_ => Ok(false),
	}
}

/// `None` for a root that cannot be read, which no other folder can then be.
fn number(folder: &Path) -> io::Result<Option<Number>> {
	let root = folder.parent().is_none();
	match numbers(folder) {
		Ok((volume, file)) => Ok(Some(Number { volume, file, root })),
		Err(_) if root => Ok(None),
		Err(error) => Err(io::Error::other(format!(
			"{} has no readable file number: {error}",
			folder.display()
		))),
	}
}

/// Different file numbers are different folders. An equal number that
/// identifies nothing cannot tell: some filesystems report 0, and ReFS
/// reports all ones for an ID that does not fit. Some do not number their
/// root, which no numbered folder can then be.
fn same_number(a: Number, b: Number) -> io::Result<bool> {
	if a.file != b.file {
		return Ok(false);
	}
	let unknown = || {
		io::Error::new(
			io::ErrorKind::Unsupported,
			"the filesystem does not give these folders numbers that tell them apart",
		)
	};
	match a.file {
		0 if a.root && b.root => Ok(true),
		0 => Err(unknown()),
		u64::MAX if a.volume == b.volume => Err(unknown()),
		u64::MAX => Ok(false),
		_ => Ok(a.volume == b.volume),
	}
}

/// The canonical path of the nearest part of `path` that exists. Only a
/// missing name is passed over; any other error is returned.
fn nearest_existing(path: &Path) -> io::Result<PathBuf> {
	for ancestor in path.ancestors() {
		match std::fs::canonicalize(ancestor) {
			Ok(canonical) => return Ok(canonical),
			// A link whose target is missing could lead anywhere later, and
			// so could a `..` after a missing name.
			Err(error)
				if error.kind() == io::ErrorKind::NotFound
					&& std::fs::symlink_metadata(ancestor).is_err()
					&& ancestor.components().next_back() != Some(Component::ParentDir) => {}
			Err(error) => return Err(error),
		}
	}
	Err(io::ErrorKind::NotFound.into())
}

#[cfg(test)]
mod tests;
