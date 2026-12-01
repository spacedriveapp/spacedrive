//! Restoring into a fresh directory, for disaster recovery when no space
//! exists to write through.
//!
//! Every file is written to a temporary name beside its destination,
//! hashed as it is written, and renamed into place only when the whole-file
//! hash matches the manifest. A mismatch removes the temporary file, so a
//! damaged file never leaves partial bytes at its path. Directories are
//! created one level at a time and checked to be real directories, never
//! symlinks, so no write follows a link out of the target. Symlinks are
//! restored as links, and a link whose target is absolute or climbs with
//! `..` is refused by default. Tombstones are not restored.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use tokio::io::AsyncWriteExt;

use sd_backup_format::{
	entropy::{random, OsEntropy},
	ids::{ContentHash, FileVersionId},
	model::DirEntry,
};

use super::reader::{PinnedReader, ReaderDeps, READ_RUN};
use super::verify::{check_author, parent_of};
use super::{
	components, join, system_time, DriveContext, DriveReader, FileView, HydratedFile, ReadError,
	VerifiedRoot, WORKTREE_DIR,
};

/// What to do with a backed-up symlink.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SymlinkPolicy {
	/// Restore links whose target stays relative and never climbs; refuse
	/// the rest.
	#[default]
	RefuseEscaping,
	/// Restore no links.
	Skip,
}

#[derive(Debug, Clone, Default)]
pub struct RestoreOptions {
	pub symlinks: SymlinkPolicy,
	/// Restore the worktree snapshot directory too when restoring the whole
	/// drive.
	pub include_worktrees: bool,
}

/// One restore into a directory.
#[derive(Debug, Clone)]
pub struct DirectoryRestore {
	/// A file or folder in the drive, the whole drive when `None`.
	pub path: Option<String>,
	/// With `path` naming a file, one version from its history.
	pub file_version: Option<FileVersionId>,
	/// The directory to restore into. Created if missing.
	pub target: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreReport {
	pub files: u64,
	pub bytes: u64,
	pub directories: u64,
	pub symlinks: u64,
	/// Each path that could not be restored, with the reason.
	pub failed: Vec<(String, String)>,
	/// The root version the files came from.
	pub root_version: u32,
}

/// Restores `request` from `reader`'s pinned root into a directory.
///
/// A requested file version that the pinned root no longer holds is looked
/// up in the older retained roots, newest first.
pub async fn restore_to_directory(
	deps: &ReaderDeps,
	reader: &Arc<PinnedReader>,
	request: &DirectoryRestore,
	options: &RestoreOptions,
) -> Result<RestoreReport, ReadError> {
	let target = prepare_target(&request.target).await?;
	let mut report = RestoreReport {
		root_version: reader.root().version.0,
		..Default::default()
	};
	let path = request
		.path
		.as_deref()
		.unwrap_or("")
		.trim_matches('/')
		.to_string();
	components(&path)?;

	if let Some(id) = &request.file_version {
		if path.is_empty() {
			return Err(ReadError::NotAFile(String::new()));
		}
		let (source, view) = locate_file_version(deps, reader, &path, id).await?;
		report.root_version = source.root().version.0;
		let name = path.rsplit('/').next().unwrap_or(&path).to_string();
		write_verified(source.as_ref(), &view, &target, &name).await?;
		report.files = 1;
		report.bytes = view.size;
		return Ok(report);
	}

	if path.is_empty() {
		restore_tree(reader, "", &target, options, true, &mut report).await?;
		return Ok(report);
	}
	match reader.entry(&path).await? {
		DirEntry::Directory { .. } => {
			restore_tree(reader, &path, &target, options, false, &mut report).await?
		}
		entry => {
			restore_entry(reader, &path, &entry, &target, options, &mut report).await;
		}
	}
	Ok(report)
}

/// Finds file version `id` at `path`, in the pinned root first and then in
/// each older retained root.
pub async fn locate_file_version(
	deps: &ReaderDeps,
	reader: &Arc<PinnedReader>,
	path: &str,
	id: &FileVersionId,
) -> Result<(Arc<PinnedReader>, FileView), ReadError> {
	if let Some(view) = reader.file_version(path, id).await? {
		return Ok((reader.clone(), view));
	}
	let cx: DriveContext = reader.context().clone();
	let keyring = Arc::new(deps.keyring(&cx).await?);
	let verify = deps.verify();
	let mut child = reader.root().record.clone();
	// One ancestor at a time, so a root this device cannot open further
	// down never hides a usable one above it.
	while let Some((name, record)) = parent_of(&verify, &keyring, &cx, &child).await? {
		let root = VerifiedRoot {
			drive: cx.drive,
			incarnation: cx.incarnation,
			version: record.version,
			name,
			record: record.clone(),
		};
		let older = PinnedReader::new(deps, cx.clone(), keyring.clone(), root);
		if let Some(view) = older.file_version(path, id).await? {
			check_author(&verify, &cx, &older.root().record).await?;
			return Ok((older, view));
		}
		child = record;
	}
	Err(ReadError::FileVersionNotFound {
		path: path.to_string(),
	})
}

/// The restore target: created, or an existing empty directory. A
/// non-empty one is refused, since a link already in it could turn a
/// restored relative symlink into one that leaves the target.
/// The file whose Confirmed hash is `hash`, in the pinned root first and
/// then in each older retained root, newest first. Only the local hash
/// index is consulted; the hash never reaches the store.
pub async fn find_by_hash(
	deps: &ReaderDeps,
	reader: &Arc<PinnedReader>,
	hash: &ContentHash,
) -> Result<Option<HydratedFile>, ReadError> {
	if let Some(found) = reader.open_by_hash(hash).await? {
		return Ok(Some(found));
	}
	let cx: DriveContext = reader.context().clone();
	let keyring = Arc::new(deps.keyring(&cx).await?);
	let verify = deps.verify();
	let mut child = reader.root().record.clone();
	// One ancestor at a time, so a root this device cannot open further
	// down never hides a usable one above it.
	while let Some((name, record)) = parent_of(&verify, &keyring, &cx, &child).await? {
		let root = VerifiedRoot {
			drive: cx.drive,
			incarnation: cx.incarnation,
			version: record.version,
			name,
			record: record.clone(),
		};
		let older = PinnedReader::new(deps, cx.clone(), keyring.clone(), root);
		if let Some(found) = older.open_by_hash(hash).await? {
			check_author(&verify, &cx, &older.root().record).await?;
			return Ok(Some(found));
		}
		child = record;
	}
	Ok(None)
}

async fn prepare_target(target: &Path) -> Result<PathBuf, ReadError> {
	match tokio::fs::symlink_metadata(target).await {
		Ok(meta) if meta.is_dir() => {
			if tokio::fs::read_dir(target)
				.await?
				.next_entry()
				.await?
				.is_some()
			{
				return Err(ReadError::Exists(format!(
					"{} is not empty",
					target.display()
				)));
			}
		}
		Ok(_) => return Err(ReadError::Exists(target.display().to_string())),
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
			tokio::fs::create_dir_all(target).await?
		}
		Err(e) => return Err(e.into()),
	}
	Ok(tokio::fs::canonicalize(target).await?)
}

