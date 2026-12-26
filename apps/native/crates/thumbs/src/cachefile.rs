//! One of the daemon's pvcache files, read by position only.
//!
//! The daemon writes its hot tier through a shared mapping of the file and
//! grows it with `set_len`. Since SD-174 it reinitializes a file by renaming
//! a freshly built one over the path (crates/pvcache/src/reinit.rs), but a
//! daemon from before SD-174 reinitializes in place with `set_len(0)` then
//! `set_len(n)`, and anything else may cut the file short. A mapping of a
//! file that shrinks faults when it touches a page past the new end, and no
//! check made before the touch closes that window. So this process never maps
//! the file: every byte is copied by `read_at` (`seek_read` on Windows) into a
//! buffer of its own, a read past the end is a short read, and a short read,
//! an I/O error or bytes that do not decode are a miss, which keeps the kind
//! icon. The format itself is decoded in [`crate::pvformat`].
//!
//! # What the reader checks before serving a tile
//!
//! The writer publishes each slot under a seqlock (crates/pvcache/src/layout.rs,
//! `write_slot`): it adds 1 to the slot's sequence word, so the word is odd,
//! issues a release fence, writes the flags, version, uuid, extent and
//! pixels, then stores the word it started from plus 2 with release
//! ordering. Every write of a slot therefore leaves the word 2 higher, even a
//! write of the same uuid, version, extent and pixels. The uuid, version and
//! extent alone do not show a rewrite; the word does.
//!
//! A read here takes the file's size and change times, reads the 64-byte
//! record and refuses an odd word, reads the pixels, re-reads the whole record
//! and keeps the tile only if all 64 bytes, the word included, are unchanged,
//! then takes the size and times again and keeps the tile only if they are
//! unchanged too. An acquire fence sits between the record reads and the pixel
//! read; it pairs with the writer's release fence after its odd increment, so
//! a write that began after the first record read and stored any byte the
//! pixel read saw has moved the word by the re-read. That ordering argument
//! rests on the language memory model, with a Miri model as supporting
//! evidence, not proof (docs/core/design/pvcache-reinit.md). Two things
//! defeat the word:
//!
//! - It wrapping back to the same value, which takes 2^31 writes of one slot
//!   during one read.
//! - It being reset, which only a reinitialization does. The daemon's writer
//!   never reinitializes a file in place any more: it builds a new file and
//!   renames it over the path, so each file, and so each handle this module
//!   holds, carries exactly one initialization. A read through a handle
//!   opened before a reinitialization reads the old file's tile whole or
//!   misses; it cannot take a record or a pixel from the new one, because
//!   nothing writes the old file again. That guarantee comes from the
//!   writer, not from anything checked here.
//!
//! The size-and-times check stays, as a path-following hint and as the only
//! defense against a daemon from before SD-174, which still reinitializes in
//! place. Against that daemon a read can take its pixels from the zeroed file
//! and its two records from either side of the reinitialization and find
//! them equal, and only the change time can show it, at the filesystem's
//! timestamp granularity. Size, timestamps, ctime and creation time are hints
//! only; they close that older daemon's ABA on no platform. Its worst case is
//! one wrong or torn thumbnail held in memory: no panic, no out-of-bounds read
//! or allocation, nothing persisted, no file mutated.
//!
//! # Following the file
//!
//! [`CacheFile::current`] runs once per worker pass, not per tile. It reports
//! the file stale, so that the caller drops the handle and reopens the path
//! with a fresh index, when any of the following is true:
//!
//! - The path now names another file, as a path-following hint. On Unix that
//!   is device and inode. On Windows it is the creation time, since the file
//!   index is not stable in std; that is not an identity guarantee and is
//!   weak, because NTFS creation-time tunneling
//!   may carry a creation time over to a file created under the same name.
//! - The header no longer decodes, or its geometry, generation or capacity
//!   changed, or its slot count went down. Over a file's life only the slot
//!   count changes without a generation bump (crates/pvcache/src/writer.rs).
//! - The file is shorter than its capacity, and so shorter than the index.
//! - A sampled indexed slot no longer holds the uuid it was indexed with. The
//!   last indexed slot and one more are sampled per pass, with the second
//!   moving round the index. This catches a reinitialization at the same
//!   generation whose header matches the old one.
//! - A freshly opened handle on the path reads other bytes than this handle
//!   for the header and the sampled records. This compares content, not
//!   identity, and is a path-following hint only: two distinct files with a matching header
//!   and matching sampled records pass it, and tunneling can defeat the
//!   Windows creation-time key above.
//! - A tile read found the index wrong: a moved uuid, a short file or a
//!   malformed record.
//!
//! Otherwise it indexes the slots published since the last pass.

use std::collections::HashMap;
use std::fs::{File, Metadata};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{fence, Ordering};

use uuid::Uuid;

