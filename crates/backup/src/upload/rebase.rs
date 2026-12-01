//! Applying a run's changes onto whichever root is the head.
//!
//! A run plans against the head it first read. When another writer commits
//! first, the run re-reads the head and applies the same changes onto it.
//! Each change remembers the file version it was based on. If the new head
//! holds a different version at that path, both sides changed the file:
//! the head's version stays at the path and the run's version goes to a
//! conflict copy beside it, so neither is lost. A delete of a file the other
//! side changed is dropped.

use chrono::{DateTime, Utc};

use sd_backup_format::{
	ids::{DeviceId, FileVersionId, Timestamp},
	model::DirEntry,
};

use super::tree::{Nodes, Tree};
use crate::error::Result;

#[derive(Clone)]
pub enum Op {
	/// Put a file or symlink entry at `path`.
	Put {
		path: String,
		entry: DirEntry,
		base: Option<FileVersionId>,
	},
	Mkdir {
		path: String,
	},
	Delete {
		path: String,
		base: Option<FileVersionId>,
	},
}

/// The file version at a path, if a file is there.
pub fn version_of(entry: Option<&DirEntry>) -> Option<FileVersionId> {
	match entry {
		Some(DirEntry::File {
			file_version_id, ..
		}) => Some(*file_version_id),
		_ => None,
	}
}

/// `<stem> (conflict <device> <yyyymmdd-hhmm>).<ext>`.
pub fn conflict_name(name: &str, device: &DeviceId, at: DateTime<Utc>) -> String {
	let stamp = at.format("%Y%m%d-%H%M");
	let tag = format!("conflict {} {stamp}", device.as_str());
	match name.rfind('.') {
		Some(dot) if dot > 0 => format!("{} ({tag}){}", &name[..dot], &name[dot..]),
		_ => format!("{name} ({tag})"),
	}
}

fn with_name(entry: &DirEntry, name: String) -> DirEntry {
	let mut entry = entry.clone();
	match &mut entry {
		DirEntry::File { name: n, .. }
		| DirEntry::Directory { name: n, .. }
		| DirEntry::Symlink { name: n, .. }
		| DirEntry::Tombstone { name: n, .. } => *n = name,
	}
	entry
}

/// Applies `ops` to `tree` and returns the paths that became conflict
/// copies and the file paths tombstoned.
pub async fn apply(
	tree: &mut Tree,
	nodes: &Nodes<'_>,
	ops: &[Op],
	device: &DeviceId,
	now: &Timestamp,
) -> Result<(Vec<String>, Vec<String>)> {
	let mut conflicts = Vec::new();
	let mut deleted = Vec::new();
	for op in ops {
		match op {
			Op::Mkdir { path } => tree.mkdir(nodes, path).await?,
			Op::Put { path, entry, base } => {
				let current = tree.get(nodes, path).await?;
				let theirs = version_of(current.as_ref());
				let ours = version_of(Some(entry));
				if theirs.is_some() && theirs != *base && theirs != ours {
					let (dir, name) = match path.rfind('/') {
						Some(i) => (&path[..=i], &path[i + 1..]),
						None => ("", path.as_str()),
					};
					let copy = conflict_name(name, device, Utc::now());
					let copy_path = format!("{dir}{copy}");
					tree.set(nodes, &copy_path, with_name(entry, copy)).await?;
					conflicts.push(copy_path);
				} else {
					tree.set(nodes, path, entry.clone()).await?;
				}
			}
			Op::Delete { path, base } => {
				let current = tree.get(nodes, path).await?;
				let theirs = version_of(current.as_ref());
				if theirs.is_some() && theirs != *base {
					continue;
				}
				deleted.extend(tree.delete(nodes, path, now).await?);
			}
		}
	}
	Ok((conflicts, deleted))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn conflict_names_keep_the_extension() {
		let device = DeviceId::new("studio").unwrap();
		let at = DateTime::parse_from_rfc3339("2026-12-01T09:05:00Z")
			.unwrap()
			.with_timezone(&Utc);
		assert_eq!(
			conflict_name("notes.md", &device, at),
			"notes (conflict studio 20261201-0905).md"
		);
		assert_eq!(
			conflict_name("Makefile", &device, at),
			"Makefile (conflict studio 20261201-0905)"
		);
		assert_eq!(
			conflict_name(".env", &device, at),
			".env (conflict studio 20261201-0905)"
		);
	}
}
