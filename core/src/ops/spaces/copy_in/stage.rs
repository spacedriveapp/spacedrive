//! Copying an outside file into a hidden staging file and proving the source
//! held still while it was read.

use std::{
	fs::File,
	io::{Read, Seek, SeekFrom, Write},
	path::Path,
};

/// What the source looked like, from its open descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SourceState {
	pub size: u64,
	pub modified_ns: Option<i64>,
	pub inode: Option<u64>,
	pub device: Option<u64>,
}

impl SourceState {
	fn of(metadata: &std::fs::Metadata) -> Self {
		let modified_ns = metadata
			.modified()
			.ok()
			.and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
			.and_then(|since| i64::try_from(since.as_nanos()).ok());
		#[cfg(unix)]
		let (inode, device) = {
			use std::os::unix::fs::MetadataExt;
			(Some(metadata.ino()), Some(metadata.dev()))
		};
		#[cfg(not(unix))]
		let (inode, device) = (None, None);
		Self {
			size: metadata.len(),
			modified_ns,
			inode,
			device,
		}
	}
}

/// The staged copy.
#[derive(Debug)]
pub(super) struct Copied {
	/// BLAKE3 of the staged bytes, hex.
	pub hash: String,
	pub source: SourceState,
	/// Whether the filesystem cloned the bytes rather than copying them.
	pub cloned: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum StageError {
	/// The source changed while it was read, twice.
	SourceChanged,
	NotAFile,
	Io(String),
}

impl std::fmt::Display for StageError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::SourceChanged => f.write_str(
				"source_changed: the source changed while it was copied; copy it again once nothing is writing to it",
			),
			Self::NotAFile => f.write_str("the source is not a regular file"),
			Self::Io(error) => write!(f, "could not copy the source: {error}"),
		}
	}
}

fn io(error: std::io::Error) -> StageError {
	StageError::Io(error.to_string())
}

/// Copy `source` over `partial`, retrying once if the source changes while
/// it is read. Blocking.
pub(super) fn copy_stable(source: &Path, partial: &Path) -> Result<Copied, StageError> {
	copy_stable_with(source, partial, &|| {})
}

/// [`copy_stable`], running `between` after each copy and before the source
/// is checked again, which is where a test changes the source.
pub(super) fn copy_stable_with(
	source: &Path,
	partial: &Path,
	between: &dyn Fn(),
) -> Result<Copied, StageError> {
	for _ in 0..2 {
		let mut from = open_source(source)?;
		let metadata = from.metadata().map_err(io)?;
		if !metadata.is_file() {
			return Err(StageError::NotAFile);
		}
		let before = SourceState::of(&metadata);
		let (hash, cloned) = copy_once(&mut from, partial)?;
		between();
		let after = SourceState::of(&from.metadata().map_err(io)?);
		// The name must still lead to the file that was read, or the copy
		// came from something the path no longer names.
		let named = std::fs::metadata(source).map(|m| SourceState::of(&m)).ok();
		if after == before && named == Some(before) {
			return Ok(Copied {
				hash,
				source: before,
				cloned,
			});
		}
	}
	Err(StageError::SourceChanged)
}

fn open_source(source: &Path) -> Result<File, StageError> {
	let mut options = std::fs::OpenOptions::new();
	options.read(true);
	#[cfg(unix)]
	{
		use std::os::unix::fs::OpenOptionsExt;
		// The caller resolved any link it agreed to follow, so one appearing
		// now is a swap and is refused.
		options.custom_flags(libc::O_NOFOLLOW);
	}
	options.open(source).map_err(|e| match e.raw_os_error() {
		#[cfg(unix)]
		Some(libc::ELOOP) => StageError::NotAFile,
		_ => io(e),
	})
}

/// One copy of the open source into `partial`, answering the hash of what
/// landed there.
fn copy_once(from: &mut File, partial: &Path) -> Result<(String, bool), StageError> {
	from.seek(SeekFrom::Start(0)).map_err(io)?;
	if clone(from, partial) {
		let mut staged = File::open(partial).map_err(io)?;
		return Ok((hash_of(&mut staged)?, true));
	}
	let mut to = std::fs::OpenOptions::new()
		.write(true)
		.truncate(true)
		.create(true)
		.open(partial)
		.map_err(io)?;
	let mut hasher = blake3::Hasher::new();
	let mut buffer = vec![0u8; 1024 * 1024];
	loop {
		let read = from.read(&mut buffer).map_err(io)?;
		if read == 0 {
			break;
		}
		hasher.update(&buffer[..read]);
		to.write_all(&buffer[..read]).map_err(io)?;
	}
	to.sync_all().map_err(io)?;
	Ok((hasher.finalize().to_hex().to_string(), false))
}

fn hash_of(file: &mut File) -> Result<String, StageError> {
	let mut hasher = blake3::Hasher::new();
	let mut buffer = vec![0u8; 1024 * 1024];
	loop {
		let read = file.read(&mut buffer).map_err(io)?;
		if read == 0 {
			break;
		}
		hasher.update(&buffer[..read]);
	}
	Ok(hasher.finalize().to_hex().to_string())
}

