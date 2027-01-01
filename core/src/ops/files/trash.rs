//! The trash, with where each item went.
//!
//! An item goes to the platform's trash where the volume has one, and the
//! location it lands at is recorded so it can be put back. On macOS that is
//! `NSFileManager`'s trash call, which answers with the resulting URL; on
//! Windows the `trash` crate lists the trash afterward and the item is found
//! by its original path. On Linux the item is found as the new entry in the
//! trash folders that can take it, the home trash and the trash at the top
//! of the item's own mount, read before and after. Listing the whole trash
//! would probe every mount on the machine, and one that is slow or waiting
//! on this process, such as a mount this machine serves, would stall the
//! call. On Linux the location is the item itself
//! under the freedesktop `Trash/files` directory, and its `Trash/info`
//! companion is derived from that and goes when the item is restored or
//! purged. A volume with no trash of its own, a
//! network mount among them, gets a Spacedrive trash directory at its root,
//! `.spacedrive/trash/<job>/`, reached by a rename on the same volume.
//!
//! Replacing a file goes through the same door: the previous bytes are
//! trashed and their location recorded, so an overwrite is undoable until
//! the trash is emptied and costs a rename rather than a copy.

use std::{
	io,
	path::{Path, PathBuf},
};

use crate::{infra::job::types::JobId, volume::VolumeManager};

/// The directory beneath a volume's root that holds what Spacedrive trashed
/// there.
pub const SPACEDRIVE_TRASH: &str = ".spacedrive/trash";

/// Move `path` to the trash and answer with where it went, where the
/// platform says.
pub async fn trash(
	path: &Path,
	volumes: Option<&VolumeManager>,
	job: JobId,
) -> io::Result<Option<PathBuf>> {
	#[cfg(test)]
	if let Some(diverted) = diverted::take(path) {
		return diverted;
	}
	let owned = path.to_path_buf();
	let os = tokio::task::spawn_blocking(move || trash_os(&owned))
		.await
		.map_err(|error| io::Error::other(error.to_string()))?;
	match os {
		Ok(location) => Ok(location),
		Err(os_error) => match spacedrive_trash(path, volumes, job).await {
			Ok(location) => Ok(Some(location)),
			Err(_) => Err(os_error),
		},
	}
}

/// Put an item back where it was, from the location the trash reported.
pub async fn restore(location: &Path, original: &Path) -> io::Result<()> {
	let location = &item_behind(location);
	if tokio::fs::symlink_metadata(original).await.is_ok() {
		return Err(io::Error::new(
			io::ErrorKind::AlreadyExists,
			format!("{} is already there", original.display()),
		));
	}
	if let Some(parent) = original.parent() {
		tokio::fs::create_dir_all(parent).await?;
	}
	if tokio::fs::symlink_metadata(location).await.is_ok() {
		let (from, to) = (location.to_path_buf(), original.to_path_buf());
		tokio::task::spawn_blocking(move || {
			crate::service::network::protocol::staged_receive::rename_noreplace(&from, &to)
		})
		.await
		.map_err(|error| io::Error::other(error.to_string()))??;
		remove_trash_info(location).await;
		return Ok(());
	}
	let (location, original) = (location.to_path_buf(), original.to_path_buf());
	tokio::task::spawn_blocking(move || restore_os(&location, &original))
		.await
		.map_err(|error| io::Error::other(error.to_string()))?
}

/// Remove a trashed item for good.
pub async fn purge(location: &Path) -> io::Result<()> {
	let location = &item_behind(location);
	match tokio::fs::symlink_metadata(location).await {
		Ok(meta) => {
			if meta.is_dir() {
				tokio::fs::remove_dir_all(location).await?;
			} else {
				tokio::fs::remove_file(location).await?;
			}
			remove_trash_info(location).await;
			Ok(())
		}
		Err(_) => {
			let location = location.to_path_buf();
			tokio::task::spawn_blocking(move || purge_os(&location))
				.await
				.map_err(|error| io::Error::other(error.to_string()))?
		}
	}
}

/// Whether a trash location is a Spacedrive trash directory rather than the
/// platform's.
pub fn is_spacedrive_trash(location: &Path) -> bool {
	location
		.components()
		.collect::<Vec<_>>()
		.windows(2)
		.any(|pair| pair[0].as_os_str() == ".spacedrive" && pair[1].as_os_str() == "trash")
}