/// A name that is one plain path component on this platform.
fn safe_name(name: &str) -> bool {
	let mut parts = Path::new(name).components();
	matches!(parts.next(), Some(Component::Normal(_)))
		&& parts.next().is_none()
		&& !name.contains('\0')
		&& !name.contains('\\')
}

async fn restore_tree(
	reader: &PinnedReader,
	from: &str,
	target: &Path,
	options: &RestoreOptions,
	whole_drive: bool,
	report: &mut RestoreReport,
) -> Result<(), ReadError> {
	let mut stack = vec![(from.to_string(), target.to_path_buf())];
	while let Some((dir, dest)) = stack.pop() {
		let entries = match reader.entries(&dir).await {
			Ok(entries) => entries,
			Err(e) if dir != from => {
				report.failed.push((dir, e.to_string()));
				continue;
			}
			Err(e) => return Err(e),
		};
		for entry in entries.iter() {
			let path = join(&dir, entry.name());
			if whole_drive
				&& dir.is_empty()
				&& entry.name() == WORKTREE_DIR
				&& !options.include_worktrees
			{
				continue;
			}
			if !safe_name(entry.name()) {
				report.failed.push((path, "unsafe entry name".into()));
				continue;
			}
			if let DirEntry::Directory { .. } = entry {
				let child = dest.join(entry.name());
				match make_dir(&child).await {
					Ok(()) => {
						report.directories += 1;
						stack.push((path, child));
					}
					Err(e) => report.failed.push((path, e.to_string())),
				}
				continue;
			}
			restore_entry(reader, &path, entry, &dest, options, report).await;
		}
	}
	Ok(())
}

async fn make_dir(path: &Path) -> Result<(), ReadError> {
	match tokio::fs::create_dir(path).await {
		Ok(()) => Ok(()),
		Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
			if tokio::fs::symlink_metadata(path).await?.is_dir() {
				Ok(())
			} else {
				Err(ReadError::Exists(path.display().to_string()))
			}
		}
		Err(e) => Err(e.into()),
	}
}

