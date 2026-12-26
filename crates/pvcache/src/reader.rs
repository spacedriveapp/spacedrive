//! The read-only handle, and how it follows the file at its path.
//!
//! # Following a replaced file
//!
//! The writer reinitializes a cache by renaming a new file over the path
//! (`reinit.rs`), so a reader that keeps its mapping keeps reading the old
//! file: consistent, but stale or missing tiles until it reopens. A reader
//! therefore checks, at most once per [`FOLLOW_INTERVAL`] of its clock,
//! whether the path still names the file it maps, and moves to the new file
//! when it does not.
//!
//! - **When.** The check runs at the first lookup ([`PvcacheReader::get`] or
//!   [`PvcacheReader::lookup`]) once the interval has passed since the last
//!   check, or since open, whether that lookup hits or misses. A reader whose
//!   lookups keep hitting at an unchanged generation still checks. A miss
//!   gets no extra check: the one before every due lookup already answers
//!   the miss from the new file, and an earlier one would be bounded by the
//!   same limiter anyway. Lookups in between cost a clock read
//!   (`Instant::now`, not a file system call) and nothing else.
//! - **Identity.** On Unix, device and inode: one `stat` of the path per
//!   check, compared with the `fstat` taken when the mapped file was opened.
//!   On Windows, the volume serial number and 128-bit file id from
//!   `GetFileInformationByHandleEx(FileIdInfo)`, falling back to the 64-bit
//!   index of `GetFileInformationByHandle` where a file system does not
//!   implement `FileIdInfo`. The path's id takes one open with
//!   `FILE_READ_ATTRIBUTES` and full sharing, which does not block the
//!   writer's rename, plus that query. std's `MetadataExt::file_index` is
//!   unstable on the pinned toolchain, so the calls go through `windows-sys`,
//!   which the workspace already locks. No timestamp is used.
//! - **Swap.** When the identities differ, the reader opens the path, maps
//!   the file, validates its header and length, and indexes every published
//!   slot, all beside the mapping in service. Only a replacement that
//!   passes all of that is swapped in, by one assignment under `&mut self`.
//!   The old mapping is dropped there, and nothing can still borrow it:
//!   every read copies into a buffer the caller owns, and a lookup needs
//!   `&mut self`, so no reference into a mapping outlives the call that
//!   made it. The replacement may have another envelope; a [`PvcacheReader::get`]
//!   with a buffer sized for the old one then returns
//!   [`Error::TileLengthMismatch`] naming the new length.
//! - **A bad replacement.** A path that is missing, cannot be opened or
//!   mapped, or names a file that does not validate (bad magic, an envelope
//!   whose stride does not match, shorter than its header or its capacity,
//!   an empty or half-written file) is never swapped in. The reader keeps
//!   serving the old mapping, which is stale but consistent, since the
//!   writer never writes a replaced file again. It tries again only at the
//!   next interval: no retry loop, no logging. A file that becomes valid,
//!   in place or by another replacement, is swapped in at the first check
//!   after it does.
//! - **Cost.** In steady state one identity call per interval. While a bad
//!   replacement sits at the path, each check also opens it and, if it is
//!   long enough, maps it: still once per interval.

use std::{
	collections::HashMap,
	fs::{File, OpenOptions},
	io::{self, ErrorKind},
	path::{Path, PathBuf},
	sync::atomic::Ordering,
	time::{Duration, Instant},
};

use memmap2::Mmap;
use uuid::Uuid;

use crate::{
	error::{Error, Result},
	layout::{
		self, Geometry, FLAG_OCCUPIED, HEADER_RESERVED, OFF_GENERATION, OFF_SLOT_COUNT,
		SLOT_OFF_FLAGS, SLOT_OFF_UUID,
	},
	writer::resolve,
	TileState,
};

/// How often a reader checks that its path still names the file it maps.
pub(crate) const FOLLOW_INTERVAL: Duration = Duration::from_secs(1);

/// A read-only mapping of a cache file owned by a writer elsewhere — typically
/// another process. Opening never modifies the file.
///
/// The handle tracks the writer through the shared header: new entries are
/// discovered via the published slot count, and a generation change (the file
/// grew) triggers a remap. Existing slots never move, so tiles read from an
/// older mapping remain valid. When the writer replaces the file at the
/// path, the handle checks for that at most once a second of lookups, hits
/// and misses alike, and moves to the new file once it has mapped,
/// validated and indexed it. Until then, and whenever the file at the path
/// is missing, unreadable or malformed, it keeps serving the old file.
pub struct PvcacheReader {
	path: PathBuf,
	current: Mapping,
	clock: Clock,
	/// Clock reading at the last identity check, or at open.
	last_check: Duration,
	#[cfg(test)]
	last_follow: Option<Followed>,
}

