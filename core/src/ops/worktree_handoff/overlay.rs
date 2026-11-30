//! Lays a snapshot's changed files over a fresh checkout.
//!
//! Each file is streamed from the store into a staged file next to its final
//! path, checked against the hash the snapshot recorded, and renamed into
//! place, so a reader never sees a half-written file and a bad object never
//! lands. Paths come from a record, so each one is checked before use: it
//! must stay inside the worktree, never pass through a symlink, and never
//! touch a `.git` directory.

use std::path::{Component, Path, PathBuf};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

use super::MaterializeError;
use crate::ops::worktree_snapshot::{
	record::{EntryKind, FileChange, FileEntry, ObjectId, ObjectRef, RepoPath},
	store::{EntryKey, SnapshotStore},
};

/// Suffix of a staged file, so a crash leaves names that are easy to find.
pub const STAGED_SUFFIX: &str = ".sdpart";

/// Checks that a record path is a plain relative path inside the worktree.
pub fn check_path(path: &RepoPath) -> Result<(), MaterializeError> {
	let bytes = path.as_bytes();
	let bad = || Err(MaterializeError::UnsafePath(path.clone()));
	if bytes.is_empty() || bytes.contains(&0) || bytes[0] == b'/' {
		return bad();
	}
	if cfg!(windows) && bytes.iter().any(|&b| b == b'\\' || b == b':') {
		return bad();
	}
	for part in bytes.split(|&b| b == b'/') {
		if part.is_empty() || part == b"." || part == b".." || part.eq_ignore_ascii_case(b".git") {
			return bad();
		}
	}
	Ok(())
}

/// Walks the parent directories of `path` under `root`, refusing any
/// existing component that is a symlink or not a directory. Missing ones are
/// created when `create` is set; otherwise the walk returns `None`, since
/// nothing below them can exist.
fn prepare_parent(
	root: &Path,
	path: &RepoPath,
	create: bool,
) -> Result<Option<PathBuf>, MaterializeError> {
	let rel = path.to_path();
	let mut dir = root.to_path_buf();
	let components: Vec<_> = rel.components().collect();
	for component in &components[..components.len().saturating_sub(1)] {
		let Component::Normal(name) = component else {
			return Err(MaterializeError::UnsafePath(path.clone()));
		};
		dir.push(name);
		match std::fs::symlink_metadata(&dir) {
			Ok(meta) if meta.file_type().is_dir() => {}
			Ok(_) => return Err(MaterializeError::UnsafePath(path.clone())),
			Err(e) if e.kind() == std::io::ErrorKind::NotFound && create => {
				std::fs::create_dir(&dir)?
			}
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
			Err(e) => return Err(e.into()),
		}
	}
	Ok(Some(root.join(rel)))
}

fn staged_name(dest: &Path) -> PathBuf {
	let name = format!(".sd-{}{STAGED_SUFFIX}", Uuid::new_v4().simple());
	dest.parent()
		.map(|p| p.join(&name))
		.unwrap_or_else(|| PathBuf::from(name))
}

/// Streams one object from the store into `dest`, failing and removing the
/// file when its bytes do not hash to the object's id or the size differs.
pub async fn fetch_object(
	store: &dyn SnapshotStore,
	entry: EntryKey,
	object: ObjectRef,
	dest: &Path,
) -> Result<(), MaterializeError> {
	let result = async {
		let mut reader = store.get(entry, object.id).await?;
		let mut file = tokio::fs::File::create(dest).await?;
		let mut hasher = blake3::Hasher::new();
		let mut buf = vec![0u8; 64 * 1024];
		let mut total = 0u64;
		loop {
			let n = reader.read(&mut buf).await?;
			if n == 0 {
				break;
			}
			total += n as u64;
			if total > object.size {
				return Err(MaterializeError::ObjectMismatch(object.id));
			}
			hasher.update(&buf[..n]);
			file.write_all(&buf[..n]).await?;
		}
		file.flush().await?;
		if total != object.size || ObjectId::from(hasher.finalize()) != object.id {
			return Err(MaterializeError::ObjectMismatch(object.id));
		}
		Ok(())
	}
	.await;
	if result.is_err() {
		let _ = tokio::fs::remove_file(dest).await;
	}
	result
}