/// Whether `path` is inside a trash folder of any platform, told from the
/// names of the folders above it, since a drive carries its trash between
/// systems:
///
/// - macOS: `~/.Trash`, `.Trashes` on other volumes, and `Network Trash Folder`
/// - Linux: `Trash` in the data directory, `.Trash` and `.Trash-<uid>` at the
///   top of a mount
/// - Windows: `$RECYCLE.BIN`, which NTFS volumes also spell `$Recycle.Bin`
/// - Spacedrive's own trash directory
pub fn is_in_trash(path: &Path) -> bool {
	let Some(folder) = path.parent() else {
		return false;
	};
	let names: Vec<_> = folder
		.components()
		.map(|component| component.as_os_str().to_string_lossy())
		.collect();
	let named = names.iter().any(|name| {
		let name = name.to_ascii_lowercase();
		matches!(
			name.as_str(),
			".trash" | ".trashes" | "$recycle.bin" | "network trash folder"
		) || name.starts_with(".trash-")
	});
	// "Trash" alone is a name a person may give a folder, so the home trash
	// is told by where it is, or by the folder the specification puts items in.
	named
		|| is_spacedrive_trash(folder)
		|| names.windows(2).any(|pair| pair == ["Trash", "files"])
		|| names
			.windows(3)
			.any(|three| three == [".local", "share", "Trash"])
}

/// Remove every Spacedrive trash directory on the mounted volumes, and
/// answer with how many items went.
pub async fn empty_spacedrive_trash(volumes: &VolumeManager) -> io::Result<u64> {
	let mut removed = 0;
	for volume in volumes.get_all_volumes().await {
		let trash = volume.mount_point.join(SPACEDRIVE_TRASH);
		let Ok(mut jobs) = tokio::fs::read_dir(&trash).await else {
			continue;
		};
		while let Ok(Some(job)) = jobs.next_entry().await {
			if let Ok(mut items) = tokio::fs::read_dir(job.path()).await {
				while let Ok(Some(_)) = items.next_entry().await {
					removed += 1;
				}
			}
		}
		tokio::fs::remove_dir_all(&trash).await?;
	}
	Ok(removed)
}

/// Empty the platform's trash.
pub async fn empty_os_trash() -> io::Result<()> {
	tokio::task::spawn_blocking(empty_os)
		.await
		.map_err(|error| io::Error::other(error.to_string()))?
}

/// A rename into the Spacedrive trash directory at the root of the volume
/// holding `path`.
async fn spacedrive_trash(
	path: &Path,
	volumes: Option<&VolumeManager>,
	job: JobId,
) -> io::Result<PathBuf> {
	let volume = match volumes {
		Some(volumes) => volumes.volume_for_path(path).await,
		None => None,
	}
	.ok_or_else(|| io::Error::other("no volume holds the path"))?;
	if volume.is_read_only {
		return Err(io::Error::other("the volume is read only"));
	}
	let directory = volume
		.mount_point
		.join(SPACEDRIVE_TRASH)
		.join(job.to_string());
	tokio::fs::create_dir_all(&directory).await?;
	let name = path
		.file_name()
		.map(|name| name.to_string_lossy().into_owned())
		.unwrap_or_else(|| "item".to_string());
	let mut location = directory.join(&name);
	let mut counter = 1;
	while tokio::fs::symlink_metadata(&location).await.is_ok() {
		location = directory.join(format!("{name}.{counter}"));
		counter += 1;
	}
	tokio::fs::rename(path, &location).await?;
	Ok(location)
}

#[cfg(target_os = "macos")]
fn trash_os(path: &Path) -> io::Result<Option<PathBuf>> {
	use objc2::rc::Retained;
	use objc2_foundation::{NSFileManager, NSString, NSURL};

	let manager = NSFileManager::defaultManager();
	let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
	let mut resulting: Option<Retained<NSURL>> = None;
	manager
		.trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting))
		.map_err(|error| io::Error::other(error.localizedDescription().to_string()))?;
	Ok(resulting
		.and_then(|url| url.path())
		.map(|path| PathBuf::from(path.to_string())))
}