impl PvcacheReader {
	/// Open the cache file at `path` read-only.
	///
	/// A missing file surfaces as [`Error::Io`]; an empty, truncated, or
	/// unrecognized file as [`Error::Incompatible`]. Both mean "no cache" —
	/// the cache is disposable and a writer will recreate it.
	pub fn open(path: &Path) -> Result<Self> {
		Self::open_with(path, Clock::System(Instant::now()))
	}

	fn open_with(path: &Path, clock: Clock) -> Result<Self> {
		let file = OpenOptions::new().read(true).open(path)?;
		let current = Mapping::new(file).map_err(|rejected| match rejected {
			Rejected::Unreadable(error) => Error::Io(error),
			Rejected::Malformed => Error::Incompatible,
		})?;
		let last_check = clock.now();
		Ok(Self {
			path: path.to_owned(),
			current,
			clock,
			last_check,
			#[cfg(test)]
			last_follow: None,
		})
	}

	/// [`Self::open`] on a clock the test drives.
	#[cfg(test)]
	pub(crate) fn open_with_clock(path: &Path, clock: &TestClock) -> Result<Self> {
		Self::open_with(path, Clock::Test(clock.clone()))
	}

	/// Copy the tile for `uuid` into `buf` (sized for the envelope, exactly
	/// [`Self::tile_len`] bytes) and compare its stored version against
	/// `expected_version`. Both fresh and stale hits fill the buffer, and the
	/// returned state carries the frame describing how much of it is valid.
	/// Takes `&mut self` because the handle may remap the grown file, extend
	/// its slot index, or move to a file that replaced it; after a move the
	/// envelope, and so the buffer length, may differ.
	pub fn get(&mut self, uuid: Uuid, expected_version: u64, buf: &mut [u8]) -> Result<TileState> {
		self.follow_if_due();
		let expected = self.current.geometry.tile_len();
		if buf.len() != expected {
			return Err(Error::TileLengthMismatch {
				expected,
				got: buf.len(),
			});
		}
		self.current.sync()?;
		Ok(self.current.read(uuid, expected_version, Some(buf)))
	}

	/// Compare the stored version for `uuid` against `expected_version`
	/// without copying pixels.
	pub fn lookup(&mut self, uuid: Uuid, expected_version: u64) -> Result<TileState> {
		self.follow_if_due();
		self.current.sync()?;
		Ok(self.current.read(uuid, expected_version, None))
	}

	/// Envelope width: the widest frame a slot in this file can hold.
	pub fn tile_width(&self) -> u32 {
		self.current.geometry.tile_width
	}

	/// Envelope height: the tallest frame a slot in this file can hold.
	pub fn tile_height(&self) -> u32 {
		self.current.geometry.tile_height
	}

	/// Bytes a full-envelope tile occupies, and the buffer size [`Self::get`]
	/// expects: `tile_width * tile_height * 4`.
	pub fn tile_len(&self) -> usize {
		self.current.geometry.tile_len()
	}

	/// Number of entries currently indexed. Grows as the writer publishes new
	/// slots and this handle observes them.
	pub fn len(&self) -> usize {
		self.current.slots.len()
	}

	pub fn is_empty(&self) -> bool {
		self.current.slots.is_empty()
	}

	/// Run the identity check if an interval has passed since the last one.
	/// The time is taken before the check, so a check that fails is retried
	/// only at the next interval.
	fn follow_if_due(&mut self) {
		let now = self.clock.now();
		if now.saturating_sub(self.last_check) < FOLLOW_INTERVAL {
			return;
		}
		self.last_check = now;
		let followed = self.follow();
		#[cfg(test)]
		{
			self.last_follow = Some(followed);
		}
		#[cfg(not(test))]
		let _ = followed;
	}

