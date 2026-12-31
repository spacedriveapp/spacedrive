//! A Windows link moved where a rename cannot move it is written again at
//! the destination as the same kind of link. A junction stays a junction,
//! which needs no privilege, and a directory symlink stays a directory
//! symlink. Any other kind of reparse point is refused, never guessed at and
//! never followed: copying what it points at instead is how a move empties a
//! target.
//!
//! The reparse buffer is read and written as bytes here, on every platform,
//! so its parsing is tested everywhere; only the calls that reach the disk
//! are Windows-only.

#![cfg_attr(not(windows), allow(dead_code))]

use std::{io, path::Path};

/// `IO_REPARSE_TAG_MOUNT_POINT`: a junction.
pub(super) const TAG_JUNCTION: u32 = 0xA000_0003;
/// `IO_REPARSE_TAG_SYMLINK`: a symbolic link, to a file or a folder.
pub(super) const TAG_SYMLINK: u32 = 0xA000_000C;

/// `MAXIMUM_REPARSE_DATA_BUFFER_SIZE`.
const MAX_BUFFER: usize = 16 * 1024;
/// Tag, data length and reserved word.
const HEADER: usize = 8;
/// A mount point's four name offsets and lengths, before its names.
const JUNCTION_FIELDS: usize = 8;

/// Write a link at `at` like the one at `from`: the same target and, on
/// Windows, the same kind. The target is never read, so it may be missing.
/// `at` must not exist, and nothing is left there when this fails.
pub(crate) async fn recreate(from: &Path, at: &Path) -> io::Result<()> {
	#[cfg(unix)]
	return tokio::fs::symlink(tokio::fs::read_link(from).await?, at).await;
	#[cfg(windows)]
	return Link::read(from.to_path_buf())
		.await?
		.create(at.to_path_buf())
		.await;
	#[cfg(not(any(unix, windows)))]
	{
		let _ = (from, at);
		Err(refused(
			"links cannot be copied on this platform".to_string(),
		))
	}
}

/// Remove a link and never what it points at. Windows removes a link to a
/// folder as a directory, so a failed file removal is retried as one there;
/// `remove_dir` on a link removes only the link.
pub(crate) async fn remove(link: &Path) -> io::Result<()> {
	let link = link.to_path_buf();
	tokio::task::spawn_blocking(move || remove_blocking(&link))
		.await
		.map_err(io::Error::other)?
}

pub(super) fn remove_blocking(link: &Path) -> io::Result<()> {
	match std::fs::remove_file(link) {
		#[cfg(windows)]
		Err(_) => std::fs::remove_dir(link),
		done => done,
	}
}

/// What a reparse point is, as far as moving it goes.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Reparse {
	/// The names exactly as stored, so the junction made again resolves
	/// where the old one did.
	Junction {
		substitute: Vec<u16>,
		print: Vec<u16>,
	},
	Symlink,
}

fn refused(why: String) -> io::Error {
	io::Error::new(io::ErrorKind::Unsupported, why)
}

fn malformed() -> io::Error {
	io::Error::new(
		io::ErrorKind::InvalidData,
		"the link's reparse data is malformed",
	)
}

fn u16_at(buffer: &[u8], at: usize) -> io::Result<u16> {
	buffer
		.get(at..at + 2)
		.map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
		.ok_or_else(malformed)
}

/// Reads a `REPARSE_DATA_BUFFER` as `FSCTL_GET_REPARSE_POINT` returns it.
pub(super) fn parse(buffer: &[u8]) -> io::Result<Reparse> {
	let tag = buffer
		.get(..4)
		.map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
		.ok_or_else(malformed)?;
	let data = usize::from(u16_at(buffer, 4)?);
	let data = buffer.get(HEADER..HEADER + data).ok_or_else(malformed)?;
	match tag {
		TAG_JUNCTION => {
			let names = data.get(JUNCTION_FIELDS..).ok_or_else(malformed)?;
			let name = |offset: usize, length: usize| -> io::Result<Vec<u16>> {
				let offset = usize::from(u16_at(data, offset)?);
				let length = usize::from(u16_at(data, length)?);
				if offset % 2 != 0 || length % 2 != 0 {
					return Err(malformed());
				}
				let bytes = names.get(offset..offset + length).ok_or_else(malformed)?;
				Ok(bytes
					.chunks_exact(2)
					.map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
					.collect())
			};
			let substitute = name(0, 2)?;
			let print = name(4, 6)?;
			if substitute.is_empty() {
				return Err(malformed());
			}
			Ok(Reparse::Junction { substitute, print })
		}
		TAG_SYMLINK => Ok(Reparse::Symlink),
		other => Err(refused(format!(
			"a link of reparse type {other:#010x} is neither a junction nor a symbolic \
			 link, so it cannot be moved across volumes"
		))),
	}
}