#[cfg(target_os = "macos")]
fn restore_os(location: &Path, _original: &Path) -> io::Result<()> {
	Err(io::Error::new(
		io::ErrorKind::NotFound,
		format!("{} is no longer in the trash", location.display()),
	))
}

#[cfg(target_os = "macos")]
fn purge_os(location: &Path) -> io::Result<()> {
	Err(io::Error::new(
		io::ErrorKind::NotFound,
		format!("{} is no longer in the trash", location.display()),
	))
}

#[cfg(target_os = "macos")]
fn empty_os() -> io::Result<()> {
	let status = std::process::Command::new("osascript")
		.args(["-e", "tell application \"Finder\" to empty trash"])
		.status()?;
	if status.success() {
		Ok(())
	} else {
		Err(io::Error::other("Finder did not empty the trash"))
	}
}

#[cfg(target_os = "linux")]
fn trash_os(path: &Path) -> io::Result<Option<PathBuf>> {
	let (folders, topdir) = trash_folders_for(path);
	let entries = || -> std::collections::HashSet<PathBuf> {
		folders
			.iter()
			.filter_map(|folder| std::fs::read_dir(folder.join("files")).ok())
			.flatten()
			.filter_map(|entry| entry.ok().map(|entry| entry.path()))
			.collect()
	};
	let before = entries();
	trash::delete(path).map_err(|error| io::Error::other(error.to_string()))?;
	// Another program may trash something meanwhile, so the new entry is
	// the one whose trashinfo names this path.
	Ok(entries()
		.into_iter()
		.filter(|entry| !before.contains(entry))
		.find(|entry| trashed_from(entry).is_some_and(|original| topdir.join(original) == path)))
}

/// The original path a freedesktop trash entry's `.trashinfo` records,
/// absolute or relative to the mount's top directory. Joining it to that
/// directory gives the full path either way.
#[cfg(target_os = "linux")]
fn trashed_from(entry: &Path) -> Option<PathBuf> {
	use std::os::unix::ffi::OsStringExt;
	let info = std::fs::read_to_string(trash_info_path(entry)?).ok()?;
	let encoded = info
		.lines()
		.find_map(|line| line.strip_prefix("Path="))?
		.as_bytes();
	let mut decoded = Vec::with_capacity(encoded.len());
	let mut i = 0;
	while i < encoded.len() {
		let hex = encoded
			.get(i + 1..i + 3)
			.and_then(|digits| std::str::from_utf8(digits).ok())
			.and_then(|digits| u8::from_str_radix(digits, 16).ok());
		match (encoded[i], hex) {
			(b'%', Some(byte)) => {
				decoded.push(byte);
				i += 3;
			}
			(byte, _) => {
				decoded.push(byte);
				i += 1;
			}
		}
	}
	Some(PathBuf::from(std::ffi::OsString::from_vec(decoded)))
}

/// The freedesktop trash folders the `trash` crate may move `path` into:
/// the home trash, and the per-user trash folders at the top of the mount
/// that holds `path`, with that mount's top directory.
#[cfg(target_os = "linux")]
fn trash_folders_for(path: &Path) -> (Vec<PathBuf>, PathBuf) {
	let mut folders = Vec::new();
	let data_home = std::env::var_os("XDG_DATA_HOME")
		.filter(|value| !value.is_empty())
		.map(PathBuf::from)
		.or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
	if let Some(data_home) = data_home {
		folders.push(data_home.join("Trash"));
	}
	let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
	let topdir = mounts
		.lines()
		.filter_map(|line| line.split(' ').nth(1))
		.map(unescape_mount_path)
		.filter(|mount| path.starts_with(mount))
		.max_by_key(|mount| mount.as_os_str().len())
		.unwrap_or_else(|| PathBuf::from("/"));
	let uid = unsafe { libc::getuid() };
	folders.push(topdir.join(".Trash").join(uid.to_string()));
	folders.push(topdir.join(format!(".Trash-{uid}")));
	(folders, topdir)
}