	/// Compare the file at the path with the mapped one, and swap in a
	/// replacement once it is mapped, validated and indexed.
	fn follow(&mut self) -> Followed {
		let Some(current) = self.current.identity else {
			return Followed::Unknown;
		};
		let at_path = match step(FollowStep::Identity).and_then(|()| FileId::of_path(&self.path)) {
			Ok(identity) => identity,
			Err(error) if error.kind() == ErrorKind::NotFound => return Followed::Missing,
			Err(_) => return Followed::Unreadable,
		};
		if at_path == current {
			return Followed::Unchanged;
		}
		let opened = step(FollowStep::OpenReplacement)
			.and_then(|()| OpenOptions::new().read(true).open(&self.path));
		let file = match opened {
			Ok(file) => file,
			Err(error) if error.kind() == ErrorKind::NotFound => return Followed::Missing,
			Err(_) => return Followed::Unreadable,
		};
		let next = match Mapping::new(file) {
			Ok(next) => next,
			Err(Rejected::Unreadable(_)) => return Followed::Unreadable,
			Err(Rejected::Malformed) => return Followed::Malformed,
		};
		// The path can move again between the stat and the open; the id of
		// the handle actually opened is the one that counts.
		match next.identity {
			None => return Followed::Unreadable,
			Some(identity) if identity == current => return Followed::Unchanged,
			Some(_) => {}
		}
		if step(FollowStep::Indexed {
			slots: next.slots.len(),
		})
		.is_err()
		{
			return Followed::Unreadable;
		}
		self.current = next;
		Followed::Swapped
	}
}

/// One mapped file and the slot index built from it.
struct Mapping {
	file: File,
	map: Mmap,
	/// `None` when the platform would not report it; such a mapping is
	/// never followed away from.
	identity: Option<FileId>,
	geometry: Geometry,
	generation: u64,
	scanned: u64,
	slots: HashMap<Uuid, u64>,
}

/// Why a file was not mapped.
enum Rejected {
	/// Its length could not be read, or it could not be mapped.
	Unreadable(io::Error),
	/// Too short for a header, or the header does not validate.
	Malformed,
}

impl Mapping {
	/// Map `file`, validate its header against its length, and index every
	/// published slot. Nothing is shared with any other mapping.
	fn new(file: File) -> std::result::Result<Self, Rejected> {
		let len = file.metadata().map_err(Rejected::Unreadable)?.len();
		if len < HEADER_RESERVED {
			return Err(Rejected::Malformed);
		}
		let map = unsafe { Mmap::map(&file) }.map_err(Rejected::Unreadable)?;
		let header = layout::parse_header(&map).ok_or(Rejected::Malformed)?;
		let identity = FileId::of_file(&file).ok();
		let mut mapping = Self {
			file,
			map,
			identity,
			geometry: header.geometry,
			generation: header.generation,
			scanned: 0,
			slots: HashMap::new(),
		};
		mapping.scan();
		Ok(mapping)
	}

	fn read(&self, uuid: Uuid, expected_version: u64, buf: Option<&mut [u8]>) -> TileState {
		let Some(&slot) = self.slots.get(&uuid) else {
			return TileState::Absent;
		};
		if self.geometry.slot_offset(slot + 1) > self.map.len() as u64 {
			return TileState::Absent;
		}
		resolve(
			layout::read_slot(self.map.as_ptr(), &self.geometry, slot, uuid, buf),
			expected_version,
		)
	}

	/// Catch up with the writer: remap if the file grew, then index any newly
	/// published slot records.
	fn sync(&mut self) -> Result<()> {
		let generation = unsafe { layout::atomic_u64(self.map.as_ptr(), OFF_GENERATION) }
			.load(Ordering::Acquire);
		if generation != self.generation {
			self.remap()?;
		}
		self.scan();
		Ok(())
	}

	fn remap(&mut self) -> Result<()> {
		let map = unsafe { Mmap::map(&self.file)? };
		let header = layout::parse_header(&map).ok_or(Error::Incompatible)?;
		if header.geometry != self.geometry {
			return Err(Error::Incompatible);
		}
		self.generation = header.generation;
		self.map = map;
		Ok(())
	}

	/// Index slot records published since the last scan. The writer stores the
	/// slot count with release ordering after a record's first write completes,
	/// so every record below the acquired count holds a settled uuid; later
	/// rewrites change only version and pixels, never the key.
	fn scan(&mut self) {
		let base = self.map.as_ptr();
		let published = unsafe { layout::atomic_u64(base, OFF_SLOT_COUNT) }.load(Ordering::Acquire);
		// Records past the current mapping (published between the generation
		// check and here) are picked up after the next remap.
		let mapped =
			(self.map.len() as u64).saturating_sub(HEADER_RESERVED) / self.geometry.slot_stride;
		let limit = published.min(mapped);
		while self.scanned < limit {
			let record = self.geometry.slot_offset(self.scanned) as usize;
			let (flags, key) = unsafe {
				(
					(base.add(record + SLOT_OFF_FLAGS) as *const u32).read_volatile(),
					(base.add(record + SLOT_OFF_UUID) as *const [u8; 16]).read_volatile(),
				)
			};
			if flags & FLAG_OCCUPIED != 0 {
				self.slots.insert(Uuid::from_bytes(key), self.scanned);
			}
			self.scanned += 1;
		}
	}
}

