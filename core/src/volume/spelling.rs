//! # Path spelling
//!
//! macOS reaches one directory through two absolute paths. `/Users/me` and
//! `/System/Volumes/Data/Users/me` are the same inode, because `/Users` is a
//! firmlink into the data volume, and `canonicalize` turns neither into the
//! other. The index spells every path on the data volume from that volume's
//! mount point, the long way, since a source root is stored relative to its
//! volume and only the long spelling sits under the mount point. A path a
//! caller hands in is rewritten here to that spelling, so both spellings reach
//! the same source, records and sidecars.
//!
//! The rewrite is a prefix swap from a table read once per process, so it costs
//! no filesystem call per path. The table comes from `/usr/share/firmlinks`,
//! the system's own list, and keeps only the entries whose two spellings are
//! the same directory on disk. Every other platform has an empty table and
//! every path passes through unchanged.
//!
//! ## Example
//! ```rust,no_run
//! use std::path::Path;
//! use sd_core::volume::spelling::index_spelling;
//!
//! // On macOS this is /System/Volumes/Data/Users/me/Photos.
//! let spelled = index_spelling(Path::new("/Users/me/Photos"));
//! ```

use std::{
	borrow::Cow,
	path::{Path, PathBuf},
	sync::OnceLock,
};

/// One directory the system also reaches through another path: `short` is
/// the firmlink, `long` the same directory under the data volume's mount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alias {
	pub short: PathBuf,
	pub long: PathBuf,
}

/// Where macOS mounts the volume it starts from, the writable half of it.
pub const DATA_VOLUME: &str = "/System/Volumes/Data";

static ALIASES: OnceLock<Vec<Alias>> = OnceLock::new();

/// `path` as the index spells it.
///
/// Relative paths, paths already in the long spelling and paths under no
/// firmlink come back borrowed and unchanged.
pub fn index_spelling(path: &Path) -> Cow<'_, Path> {
	rewrite(aliases(), path)
}

/// [`index_spelling`], owned, for a path a caller is about to store.
pub fn index_spelling_owned(path: PathBuf) -> PathBuf {
	match rewrite(aliases(), &path) {
		Cow::Borrowed(_) => path,
		Cow::Owned(spelled) => spelled,
	}
}

/// `path` with its symlinks resolved, as the index spells it, for a path
/// that no volume answers for. [`VolumeManager::locate_path`] resolves the
/// same way when it finds one.
///
/// Every platform but macOS gets the path back as given. It has one spelling
/// per directory, and a root tracked through a symlink keeps that path.
///
/// [`VolumeManager::locate_path`]: crate::volume::VolumeManager::locate_path
pub fn resolved_spelling(path: &Path) -> PathBuf {
	if !cfg!(target_os = "macos") {
		return path.to_path_buf();
	}
	index_spelling_owned(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()))
}

/// [`resolved_spelling`] for a path that may be gone: the part of it that
/// exists is resolved and the rest is kept as given. Resolves on every
/// platform.
pub fn existing_spelling(path: &Path) -> PathBuf {
	let resolved = path.ancestors().find_map(|ancestor| {
		let resolved = ancestor.canonicalize().ok()?;
		let rest = path.strip_prefix(ancestor).ok()?;
		// Joining an empty path would add a trailing separator.
		Some(if rest.as_os_str().is_empty() {
			resolved
		} else {
			resolved.join(rest)
		})
	});
	index_spelling_owned(resolved.unwrap_or_else(|| path.to_path_buf()))
}

/// Read the alias table now. Core startup calls this on a blocking thread,
/// so no request pays for the file read and stats on the async runtime.
pub fn load() {
	aliases();
}

fn aliases() -> &'static [Alias] {
	ALIASES.get_or_init(discover)
}

/// Swap the longest matching `short` prefix for its `long` spelling.
///
/// A path with a `..` is left alone: `/Users/../usr` names `/usr`, which the
/// rewrite would turn into a directory on the data volume.
fn rewrite<'a>(aliases: &[Alias], path: &'a Path) -> Cow<'a, Path> {
	if path
		.components()
		.any(|component| component == std::path::Component::ParentDir)
	{
		return Cow::Borrowed(path);
	}
	let best = aliases
		.iter()
		.filter(|alias| path.starts_with(&alias.short))
		.max_by_key(|alias| alias.short.as_os_str().len());
	match best.and_then(|alias| {
		path.strip_prefix(&alias.short)
			.ok()
			.map(|rest| (alias, rest))
	}) {
		Some((alias, rest)) if rest.as_os_str().is_empty() => Cow::Owned(alias.long.clone()),
		Some((alias, rest)) => Cow::Owned(alias.long.join(rest)),
		None => Cow::Borrowed(path),
	}
}

