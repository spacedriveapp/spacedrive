//! # Staged receives
//!
//! A file received from a peer is written to a hidden sibling of its
//! destination and renamed into place only after the sender's completion
//! message has been checked against it. The final path then holds either the
//! complete, verified file or whatever was there before, never a truncated
//! one. The staging name comes from the local copy's `partial_path`, so a
//! partial looks the same whichever path wrote it, and staying in the
//! destination's directory keeps the rename on one filesystem.
//!
//! Peer transfers do not resume: a broken transfer is sent again from the
//! first byte under a new transfer id. A partial therefore has no use once its
//! transfer stops. Dropping a `StagedReceive` that was never committed removes
//! its partial, which covers errors, cancelled jobs and closed streams. A
//! process that is killed runs no destructors, so each partial is also named in
//! a journal entry under the data directory, and `sweep` removes what those
//! entries name on the next start.

use std::path::{Path, PathBuf};

use tokio::fs;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::{
	infra::job::{prelude::JobContext, types::JobId},
	ops::files::{
		copy::{before_unlinking, strategy::partial_path, Placing},
		trash,
	},
};

/// Directory under the data directory that names every open partial.
pub(crate) const JOURNAL_DIR: &str = "receiving";

/// A partial file for one receive, removed unless it is committed.
#[derive(Debug)]
pub(crate) struct StagedReceive {
	partial: PathBuf,
	journal_entry: Option<PathBuf>,
	settled: bool,
}

impl StagedReceive {
	/// Create an empty, exclusively opened partial beside `destination`.
	///
	/// The journal entry is written before the partial exists, so a kill
	/// between the two leaves an entry naming nothing rather than a partial
	/// nothing names.
	pub(crate) async fn create(
		destination: &Path,
		journal_dir: Option<&Path>,
	) -> std::io::Result<Self> {
		if let Some(parent) = destination.parent() {
			fs::create_dir_all(parent).await?;
		}
		let partial = partial_path(destination);

		let journal_entry = match journal_dir {
			Some(dir) => {
				fs::create_dir_all(dir).await?;
				let entry = dir.join(Uuid::new_v4().simple().to_string());
				fs::write(&entry, partial.to_string_lossy().as_bytes()).await?;
				Some(entry)
			}
			None => None,
		};

		let created = fs::OpenOptions::new()
			.write(true)
			.create_new(true)
			.open(&partial)
			.await;
		if let Err(e) = created {
			// Nothing was created under the name, so nothing may be removed.
			if let Some(entry) = journal_entry {
				let _ = fs::remove_file(entry).await;
			}
			return Err(e);
		}

		Ok(Self {
			partial,
			journal_entry,
			settled: false,
		})
	}

	/// Where the received bytes are written until the commit.
	pub(crate) fn path(&self) -> &Path {
		&self.partial
	}
}

impl StagedReceive {
	/// Flush the partial and put it at `destination` the way a copy job
	/// does, applying its policy if the name is taken.
	pub(crate) async fn place(
		mut self,
		ctx: &JobContext<'_>,
		placing: &mut Placing,
		destination: &Path,
	) -> std::io::Result<()> {
		fs::OpenOptions::new()
			.write(true)
			.open(&self.partial)
			.await?
			.sync_all()
			.await?;
		// The source is on another device, so it cannot be what is replaced.
		placing.put(ctx, &self.partial, destination, None).await?;
		self.settled = true;
		if let Some(entry) = self.journal_entry.take() {
			let _ = fs::remove_file(entry).await;
		}
		Ok(())
	}

	/// Flush the partial and rename it to `destination` only if nothing is
	/// there.
	///
	/// A taken name answers `AlreadyExists` and leaves the partial staged, so
	/// the caller can commit it under another name.
	pub(crate) async fn commit_new(&mut self, destination: &Path) -> std::io::Result<()> {
		fs::OpenOptions::new()
			.write(true)
			.open(&self.partial)
			.await?
			.sync_all()
			.await?;
		let (from, to) = (self.partial.clone(), destination.to_path_buf());
		tokio::task::spawn_blocking(move || rename_noreplace(&from, &to))
			.await
			.map_err(|e| std::io::Error::other(e.to_string()))??;
		self.settled = true;
		if let Some(entry) = self.journal_entry.take() {
			let _ = fs::remove_file(entry).await;
		}
		Ok(())
	}