/// What a file is, independent of its name: two handles with the same id
/// are the same file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileId {
	volume: u64,
	file: u128,
}

#[cfg(unix)]
impl FileId {
	fn of_file(file: &File) -> io::Result<Self> {
		Ok(Self::of_metadata(&file.metadata()?))
	}

	fn of_path(path: &Path) -> io::Result<Self> {
		Ok(Self::of_metadata(&std::fs::metadata(path)?))
	}

	fn of_metadata(metadata: &std::fs::Metadata) -> Self {
		use std::os::unix::fs::MetadataExt;
		Self {
			volume: metadata.dev(),
			file: u128::from(metadata.ino()),
		}
	}
}

#[cfg(windows)]
impl FileId {
	fn of_file(file: &File) -> io::Result<Self> {
		use std::os::windows::io::AsRawHandle;
		use windows_sys::Win32::{
			Foundation::HANDLE,
			Storage::FileSystem::{
				FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
				BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO,
			},
		};

		let handle = file.as_raw_handle() as HANDLE;
		// SAFETY: `handle` is a live file handle borrowed from `file`, and
		// each buffer is a zeroed plain-data struct of the size passed.
		unsafe {
			let mut info: FILE_ID_INFO = std::mem::zeroed();
			if GetFileInformationByHandleEx(
				handle,
				FileIdInfo,
				(&mut info as *mut FILE_ID_INFO).cast(),
				std::mem::size_of::<FILE_ID_INFO>() as u32,
			) != 0
			{
				return Ok(Self {
					volume: info.VolumeSerialNumber,
					file: u128::from_le_bytes(info.FileId.Identifier),
				});
			}
			// FileIdInfo is not implemented by every file system (FAT, for
			// one); there the 64-bit index identifies the file.
			let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
			if GetFileInformationByHandle(handle, &mut info) != 0 {
				return Ok(Self {
					volume: u64::from(info.dwVolumeSerialNumber),
					file: (u128::from(info.nFileIndexHigh) << 32) | u128::from(info.nFileIndexLow),
				});
			}
		}
		Err(io::Error::last_os_error())
	}

	fn of_path(path: &Path) -> io::Result<Self> {
		use std::os::windows::fs::OpenOptionsExt;
		use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;

		// Attributes only, with std's default read, write and delete
		// sharing, so this open never blocks the writer's rename.
		let file = OpenOptions::new()
			.access_mode(FILE_READ_ATTRIBUTES)
			.open(path)?;
		Self::of_file(&file)
	}
}

/// What one identity check found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Followed {
	/// The path still names the mapped file.
	Unchanged,
	/// The path named a valid replacement, which is now in service.
	Swapped,
	/// Nothing at the path; the old mapping stays in service.
	Missing,
	/// The path or the file at it could not be opened, queried or mapped;
	/// the old mapping stays in service.
	Unreadable,
	/// The file at the path does not validate; the old mapping stays in
	/// service.
	Malformed,
	/// The mapped file's own id is unknown, so it is never followed away
	/// from.
	Unknown,
}

/// Where the reader's clock comes from.
enum Clock {
	System(Instant),
	#[cfg(test)]
	Test(TestClock),
}

impl Clock {
	/// Time since an arbitrary fixed origin.
	fn now(&self) -> Duration {
		match self {
			Self::System(origin) => origin.elapsed(),
			#[cfg(test)]
			Self::Test(clock) => clock.now(),
		}
	}
}

/// A clock that moves only when the test moves it.
#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct TestClock(std::sync::Arc<std::sync::atomic::AtomicU64>);

#[cfg(test)]
impl TestClock {
	pub(crate) fn advance(&self, by: Duration) {
		self.0
			.fetch_add(by.as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
	}

	fn now(&self) -> Duration {
		Duration::from_nanos(self.0.load(std::sync::atomic::Ordering::Relaxed))
	}
}

/// Points in a check where tests count calls or inject a failure. An
/// injected error at [`FollowStep::Identity`] or
/// [`FollowStep::OpenReplacement`] stands in for that call's own failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FollowStep {
	/// Before the identity call on the path.
	Identity,
	/// Before the replacement is opened.
	OpenReplacement,
	/// The replacement is mapped, validated and indexed with `slots`
	/// entries, and not yet in service.
	Indexed { slots: usize },
}

#[cfg(test)]
type Hook = Box<dyn FnMut(FollowStep) -> io::Result<()>>;

#[cfg(test)]
thread_local! {
	static HOOK: std::cell::RefCell<Option<Hook>> = const { std::cell::RefCell::new(None) };
}