use crate::pvformat::{Geometry, Header, RawRecord, Record, HEADER_LEN, SLOT_HEADER_LEN};

/// The widest and tallest envelope read here, which bounds a tile's buffer at
/// 4 MiB whatever the file says. The daemon bakes into 384 px.
pub const MAX_ENVELOPE: u32 = 1024;

/// Points in a tile read where a test acts, as the daemon might meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
	/// The record was read and accepted; no pixel is read yet.
	Record,
	/// A chunk of the pixels was read. One chunk is all of them, except in
	/// tests, which split the read.
	Chunk,
	/// Every pixel was read; the record is not re-read yet.
	Bytes,
}

/// Why a read served nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Miss {
	/// A write of the slot was in flight.
	Busy,
	/// The file ended, or a read failed, short of the bytes asked for.
	Short,
	/// The slot no longer holds the uuid the index has for it.
	Moved,
	/// The record holds an extent the envelope cannot.
	Malformed,
	/// The record, its sequence word included, changed while the pixels were
	/// read.
	Rewritten,
	/// The file's size or change time moved while the tile was read.
	FileChanged,
}

#[derive(Debug)]
pub enum TileRead {
	/// The tile at the version asked for: tight BGRA8 rows.
	Fresh {
		width: u32,
		height: u32,
		pixels: Vec<u8>,
	},
	/// Baked at another version.
	Stale,
	/// Not in the index.
	Absent,
	Miss(Miss),
}

/// Which file a handle or path names: a path-following hint, not an identity
/// guarantee (on Windows the creation time can be tunneled).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileKey(u64, u64);

impl FileKey {
	#[cfg(unix)]
	fn of(meta: &Metadata) -> Self {
		use std::os::unix::fs::MetadataExt;
		FileKey(meta.dev(), meta.ino())
	}

	#[cfg(windows)]
	fn of(meta: &Metadata) -> Self {
		use std::os::windows::fs::MetadataExt;
		FileKey(meta.creation_time(), 0)
	}
}

/// A file's size and change times, taken either side of a tile read. A
/// path-following hint, not an ABA guarantee: timestamps are coarse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
	len: u64,
	times: [i64; 4],
}

impl Stamp {
	#[cfg(unix)]
	fn of(meta: &Metadata) -> Self {
		use std::os::unix::fs::MetadataExt;
		Stamp {
			len: meta.len(),
			times: [
				meta.mtime(),
				meta.mtime_nsec(),
				meta.ctime(),
				meta.ctime_nsec(),
			],
		}
	}

	#[cfg(windows)]
	fn of(meta: &Metadata) -> Self {
		use std::os::windows::fs::MetadataExt;
		Stamp {
			len: meta.len(),
			times: [meta.last_write_time() as i64, 0, 0, 0],
		}
	}
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
	std::os::unix::fs::FileExt::read_at(file, buf, offset)
}

#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
	std::os::windows::fs::FileExt::seek_read(file, buf, offset)
}

/// Fill `buf` from `offset`. `None` when the file ends first or a read fails.
fn read_full(file: &File, buf: &mut [u8], offset: u64) -> Option<()> {
	let mut done = 0usize;
	while let Some(rest) = buf.get_mut(done..).filter(|rest| !rest.is_empty()) {
		let at = offset.checked_add(u64::try_from(done).ok()?)?;
		match read_at(file, rest, at) {
			Ok(0) => return None,
			Ok(read) => done = done.checked_add(read)?,
			Err(error) if error.kind() == ErrorKind::Interrupted => {}
			Err(_) => return None,
		}
	}
	Some(())
}

/// The header, and the bytes it was decoded from.
fn read_header(file: &File) -> Option<(Header, [u8; HEADER_LEN])> {
	let mut bytes = [0u8; HEADER_LEN];
	read_full(file, &mut bytes, 0)?;
	Some((crate::pvformat::parse_header(&bytes)?, bytes))
}

fn read_record(file: &File, geometry: &Geometry, slot: u64) -> Option<RawRecord> {
	let mut bytes: RawRecord = [0; SLOT_HEADER_LEN as usize];
	read_full(file, &mut bytes, geometry.slot_offset(slot)?)?;
	Some(bytes)
}

fn stamp(file: &File) -> Option<Stamp> {
	file.metadata().ok().map(|meta| Stamp::of(&meta))
}

/// A read-only handle on one cache file and its uuid to slot index.
pub struct CacheFile {
	path: PathBuf,
	file: File,
	key: FileKey,
	header: Header,
	slots: HashMap<Uuid, u64>,
	/// The uuid each indexed slot held when it was indexed, by slot; nil for
	/// an unoccupied slot.
	keys: Vec<Uuid>,
	/// Which indexed slot [`Self::current`] samples next, besides the last.
	cursor: usize,
	/// A read found the index no longer matches the file.
	stale: bool,
	/// Bytes per pixel read. Only tests make it smaller than a tile.
	chunk: usize,
}

