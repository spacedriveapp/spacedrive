//! Refusing an item that would land on itself.
//!
//! A folder that lands on or inside itself would be read, written and, on a
//! move, removed at the same time. The jobs ask here, with the final path,
//! before they touch anything. Whatever cannot be read is refused.

use std::{
	io,
	path::{Component, Path, PathBuf},
};

use super::paths;
use crate::service::network::protocol::staged_receive::identity;

/// Refuse a folder whose landing path is the folder itself or is inside it.
/// `source` is followed when it is a link, so this is not for a link that is
/// moved as a link.
pub(crate) async fn refuse_folder_in_itself(source: &Path, landing: &Path) -> Result<(), String> {
	refuse(source, landing, "folder", folder_lands_in_itself).await
}

/// Refuse a file or link whose landing path is its own directory entry. A
/// hard link to it elsewhere is another entry.
pub(super) async fn refuse_file_on_itself(source: &Path, landing: &Path) -> Result<(), String> {
	refuse(source, landing, "file", file_lands_on_itself).await
}

async fn refuse(
	source: &Path,
	landing: &Path,
	kind: &str,
	check: fn(&Path, &Path) -> io::Result<bool>,
) -> Result<(), String> {
	let (from, to) = (paths::normalize(source), paths::normalize(landing));
	let lands = tokio::task::spawn_blocking(move || check(&from, &to))
		.await
		.unwrap_or_else(|error| Err(io::Error::other(error)));
	match lands {
		Ok(false) => Ok(()),
		Ok(true) => Err(format!(
			"a {kind} cannot be moved or copied into itself: {} would land at {}",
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

/// Whether two canonical paths name one folder.
fn same_folder(a: &Path, b: &Path) -> io::Result<bool> {
	if a == b {
		return Ok(true);
	}
	Ok(number(a)? == number(b)?)
}

/// The volume and file number of a folder. Some filesystems do not number
/// their root, which no numbered folder can then be.
fn number(folder: &Path) -> io::Result<Option<(u64, u64)>> {
	match identity(folder) {
		None if folder.parent().is_some() => Err(io::Error::other(format!(
			"{} has no readable file number",
			folder.display()
		))),
		number => Ok(number),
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