fn step(step: FollowStep) -> io::Result<()> {
	#[cfg(test)]
	{
		HOOK.with(|hook| hook.borrow_mut().as_mut().map_or(Ok(()), |hook| hook(step)))
	}
	#[cfg(not(test))]
	{
		let _ = step;
		Ok(())
	}
}

/// Run `f` with `hook` called at every follow step on this thread.
#[cfg(test)]
pub(crate) fn with_follow_hook<R>(
	hook: impl FnMut(FollowStep) -> io::Result<()> + 'static,
	f: impl FnOnce() -> R,
) -> R {
	struct Clear;
	impl Drop for Clear {
		fn drop(&mut self) {
			HOOK.with(|hook| hook.borrow_mut().take());
		}
	}
	HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
	let _clear = Clear;
	f()
}

#[cfg(test)]
mod tests {
	use std::{
		cell::Cell,
		fs,
		io::Write,
		panic::{self, AssertUnwindSafe},
		rc::Rc,
	};

	use super::*;
	use crate::{layout::OFF_SLOT_STRIDE, Frame, Pvcache};

	/// Envelopes of the file a reader opens and of its replacement. They
	/// differ so a test can tell which file a reader has in service.
	const OLD: u32 = 16;
	const NEW: u32 = 32;
	const OLD_LEN: usize = (OLD * OLD * 4) as usize;
	const NEW_LEN: usize = (NEW * NEW * 4) as usize;
	/// In the old file and the new one.
	const KEY: Uuid = Uuid::from_u128(0x5d17_5000);
	/// In the old file only.
	const OTHER: Uuid = Uuid::from_u128(0x5d17_5001);
	/// In neither.
	const UNKNOWN: Uuid = Uuid::from_u128(0x5d17_5002);
	const VERSION: u64 = 1;
	const OLD_BYTE: u8 = 0xAA;
	const NEW_BYTE: u8 = 0xBB;
	const FRAME: Frame = Frame {
		content_width: 8,
		content_height: 8,
		source_width: 8,
		source_height: 8,
	};
	const FRAME_LEN: usize = 8 * 8 * 4;

	/// A cache at `<tmp>/thumbs.pvcache`, envelope OLD, holding KEY and OTHER
	/// at OLD_BYTE. Its writer has dropped.
	fn old_cache() -> (tempfile::TempDir, PathBuf) {
		let dir = tempfile::tempdir().expect("tempdir");
		let path = dir.path().join("thumbs.pvcache");
		let mut cache = Pvcache::open_or_create(&path, OLD, OLD).expect("create old");
		for key in [KEY, OTHER] {
			cache
				.write(key, VERSION, FRAME, &[OLD_BYTE; FRAME_LEN])
				.expect("write old");
		}
		(dir, path)
	}

	/// Reinitialize the cache at `path` by replacement, at envelope NEW,
	/// with KEY at NEW_BYTE and `extra` more entries.
	fn replace_with_new(path: &Path, extra: u128) {
		let mut cache = Pvcache::open_or_create(path, NEW, NEW).expect("reinit");
		assert_eq!(
			cache.tile_width(),
			NEW,
			"the writer did not replace the file"
		);
		cache
			.write(KEY, VERSION, FRAME, &[NEW_BYTE; FRAME_LEN])
			.expect("write new");
		for n in 0..extra {
			cache
				.write(
					Uuid::from_u128(0x5d17_6000 + n),
					VERSION,
					FRAME,
					&[NEW_BYTE; FRAME_LEN],
				)
				.expect("write extra");
		}
	}

	/// The bytes of a valid NEW file holding KEY at NEW_BYTE, built in its
	/// own directory.
	fn new_file_bytes() -> Vec<u8> {
		let dir = tempfile::tempdir().expect("tempdir");
		let path = dir.path().join("staging.pvcache");
		let mut cache = Pvcache::open_or_create_with_capacity(&path, NEW, NEW, 2).expect("staging");
		cache
			.write(KEY, VERSION, FRAME, &[NEW_BYTE; FRAME_LEN])
			.expect("write staging");
		cache.flush().expect("flush staging");
		drop(cache);
		fs::read(&path).expect("read staging")
	}

	/// Rename a file holding `bytes` over `path`, as a writer would.
	fn install(path: &Path, bytes: &[u8]) {
		let incoming = path.with_extension("incoming");
		fs::write(&incoming, bytes).expect("write incoming");
		fs::rename(&incoming, path).expect("rename over the path");
	}