impl CacheFile {
	/// Open the file at `path` and index it. `None` when it is missing, does
	/// not decode, is shorter than its header says (layout.rs:161), or its
	/// envelope passes [`MAX_ENVELOPE`].
	pub fn open(path: &Path) -> Option<Self> {
		let file = File::open(path).ok()?;
		let meta = file.metadata().ok()?;
		let (header, _) = read_header(&file)?;
		let geometry = header.geometry;
		if geometry.tile_width > MAX_ENVELOPE || geometry.tile_height > MAX_ENVELOPE {
			return None;
		}
		if meta.len() < geometry.file_len(header.capacity)? {
			return None;
		}
		let mut cache = CacheFile {
			path: path.to_path_buf(),
			file,
			key: FileKey::of(&meta),
			header,
			slots: HashMap::new(),
			keys: Vec::new(),
			cursor: 0,
			stale: false,
			chunk: usize::MAX,
		};
		cache.index(header.slot_count, meta.len())?;
		Some(cache)
	}

	/// Index the slots below `published` that `len` bytes hold, from where
	/// the index stops. As in crates/pvcache/src/reader.rs:154-179: the
	/// writer publishes a slot count only after the record's first write, and
	/// a rewrite keeps the uuid, so a record below the count names its slot's
	/// uuid for the life of the file.
	fn index(&mut self, published: u64, len: u64) -> Option<()> {
		let geometry = self.header.geometry;
		let fits = len
			.saturating_sub(geometry.slot_offset(0)?)
			.checked_div(geometry.slot_stride)?;
		let limit = published.min(fits);
		loop {
			let slot = u64::try_from(self.keys.len()).ok()?;
			if slot >= limit {
				return Some(());
			}
			let record = Record::parse(&read_record(&self.file, &geometry, slot)?)?;
			let key = if record.occupied() {
				self.slots.insert(record.uuid, slot);
				record.uuid
			} else {
				Uuid::nil()
			};
			self.keys.push(key);
		}
	}

	/// Read `uuid`'s tile at `version`, calling `hook` at each [`Step`].
	pub fn read(&mut self, uuid: Uuid, version: u64, hook: &mut dyn FnMut(Step)) -> TileRead {
		let Some(&slot) = self.slots.get(&uuid) else {
			return TileRead::Absent;
		};
		let read = self.read_slot(slot, uuid, version, hook);
		if matches!(
			read,
			TileRead::Miss(Miss::Moved | Miss::Short | Miss::Malformed)
		) {
			self.stale = true;
		}
		read
	}

	/// The read the module docs describe.
	fn read_slot(
		&self,
		slot: u64,
		uuid: Uuid,
		version: u64,
		hook: &mut dyn FnMut(Step),
	) -> TileRead {
		let geometry = self.header.geometry;
		let Some(before) = stamp(&self.file) else {
			return TileRead::Miss(Miss::Short);
		};
		let Some(first) = read_record(&self.file, &geometry, slot) else {
			return TileRead::Miss(Miss::Short);
		};
		let Some(record) = Record::parse(&first) else {
			return TileRead::Miss(Miss::Short);
		};
		if !record.settled() {
			return TileRead::Miss(Miss::Busy);
		}
		if !record.occupied() || record.uuid != uuid {
			return TileRead::Miss(Miss::Moved);
		}
		if record.version != version {
			return TileRead::Stale;
		}
		// The extent sets how much is read, so it is checked before any read
		// (layout.rs:244-249).
		if !geometry.holds(record.content_width, record.content_height) {
			return TileRead::Miss(Miss::Malformed);
		}
		let Some(len) = record
			.pixels_len()
			.and_then(|len| usize::try_from(len).ok())
		else {
			return TileRead::Miss(Miss::Malformed);
		};
		let Some(start) = geometry
			.slot_offset(slot)
			.and_then(|record| record.checked_add(SLOT_HEADER_LEN))
		else {
			return TileRead::Miss(Miss::Short);
		};
		hook(Step::Record);

		fence(Ordering::Acquire);
		let mut pixels = vec![0u8; len];
		let mut done = 0usize;
		while done < len {
			let end = done.saturating_add(self.chunk).min(len);
			let offset = u64::try_from(done)
				.ok()
				.and_then(|done| start.checked_add(done));
			let (Some(part), Some(offset)) = (pixels.get_mut(done..end), offset) else {
				return TileRead::Miss(Miss::Short);
			};
			if read_full(&self.file, part, offset).is_none() {
				return TileRead::Miss(Miss::Short);
			}
			done = end;
			hook(Step::Chunk);
		}
		hook(Step::Bytes);
		fence(Ordering::Acquire);

		let Some(second) = read_record(&self.file, &geometry, slot) else {
			return TileRead::Miss(Miss::Short);
		};
		if second != first {
			return TileRead::Miss(Miss::Rewritten);
		}
		if stamp(&self.file) != Some(before) {
			return TileRead::Miss(Miss::FileChanged);
		}
		TileRead::Fresh {
			width: record.content_width,
			height: record.content_height,
			pixels,
		}
	}

