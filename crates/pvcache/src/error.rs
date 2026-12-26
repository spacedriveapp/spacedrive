use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Error, Debug)]
pub enum Error {
	#[error("i/o error: {0}")]
	Io(#[from] std::io::Error),

	/// Reinitializing the file by replacement failed before the new file was
	/// published: the temp file was removed and the old file at the path is
	/// unchanged.
	#[error("could not replace the cache file; the old file is unchanged: {0}")]
	Replace(#[source] std::io::Error),

	/// The replacement was renamed over the path, but syncing the directory
	/// afterwards failed. The new file is in service at the path and nothing
	/// was rolled back; the rename may not survive a power loss.
	#[error("cache file replaced, but the directory sync failed, so the replacement may not survive a power loss: {0}")]
	ReplacedNotDurable(#[source] std::io::Error),

	/// The file needs reinitializing, but another writer holds its lock.
	#[error("another writer holds the cache file's lock, so it cannot be reinitialized")]
	NotExclusive,

	/// The file at the given path is not a usable cache: missing header,
	/// wrong magic, an unsupported format version, or contents truncated
	/// below what its header describes. The cache is disposable, so callers
	/// treat this as "no cache" rather than a failure to recover from.
	#[error("not a pvcache file (empty, truncated, or unsupported format)")]
	Incompatible,

	#[error("tile dimensions out of range: {width}x{height}")]
	InvalidTileDimensions { width: u32, height: u32 },

	#[error("pixel buffer length {got} does not match frame length {expected}")]
	TileLengthMismatch { expected: usize, got: usize },

	#[error("frame {width}x{height} exceeds the {envelope_width}x{envelope_height} envelope")]
	FrameOutOfEnvelope {
		width: u32,
		height: u32,
		envelope_width: u32,
		envelope_height: u32,
	},

	#[error("slot capacity would overflow")]
	CapacityOverflow,
}