#[cfg(unix)]
fn set_exec(path: &Path, exec: bool) -> std::io::Result<()> {
	use std::os::unix::fs::PermissionsExt;
	let mode = if exec { 0o755 } else { 0o644 };
	std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_exec(_path: &Path, _exec: bool) -> std::io::Result<()> {
	Ok(())
}

#[cfg(unix)]
fn make_symlink(target: &RepoPath, at: &Path) -> std::io::Result<()> {
	std::os::unix::fs::symlink(target.to_path(), at)
}

#[cfg(not(unix))]
fn make_symlink(_target: &RepoPath, _at: &Path) -> std::io::Result<()> {
	Err(std::io::Error::new(
		std::io::ErrorKind::Unsupported,
		"symlinks are not restored on this platform",
	))
}

/// Removes whatever is at `path` unless it is a directory.
fn remove_existing(path: &Path, rel: &RepoPath) -> Result<bool, MaterializeError> {
	match std::fs::symlink_metadata(path) {
		Ok(meta) if meta.file_type().is_dir() => Err(MaterializeError::UnsafePath(rel.clone())),
		Ok(_) => {
			std::fs::remove_file(path)?;
			Ok(true)
		}
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
		Err(e) => Err(e.into()),
	}
}

/// Paths the record gives content for. A path removed from the index but
/// still on disk is listed twice, as a tracked deletion and as an untracked
/// file, and the file on disk is what the worktree holds.
fn with_content(changes: &[FileChange]) -> std::collections::HashSet<&RepoPath> {
	changes
		.iter()
		.filter(|c| c.entry.is_some())
		.map(|c| &c.path)
		.collect()
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Applied {
	pub files: u32,
	pub deletions: u32,
}

/// Applies every deletion, then every write. Deleting first and pruning the
/// directories that empties lets a path change between a directory and a
/// file in either direction. A failure stops at that change; the caller
/// discards the whole partial tree.
pub async fn apply(
	store: &dyn SnapshotStore,
	entry: EntryKey,
	root: &Path,
	changes: &[FileChange],
) -> Result<Applied, MaterializeError> {
	let mut applied = Applied::default();
	let present = with_content(changes);
	for change in changes {
		check_path(&change.path)?;
	}
	for change in changes.iter().filter(|c| c.entry.is_none()) {
		if present.contains(&change.path) {
			continue;
		}
		let Some(dest) = prepare_parent(root, &change.path, false)? else {
			continue;
		};
		if remove_existing(&dest, &change.path)? {
			applied.deletions += 1;
			prune_empty_parents(root, &dest);
		}
	}
	for change in changes {
		let Some(file) = &change.entry else {
			continue;
		};
		let dest = prepare_parent(root, &change.path, true)?.expect("parents are created");
		write_entry(store, entry, &change.path, file, &dest).await?;
		applied.files += 1;
	}
	Ok(applied)
}

/// Removes the directories above a deleted file that are now empty, as git
/// does, stopping at the worktree root.
fn prune_empty_parents(root: &Path, deleted: &Path) {
	let mut dir = deleted.parent();
	while let Some(d) = dir {
		if d == root || !d.starts_with(root) || std::fs::remove_dir(d).is_err() {
			break;
		}
		dir = d.parent();
	}
}

async fn write_entry(
	store: &dyn SnapshotStore,
	entry: EntryKey,
	rel: &RepoPath,
	file: &FileEntry,
	dest: &Path,
) -> Result<(), MaterializeError> {
	let staged = staged_name(dest);
	let result = async {
		match &file.kind {
			EntryKind::Regular { exec } => {
				let content = file.content.ok_or_else(|| {
					MaterializeError::CorruptRecord(format!("{rel:?} has no content"))
				})?;
				if content.id != file.hash {
					return Err(MaterializeError::CorruptRecord(format!(
						"{rel:?} content and hash disagree"
					)));
				}
				fetch_object(store, entry, content, &staged).await?;
				set_exec(&staged, *exec)?;
			}
			EntryKind::Symlink { target } => {
				if ObjectId::of(target.as_bytes()) != file.hash {
					return Err(MaterializeError::CorruptRecord(format!(
						"{rel:?} link target and hash disagree"
					)));
				}
				make_symlink(target, &staged)?;
			}
		}
		remove_existing(dest, rel)?;
		std::fs::rename(&staged, dest)?;
		Ok(())
	}
	.await;
	if result.is_err() {
		let _ = std::fs::remove_file(&staged);
	}
	result
}

/// Re-reads every applied file and returns the paths whose bytes, kind or
/// executable bit differ from the record.
pub fn verify(root: &Path, changes: &[FileChange]) -> Vec<(RepoPath, String)> {
	let mut out = Vec::new();
	let present = with_content(changes);
	for change in changes {
		if change.entry.is_none()
			&& (present.contains(&change.path) || under_non_directory(root, &change.path))
		{
			continue;
		}
		let path = root.join(change.path.to_path());
		let meta = std::fs::symlink_metadata(&path);
		match (&change.entry, meta) {
			(None, Err(e))
				if matches!(
					e.kind(),
					std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
				) => {}
			// A deleted file whose path is now a directory holds later changes.
			(None, Ok(meta)) if meta.file_type().is_dir() => {}
			(None, _) => out.push((change.path.clone(), "should be deleted".into())),
			(Some(_), Err(e)) => out.push((change.path.clone(), format!("missing: {e}"))),
			(Some(file), Ok(meta)) => {
				if let Some(reason) = check_file(&path, &meta, file) {
					out.push((change.path.clone(), reason));
				}
			}
		}
	}
	out
}

fn check_file(path: &Path, meta: &std::fs::Metadata, file: &FileEntry) -> Option<String> {
	match &file.kind {
		EntryKind::Symlink { .. } => {
			if !meta.file_type().is_symlink() {
				return Some("expected a symlink".into());
			}
			let target = match std::fs::read_link(path) {
				Ok(t) => t,
				Err(e) => return Some(e.to_string()),
			};
			if ObjectId::of(os_bytes(target.as_os_str()).as_slice()) != file.hash {
				return Some("link target differs".into());
			}
			None
		}
		EntryKind::Regular { exec } => {
			if !meta.file_type().is_file() {
				return Some("expected a regular file".into());
			}
			if is_exec(meta) != *exec {
				return Some("executable bit differs".into());
			}
			let mut hasher = blake3::Hasher::new();
			let read = std::fs::File::open(path).and_then(|mut f| {
				std::io::copy(&mut f, &mut hasher)?;
				Ok(())
			});
			if let Err(e) = read {
				return Some(e.to_string());
			}
			(ObjectId::from(hasher.finalize()) != file.hash).then(|| "content differs".into())
		}
	}
}

/// Whether some parent of `path` is now a file or a symlink, so nothing can
/// exist at `path` inside the worktree. Checked without following links.
fn under_non_directory(root: &Path, path: &RepoPath) -> bool {
	let rel = path.to_path();
	let mut dir = root.to_path_buf();
	let components: Vec<_> = rel.components().collect();
	for component in &components[..components.len().saturating_sub(1)] {
		dir.push(component);
		match std::fs::symlink_metadata(&dir) {
			Ok(meta) if meta.file_type().is_dir() => {}
			Ok(_) => return true,
			Err(_) => return false,
		}
	}
	false
}

#[cfg(unix)]
fn os_bytes(text: &std::ffi::OsStr) -> Vec<u8> {
	use std::os::unix::ffi::OsStrExt;
	text.as_bytes().to_vec()
}

#[cfg(not(unix))]
fn os_bytes(text: &std::ffi::OsStr) -> Vec<u8> {
	text.to_string_lossy().into_owned().into_bytes()
}

#[cfg(unix)]
fn is_exec(meta: &std::fs::Metadata) -> bool {
	use std::os::unix::fs::PermissionsExt;
	meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_exec(_meta: &std::fs::Metadata) -> bool {
	false
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn record_paths_are_checked() {
		for bad in [
			"",
			"/etc/passwd",
			"../x",
			"a/../../x",
			"a//b",
			"./a",
			".git/config",
			"sub/.GIT/hooks/x",
			"a/",
		] {
			assert!(
				check_path(&RepoPath::from(bad)).is_err(),
				"{bad:?} should be refused"
			);
		}
		assert!(check_path(&RepoPath(b"a\0b".to_vec())).is_err());
		for good in [
			"a",
			"src/lib.rs",
			".gitignore",
			"x/.github/y",
			"-dash",
			"a b",
		] {
			assert!(check_path(&RepoPath::from(good)).is_ok(), "{good:?}");
		}
	}

	#[cfg(unix)]
	#[test]
	fn a_symlinked_parent_is_refused() {
		let dir = tempfile::tempdir().unwrap();
		let outside = tempfile::tempdir().unwrap();
		std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
		let err = prepare_parent(dir.path(), &RepoPath::from("link/file"), true).unwrap_err();
		assert!(matches!(err, MaterializeError::UnsafePath(_)));
	}
}