	/// Whether this handle still follows the file at its path, as the module
	/// docs describe; if so, index the slots published since the last call.
	/// `false` means drop the handle and open the path again.
	pub fn current(&mut self) -> bool {
		if self.stale {
			return false;
		}
		let Ok(at_path) = std::fs::metadata(&self.path) else {
			return false;
		};
		if FileKey::of(&at_path) != self.key {
			return false;
		}
		let Some(len) = self.file.metadata().ok().map(|meta| meta.len()) else {
			return false;
		};
		let Some((now, _)) = read_header(&self.file) else {
			return false;
		};
		let held = self.header;
		if now.geometry != held.geometry
			|| now.generation != held.generation
			|| now.capacity != held.capacity
			|| now.slot_count < held.slot_count
		{
			return false;
		}
		match held.geometry.file_len(held.capacity) {
			Some(need) if len >= need => {}
			_ => return false,
		}
		let samples = self.samples();
		for &(slot, expected) in &samples {
			let found = read_record(&self.file, &held.geometry, slot)
				.and_then(|bytes| Record::parse(&bytes))
				.map(|record| {
					if record.occupied() {
						record.uuid
					} else {
						Uuid::nil()
					}
				});
			if found != Some(expected) {
				return false;
			}
		}
		if !self.same_file_as_path(&samples) {
			return false;
		}
		self.header = now;
		self.index(now.slot_count, len).is_some()
	}

	/// The indexed slots [`Self::current`] checks, with the uuid each was
	/// indexed with: the last, and the next in turn.
	fn samples(&mut self) -> Vec<(u64, Uuid)> {
		let count = self.keys.len();
		let Some(last) = count.checked_sub(1) else {
			return Vec::new();
		};
		let turn = self.cursor % count;
		self.cursor = self.cursor.wrapping_add(1);
		let mut slots = vec![last];
		if turn != last {
			slots.push(turn);
		}
		slots
			.into_iter()
			.filter_map(|slot| {
				let key = *self.keys.get(slot)?;
				Some((u64::try_from(slot).ok()?, key))
			})
			.collect()
	}

	/// Whether a new handle on the path reads what this one reads for the
	/// header and `samples`. The same file gives the same bytes, unless a
	/// write lands between the two reads, so a mismatch is read twice.
	fn same_file_as_path(&self, samples: &[(u64, Uuid)]) -> bool {
		let Ok(fresh) = File::open(&self.path) else {
			return false;
		};
		(0..2).any(|_| {
			let held = self.snapshot(&self.file, samples);
			held.is_some() && held == self.snapshot(&fresh, samples)
		})
	}

	fn snapshot(&self, file: &File, samples: &[(u64, Uuid)]) -> Option<Vec<u8>> {
		let (_, header) = read_header(file)?;
		let mut bytes = header.to_vec();
		for &(slot, _) in samples {
			bytes.extend_from_slice(&read_record(file, &self.header.geometry, slot)?);
		}
		Some(bytes)
	}

	/// The file's envelope and slot stride.
	#[cfg(test)]
	pub fn geometry(&self) -> Geometry {
		self.header.geometry
	}

	/// Read the pixels `chunk` bytes at a time, with a [`Step::Chunk`]
	/// between, so a test can act in the middle of a tile.
	#[cfg(test)]
	pub fn set_chunk(&mut self, chunk: usize) {
		self.chunk = chunk.max(1);
	}

	#[cfg(test)]
	pub fn record(&self, slot: u64) -> Option<RawRecord> {
		read_record(&self.file, &self.header.geometry, slot)
	}

	#[cfg(test)]
	pub fn header_bytes(&self) -> Option<[u8; HEADER_LEN]> {
		read_header(&self.file).map(|(_, bytes)| bytes)
	}
}

#[cfg(test)]
pub(crate) mod tests {
	use std::fs::OpenOptions;
	use std::io::{Seek, SeekFrom, Write};

	use sd_pvcache::Pvcache;

	use super::*;

	pub const EDGE: u32 = 16;

	pub fn frame(width: u32, height: u32) -> sd_pvcache::Frame {
		sd_pvcache::Frame {
			content_width: width,
			content_height: height,
			source_width: width * 3,
			source_height: height * 3,
		}
	}

	/// Pixels that differ byte to byte and by `seed`, so a mix of two writes
	/// shows.
	pub fn pixels(seed: u8, width: u32, height: u32) -> Vec<u8> {
		(0..width * height * 4)
			.map(|index| seed.wrapping_mul(31).wrapping_add(index as u8))
			.collect()
	}