	/// The byte `key`'s tile holds through `reader`, or `None` on a miss.
	/// The buffer is sized for each call; if the call itself swaps in a file
	/// with another envelope, the length error is answered by one more call.
	fn key_byte(reader: &mut PvcacheReader, key: Uuid) -> Option<u8> {
		for _ in 0..2 {
			let mut buf = vec![0u8; reader.tile_len()];
			match reader.get(key, VERSION, &mut buf) {
				Ok(TileState::Fresh { frame }) => {
					assert_eq!(frame, FRAME);
					let byte = buf[0];
					assert!(
						buf[..FRAME_LEN].iter().all(|b| *b == byte),
						"a tile mixes bytes"
					);
					return Some(byte);
				}
				Ok(TileState::Absent) => return None,
				Ok(state) => panic!("unexpected {state:?}"),
				Err(Error::TileLengthMismatch { expected, .. }) => {
					assert_eq!(expected, reader.tile_len());
				}
				Err(error) => panic!("read failed: {error}"),
			}
		}
		panic!("the envelope changed twice in one read");
	}

	/// Counts the reader's identity calls and replacement opens, and can
	/// refuse the open as a permission error.
	#[derive(Clone, Default)]
	struct Probe {
		identity: Rc<Cell<usize>>,
		opens: Rc<Cell<usize>>,
		deny_open: Rc<Cell<bool>>,
		indexed: Rc<Cell<Option<usize>>>,
		fail_indexed: Rc<Cell<bool>>,
	}

	fn probed<R>(probe: &Probe, f: impl FnOnce() -> R) -> R {
		let probe = probe.clone();
		with_follow_hook(
			move |step| {
				match step {
					FollowStep::Identity => probe.identity.set(probe.identity.get() + 1),
					FollowStep::OpenReplacement => {
						probe.opens.set(probe.opens.get() + 1);
						if probe.deny_open.get() {
							return Err(io::Error::from(ErrorKind::PermissionDenied));
						}
					}
					FollowStep::Indexed { slots } => {
						probe.indexed.set(Some(slots));
						if probe.fail_indexed.get() {
							panic!("simulated failure after indexing, before the swap");
						}
					}
				}
				Ok(())
			},
			f,
		)
	}

	/// After a replacement, lookups keep hitting the old mapping at an
	/// unchanged generation, so nothing about them would prompt a check.
	/// The periodic check still fires at the interval, and the reader
	/// swaps to the new file and serves the tile written to it.
	#[test]
	fn repeated_hits_at_an_unchanged_generation_follow_a_replacement() {
		let (_dir, path) = old_cache();
		let clock = TestClock::default();
		let mut reader = PvcacheReader::open_with_clock(&path, &clock).expect("open");
		let generation = reader.current.generation;
		replace_with_new(&path, 0);

		let probe = Probe::default();
		probed(&probe, || {
			let mut buf = vec![0u8; reader.tile_len()];
			for _ in 0..99 {
				assert_eq!(
					reader.get(KEY, VERSION, &mut buf).expect("hit"),
					TileState::Fresh { frame: FRAME }
				);
				assert!(buf[..FRAME_LEN].iter().all(|b| *b == OLD_BYTE));
				clock.advance(FOLLOW_INTERVAL / 100);
			}
			assert_eq!(reader.current.generation, generation);
			assert_eq!(probe.identity.get(), 0, "checked before the interval");

			// The interval has now passed: this lookup checks, swaps, and
			// reports the new envelope's tile length.
			clock.advance(FOLLOW_INTERVAL / 100);
			match reader.get(KEY, VERSION, &mut buf) {
				Err(Error::TileLengthMismatch { expected, got }) => {
					assert_eq!((expected, got), (NEW_LEN, OLD_LEN));
				}
				other => panic!("expected the new envelope's length, got {other:?}"),
			}
			assert_eq!(probe.identity.get(), 1);
			assert_eq!(reader.last_follow, Some(Followed::Swapped));
			assert_eq!(reader.tile_width(), NEW);
			assert_eq!(key_byte(&mut reader, KEY), Some(NEW_BYTE));
			assert_eq!(probe.identity.get(), 1);
		});
	}

	/// Across K lookups, hits and misses alike, inside one interval the
	/// reader makes at most one identity call: none in the interval it
	/// opened in, then exactly one in each interval after.
	#[test]
	fn identity_checks_are_bounded_to_one_per_interval() {
		const K: u32 = 1000;
		let (_dir, path) = old_cache();
		let clock = TestClock::default();
		let mut reader = PvcacheReader::open_with_clock(&path, &clock).expect("open");

		let probe = Probe::default();
		let per_interval: Vec<usize> = probed(&probe, || {
			(0..5)
				.map(|_| {
					let before = probe.identity.get();
					for i in 0..K {
						let uuid = if i % 2 == 0 {
							KEY
						} else {
							Uuid::from_u128((1 << 64) + u128::from(i))
						};
						let state = reader.lookup(uuid, VERSION).expect("lookup");
						assert_eq!(state.frame().is_some(), uuid == KEY);
						clock.advance(FOLLOW_INTERVAL / K);
					}
					probe.identity.get() - before
				})
				.collect()
		});
		assert_eq!(per_interval, [0, 1, 1, 1, 1]);
		assert_eq!(reader.last_follow, Some(Followed::Unchanged));
		assert_eq!(probe.opens.get(), 0, "an unchanged file was reopened");
	}