/// A mount point as `/proc/self/mounts` writes it, with space, tab, newline
/// and backslash escaped as three octal digits.
#[cfg(target_os = "linux")]
fn unescape_mount_path(field: &str) -> PathBuf {
	use std::os::unix::ffi::OsStringExt;
	let bytes = field.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		let octal = bytes.get(i + 1..i + 4).and_then(|digits| {
			std::str::from_utf8(digits)
				.ok()
				.and_then(|digits| u8::from_str_radix(digits, 8).ok())
		});
		match (bytes[i], octal) {
			(b'\\', Some(byte)) => {
				out.push(byte);
				i += 4;
			}
			(byte, _) => {
				out.push(byte);
				i += 1;
			}
		}
	}
	PathBuf::from(std::ffi::OsString::from_vec(out))
}

#[cfg(target_os = "windows")]
fn trash_os(path: &Path) -> io::Result<Option<PathBuf>> {
	// Deletion times have one-second resolution, so two trashings of the same
	// path within a second tie; the new item is the one absent before.
	let list = || trash::os_limited::list().map_err(|error| io::Error::other(error.to_string()));
	let before: std::collections::HashSet<_> = list()?
		.into_iter()
		.filter(|item| item.original_path() == path)
		.map(|item| item.id)
		.collect();
	trash::delete(path).map_err(|error| io::Error::other(error.to_string()))?;
	Ok(list()?
		.into_iter()
		.filter(|item| item.original_path() == path && !before.contains(&item.id))
		.max_by_key(|item| item.time_deleted)
		.map(|item| item_location(&item)))
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn trashed_item(location: &Path) -> io::Result<trash::TrashItem> {
	trash::os_limited::list()
		.map_err(|error| io::Error::other(error.to_string()))?
		.into_iter()
		.find(|item| item_location(item) == location)
		.ok_or_else(|| {
			io::Error::new(
				io::ErrorKind::NotFound,
				format!("{} is no longer in the trash", location.display()),
			)
		})
}

/// Where a trashed item sits.
///
/// The `trash` crate's item id on Linux is the `.trashinfo` path, not the
/// item; the freedesktop layout puts the item at `files/<name>` beside
/// `info/<name>.trashinfo`, so the location is derived the way the crate
/// derives it for its own restore.
#[cfg(target_os = "linux")]
fn item_location(item: &trash::TrashItem) -> PathBuf {
	let info = Path::new(&item.id);
	match (info.parent().and_then(Path::parent), info.file_stem()) {
		(Some(trash_dir), Some(name)) => trash_dir.join("files").join(name),
		_ => info.to_path_buf(),
	}
}

#[cfg(target_os = "windows")]
fn item_location(item: &trash::TrashItem) -> PathBuf {
	PathBuf::from(&item.id)
}

/// Remove the `.trashinfo` companion of an item that left `Trash/files` by
/// a rename or a removal, so the trash does not list a ghost.
///
/// The item is already back, or already gone, by the time this runs, so a
/// companion that will not unlink is logged rather than turned into a
/// failure of a restore that landed.
#[cfg(target_os = "linux")]
async fn remove_trash_info(location: &Path) {
	let Some(info) = trash_info_path(location) else {
		return;
	};
	if let Err(error) = tokio::fs::remove_file(&info).await {
		if error.kind() != io::ErrorKind::NotFound {
			tracing::warn!(info = %info.display(), %error, "trashinfo left behind");
		}
	}
}

#[cfg(not(target_os = "linux"))]
async fn remove_trash_info(_location: &Path) {}

/// The item a journaled location names.
///
/// A journal written before the location was the item itself holds the
/// `.trashinfo` path on Linux; restoring that would rename the info file
/// over the original. Such a location is mapped to its `files/<name>`
/// item, so an old journal row restores the bytes.
#[cfg(target_os = "linux")]
fn item_behind(location: &Path) -> PathBuf {
	let is_info = location.extension().is_some_and(|ext| ext == "trashinfo")
		&& location
			.parent()
			.and_then(Path::file_name)
			.is_some_and(|dir| dir == "info");
	match (
		is_info,
		location.parent().and_then(Path::parent),
		location.file_stem(),
	) {
		(true, Some(trash_dir), Some(name)) => trash_dir.join("files").join(name),
		_ => location.to_path_buf(),
	}
}

#[cfg(not(target_os = "linux"))]
fn item_behind(location: &Path) -> PathBuf {
	location.to_path_buf()
}

/// The `info/<name>.trashinfo` companion of a `files/<name>` location, or
/// none when the location is not in a freedesktop trash.
#[cfg(target_os = "linux")]
fn trash_info_path(location: &Path) -> Option<PathBuf> {
	let files = location.parent()?;
	if files.file_name()? != "files" {
		return None;
	}
	let mut name = location.file_name()?.to_os_string();
	name.push(".trashinfo");
	Some(files.parent()?.join("info").join(name))
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn restore_os(location: &Path, _original: &Path) -> io::Result<()> {
	let item = trashed_item(location)?;
	trash::os_limited::restore_all([item]).map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn purge_os(location: &Path) -> io::Result<()> {
	let item = trashed_item(location)?;
	trash::os_limited::purge_all([item]).map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn empty_os() -> io::Result<()> {
	let items = trash::os_limited::list().map_err(|error| io::Error::other(error.to_string()))?;
	trash::os_limited::purge_all(items).map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn trash_os(_path: &Path) -> io::Result<Option<PathBuf>> {
	Err(io::Error::new(
		io::ErrorKind::Unsupported,
		"this platform has no trash",
	))
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn restore_os(_location: &Path, _original: &Path) -> io::Result<()> {
	Err(io::Error::new(
		io::ErrorKind::Unsupported,
		"this platform has no trash",
	))
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn purge_os(_location: &Path) -> io::Result<()> {
	Err(io::Error::new(
		io::ErrorKind::Unsupported,
		"this platform has no trash",
	))
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn empty_os() -> io::Result<()> {
	Err(io::Error::new(
		io::ErrorKind::Unsupported,
		"this platform has no trash",
	))
}

/// A test whose failure would trash files keeps them out of the real trash.
#[cfg(test)]
pub(crate) mod diverted {
	use std::{
		io,
		path::{Path, PathBuf},
		sync::Mutex,
	};

	static ROOTS: Mutex<Vec<(PathBuf, PathBuf)>> = Mutex::new(Vec::new());

	/// Send whatever is trashed from beneath `root` to the folder returned.
	pub(crate) fn under(root: &Path) -> tempfile::TempDir {
		let bin = tempfile::tempdir().expect("tempdir");
		let root = root.canonicalize().expect("root");
		ROOTS.lock().unwrap().push((root, bin.path().to_path_buf()));
		bin
	}

	pub(super) fn take(path: &Path) -> Option<io::Result<Option<PathBuf>>> {
		let parent = path.parent()?.canonicalize().ok()?;
		let roots = ROOTS.lock().unwrap();
		let (_, bin) = roots.iter().find(|(root, _)| parent.starts_with(root))?;
		let at = bin.join(uuid::Uuid::new_v4().to_string());
		Some(std::fs::rename(path, &at).map(|()| Some(at)))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[cfg(target_os = "linux")]
	#[test]
	fn mount_paths_are_unescaped() {
		assert_eq!(
			unescape_mount_path("/mnt/my\\040disk\\134x"),
			PathBuf::from("/mnt/my disk\\x")
		);
		assert_eq!(unescape_mount_path("/"), PathBuf::from("/"));
	}

	#[test]
	fn a_spacedrive_trash_location_is_told_apart() {
		assert!(is_spacedrive_trash(Path::new(
			"/Volumes/NAS/.spacedrive/trash/abc/file.txt"
		)));
		assert!(!is_spacedrive_trash(Path::new("/Users/me/.Trash/file.txt")));
	}

	#[test]
	fn a_file_in_any_trash_folder_is_told_apart() {
		for path in [
			"/Users/me/.Trash/x.jpg",
			"/System/Volumes/Data/Users/me/.Trash/folder/x.jpg",
			"/Volumes/USB/.Trashes/501/x.jpg",
			"/Volumes/Share/Network Trash Folder/x.jpg",
			"/home/me/.local/share/Trash/files/x.jpg",
			"/home/me/.local/share/Trash/x.jpg",
			"/home/me/.var/app/org.app/data/Trash/files/x.jpg",
			"/mnt/usb/.Trash-1000/files/x.jpg",
			"/mnt/usb/.Trash/1000/files/x.jpg",
			"/mnt/c/$RECYCLE.BIN/S-1-5-21/$R1.jpg",
			"/mnt/c/$Recycle.Bin/S-1-5-21/$R1.jpg",
			"/Volumes/NAS/.spacedrive/trash/abc/x.jpg",
		] {
			assert!(is_in_trash(Path::new(path)), "{path}");
		}
		for path in [
			"/Users/me/Pictures/x.jpg",
			"/Users/me/Trash/x.jpg",
			"/Users/me/.Trashcan/x.jpg",
			"/Users/me/Pictures/.Trash",
			"/home/me/.local/share/app/x.jpg",
			"x.jpg",
			"/",
		] {
			assert!(!is_in_trash(Path::new(path)), "{path}");
		}
	}

	/// The trash reports where the item went, and the item comes back from
	/// there with its bytes.
	#[cfg(any(target_os = "macos", target_os = "linux"))]
	#[tokio::test]
	async fn the_trash_reports_where_an_item_went_and_gives_it_back() {
		let dir = tempfile::tempdir().expect("tempdir");
		let file = dir.path().join("gone.txt");
		std::fs::write(&file, b"bytes").expect("file");
		let location = trash(&file, None, JobId::new())
			.await
			.expect("trashed")
			.expect("a location");
		assert!(!file.exists());
		assert!(location.exists(), "{}", location.display());
		restore(&location, &file).await.expect("restored");
		assert_eq!(std::fs::read(&file).expect("back"), b"bytes");
		assert!(!location.exists(), "{} left the trash", location.display());
	}

	/// On Linux the location is the item under `Trash/files`, not its
	/// `.trashinfo`, and restoring it takes the `.trashinfo` with it so the
	/// trash no longer lists the item.
	#[cfg(target_os = "linux")]
	#[tokio::test]
	async fn a_linux_location_is_the_item_and_its_trashinfo_goes_with_it() {
		let dir = tempfile::tempdir().expect("tempdir");
		let file = dir.path().join("gone.txt");
		std::fs::write(&file, b"bytes").expect("file");
		let location = trash(&file, None, JobId::new())
			.await
			.expect("trashed")
			.expect("a location");
		assert_eq!(
			location.parent().and_then(Path::file_name),
			Some(std::ffi::OsStr::new("files")),
			"{}",
			location.display()
		);
		let info = trash_info_path(&location).expect("a trashinfo path");
		assert!(info.exists(), "{}", info.display());
		assert!(trash::os_limited::list()
			.expect("listed")
			.iter()
			.any(|item| item_location(item) == location));

		restore(&location, &file).await.expect("restored");
		assert_eq!(std::fs::read(&file).expect("back"), b"bytes");
		// Another thread trashing a same-named file may take the freed
		// info name at once, so the proof is that the trash no longer
		// lists this item, not that the path is absent.
		assert!(!trash::os_limited::list()
			.expect("listed")
			.iter()
			.any(|item| item.original_path() == file));

		let location = trash(&file, None, JobId::new())
			.await
			.expect("trashed again")
			.expect("a location");
		purge(&location).await.expect("purged");
		assert!(!location.exists());
		assert!(!trash::os_limited::list()
			.expect("listed")
			.iter()
			.any(|item| item.original_path() == file));
	}

	/// A journal row from before the location was the item names the
	/// `.trashinfo` path; restoring it still brings the bytes back rather
	/// than the trashinfo text.
	#[cfg(target_os = "linux")]
	#[tokio::test]
	async fn a_legacy_trashinfo_location_restores_the_item() {
		let dir = tempfile::tempdir().expect("tempdir");
		let file = dir.path().join("old.txt");
		std::fs::write(&file, b"bytes").expect("file");
		let location = trash(&file, None, JobId::new())
			.await
			.expect("trashed")
			.expect("a location");
		let info = trash_info_path(&location).expect("a trashinfo path");
		assert_eq!(item_behind(&info), location);

		restore(&info, &file)
			.await
			.expect("restored from the info path");
		assert_eq!(std::fs::read(&file).expect("back"), b"bytes");
		assert!(!location.exists());
		assert!(!trash::os_limited::list()
			.expect("listed")
			.iter()
			.any(|item| item.original_path() == file));
	}
}