	pub fn writer(path: &Path, capacity: u64) -> Pvcache {
		Pvcache::open_or_create_with_capacity(path, EDGE, EDGE, capacity).expect("writer")
	}

	/// Write `(uuid, seed)` tiles at version 1 into a writer.
	pub fn bake_all(cache: &mut Pvcache, tiles: &[(Uuid, u8)]) {
		for &(uuid, seed) in tiles {
			cache
				.write(uuid, 1, frame(EDGE, EDGE), &pixels(seed, EDGE, EDGE))
				.expect("write");
		}
		cache.flush().expect("flush");
	}

	/// Reinitialize the file the way the daemon does since SD-174: open a
	/// writer with another envelope, so it cannot adopt the file and renames
	/// a fresh one over the path. The old file is never written again, so a
	/// handle on it keeps its one initialization. The new envelope is twice
	/// [`EDGE`], which still holds every frame the tests bake.
	pub fn replacement(path: &Path, capacity: u64) -> Pvcache {
		Pvcache::open_or_create_with_capacity(path, EDGE * 2, EDGE * 2, capacity)
			.expect("replacement")
	}

	/// Reinitialize the file in place, as a daemon from before SD-174 does:
	/// `set_len(0)`, then the bytes of a fresh file at generation 0 written
	/// into the same inode. Then open a writer, which adopts it. The current
	/// writer never does this; it stands in for the older daemon only.
	pub fn reinit_in_place(path: &Path, capacity: u64) -> Pvcache {
		let fresh = {
			let dir = tempfile::tempdir().expect("tempdir");
			let blank = dir.path().join("blank.pvcache");
			drop(writer(&blank, capacity));
			std::fs::read(&blank).expect("read blank")
		};
		truncate(path, 0);
		poke(path, 0, &fresh);
		writer(path, capacity)
	}

	pub fn poke(path: &Path, offset: u64, bytes: &[u8]) {
		let mut file = OpenOptions::new().write(true).open(path).expect("open");
		file.seek(SeekFrom::Start(offset)).expect("seek");
		file.write_all(bytes).expect("write");
	}

	pub fn truncate(path: &Path, len: u64) {
		OpenOptions::new()
			.write(true)
			.open(path)
			.expect("open")
			.set_len(len)
			.expect("set_len");
	}

	pub fn none(_: Step) {}

	fn fresh(read: TileRead) -> (u32, u32, Vec<u8>) {
		match read {
			TileRead::Fresh {
				width,
				height,
				pixels,
			} => (width, height, pixels),
			other => panic!("not fresh: {other:?}"),
		}
	}

	fn miss(read: TileRead) -> Miss {
		match read {
			TileRead::Miss(miss) => miss,
			other => panic!("not a miss: {other:?}"),
		}
	}

	fn uuid(index: u128) -> Uuid {
		Uuid::from_u128(index + 1)
	}

	/// Format compatibility: tiles written by the real `sd_pvcache` writer,
	/// of several extents and across a growth, read back byte for byte.
	#[test]
	fn tiles_the_real_writer_wrote_read_back_exactly() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		let extents = [(16, 16), (16, 9), (3, 16), (1, 1), (15, 2)];
		let mut cache = writer(&path, 2);
		for (index, &(width, height)) in extents.iter().enumerate() {
			let seed = index as u8 + 1;
			cache
				.write(
					uuid(index as u128),
					7,
					frame(width, height),
					&pixels(seed, width, height),
				)
				.unwrap();
		}
		cache.flush().unwrap();
		assert!(cache.capacity() >= 8, "the writer grew the file");

		let mut file = CacheFile::open(&path).expect("open");
		assert_eq!(file.geometry().tile_width, EDGE);
		for (index, &(width, height)) in extents.iter().enumerate() {
			let read = fresh(file.read(uuid(index as u128), 7, &mut none));
			assert_eq!(
				read,
				(width, height, pixels(index as u8 + 1, width, height))
			);
		}
		assert!(matches!(file.read(uuid(0), 8, &mut none), TileRead::Stale));
		assert!(matches!(
			file.read(uuid(99), 7, &mut none),
			TileRead::Absent
		));