	/// Until the swap, every read, hit or miss, comes from the old file
	/// whole, and a miss does not check early. After it, every read comes
	/// from the new file: OTHER, which only the old file held, misses
	/// rather than mixing the two. Tile data is copied into buffers the
	/// caller owns, so what was read before the swap is unchanged after it;
	/// `&mut self` on every lookup is what rules out a reference into the
	/// old mapping surviving the swap.
	#[test]
	fn until_the_swap_the_old_file_is_read_consistently() {
		let (_dir, path) = old_cache();
		let clock = TestClock::default();
		let mut reader = PvcacheReader::open_with_clock(&path, &clock).expect("open");
		let mut before = vec![0u8; reader.tile_len()];
		reader.get(KEY, VERSION, &mut before).expect("read before");
		replace_with_new(&path, 0);

		let probe = Probe::default();
		probed(&probe, || {
			for _ in 0..50 {
				assert_eq!(reader.tile_width(), OLD);
				assert_eq!(key_byte(&mut reader, KEY), Some(OLD_BYTE));
				assert_eq!(key_byte(&mut reader, OTHER), Some(OLD_BYTE));
				assert_eq!(key_byte(&mut reader, UNKNOWN), None);
				clock.advance(FOLLOW_INTERVAL / 100);
			}
			assert_eq!(
				probe.identity.get(),
				0,
				"a miss checked before the interval"
			);

			clock.advance(FOLLOW_INTERVAL);
			assert_eq!(key_byte(&mut reader, KEY), Some(NEW_BYTE));
			assert_eq!(reader.last_follow, Some(Followed::Swapped));
			assert_eq!(key_byte(&mut reader, OTHER), None);
		});
		assert!(before[..FRAME_LEN].iter().all(|b| *b == OLD_BYTE));
	}

	/// The replacement is indexed in full before it goes into service: the
	/// index holds every entry when the last step before the swap runs, and
	/// a failure at that step leaves the old mapping in service, unchanged,
	/// until the next interval swaps the replacement in.
	#[test]
	fn a_replacement_is_swapped_in_only_after_it_is_fully_indexed() {
		let (_dir, path) = old_cache();
		let clock = TestClock::default();
		let mut reader = PvcacheReader::open_with_clock(&path, &clock).expect("open");
		replace_with_new(&path, 5);

		let probe = Probe::default();
		probe.fail_indexed.set(true);
		probed(&probe, || {
			clock.advance(FOLLOW_INTERVAL);
			let outcome = panic::catch_unwind(AssertUnwindSafe(|| reader.lookup(KEY, VERSION)));
			assert!(outcome.is_err(), "the simulated failure did not happen");
			assert_eq!(
				probe.indexed.get(),
				Some(6),
				"swap attempted before a full index"
			);
			assert_eq!(reader.tile_width(), OLD);
			assert_eq!(reader.len(), 2);
			assert_eq!(key_byte(&mut reader, KEY), Some(OLD_BYTE));
			assert_eq!(key_byte(&mut reader, OTHER), Some(OLD_BYTE));
			assert_eq!(probe.identity.get(), 1, "retried before the interval");

			probe.fail_indexed.set(false);
			clock.advance(FOLLOW_INTERVAL);
			assert_eq!(key_byte(&mut reader, KEY), Some(NEW_BYTE));
			assert_eq!(reader.last_follow, Some(Followed::Swapped));
			assert_eq!(reader.len(), 6);
			assert_eq!(probe.identity.get(), 2);
		});
	}

	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	enum Bad {
		/// Nothing at the path.
		Missing,
		/// A valid file the reader cannot open (injected permission error).
		Unreadable,
		/// Created and not yet written.
		Empty,
		/// Shorter than a header.
		Short,
		Magic,
		/// A header whose slot stride does not match its envelope.
		GeometryMismatch,
		/// A valid header and part of the first slot: shorter than its
		/// capacity, as a file partway through being written is.
		PartlyWritten,
	}