	/// Whether `destination` is a regular file holding exactly the bytes in
	/// the partial. Contents are read only when the sizes match, and off the
	/// async threads. Anything that cannot be read counts as different.
	pub(crate) async fn matches(&self, destination: &Path) -> bool {
		let (partial, destination) = (self.partial.clone(), destination.to_path_buf());
		tokio::task::spawn_blocking(move || {
			let there = std::fs::symlink_metadata(&destination)?;
			if !there.is_file() || there.len() != std::fs::metadata(&partial)?.len() {
				return Ok(false);
			}
			Ok::<_, std::io::Error>(hash(&destination)? == hash(&partial)?)
		})
		.await
		.is_ok_and(|same| same.unwrap_or(false))
	}

	/// Put the partial at `destination`, moving what is there to the Trash
	/// first. A link is moved as itself and a folder is refused. Nothing is
	/// ever renamed over another item.
	///
	/// On an error the old item is where it was, or in the Trash when the
	/// message says so. The message goes to the sending device, so it names no
	/// path; the details are logged here.
	///
	/// Run this to completion: dropping it between the two steps leaves the
	/// old file in the Trash and nothing at `destination`.
	pub(crate) async fn replace(mut self, destination: &Path) -> Result<(), String> {
		// Whatever can fail without touching the old file goes first.
		let prepared = async {
			fs::OpenOptions::new()
				.write(true)
				.open(&self.partial)
				.await?
				.sync_all()
				.await?;
			// Linux finds the item in the Trash by the path with links in the
			// parents resolved. Windows records it without the verbatim prefix
			// that resolving adds, so there the given path is kept.
			if cfg!(windows) {
				return Ok(destination.to_path_buf());
			}
			let parent = destination
				.parent()
				.ok_or(std::io::ErrorKind::InvalidInput)?;
			let name = destination
				.file_name()
				.ok_or(std::io::ErrorKind::InvalidInput)?;
			Ok::<_, std::io::Error>(fs::canonicalize(parent).await?.join(name))
		};
		let target = prepared
			.await
			.map_err(|e| format!("The received file could not be prepared: {e}"))?;

		match fs::symlink_metadata(&target).await {
			Ok(there) if there.is_dir() => {
				return Err("A folder is at that name, so nothing was replaced".into());
			}
			Ok(_) => {}
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
				return self.commit_new(&target).await.map_err(|e| unplaced(&e));
			}
			Err(e) => return Err(format!("The file at that name could not be read: {e}")),
		}

		// A second name for the old file while the Trash has it: Windows can
		// delete outright on a drive without a Recycle Bin and report success.
		let hold = target.with_file_name(format!(".sd-{}.sdhold", Uuid::new_v4().simple()));
		let linked = {
			let (from, to) = (target.clone(), hold.clone());
			tokio::task::spawn_blocking(move || std::fs::hard_link(from, to))
				.await
				.map_err(std::io::Error::other)
				.and_then(|linked| linked)
		};
		let hold = match linked {
			Ok(()) => Some(hold),
			Err(e) if cfg!(windows) => {
				warn!(path = %target.display(), error = %e, "Cannot hold a file while it is trashed");
				return Err(
					"The file at that name cannot be safely moved to the Trash on this drive, so it was left as it was"
						.into(),
				);
			}
			// Elsewhere the Trash only moves, and fails where there is none.
			Err(_) => None,
		};

		// No volume manager: a drive without a Trash of its own is refused
		// rather than given a Spacedrive trash folder.
		let trashed = trash::trash(&target, None, JobId::new()).await;
		#[cfg(test)]
		let trashed = tests::after_trash(&target, trashed);