		// A rewrite of an existing tile reads as the new one.
		cache
			.write(uuid(1), 8, frame(4, 4), &pixels(50, 4, 4))
			.unwrap();
		assert_eq!(
			fresh(file.read(uuid(1), 8, &mut none)),
			(4, 4, pixels(50, 4, 4))
		);
	}

	/// Tiles published after the handle opened are indexed by the next
	/// check, and a growth, which bumps the generation, asks for a reopen.
	#[test]
	fn new_tiles_are_indexed_and_a_growth_asks_for_a_reopen() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		let mut cache = writer(&path, 4);
		bake_all(&mut cache, &[(uuid(0), 1)]);
		let mut file = CacheFile::open(&path).unwrap();
		bake_all(&mut cache, &[(uuid(1), 2)]);
		assert!(matches!(file.read(uuid(1), 1, &mut none), TileRead::Absent));
		assert!(file.current());
		assert_eq!(
			fresh(file.read(uuid(1), 1, &mut none)).2,
			pixels(2, EDGE, EDGE)
		);

		bake_all(&mut cache, &[(uuid(2), 3), (uuid(3), 4), (uuid(4), 5)]);
		assert!(!file.current(), "the generation moved");
		let mut file = CacheFile::open(&path).unwrap();
		assert_eq!(
			fresh(file.read(uuid(4), 1, &mut none)).2,
			pixels(5, EDGE, EDGE)
		);
	}

	/// Truncated to 0 between the record read and the pixel read: a miss,
	/// and the next check lets the handle go.
	#[test]
	fn truncated_to_zero_between_the_record_and_the_bytes_is_a_miss() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		bake_all(&mut writer(&path, 4), &[(uuid(0), 1)]);
		let mut file = CacheFile::open(&path).unwrap();

		let read = file.read(uuid(0), 1, &mut |step| {
			if step == Step::Record {
				truncate(&path, 0);
			}
		});
		assert_eq!(miss(read), Miss::Short);
		assert!(!file.current());
		assert!(
			CacheFile::open(&path).is_none(),
			"an empty file is no cache"
		);
	}

	/// Shrunk below a tile's range, mid-read or before it: a miss.
	#[test]
	fn shrunk_below_a_tiles_range_is_a_miss() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		bake_all(&mut writer(&path, 4), &[(uuid(0), 1), (uuid(1), 2)]);
		let mut file = CacheFile::open(&path).unwrap();
		let geometry = file.geometry();
		let into_slot_1 = geometry.slot_offset(1).unwrap() + SLOT_HEADER_LEN + 100;

		let read = file.read(uuid(1), 1, &mut |step| {
			if step == Step::Record {
				truncate(&path, into_slot_1);
			}
		});
		assert_eq!(miss(read), Miss::Short);

		// Before any read: the record itself is past the end.
		let other = dir.path().join("other.pvcache");
		bake_all(&mut writer(&other, 4), &[(uuid(0), 1), (uuid(1), 2)]);
		let mut file = CacheFile::open(&other).unwrap();
		truncate(&other, geometry.slot_offset(1).unwrap() + 10);
		assert_eq!(miss(file.read(uuid(1), 1, &mut none)), Miss::Short);
		assert_eq!(
			fresh(file.read(uuid(0), 1, &mut none)).2,
			pixels(1, EDGE, EDGE),
			"slot 0 is still whole"
		);
		assert!(!file.current());
	}

	/// The ABA case: the same slot rewritten with the same uuid, version and
	/// extent while its pixels are read. The read would mix two writes; the
	/// record's fields other than the sequence word are equal before and
	/// after, so only the word, which moved by 2, shows it.
	#[test]
	fn a_same_slot_rewrite_during_the_pixel_read_is_a_miss_not_torn() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		let mut cache = writer(&path, 4);
		bake_all(&mut cache, &[(uuid(0), 1)]);
		let mut file = CacheFile::open(&path).unwrap();
		file.set_chunk(256);
		let before = Record::parse(&file.record(0).unwrap()).unwrap();

		let mut chunks = 0;
		let read = file.read(uuid(0), 1, &mut |step| {
			if step == Step::Chunk {
				chunks += 1;
				if chunks == 1 {
					bake_all(&mut cache, &[(uuid(0), 2)]);
				}
			}
		});
		assert_eq!(miss(read), Miss::Rewritten);
		let after = Record::parse(&file.record(0).unwrap()).unwrap();
		assert_eq!(after.seq, before.seq + 2, "each write moves the word by 2");
		assert_eq!(
			Record { seq: 0, ..after },
			Record { seq: 0, ..before },
			"uuid, version and extent alone cannot tell the rewrite"
		);
		assert_eq!(
			fresh(file.read(uuid(0), 1, &mut none)).2,
			pixels(2, EDGE, EDGE),
			"the next read serves the new tile whole"
		);
	}

	/// The slot rewritten between the last pixel read and the record re-read.
	#[test]
	fn a_rewrite_between_the_bytes_and_the_re_read_is_a_miss() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		let mut cache = writer(&path, 4);
		bake_all(&mut cache, &[(uuid(0), 1)]);
		let mut file = CacheFile::open(&path).unwrap();

		let read = file.read(uuid(0), 1, &mut |step| {
			if step == Step::Bytes {
				bake_all(&mut cache, &[(uuid(0), 2)]);
			}
		});
		assert_eq!(miss(read), Miss::Rewritten);
	}

	/// An odd sequence word is a write in flight: a miss until it settles.
	#[test]
	fn a_write_in_flight_is_a_miss() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		bake_all(&mut writer(&path, 4), &[(uuid(0), 1)]);
		let mut file = CacheFile::open(&path).unwrap();
		let seq_at = file.geometry().slot_offset(0).unwrap();
		poke(&path, seq_at, &3u32.to_le_bytes());
		assert_eq!(miss(file.read(uuid(0), 1, &mut none)), Miss::Busy);
		poke(&path, seq_at, &4u32.to_le_bytes());
		assert_eq!(
			fresh(file.read(uuid(0), 1, &mut none)).2,
			pixels(1, EDGE, EDGE)
		);
	}

	/// SD-174: a read whose record and pixel reads straddle a reinit by
	/// replacement, and a rewrite of the same uuid at the same slot, version
	/// and sequence word in the new file. The new file's record is byte for
	/// byte the old one's, so nothing in the record tells them apart; the
	/// handle still serves the old tile whole or misses, never a byte of the
	/// new one, because the writer never touches the old file again. Once
	/// the pass notices, the reopened handle serves the new tile. No
	/// timestamp decides the outcome, so this runs on every platform.
	#[test]
	fn a_read_spanning_a_replacement_reinit_keeps_the_old_init_or_misses() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		bake_all(&mut writer(&path, 4), &[(uuid(0), 1)]);
		let mut file = CacheFile::open(&path).unwrap();
		file.set_chunk(256);
		let record = file.record(0).unwrap();
		let old = pixels(1, EDGE, EDGE);

		let mut chunks = 0;
		let mut daemon: Option<Pvcache> = None;
		let read = file.read(uuid(0), 1, &mut |step| {
			if step == Step::Chunk {
				chunks += 1;
				if chunks == 1 {
					let cache = daemon.insert(replacement(&path, 4));
					bake_all(cache, &[(uuid(0), 2)]);
				}
			}
		});
		assert!(chunks > 1, "the replacement landed mid pixel read");
		let fresh_record = CacheFile::open(&path).unwrap().record(0).unwrap();
		assert_eq!(
			fresh_record, record,
			"the new file's record matches the old one byte for byte"
		);
		// The rename may move the old inode's change time (its link count
		// drops), which is a miss; otherwise the old tile, whole.
		match read {
			TileRead::Fresh { pixels, .. } => assert_eq!(pixels, old, "old init only"),
			TileRead::Miss(miss) => assert_eq!(miss, Miss::FileChanged),
			other => panic!("neither the old tile nor a miss: {other:?}"),
		}
		assert_eq!(
			fresh(file.read(uuid(0), 1, &mut none)).2,
			old,
			"the old handle keeps serving the old file whole"
		);

		assert!(!file.current(), "the path names the new file");
		let mut file = CacheFile::open(&path).unwrap();
		assert_eq!(file.geometry().tile_width, EDGE * 2);
		assert_eq!(
			fresh(file.read(uuid(0), 1, &mut none)).2,
			pixels(2, EDGE, EDGE)
		);
	}

	/// The ABA case the sequence word cannot catch, against a daemon from
	/// before SD-174 that still reinitializes in place: every word restarts,
	/// so pixels read from the zeroed file sit between two records that are
	/// byte for byte equal, and the header is equal too. Only the file's
	/// change time shows it. macOS only, because it rests on the
	/// filesystem's timestamps, which are fine-grained there and need not be
	/// elsewhere. See the module docs.
	#[cfg(target_os = "macos")]
	#[test]
	fn an_older_daemons_reinit_in_place_mid_read_is_caught_by_the_change_time() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		bake_all(&mut writer(&path, 4), &[(uuid(0), 1)]);
		let mut file = CacheFile::open(&path).unwrap();
		file.set_chunk(256);
		let record = file.record(0).unwrap();
		let header = file.header_bytes().unwrap();

		let mut chunks = 0;
		let mut again: Option<Pvcache> = None;
		let read = file.read(uuid(0), 1, &mut |step| match step {
			Step::Chunk => {
				chunks += 1;
				if chunks == 1 {
					again = Some(reinit_in_place(&path, 4));
				}
			}
			Step::Bytes => {
				let cache = again.as_mut().expect("reinitialized");
				bake_all(cache, &[(uuid(0), 2)]);
			}
			Step::Record => {}
		});
		assert_eq!(miss(read), Miss::FileChanged);
		assert_eq!(file.record(0).unwrap(), record, "the records match");
		assert_eq!(file.header_bytes().unwrap(), header, "the headers match");
	}

	/// Bytes that are not a cache, or a cache cut short at any length, open
	/// as nothing or read as misses; nothing panics.
	#[test]
	fn cut_or_garbled_files_never_panic() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		bake_all(&mut writer(&path, 2), &[(uuid(0), 1), (uuid(1), 2)]);
		let whole = std::fs::read(&path).unwrap();
		let cut = dir.path().join("cut.pvcache");
		for len in (0..whole.len()).step_by(61) {
			std::fs::write(&cut, &whole[..len]).unwrap();
			assert!(CacheFile::open(&cut).is_none(), "cut at {len}");
		}
		// A cheap generator, so the bytes are the same on every run.
		let mut state = 0x9e37_79b9_7f4a_7c15u64;
		for _ in 0..300 {
			let mut garbled = whole.clone();
			for _ in 0..8 {
				state ^= state << 13;
				state ^= state >> 7;
				state ^= state << 17;
				// The header and both records' headers.
				let spots = [0usize, 4096, 4096 + 1088];
				let base = spots[(state % 3) as usize];
				let at = base + (state >> 8) as usize % 64;
				garbled[at] = (state >> 32) as u8;
			}
			std::fs::write(&cut, &garbled).unwrap();
			if let Some(mut file) = CacheFile::open(&cut) {
				for index in 0..2 {
					let _ = file.read(uuid(index), 1, &mut none);
				}
				let _ = file.current();
			}
		}
	}

	// Windows tests. They assert only what the platform guarantees. Windows
	// timestamps are coarse and may be tunneled, so no test here uses a
	// timestamp, or the creation time key, to prove an outcome; each reaches
	// its result through the record, index or length checks, and none claims
	// that reinit ABA or tunneling is closed. Step hooks only, no sleeps.

	/// The key and stamp of one file agree between a handle and its path, and
	/// the stamp moves with the length, which is the part of it Windows
	/// guarantees.
	#[cfg(windows)]
	#[test]
	fn windows_key_agrees_for_handle_and_path_and_stamp_follows_length() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		bake_all(&mut writer(&path, 4), &[(uuid(0), 1)]);
		let file = File::open(&path).unwrap();
		let held = FileKey::of(&file.metadata().unwrap());
		let named = FileKey::of(&std::fs::metadata(&path).unwrap());
		assert_eq!(held, named);

		let before = stamp(&file).unwrap();
		let len = file.metadata().unwrap().len();
		truncate(&path, len + 4096);
		let after = stamp(&file).unwrap();
		assert_ne!(before, after);
		assert_eq!(after.len, len + 4096);
	}

	/// A file replaced by rename is caught and reopened. The new file holds
	/// other uuids, so the sampled-record check fires whatever the creation
	/// times say.
	#[cfg(windows)]
	#[test]
	fn windows_a_file_replaced_by_rename_is_reopened() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		bake_all(&mut writer(&path, 4), &[(uuid(0), 1), (uuid(1), 2)]);
		let mut file = CacheFile::open(&path).unwrap();
		assert!(file.current());

		let next = dir.path().join("next.pvcache");
		bake_all(&mut writer(&next, 4), &[(uuid(10), 3), (uuid(11), 4)]);
		std::fs::rename(&next, &path).unwrap();

		assert!(!file.current());
		let mut file = CacheFile::open(&path).unwrap();
		assert!(matches!(file.read(uuid(0), 1, &mut none), TileRead::Absent));
		assert_eq!(
			fresh(file.read(uuid(11), 1, &mut none)).2,
			pixels(4, EDGE, EDGE)
		);
	}

	/// A same-generation reinit in place, by a daemon from before SD-174, is
	/// caught by the record check, and the reopened index serves the new
	/// tiles.
	#[cfg(windows)]
	#[test]
	fn windows_a_same_generation_reinit_in_place_is_reindexed() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		bake_all(&mut writer(&path, 4), &[(uuid(0), 1), (uuid(1), 2)]);
		let mut file = CacheFile::open(&path).unwrap();
		assert!(file.current());

		bake_all(
			&mut reinit_in_place(&path, 4),
			&[(uuid(20), 5), (uuid(21), 6)],
		);

		assert!(!file.current());
		let mut file = CacheFile::open(&path).unwrap();
		assert_eq!(
			fresh(file.read(uuid(20), 1, &mut none)).2,
			pixels(5, EDGE, EDGE)
		);
		assert!(matches!(file.read(uuid(1), 1, &mut none), TileRead::Absent));
	}

	/// A read that sees a changed stamp is a miss. The length grows after the
	/// pixels are read, with every record unchanged, so only the stamp shows
	/// it.
	#[cfg(windows)]
	#[test]
	fn windows_a_read_that_sees_a_changed_stamp_is_a_miss() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		bake_all(&mut writer(&path, 4), &[(uuid(0), 1)]);
		let mut file = CacheFile::open(&path).unwrap();
		let len = std::fs::metadata(&path).unwrap().len();

		let read = file.read(uuid(0), 1, &mut |step| {
			if step == Step::Bytes {
				truncate(&path, len + 4096);
			}
		});
		assert_eq!(miss(read), Miss::FileChanged);
	}
}
