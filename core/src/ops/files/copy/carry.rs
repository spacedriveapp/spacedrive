//! Removing the source of a move that copied.
//!
//! The copy notes every item it carried across. The source is removed only
//! when everything in it was carried, has not changed since and has its copy
//! in place, and then only the carried items are removed, one by one. An item
//! the copy left out, or one that appeared meanwhile, keeps the source.

use std::{
	collections::HashMap,
	io,
	path::{Path, PathBuf},
	time::SystemTime,
};

use super::{itself::refuse_removing_itself, place::before_unlinking};

/// Every carried item, by its source path.
pub(super) type Manifest = HashMap<PathBuf, Carried>;

/// What an item was when it was copied, and where its copy went.
pub(super) struct Carried {
	pub(super) was: Stamp,
	pub(super) to: PathBuf,
}

/// The inode change time is left out on purpose: removing one hard link
/// changes it on the others, so a folder holding two links to one file would
/// be refused halfway through its own removal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stamp {
	Folder,
	Link(PathBuf),
	File {
		size: u64,
		modified: Option<SystemTime>,
	},
}

/// What stands at the destination for an item a merge is about to remove.
pub(crate) enum Counterpart {
	/// Nothing: junk goes without a copy.
	None,
	/// The copy the merge wrote.
	Written(PathBuf),
	/// What was there already, and what it was before the two were
	/// compared.
	Found(PathBuf, Stamp),
}

impl Counterpart {
	fn path(&self) -> Option<&Path> {
		match self {
			Self::None => Option::None,
			Self::Written(path) | Self::Found(path, _) => Some(path),
		}
	}
}

/// The error for a pipe, socket or device, which has no contents to copy.
/// Opening one can also wait forever.
pub(crate) fn special_file() -> io::Error {
	io::Error::new(
		io::ErrorKind::Unsupported,
		"a pipe, socket or device cannot be copied",
	)
}

/// Why a source was kept, and whether some of it was already removed.
pub(super) struct Kept {
	pub(super) error: io::Error,
	pub(super) in_part: bool,
}

impl From<io::Error> for Kept {
	fn from(error: io::Error) -> Self {
		Self {
			error,
			in_part: false,
		}
	}
}

impl Stamp {
	/// [`Stamp::of`] on the blocking pool.
	pub(crate) async fn read(path: &Path) -> io::Result<Self> {
		let path = path.to_path_buf();
		tokio::task::spawn_blocking(move || Self::of(&path))
			.await
			.map_err(io::Error::other)?
	}

	/// The stamp of a regular file with this metadata.
	pub(crate) fn of_file(meta: &std::fs::Metadata) -> Self {
		Self::File {
			size: meta.len(),
			modified: meta.modified().ok(),
		}
	}

	/// What is at `path` itself, without following a link.
	fn of(path: &Path) -> io::Result<Self> {
		let meta = std::fs::symlink_metadata(path)?;
		if meta.is_symlink() {
			Ok(Self::Link(std::fs::read_link(path)?))
		} else if meta.is_dir() {
			Ok(Self::Folder)
		} else if meta.is_file() {
			Ok(Self::of_file(&meta))
		} else {
			Err(special_file())
		}
	}

	/// Whether `copy` is a copy of this. Times are not compared, since a
	/// copy is newer than its source.
	fn matches(&self, copy: &Self) -> bool {
		match (self, copy) {
			(Self::File { size, .. }, Self::File { size: copied, .. }) => size == copied,
			_ => self == copy,
		}
	}
}

/// Remove `source` if `manifest` accounts for all of it. Nothing is removed
/// when that check fails. Each item is then checked again right before its own
/// removal, which stops at the first one that changed meanwhile.
pub(super) async fn remove_source(source: &Path, manifest: Manifest) -> Result<(), Kept> {
	let source = source.to_path_buf();
	tokio::task::spawn_blocking(move || {
		let mut in_part = false;
		for path in accounted_for(&source, &manifest)?.iter().rev() {
			match remove(path, &manifest[path].was, &Counterpart::None) {
				Err(error) if error.kind() != io::ErrorKind::NotFound => {
					return Err(Kept {
						error: io::Error::new(error.kind(), format!("{}: {error}", path.display())),
						in_part,
					});
				}
				_ => in_part = true,
			}
		}
		Ok(())
	})
	.await
	.map_err(io::Error::other)?
}

/// Remove one item a merge has settled, if it is still what it `was` before
/// that and what stands for it at the destination still does.
pub(crate) async fn remove_settled(from: &Path, was: Stamp, there: Counterpart) -> io::Result<()> {
	let from = from.to_path_buf();
	tokio::task::spawn_blocking(move || remove(&from, &was, &there))
		.await
		.map_err(io::Error::other)?
}

/// Remove the item at `path` if it is still what it was and what stands for
/// it, when anything does, matches it and is not the item itself.
fn remove(path: &Path, was: &Stamp, there: &Counterpart) -> io::Result<()> {
	before_unlinking(path)?;
	if Stamp::of(path)? != *was {
		return Err(io::Error::other("changed after it was copied"));
	}
	if let Some(copy) = there.path() {
		let now = Stamp::of(copy).ok();
		if !now.as_ref().is_some_and(|now| was.matches(now)) {
			return Err(io::Error::other("has no matching copy at the destination"));
		}
		if matches!(there, Counterpart::Found(_, then) if now.as_ref() != Some(then)) {
			return Err(io::Error::other(
				"the file at the destination changed after the two were compared",
			));
		}
		// Last, as close to the removal as it can be.
		refuse_removing_itself(path, copy, matches!(there, Counterpart::Written(_)))?;
	}
	match was {
		Stamp::Folder => std::fs::remove_dir(path),
		Stamp::Link(_) => super::link::remove_blocking(path),
		Stamp::File { .. } => std::fs::remove_file(path),
	}
}

/// Everything at `source`, each folder before what it holds, or an error
/// naming the first item that has no matching copy.
fn accounted_for(source: &Path, manifest: &Manifest) -> io::Result<Vec<PathBuf>> {
	let kept = |path: &Path, why: &str| io::Error::other(format!("{} {why}", path.display()));
	let mut found = Vec::new();
	let mut stack = vec![source.to_path_buf()];
	while let Some(path) = stack.pop() {
		let Some(carried) = manifest.get(&path) else {
			return Err(kept(&path, "was not copied"));
		};
		if !Stamp::of(&path).is_ok_and(|now| now == carried.was) {
			return Err(kept(&path, "changed after it was copied"));
		}
		if !Stamp::of(&carried.to).is_ok_and(|copy| carried.was.matches(&copy)) {
			return Err(kept(&path, "has no matching copy at the destination"));
		}
		if carried.was == Stamp::Folder {
			for entry in std::fs::read_dir(&path)? {
				stack.push(entry?.path());
			}
		}
		found.push(path);
	}
	Ok(found)
}