/// The `REPARSE_DATA_BUFFER` that makes a junction with these names, for
/// `FSCTL_SET_REPARSE_POINT`.
pub(super) fn junction_buffer(substitute: &[u16], print: &[u16]) -> io::Result<Vec<u8>> {
	let substitute_bytes = substitute.len() * 2;
	let print_bytes = print.len() * 2;
	// Each name is followed by a NUL.
	let data = JUNCTION_FIELDS + substitute_bytes + 2 + print_bytes + 2;
	if substitute.is_empty() || HEADER + data > MAX_BUFFER {
		return Err(malformed());
	}
	let field = |value: usize| u16::try_from(value).map_err(|_| malformed());

	let mut buffer = Vec::with_capacity(HEADER + data);
	buffer.extend_from_slice(&TAG_JUNCTION.to_le_bytes());
	buffer.extend_from_slice(&field(data)?.to_le_bytes());
	buffer.extend_from_slice(&0u16.to_le_bytes());
	buffer.extend_from_slice(&0u16.to_le_bytes());
	buffer.extend_from_slice(&field(substitute_bytes)?.to_le_bytes());
	buffer.extend_from_slice(&field(substitute_bytes + 2)?.to_le_bytes());
	buffer.extend_from_slice(&field(print_bytes)?.to_le_bytes());
	for unit in substitute.iter().chain(&[0]).chain(print).chain(&[0]) {
		buffer.extend_from_slice(&unit.to_le_bytes());
	}
	Ok(buffer)
}

/// A link read from the disk, ready to be written again elsewhere.
#[cfg(windows)]
pub(super) enum Link {
	Junction {
		substitute: Vec<u16>,
		print: Vec<u16>,
	},
	DirectorySymlink(std::path::PathBuf),
	FileSymlink(std::path::PathBuf),
}

#[cfg(windows)]
impl Link {
	/// Reads the link at `path` itself, never what it points at.
	pub(super) async fn read(path: std::path::PathBuf) -> io::Result<Self> {
		tokio::task::spawn_blocking(move || windows::read(&path))
			.await
			.map_err(io::Error::other)?
	}

	/// Writes this link at `at`, which must not exist. Nothing is left at
	/// `at` when this fails.
	pub(super) async fn create(self, at: std::path::PathBuf) -> io::Result<()> {
		tokio::task::spawn_blocking(move || match self {
			Link::Junction { substitute, print } => windows::junction(&substitute, &print, &at),
			Link::DirectorySymlink(target) => std::os::windows::fs::symlink_dir(target, &at),
			Link::FileSymlink(target) => std::os::windows::fs::symlink_file(target, &at),
		})
		.await
		.map_err(io::Error::other)?
	}
}

#[cfg(windows)]
mod windows {
	use std::{
		fs::{File, OpenOptions},
		io,
		os::windows::{
			fs::{MetadataExt, OpenOptionsExt},
			io::AsRawHandle,
		},
		path::Path,
		ptr::{null, null_mut},
	};