async fn restore_entry(
	reader: &PinnedReader,
	path: &str,
	entry: &DirEntry,
	dest_dir: &Path,
	options: &RestoreOptions,
	report: &mut RestoreReport,
) {
	let name = entry.name();
	if !safe_name(name) {
		report
			.failed
			.push((path.to_string(), "unsafe entry name".into()));
		return;
	}
	let result = match entry {
		DirEntry::File { .. } => match reader.stat(path).await {
			Ok(view) => write_verified(reader, &view, dest_dir, name)
				.await
				.map(|()| {
					report.files += 1;
					report.bytes += view.size;
				}),
			Err(e) => Err(e),
		},
		DirEntry::Symlink { target, .. } => match options.symlinks {
			SymlinkPolicy::Skip => Ok(()),
			SymlinkPolicy::RefuseEscaping => {
				if !safe_link_target(target) {
					Err(ReadError::UnsafeSymlink {
						path: path.to_string(),
					})
				} else {
					make_symlink(target, &dest_dir.join(name))
						.await
						.map(|()| report.symlinks += 1)
				}
			}
		},
		DirEntry::Tombstone { .. } | DirEntry::Directory { .. } => Ok(()),
	};
	if let Err(e) = result {
		report.failed.push((path.to_string(), e.to_string()));
	}
}

/// A link target that resolves inside the directory holding the link or
/// below it, whatever the filesystem around it holds.
fn safe_link_target(target: &str) -> bool {
	let path = Path::new(target);
	!target.is_empty()
		&& !target.contains('\0')
		&& !path.is_absolute()
		&& path
			.components()
			.all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

#[cfg(unix)]
async fn make_symlink(target: &str, at: &Path) -> Result<(), ReadError> {
	let (target, at) = (target.to_string(), at.to_path_buf());
	tokio::task::spawn_blocking(move || std::os::unix::fs::symlink(target, at))
		.await
		.map_err(|e| ReadError::Io(e.to_string()))??;
	Ok(())
}

#[cfg(not(unix))]
async fn make_symlink(_target: &str, at: &Path) -> Result<(), ReadError> {
	Err(ReadError::Io(format!(
		"symlinks are not restored on this platform: {}",
		at.display()
	)))
}

/// Writes one file to a temporary name in `dest_dir`, checks its whole-file
/// hash, applies its mode and mtime, and renames it to `name`.
pub async fn write_verified(
	reader: &dyn DriveReader,
	view: &FileView,
	dest_dir: &Path,
	name: &str,
) -> Result<(), ReadError> {
	if !safe_name(name) {
		return Err(ReadError::BadPath(name.to_string()));
	}
	let dest = dest_dir.join(name);
	if tokio::fs::symlink_metadata(&dest).await.is_ok() {
		return Err(ReadError::Exists(view.path.clone()));
	}
	let suffix: [u8; 8] = random(&mut OsEntropy);
	let suffix: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
	let tmp = dest_dir.join(format!(".sd-restore-{suffix}.part"));
	let written = fill(reader, view, &tmp).await;
	let placed = match written {
		Ok(()) => place(&tmp, &dest, view).await,
		Err(e) => Err(e),
	};
	if placed.is_err() {
		let _ = tokio::fs::remove_file(&tmp).await;
	}
	placed
}

async fn fill(reader: &dyn DriveReader, view: &FileView, tmp: &Path) -> Result<(), ReadError> {
	let mut file = tokio::fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.open(tmp)
		.await?;
	let mut hasher = blake3::Hasher::new();
	let mut offset = 0u64;
	while offset < view.size {
		let end = (offset + READ_RUN).min(view.size);
		let bytes = reader.read_file_range(&view.file, offset..end).await?;
		if bytes.is_empty() {
			return Err(ReadError::ContentMismatch(view.path.clone()));
		}
		hasher.update(&bytes);
		file.write_all(&bytes).await?;
		offset += bytes.len() as u64;
	}
	if hasher.finalize().as_bytes() != &view.content_hash.0 {
		return Err(ReadError::ContentMismatch(view.path.clone()));
	}
	file.flush().await?;
	let file = file.into_std().await;
	let (mode, mtime) = (view.mode, system_time(&view.modified_at));
	tokio::task::spawn_blocking(move || -> std::io::Result<()> {
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt;
			// Setuid and setgid bits are not restored from a backup.
			file.set_permissions(std::fs::Permissions::from_mode(mode & 0o1777))?;
		}
		#[cfg(not(unix))]
		let _ = mode;
		file.set_modified(mtime)?;
		file.sync_all()
	})
	.await
	.map_err(|e| ReadError::Io(e.to_string()))??;
	Ok(())
}

async fn place(tmp: &Path, dest: &Path, view: &FileView) -> Result<(), ReadError> {
	if tokio::fs::symlink_metadata(dest).await.is_ok() {
		return Err(ReadError::Exists(view.path.clone()));
	}
	tokio::fs::rename(tmp, dest).await?;
	Ok(())
}
