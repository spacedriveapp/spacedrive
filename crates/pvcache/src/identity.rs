use std::{fs::File, io, path::Path};

/// Which file a path resolved to at some moment.
///
/// A writer that reinitializes a cache installs a new file under the same path
/// (see the crate docs), so the path alone does not say whether a mapping
/// still reflects what is on disk. Two identities compare equal only when they
/// name the same underlying file: on Unix the device and inode, elsewhere the
/// file's creation time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
	#[cfg(unix)]
	device: u64,
	#[cfg(unix)]
	inode: u64,
	#[cfg(not(unix))]
	created: Option<std::time::SystemTime>,
}

impl FileIdentity {
	/// Identity of an open file handle.
	pub fn of_file(file: &File) -> io::Result<Self> {
		Self::from_metadata(&file.metadata()?)
	}

	/// Identity of whatever file `path` currently resolves to (following
	/// symlinks). A missing path surfaces as an [`io::ErrorKind::NotFound`]
	/// error.
	pub fn of_path(path: &Path) -> io::Result<Self> {
		Self::from_metadata(&std::fs::metadata(path)?)
	}

	#[cfg(unix)]
	fn from_metadata(metadata: &std::fs::Metadata) -> io::Result<Self> {
		use std::os::unix::fs::MetadataExt;
		Ok(Self {
			device: metadata.dev(),
			inode: metadata.ino(),
		})
	}

	#[cfg(not(unix))]
	fn from_metadata(metadata: &std::fs::Metadata) -> io::Result<Self> {
		Ok(Self {
			created: metadata.created().ok(),
		})
	}
}