/// Share the source's blocks with `partial` where the filesystem can, so a
/// copy on one volume costs no space and almost no time.
#[cfg(target_os = "linux")]
fn clone(from: &File, partial: &Path) -> bool {
	use std::os::fd::AsRawFd;

	let Ok(to) = std::fs::OpenOptions::new()
		.write(true)
		.truncate(true)
		.open(partial)
	else {
		return false;
	};
	// SAFETY: both descriptors are open for the duration of the call.
	let rc = unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE, from.as_raw_fd()) };
	rc == 0
}

#[cfg(target_os = "macos")]
fn clone(from: &File, partial: &Path) -> bool {
	use std::{ffi::CString, os::fd::AsRawFd, os::unix::ffi::OsStrExt};

	let Ok(target) = CString::new(partial.as_os_str().as_bytes()) else {
		return false;
	};
	// clonefile creates its target, so the empty staging file goes first. Its
	// name is random and journaled, so nothing else can take it meanwhile.
	if std::fs::remove_file(partial).is_err() {
		return false;
	}
	// SAFETY: the descriptor is open and the path is NUL-terminated.
	let rc = unsafe { libc::fclonefileat(from.as_raw_fd(), libc::AT_FDCWD, target.as_ptr(), 0) };
	if rc == 0 {
		// A clone keeps the source's mode, and the write path reopens the
		// staged file for writing to flush it. Owner write is added and
		// nothing else, so a private source stays private.
		use std::os::unix::fs::PermissionsExt;
		let Ok(mode) = std::fs::metadata(partial).map(|m| m.permissions().mode()) else {
			return false;
		};
		return std::fs::set_permissions(partial, std::fs::Permissions::from_mode(mode | 0o200))
			.is_ok();
	}
	let _ = std::fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.open(partial);
	false
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn clone(_from: &File, _partial: &Path) -> bool {
	false
}

#[cfg(test)]
mod tests {
	use std::cell::Cell;

	use super::*;

	fn blake3_hex(bytes: &[u8]) -> String {
		blake3::hash(bytes).to_hex().to_string()
	}

	#[test]
	fn a_still_source_copies_with_its_hash() {
		let dir = tempfile::tempdir().unwrap();
		let source = dir.path().join("report.pdf");
		let bytes: Vec<u8> = (0..3 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
		std::fs::write(&source, &bytes).unwrap();
		let partial = dir.path().join(".sd-test.sdpart");
		std::fs::write(&partial, b"").unwrap();

		let copied = copy_stable(&source, &partial).unwrap();
		assert_eq!(copied.hash, blake3_hex(&bytes));
		assert_eq!(copied.source.size, bytes.len() as u64);
		assert_eq!(std::fs::read(&partial).unwrap(), bytes);
		assert_eq!(
			std::fs::read(&source).unwrap(),
			bytes,
			"the source is only read"
		);
	}

	#[test]
	fn a_source_changed_once_is_copied_again() {
		let dir = tempfile::tempdir().unwrap();
		let source = dir.path().join("log.txt");
		std::fs::write(&source, b"first").unwrap();
		let partial = dir.path().join(".sd-test.sdpart");
		std::fs::write(&partial, b"").unwrap();

		let calls = Cell::new(0);
		let copied = copy_stable_with(&source, &partial, &|| {
			calls.set(calls.get() + 1);
			if calls.get() == 1 {
				let mut file = std::fs::OpenOptions::new()
					.append(true)
					.open(&source)
					.unwrap();
				file.write_all(b" and more").unwrap();
			}
		})
		.unwrap();
		assert_eq!(calls.get(), 2);
		assert_eq!(copied.hash, blake3_hex(b"first and more"));
		assert_eq!(std::fs::read(&partial).unwrap(), b"first and more");
	}

	#[test]
	fn a_source_that_keeps_changing_is_refused() {
		let dir = tempfile::tempdir().unwrap();
		let source = dir.path().join("growing.log");
		std::fs::write(&source, b"start").unwrap();
		let partial = dir.path().join(".sd-test.sdpart");
		std::fs::write(&partial, b"").unwrap();

		let result = copy_stable_with(&source, &partial, &|| {
			let mut file = std::fs::OpenOptions::new()
				.append(true)
				.open(&source)
				.unwrap();
			file.write_all(b"+").unwrap();
		});
		assert_eq!(result.unwrap_err(), StageError::SourceChanged);
	}

	#[cfg(unix)]
	#[test]
	fn a_link_swapped_in_is_refused() {
		let dir = tempfile::tempdir().unwrap();
		let target = dir.path().join("target.txt");
		std::fs::write(&target, b"x").unwrap();
		let link = dir.path().join("link.txt");
		std::os::unix::fs::symlink(&target, &link).unwrap();
		let partial = dir.path().join(".sd-test.sdpart");
		std::fs::write(&partial, b"").unwrap();
		assert_eq!(
			copy_stable(&link, &partial).unwrap_err(),
			StageError::NotAFile
		);
	}
}