		let gone = fs::symlink_metadata(&target)
			.await
			.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
		let location = match trashed {
			Err(e) => {
				warn!(path = %target.display(), error = %e, "Could not move a replaced file to the Trash");
				let refusal = "The file at that name could not be moved to the Trash";
				return Err(match hold {
					Some(hold) if gone => put_back_held(&hold, &target, refusal).await,
					hold => {
						release(hold).await;
						format!("{refusal}, so it was left as it was")
					}
				});
			}
			// The item left its name and the Trash cannot show it.
			Ok(None) if hold.is_some() => {
				warn!(path = %target.display(), "A replaced file could not be found in the Trash");
				let hold = hold.expect("checked");
				let refusal = "This drive has no Trash that can be confirmed";
				return Err(put_back_held(&hold, &target, refusal).await);
			}
			Ok(location) => location,
		};

		let Err(error) = self.commit_new(&target).await else {
			release(hold).await;
			return Ok(());
		};
		warn!(path = %target.display(), %error, "Could not place a received file");
		let refusal = unplaced(&error);
		let restored = match &location {
			Some(location) => trash::restore(location, &target).await,
			None => Err(std::io::Error::other(
				"the Trash did not report where it went",
			)),
		};
		// Either way the old file has a home, at its name or in the Trash.
		release(hold).await;
		Err(match restored {
			Ok(()) => format!("{refusal}. The file that was there was put back"),
			Err(e) => {
				warn!(path = %target.display(), error = %e, "A replaced file stays in the Trash");
				format!("{refusal}. The file that was there could not be put back and is in the Trash on the receiving device")
			}
		})
	}
}

fn hash(path: &Path) -> std::io::Result<blake3::Hash> {
	let mut hasher = blake3::Hasher::new();
	hasher.update_reader(std::fs::File::open(path)?)?;
	Ok(hasher.finalize())
}

/// Why a received file did not get its name, without the name.
pub(crate) fn unplaced(error: &std::io::Error) -> String {
	match error.kind() {
		std::io::ErrorKind::AlreadyExists => {
			"A file already exists at that name, so nothing was replaced".into()
		}
		_ => format!("Failed to move the received file into place: {error}"),
	}
}

/// Give a held file its old name again, if the name is still free. The held
/// name stays when that fails, since it may be the only one left.
async fn put_back_held(hold: &Path, target: &Path, refusal: &str) -> String {
	let (from, to) = (hold.to_path_buf(), target.to_path_buf());
	let restored = tokio::task::spawn_blocking(move || rename_noreplace(&from, &to))
		.await
		.map_err(std::io::Error::other)
		.and_then(|restored| restored);
	match restored {
		Ok(()) => format!("{refusal}, so the file was left as it was"),
		Err(error) => {
			warn!(kept = %hold.display(), %error, "A replaced file could not be put back");
			format!("{refusal}. The old file is kept in a hidden file beside that name")
		}
	}
}

/// Drop the extra name of a file that is safe elsewhere.
async fn release(hold: Option<PathBuf>) {
	if let Some(hold) = hold {
		if let Err(error) = fs::remove_file(&hold).await {
			warn!(path = %hold.display(), %error, "Left a second name for a replaced file");
		}
	}
}

/// Rename `from` to `to`, failing with `AlreadyExists` instead of replacing
/// what is at `to`.
///
/// One call checks and renames where the platform and filesystem have it. See
/// [`rename_by_link`] for the rest.
pub(crate) fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
	match rename_exclusive(from, to) {
		Err(error) if error.kind() == std::io::ErrorKind::Unsupported => rename_by_link(from, to),
		done => done,
	}
}