	/// Each bad replacement: never swapped in, the old mapping keeps serving
	/// its tiles, nothing panics, and the reader tries again once per
	/// interval and no more. Once the path names a valid file, the next
	/// interval swaps it in. A half-written file is finished in place, so
	/// the retry also covers a file whose identity never changes.
	#[test]
	fn a_bad_replacement_is_never_swapped_in_and_is_retried_at_the_interval() {
		let cases = [
			Bad::Missing,
			Bad::Unreadable,
			Bad::Empty,
			Bad::Short,
			Bad::Magic,
			Bad::GeometryMismatch,
			Bad::PartlyWritten,
		];
		let full = new_file_bytes();
		for bad in cases {
			let (dir, path) = old_cache();
			let clock = TestClock::default();
			let mut reader = PvcacheReader::open_with_clock(&path, &clock).expect("open");
			let probe = Probe::default();
			probed(&probe, || {
				match bad {
					Bad::Missing => {
						fs::rename(&path, dir.path().join("moved-away")).expect("move away")
					}
					Bad::Unreadable => {
						install(&path, &full);
						probe.deny_open.set(true);
					}
					Bad::Empty => install(&path, &[]),
					Bad::Short => install(&path, &full[..100]),
					Bad::Magic => {
						let mut bytes = full.clone();
						bytes[..8].copy_from_slice(b"NOTCACHE");
						install(&path, &bytes);
					}
					Bad::GeometryMismatch => {
						let mut bytes = full.clone();
						let field = OFF_SLOT_STRIDE..OFF_SLOT_STRIDE + 8;
						let stride = u64::from_le_bytes(bytes[field.clone()].try_into().unwrap());
						bytes[field].copy_from_slice(&(stride + 64).to_le_bytes());
						install(&path, &bytes);
					}
					Bad::PartlyWritten => {
						install(&path, &full[..HEADER_RESERVED as usize + 64]);
					}
				}

				let expected = match bad {
					Bad::Missing => Followed::Missing,
					Bad::Unreadable => Followed::Unreadable,
					_ => Followed::Malformed,
				};
				for round in 1..=3 {
					clock.advance(FOLLOW_INTERVAL);
					for _ in 0..10 {
						assert_eq!(reader.tile_width(), OLD, "{bad:?}: swapped in");
						assert_eq!(key_byte(&mut reader, KEY), Some(OLD_BYTE), "{bad:?}");
						assert_eq!(key_byte(&mut reader, OTHER), Some(OLD_BYTE), "{bad:?}");
					}
					assert_eq!(reader.last_follow, Some(expected), "{bad:?}");
					assert_eq!(probe.identity.get(), round, "{bad:?}: checks per interval");
					let opens = if bad == Bad::Missing { 0 } else { round };
					assert_eq!(probe.opens.get(), opens, "{bad:?}: opens per interval");
				}

				match bad {
					Bad::Unreadable => probe.deny_open.set(false),
					Bad::PartlyWritten => {
						let mut file = OpenOptions::new()
							.write(true)
							.open(&path)
							.expect("open the half-written file");
						file.write_all(&full).expect("finish writing");
					}
					_ => replace_with_new(&path, 0),
				}
				clock.advance(FOLLOW_INTERVAL);
				assert_eq!(key_byte(&mut reader, KEY), Some(NEW_BYTE), "{bad:?}");
				assert_eq!(reader.last_follow, Some(Followed::Swapped), "{bad:?}");
				assert_eq!(reader.tile_width(), NEW);
				assert_eq!(key_byte(&mut reader, OTHER), None, "{bad:?}");
			});
		}
	}

	/// A real permission error rather than an injected one. A process that
	/// can open a mode-000 file (root) cannot see the case, and says so.
	#[cfg(unix)]
	#[test]
	fn a_replacement_the_reader_may_not_open_is_not_swapped_in() {
		use std::os::unix::fs::PermissionsExt;

		let (_dir, path) = old_cache();
		let clock = TestClock::default();
		let mut reader = PvcacheReader::open_with_clock(&path, &clock).expect("open");
		replace_with_new(&path, 0);
		fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("chmod 000");
		if File::open(&path).is_ok() {
			eprintln!("skipped: this process can open a mode-000 file");
			return;
		}

		clock.advance(FOLLOW_INTERVAL);
		assert_eq!(key_byte(&mut reader, KEY), Some(OLD_BYTE));
		assert_eq!(reader.last_follow, Some(Followed::Unreadable));

		fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod 644");
		clock.advance(FOLLOW_INTERVAL);
		assert_eq!(key_byte(&mut reader, KEY), Some(NEW_BYTE));
		assert_eq!(reader.last_follow, Some(Followed::Swapped));
	}
}