#[cfg(target_os = "macos")]
fn discover() -> Vec<Alias> {
	let listed = std::fs::read_to_string("/usr/share/firmlinks").unwrap_or_default();
	parse_firmlinks(&listed, Path::new(DATA_VOLUME))
		.into_iter()
		.filter(|alias| same_directory(&alias.short, &alias.long))
		.collect()
}

#[cfg(not(target_os = "macos"))]
fn discover() -> Vec<Alias> {
	Vec::new()
}

/// The aliases `/usr/share/firmlinks` lists, each line a firmlink and its
/// path inside the data volume separated by a tab.
///
/// `/Volumes` is left out. Other drives mount on directories under it, and a
/// mount is not visible through the data volume's spelling of its folder, so
/// rewriting `/Volumes/Backup` would point at the empty folder a mount covers.
fn parse_firmlinks(listed: &str, data_volume: &Path) -> Vec<Alias> {
	listed
		.lines()
		.filter_map(|line| {
			let (short, inside) = line.split_once('\t')?;
			let short = Path::new(short.trim());
			let inside = inside.trim().trim_start_matches('/');
			if !short.is_absolute() || inside.is_empty() || short == Path::new("/Volumes") {
				return None;
			}
			Some(Alias {
				short: short.to_path_buf(),
				long: data_volume.join(inside),
			})
		})
		.collect()
}

#[cfg(target_os = "macos")]
fn same_directory(a: &Path, b: &Path) -> bool {
	use std::os::unix::fs::MetadataExt;
	match (std::fs::metadata(a), std::fs::metadata(b)) {
		(Ok(a), Ok(b)) => a.is_dir() && a.dev() == b.dev() && a.ino() == b.ino(),
		_ => false,
	}
}

// The table holds macOS paths, which are not absolute on Windows.
#[cfg(all(test, unix))]
mod tests {
	use super::*;

	fn table() -> Vec<Alias> {
		parse_firmlinks(
			"/Users\tUsers\n/usr/local\tusr/local\n/Volumes\tVolumes\n/Library\tLibrary\n",
			Path::new("/System/Volumes/Data"),
		)
	}

	#[test]
	fn a_firmlinked_path_takes_the_data_volume_spelling() {
		let table = table();
		assert_eq!(
			rewrite(&table, Path::new("/Users/me/Photos")),
			Path::new("/System/Volumes/Data/Users/me/Photos")
		);
		assert_eq!(
			rewrite(&table, Path::new("/Users")),
			Path::new("/System/Volumes/Data/Users")
		);
		assert_eq!(
			rewrite(&table, Path::new("/usr/local/bin")),
			Path::new("/System/Volumes/Data/usr/local/bin")
		);
	}

	/// Rewriting twice is rewriting once, so a path that went through one
	/// boundary can safely cross another.
	#[test]
	fn the_long_spelling_and_unrelated_paths_pass_through() {
		let table = table();
		for path in [
			"/System/Volumes/Data/Users/me",
			"/usr/bin",
			"/Usersx/me",
			"relative/Users",
			"/",
			"/Users/../usr/bin",
		] {
			assert!(matches!(rewrite(&table, Path::new(path)), Cow::Borrowed(_)));
		}
	}

	/// A drive mounted at /Volumes/Backup is not under the data volume.
	#[test]
	fn mounts_under_volumes_keep_their_own_spelling() {
		let table = table();
		assert!(table
			.iter()
			.all(|alias| alias.short != Path::new("/Volumes")));
		assert_eq!(
			rewrite(&table, Path::new("/Volumes/Backup/a")),
			Path::new("/Volumes/Backup/a")
		);
	}

	#[test]
	fn malformed_lines_are_skipped() {
		let parsed = parse_firmlinks(
			"no-tab\nrelative\tx\n/Empty\t\n",
			Path::new("/System/Volumes/Data"),
		);
		assert!(parsed.is_empty());
	}

	/// The real table on a Mac: a home folder has both spellings and the
	/// index uses the long one.
	#[cfg(target_os = "macos")]
	#[test]
	fn the_home_folder_is_spelled_from_the_data_volume() {
		let home = PathBuf::from(std::env::var_os("HOME").expect("HOME is set"));
		if !home.starts_with("/Users") {
			return;
		}
		let spelled = index_spelling(&home);
		assert_eq!(
			spelled,
			Path::new("/System/Volumes/Data").join(home.strip_prefix("/").unwrap())
		);
		assert!(same_directory(&home, &spelled));
	}
}