/// [`rename_noreplace`] on a filesystem without an exclusive rename.
///
/// A hard link also refuses a taken name in one call, so a file gets a second
/// name and then loses its first. Folders, and filesystems without hard links
/// such as exFAT, are checked and then renamed. That leaves a short window in
/// which a file created at `to` is replaced; a folder with anything in it is
/// not, since a rename refuses one.
///
/// If the first name cannot be removed, the second is taken back only while
/// both still name one file. Otherwise `to` stays, because it may be the only
/// copy or another program's file, and the error is returned with it in place.
/// The check and the removal are two calls, so a change to either name in the
/// short window between them is missed.
fn rename_by_link(from: &Path, to: &Path) -> std::io::Result<()> {
	if !std::fs::symlink_metadata(from)?.is_dir() {
		match std::fs::hard_link(from, to) {
			Ok(()) => {
				let unlinked = before_unlinking(from).and_then(|()| std::fs::remove_file(from));
				return match unlinked {
					// Something else removed it, or a network filesystem did
					// and lost the answer. Either way `to` holds the file.
					Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
					Err(error) => {
						let ours = identity(from);
						if ours.is_some() && ours == identity(to) {
							let _ = std::fs::remove_file(to);
						} else {
							warn!(
								from = %from.display(),
								to = %to.display(),
								%error,
								"A failed move left the file at its new name"
							);
						}
						Err(error)
					}
					Ok(()) => Ok(()),
				};
			}
			Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Err(error),
			Err(_) => {}
		}
	}
	if std::fs::symlink_metadata(to).is_ok() {
		return Err(std::io::Error::new(
			std::io::ErrorKind::AlreadyExists,
			format!("{} exists", to.display()),
		));
	}
	static WARNED: std::sync::Once = std::sync::Once::new();
	WARNED.call_once(|| {
		warn!(
			path = %to.display(),
			"This filesystem cannot refuse a taken name in one call; a file created at the same moment could be replaced"
		);
	});
	std::fs::rename(from, to)
}

/// The volume and file number behind `path`, without following a link. `None`
/// when they cannot be read or the filesystem does not number its files.
pub(crate) fn identity(path: &Path) -> Option<(u64, u64)> {
	numbers(path).ok().filter(|&(_, file)| identifies(file))
}

/// Whether a file number tells one file from another. Some filesystems report
/// 0, and ReFS reports all ones for an ID that does not fit.
pub(crate) fn identifies(file: u64) -> bool {
	file != 0 && file != u64::MAX
}

/// [`identity`] as reported, where the file number may be one that does not
/// identify anything.
pub(crate) fn numbers(path: &Path) -> std::io::Result<(u64, u64)> {
	#[cfg(not(windows))]
	let (volume, file) = {
		use std::os::unix::fs::MetadataExt;

		let meta = std::fs::symlink_metadata(path)?;
		(meta.dev(), meta.ino())
	};
	#[cfg(windows)]
	let (volume, file) = {
		use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
		use windows_sys::Win32::{
			Foundation::HANDLE,
			Storage::FileSystem::{
				GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
				FILE_FLAG_OPEN_REPARSE_POINT,
			},
		};

		let file = std::fs::OpenOptions::new()
			.access_mode(0)
			.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
			.open(path)?;
		let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
		if unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info) } == 0 {
			return Err(std::io::Error::last_os_error());
		}
		(
			u64::from(info.dwVolumeSerialNumber),
			(u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
		)
	};
	Ok((volume, file))
}

/// Rename `from` to `to` in one call that fails with `AlreadyExists`
/// instead of replacing what is at `to`. Fails with `Unsupported`, having
/// done nothing, where the platform or filesystem has no such call.
pub(crate) fn rename_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
	#[cfg(any(target_os = "linux", target_os = "macos"))]
	{
		use std::{ffi::CString, os::unix::ffi::OsStrExt};

		let from_c = CString::new(from.as_os_str().as_bytes())?;
		let to_c = CString::new(to.as_os_str().as_bytes())?;
		#[cfg(target_os = "linux")]
		let rc = unsafe {
			libc::renameat2(
				libc::AT_FDCWD,
				from_c.as_ptr(),
				libc::AT_FDCWD,
				to_c.as_ptr(),
				libc::RENAME_NOREPLACE as _,
			)
		};
		#[cfg(target_os = "macos")]
		let rc = unsafe { libc::renamex_np(from_c.as_ptr(), to_c.as_ptr(), libc::RENAME_EXCL) };
		if rc == 0 {
			return Ok(());
		}
		let error = std::io::Error::last_os_error();
		if !matches!(
			error.raw_os_error(),
			Some(libc::EINVAL) | Some(libc::ENOSYS) | Some(libc::ENOTSUP)
		) {
			return Err(error);
		}
	}
	#[cfg(windows)]
	{
		use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

		let (from, to) = (wide_path(from)?, wide_path(to)?);
		// No flags: neither replace what is there nor copy across volumes.
		if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } != 0 {
			return Ok(());
		}
		return Err(std::io::Error::last_os_error());
	}
	#[cfg(not(windows))]
	{
		let _ = (from, to);
		Err(std::io::Error::new(
			std::io::ErrorKind::Unsupported,
			"this filesystem cannot rename without replacing in one call",
		))
	}
}