	use windows_sys::Win32::{
		Foundation::{GENERIC_WRITE, HANDLE},
		Storage::FileSystem::{
			FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
		},
		System::{
			Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT},
			IO::DeviceIoControl,
		},
	};

	use super::{junction_buffer, parse, Link, Reparse, MAX_BUFFER};

	/// Opens the link itself, not what it points at.
	fn open_link(path: &Path, access: u32) -> io::Result<File> {
		OpenOptions::new()
			.access_mode(access)
			.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
			.open(path)
	}

	pub(super) fn read(path: &Path) -> io::Result<Link> {
		let file = open_link(path, 0)?;
		let mut buffer = vec![0u8; MAX_BUFFER];
		let mut returned = 0u32;
		let ok = unsafe {
			DeviceIoControl(
				file.as_raw_handle() as HANDLE,
				FSCTL_GET_REPARSE_POINT,
				null(),
				0,
				buffer.as_mut_ptr().cast(),
				buffer.len() as u32,
				&mut returned,
				null_mut(),
			)
		};
		if ok == 0 {
			return Err(io::Error::last_os_error());
		}
		buffer.truncate(returned as usize);

		match parse(&buffer)? {
			Reparse::Junction { substitute, print } => Ok(Link::Junction { substitute, print }),
			// A symlink says itself whether it names a folder, whether or
			// not its target is there.
			Reparse::Symlink => {
				let target = std::fs::read_link(path)?;
				let directory = std::fs::symlink_metadata(path)?.file_attributes()
					& FILE_ATTRIBUTE_DIRECTORY
					!= 0;
				Ok(if directory {
					Link::DirectorySymlink(target)
				} else {
					Link::FileSymlink(target)
				})
			}
		}
	}

	/// A junction is an empty folder carrying a mount point reparse buffer.
	pub(super) fn junction(substitute: &[u16], print: &[u16], at: &Path) -> io::Result<()> {
		let buffer = junction_buffer(substitute, print)?;
		std::fs::create_dir(at)?;
		let set = open_link(at, GENERIC_WRITE).and_then(|file| {
			let mut returned = 0u32;
			let ok = unsafe {
				DeviceIoControl(
					file.as_raw_handle() as HANDLE,
					FSCTL_SET_REPARSE_POINT,
					buffer.as_ptr().cast(),
					buffer.len() as u32,
					null_mut(),
					0,
					&mut returned,
					null_mut(),
				)
			};
			if ok == 0 {
				Err(io::Error::last_os_error())
			} else {
				Ok(())
			}
		});
		if set.is_err() {
			// The folder made for it is empty: no reparse data was set.
			let _ = std::fs::remove_dir(at);
		}
		set
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn wide(text: &str) -> Vec<u16> {
		text.encode_utf16().collect()
	}

	#[test]
	fn a_junction_buffer_reads_back_as_the_same_junction() {
		let substitute = wide(r"\??\C:\Users\me\real");
		let print = wide(r"C:\Users\me\real");
		let buffer = junction_buffer(&substitute, &print).expect("buffer");
		assert_eq!(
			parse(&buffer).expect("parsed"),
			Reparse::Junction { substitute, print }
		);
	}

	#[test]
	fn a_junction_with_no_print_name_still_reads_back() {
		let substitute = wide(r"\??\Volume{0b6f2b1c-0000-0000-0000-000000000000}\");
		let buffer = junction_buffer(&substitute, &[]).expect("buffer");
		assert_eq!(
			parse(&buffer).expect("parsed"),
			Reparse::Junction {
				substitute,
				print: Vec::new()
			}
		);
	}

	#[test]
	fn a_symlink_tag_reads_as_a_symlink() {
		let mut buffer = Vec::new();
		buffer.extend_from_slice(&TAG_SYMLINK.to_le_bytes());
		buffer.extend_from_slice(&0u16.to_le_bytes());
		buffer.extend_from_slice(&0u16.to_le_bytes());
		assert_eq!(parse(&buffer).expect("parsed"), Reparse::Symlink);
	}

	/// A WSL symlink is a name surrogate, so std calls it a symlink, but it
	/// is neither a junction nor a Windows symlink: it is refused.
	#[test]
	fn any_other_reparse_type_is_refused() {
		const TAG_LX_SYMLINK: u32 = 0xA000_001D;
		let mut buffer = Vec::new();
		buffer.extend_from_slice(&TAG_LX_SYMLINK.to_le_bytes());
		buffer.extend_from_slice(&4u16.to_le_bytes());
		buffer.extend_from_slice(&0u16.to_le_bytes());
		buffer.extend_from_slice(b"../x");
		let error = parse(&buffer).expect_err("refused");
		assert_eq!(error.kind(), io::ErrorKind::Unsupported);
		assert!(error.to_string().contains("0xa000001d"), "{error}");
	}

	#[test]
	fn a_truncated_junction_is_refused() {
		let buffer = junction_buffer(&wide(r"\??\C:\real"), &wide(r"C:\real")).expect("buffer");
		for cut in [0, 3, 7, 12, buffer.len() - 1] {
			assert_eq!(
				parse(&buffer[..cut]).expect_err("refused").kind(),
				io::ErrorKind::InvalidData,
				"cut at {cut}"
			);
		}
	}

	#[test]
	fn a_junction_with_no_target_is_refused() {
		let mut buffer = junction_buffer(&wide(r"\??\C:\real"), &[]).expect("buffer");
		// Substitute name length to zero.
		buffer[10..12].copy_from_slice(&0u16.to_le_bytes());
		assert!(parse(&buffer).is_err());
		assert!(junction_buffer(&[], &wide("x")).is_err());
	}
}
