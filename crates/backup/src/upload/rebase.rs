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
	canonical::parse,
	ids::{ContentHash, DeviceId, FileVersionId, Timestamp},
	model::{DirEntry, FileManifest},
	object::{open_file_manifest, DEFAULT_DECOMPRESSION_CAP},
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
		/// The Confirmed hash of a file, so a version the other side wrote
		/// with the same bytes is not mistaken for a conflict.
		content: Option<ContentHash>,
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
	numbered_conflict_name(name, device, at, 1)
}

/// [`conflict_name`] with ` <n>` after the stamp when `n` is above 1.
fn numbered_conflict_name(name: &str, device: &DeviceId, at: DateTime<Utc>, n: u32) -> String {
	let stamp = at.format("%Y%m%d-%H%M");
	let mut tag = format!("conflict {} {stamp}", device.as_str());
	if n > 1 {
		tag.push_str(&format!(" {n}"));
	}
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

/// What [`apply`] did besides the plain changes.
#[derive(Default)]
pub struct Applied {
	/// Paths written as conflict copies.
	pub conflicts: Vec<String>,
	/// File paths tombstoned.
	pub deleted: Vec<String>,
	/// Files whose put was dropped because the tree already held the same
	/// bytes, with the tree's entry, which the run records as its base.
	pub adopted: Vec<(String, DirEntry)>,
}

/// Applies `ops` to `tree`.
pub async fn apply(
	tree: &mut Tree,
	nodes: &Nodes<'_>,
	ops: &[Op],
	device: &DeviceId,
	now: &Timestamp,
) -> Result<Applied> {
	let mut out = Applied::default();
	for op in ops {
		match op {
			Op::Mkdir { path } => tree.mkdir(nodes, path).await?,
			Op::Put {
				path,
				entry,
				base,
				content,
			} => {
				let current = tree.get(nodes, path).await?;
				let theirs = version_of(current.as_ref());
				let ours = version_of(Some(entry));
				if theirs.is_some() && theirs != *base && theirs != ours {
					if content.is_some() && same_content(nodes, current.as_ref()).await == *content
					{
						if let Some(current) = current {
							out.adopted.push((path.clone(), current));
						}
						continue;
					}
					let (dir, name) = match path.rfind('/') {
						Some(i) => (&path[..=i], &path[i + 1..]),
						None => ("", path.as_str()),
					};
					// A second conflict on the same path in the same minute
					// takes the next free number instead of replacing a copy.
					let at = Utc::now();
					let mut n = 1;
					let (copy, copy_path) = loop {
						let copy = numbered_conflict_name(name, device, at, n);
						let copy_path = format!("{dir}{copy}");
						if tree.get(nodes, &copy_path).await?.is_none() {
							break (copy, copy_path);
						}
						n += 1;
					};
					tree.set(nodes, &copy_path, with_name(entry, copy)).await?;
					out.conflicts.push(copy_path);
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
				out.deleted.extend(tree.delete(nodes, path, now).await?);
			}
		}
	}
	Ok(out)
}

/// The Confirmed hash of the file entry `entry`, read from its manifest.
async fn same_content(nodes: &Nodes<'_>, entry: Option<&DirEntry>) -> Option<ContentHash> {
	let Some(DirEntry::File { file_manifest, .. }) = entry else {
		return None;
	};
	let bytes = nodes.store.get_object(file_manifest, None).await.ok()?;
	let (_, body) = open_file_manifest(
		nodes.keyring,
		&nodes.drive,
		file_manifest,
		&bytes,
		DEFAULT_DECOMPRESSION_CAP,
	)
	.ok()?;
	parse::<FileManifest>(&body).ok().map(|m| m.content_hash)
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