/// `path` for a Windows call that takes more than `MAX_PATH` characters only
/// in the verbatim form.
#[cfg(windows)]
fn wide_path(path: &Path) -> std::io::Result<Vec<u16>> {
	use std::{
		os::windows::ffi::OsStrExt,
		path::{Component, Prefix},
	};

	// The limit on a folder's path, the lower of the two.
	const LONGEST: usize = 247;

	let path = std::path::absolute(path)?;
	let mut units: Vec<u16> = path.as_os_str().encode_wide().collect();
	if units.contains(&0) {
		return Err(std::io::Error::new(
			std::io::ErrorKind::InvalidInput,
			"the path contains a NUL",
		));
	}
	if units.len() > LONGEST {
		if let Some(Component::Prefix(prefix)) = path.components().next() {
			match prefix.kind() {
				Prefix::Disk(_) => {
					units.splice(0..0, r"\\?\".encode_utf16());
				}
				Prefix::UNC(..) => {
					units.splice(0..2, r"\\?\UNC\".encode_utf16());
				}
				_ => {}
			}
		}
	}
	units.push(0);
	Ok(units)
}

impl Drop for StagedReceive {
	fn drop(&mut self) {
		let partial = (!self.settled).then(|| std::mem::take(&mut self.partial));
		let entry = self.journal_entry.take();
		if partial.is_none() && entry.is_none() {
			return;
		}
		// Unlinking can stall on slow or network storage, so it runs on the
		// blocking pool. A cleanup that never runs, because the runtime shut
		// down first, keeps its journal entry for the next start's sweep.
		match tokio::runtime::Handle::try_current() {
			Ok(runtime) => {
				runtime.spawn_blocking(move || discard(partial, entry));
			}
			Err(_) => discard(partial, entry),
		}
	}
}

/// Remove an unfinished partial, then the journal entry that names it.
///
/// The entry outlives a failed removal so the next start's sweep retries it
/// once the filesystem answers again.
fn discard(partial: Option<PathBuf>, entry: Option<PathBuf>) {
	if let Some(partial) = partial {
		if let Err(e) = std::fs::remove_file(&partial) {
			if e.kind() != std::io::ErrorKind::NotFound {
				warn!(
					path = %partial.display(),
					error = %e,
					"Failed to remove an unfinished receive"
				);
				return;
			}
		}
	}
	if let Some(entry) = entry {
		let _ = std::fs::remove_file(entry);
	}
}

/// Remove the partials that receives killed with their process left behind.
///
/// Run this before the handler accepts transfers, so it never races a
/// receive that has just written its entry. An entry that names anything
/// other than a staging file is dropped without touching the file, so a
/// corrupt journal cannot delete a user's data.
pub(crate) async fn sweep(journal_dir: &Path) {
	let mut entries = match fs::read_dir(journal_dir).await {
		Ok(entries) => entries,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
		Err(e) => {
			warn!(dir = %journal_dir.display(), error = %e, "Failed to read the receive journal");
			return;
		}
	};
	while let Ok(Some(entry)) = entries.next_entry().await {
		let entry_path = entry.path();
		if let Ok(named) = fs::read_to_string(&entry_path).await {
			let partial = PathBuf::from(named);
			if is_staging_name(&partial) {
				match fs::remove_file(&partial).await {
					Ok(()) => debug!(path = %partial.display(), "Removed an abandoned receive"),
					Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
					Err(e) => {
						// Keep the entry so the next start tries again.
						warn!(
							path = %partial.display(),
							error = %e,
							"Failed to remove an abandoned receive"
						);
						continue;
					}
				}
			}
		}
		let _ = fs::remove_file(&entry_path).await;
	}
}

fn is_staging_name(path: &Path) -> bool {
	path.file_name()
		.and_then(|name| name.to_str())
		.is_some_and(|name| name.starts_with(".sd-") && name.ends_with(".sdpart"))
}

#[cfg(test)]
pub(crate) mod tests {
	use super::*;
	use crate::ops::files::copy::{assert_unlink_hook_ran, when_unlinking};
	use std::sync::Mutex;

	type Hook = Box<dyn FnOnce(&mut std::io::Result<Option<PathBuf>>) + Send>;

	static AFTER_TRASH: Mutex<Vec<(PathBuf, Hook)>> = Mutex::new(Vec::new());

	/// Run `hook` once, after `target` is trashed and before its replacement
	/// is placed. It may change what the Trash answered.
	pub(crate) fn when_trashed(
		target: &Path,
		hook: impl FnOnce(&mut std::io::Result<Option<PathBuf>>) + Send + 'static,
	) {
		AFTER_TRASH
			.lock()
			.unwrap()
			.push((target.to_path_buf(), Box::new(hook)));
	}

	pub(super) fn after_trash(
		target: &Path,
		mut trashed: std::io::Result<Option<PathBuf>>,
	) -> std::io::Result<Option<PathBuf>> {
		let hook = {
			let mut hooks = AFTER_TRASH.lock().unwrap();
			let at = hooks.iter().position(|(path, _)| path == target);
			at.map(|at| hooks.remove(at).1)
		};
		if let Some(hook) = hook {
			hook(&mut trashed);
		}
		trashed
	}

	/// Wait for a drop's cleanup, which runs on the blocking pool.
	pub(crate) async fn eventually(what: &str, check: impl Fn() -> bool) {
		for _ in 0..200 {
			if check() {
				return;
			}
			tokio::time::sleep(std::time::Duration::from_millis(10)).await;
		}
		panic!("timed out waiting for {}", what);
	}

	/// Neither the one-call rename nor its stand-in replaces a file or folder.
	#[test]
	fn a_rename_never_replaces() {
		for rename in [rename_noreplace, rename_by_link] {
			let dir = tempfile::tempdir().unwrap();
			let at = |name: &str| dir.path().join(name);
			std::fs::write(at("mine"), b"mine").unwrap();
			std::fs::write(at("theirs"), b"theirs").unwrap();
			std::fs::create_dir(at("folder")).unwrap();
			std::fs::create_dir(at("empty")).unwrap();

			for (from, to) in [
				("mine", "theirs"),
				("mine", "empty"),
				("folder", "theirs"),
				("folder", "empty"),
			] {
				let error = rename(&at(from), &at(to)).expect_err("taken");
				assert_eq!(
					error.kind(),
					std::io::ErrorKind::AlreadyExists,
					"{from} to {to}: {error}"
				);
			}
			assert_eq!(std::fs::read(at("mine")).unwrap(), b"mine");
			assert_eq!(std::fs::read(at("theirs")).unwrap(), b"theirs");

			rename(&at("mine"), &at("free")).unwrap();
			rename(&at("folder"), &at("free folder")).unwrap();
			assert_eq!(std::fs::read(at("free")).unwrap(), b"mine");
			assert!(at("free folder").is_dir());
			assert!(!at("mine").exists() && !at("folder").exists());
		}
	}

	/// Move `from` to `to` by link in a new folder, with `meanwhile` run after
	/// the link is made and right before `from` is removed.
	fn link_rename(
		meanwhile: impl FnOnce(&Path, &Path) -> std::io::Result<()> + Send + 'static,
	) -> (tempfile::TempDir, PathBuf, PathBuf, std::io::Result<()>) {
		let dir = tempfile::tempdir().unwrap();
		let (from, to) = (dir.path().join("from"), dir.path().join("to"));
		std::fs::write(&from, b"mine").unwrap();
		let at = to.clone();
		when_unlinking(&from, move |from| {
			assert_eq!(std::fs::read(&at).unwrap(), b"mine", "linked first");
			meanwhile(from, &at)
		});
		let renamed = rename_by_link(&from, &to);
		assert_unlink_hook_ran(&from);
		(dir, from, to, renamed)
	}

	fn unlink_fails() -> std::io::Result<()> {
		Err(std::io::ErrorKind::PermissionDenied.into())
	}

	/// The new name is then the only one, so removing it loses the file.
	#[test]
	fn a_source_that_vanishes_before_the_unlink_is_a_finished_rename() {
		let (_dir, from, to, renamed) = link_rename(|from, _| std::fs::remove_file(from));
		assert_eq!(std::fs::read(&to).expect("the only copy"), b"mine");
		assert!(!from.exists());
		renamed.expect("renamed");
	}

	#[test]
	fn a_failed_unlink_takes_back_only_the_new_link() {
		let (_dir, from, to, renamed) = link_rename(|_, _| unlink_fails());
		assert_eq!(
			renamed.expect_err("not removed").kind(),
			std::io::ErrorKind::PermissionDenied
		);
		assert_eq!(std::fs::read(&from).unwrap(), b"mine");
		assert!(!to.exists());
	}

	#[test]
	fn a_failed_unlink_leaves_a_file_that_replaced_the_new_link() {
		let (_dir, from, to, renamed) = link_rename(|_, to| {
			std::fs::remove_file(to)?;
			std::fs::write(to, b"theirs")?;
			unlink_fails()
		});
		renamed.expect_err("not removed");
		assert_eq!(std::fs::read(&from).unwrap(), b"mine");
		assert_eq!(std::fs::read(&to).unwrap(), b"theirs");
	}

	/// An unlink can work and still answer with an error.
	#[test]
	fn a_failed_unlink_keeps_the_only_copy() {
		let (_dir, from, to, renamed) = link_rename(|from, _| {
			std::fs::remove_file(from)?;
			unlink_fails()
		});
		renamed.expect_err("reported");
		assert!(!from.exists());
		assert_eq!(std::fs::read(&to).unwrap(), b"mine");
	}

	/// Paths past Windows' `MAX_PATH` still move.
	#[test]
	fn a_long_path_moves() {
		let dir = tempfile::tempdir().unwrap();
		let deep = dir.path().join("d".repeat(120)).join("e".repeat(120));
		std::fs::create_dir_all(&deep).unwrap();
		let (from, to) = (deep.join("from.txt"), deep.join("to.txt"));
		std::fs::write(&from, b"mine").unwrap();
		rename_noreplace(&from, &to).unwrap();
		assert_eq!(std::fs::read(&to).unwrap(), b"mine");
		assert!(!from.exists());
	}

	#[tokio::test]
	async fn uncommitted_receive_removes_its_partial() {
		let dir = tempfile::tempdir().unwrap();
		let journal = dir.path().join("journal");
		let destination = dir.path().join("file.bin");

		let staged = StagedReceive::create(&destination, Some(&journal))
			.await
			.unwrap();
		let partial = staged.path().to_path_buf();
		assert!(partial.exists());
		drop(staged);

		eventually("the partial and its journal entry to go", || {
			!partial.exists() && std::fs::read_dir(&journal).unwrap().count() == 0
		})
		.await;
		assert!(!destination.exists());
	}

	#[tokio::test]
	async fn sweep_removes_partials_a_killed_receive_left() {
		let dir = tempfile::tempdir().unwrap();
		let journal = dir.path().join("journal");
		let destination = dir.path().join("file.bin");

		let staged = StagedReceive::create(&destination, Some(&journal))
			.await
			.unwrap();
		let partial = staged.path().to_path_buf();
		// A killed process runs no destructors.
		std::mem::forget(staged);
		assert!(partial.exists());

		sweep(&journal).await;

		assert!(!partial.exists());
		assert_eq!(std::fs::read_dir(&journal).unwrap().count(), 0);
	}

	#[tokio::test]
	async fn sweep_leaves_files_that_are_not_partials() {
		let dir = tempfile::tempdir().unwrap();
		let journal = dir.path().join("journal");
		std::fs::create_dir_all(&journal).unwrap();
		let precious = dir.path().join("precious.txt");
		std::fs::write(&precious, b"keep").unwrap();
		std::fs::write(journal.join("entry"), precious.to_string_lossy().as_bytes()).unwrap();

		sweep(&journal).await;

		assert_eq!(std::fs::read(&precious).unwrap(), b"keep");
		assert_eq!(std::fs::read_dir(&journal).unwrap().count(), 0);
	}
}
