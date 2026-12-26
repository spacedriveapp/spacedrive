//! The pvcache on-disk format, decoded from bytes this process read by
//! position. `sd-pvcache` keeps its `layout` module private, so this mirrors
//! it: each constant and rule below cites the line of
//! `crates/pvcache/src/layout.rs` (main 26c171d9) it copies. The tests in
//! `cachefile` write with the real `sd_pvcache::Pvcache` and read back through
//! here, so a format change on that side fails them.
//!
//! Nothing here trusts the bytes. Every field is taken with `get(..)`, every
//! offset with checked arithmetic, and anything out of range is `None`.

use uuid::Uuid;

/// layout.rs:11-13.
const MAGIC: [u8; 8] = *b"SDPVCACH";
const FORMAT_VERSION: u32 = 2;
const PIXEL_FORMAT_BGRA8: u32 = 0;

/// Bytes before slot 0's record (layout.rs:18).
const HEADER_RESERVED: u64 = 4096;
/// A slot record's header, which its pixels follow (layout.rs:21).
pub const SLOT_HEADER_LEN: u64 = 64;
/// layout.rs:25, 27 and 28.
const SLOT_ALIGN: u64 = 64;
const BYTES_PER_PIXEL: u64 = 4;
const MAX_TILE_DIM: u32 = 8192;

// Header fields (layout.rs:33-41).
const OFF_MAGIC: usize = 0;
const OFF_FORMAT_VERSION: usize = 8;
const OFF_PIXEL_FORMAT: usize = 12;
const OFF_TILE_WIDTH: usize = 16;
const OFF_TILE_HEIGHT: usize = 20;
const OFF_SLOT_STRIDE: usize = 24;
const OFF_CAPACITY: usize = 32;
const OFF_SLOT_COUNT: usize = 40;
const OFF_GENERATION: usize = 48;
/// The header bytes that hold fields, through `generation`.
pub const HEADER_LEN: usize = 56;

// Slot record fields, from the record's start (layout.rs:44-51). The source
// dimensions at 36 and 40 are not read here.
const SLOT_OFF_SEQ: usize = 0;
const SLOT_OFF_FLAGS: usize = 4;
const SLOT_OFF_VERSION: usize = 8;
const SLOT_OFF_UUID: usize = 16;
const SLOT_OFF_CONTENT_W: usize = 32;
const SLOT_OFF_CONTENT_H: usize = 34;
/// layout.rs:53.
const FLAG_OCCUPIED: u32 = 1;

/// A slot record's header exactly as read, so a re-read compares every byte.
pub type RawRecord = [u8; SLOT_HEADER_LEN as usize];

/// A file's envelope and the slot stride it implies. Fixed per file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
	pub tile_width: u32,
	pub tile_height: u32,
	pub slot_stride: u64,
}

impl Geometry {
	/// layout.rs:68-86: the stride is the record header plus a full envelope
	/// of pixels, rounded up to 64 bytes.
	pub fn new(tile_width: u32, tile_height: u32) -> Option<Self> {
		if tile_width == 0
			|| tile_height == 0
			|| tile_width > MAX_TILE_DIM
			|| tile_height > MAX_TILE_DIM
		{
			return None;
		}
		let tile_len = u64::from(tile_width)
			.checked_mul(u64::from(tile_height))?
			.checked_mul(BYTES_PER_PIXEL)?;
		let slot_stride = SLOT_HEADER_LEN
			.checked_add(tile_len)?
			.div_ceil(SLOT_ALIGN)
			.checked_mul(SLOT_ALIGN)?;
		Some(Geometry {
			tile_width,
			tile_height,
			slot_stride,
		})
	}

	/// Where `slot`'s record starts (layout.rs:92-94).
	pub fn slot_offset(&self, slot: u64) -> Option<u64> {
		slot.checked_mul(self.slot_stride)?
			.checked_add(HEADER_RESERVED)
	}

	/// The file length a capacity implies (layout.rs:96-98).
	pub fn file_len(&self, capacity: u64) -> Option<u64> {
		self.slot_offset(capacity)
	}

	/// Whether an extent fits the envelope (layout.rs:101-106).
	pub fn holds(&self, width: u32, height: u32) -> bool {
		width > 0 && height > 0 && width <= self.tile_width && height <= self.tile_height
	}
}

/// The header's fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
	pub geometry: Geometry,
	pub capacity: u64,
	pub slot_count: u64,
	pub generation: u64,
}

impl Header {
	/// Whether `now`, read later from the same handle, can still be the file
	/// this header was read from. Over a file's life the geometry is fixed and
	/// generation, capacity and slot count only grow
	/// (crates/pvcache/src/writer.rs, `write` and `grow`). Only a
	/// reinitialization resets them: since SD-174 the writer does that in a
	/// new file renamed over the path, so a handle never sees it; a daemon
	/// from before SD-174 does it in place.
	pub fn followed_by(&self, now: &Header) -> bool {
		now.geometry == self.geometry
			&& now.generation >= self.generation
			&& now.capacity >= self.capacity
			&& now.slot_count >= self.slot_count
	}
}

/// Decode a header, validating it as layout.rs:135-170 does. The file length
/// check there (layout.rs:161) is the caller's, since only it knows the
/// file's length.
pub fn parse_header(bytes: &[u8]) -> Option<Header> {
	if bytes.get(OFF_MAGIC..OFF_MAGIC + MAGIC.len())? != MAGIC.as_slice() {
		return None;
	}
	if u32_at(bytes, OFF_FORMAT_VERSION)? != FORMAT_VERSION
		|| u32_at(bytes, OFF_PIXEL_FORMAT)? != PIXEL_FORMAT_BGRA8
	{
		return None;
	}
	let geometry = Geometry::new(
		u32_at(bytes, OFF_TILE_WIDTH)?,
		u32_at(bytes, OFF_TILE_HEIGHT)?,
	)?;
	if u64_at(bytes, OFF_SLOT_STRIDE)? != geometry.slot_stride {
		return None;
	}
	let capacity = u64_at(bytes, OFF_CAPACITY)?;
	let slot_count = u64_at(bytes, OFF_SLOT_COUNT)?;
	let generation = u64_at(bytes, OFF_GENERATION)?;
	if capacity == 0 || slot_count > capacity {
		return None;
	}
	Some(Header {
		geometry,
		capacity,
		slot_count,
		generation,
	})
}

/// The fields of a slot record header that a read needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
	/// The seqlock word: odd while a write is in flight, and 2 more after
	/// each write of the slot (crates/pvcache/src/layout.rs, `write_slot`).
	pub seq: u32,
	pub flags: u32,
	pub version: u64,
	pub uuid: Uuid,
	pub content_width: u32,
	pub content_height: u32,
}

impl Record {
	/// layout.rs:220-243 reads the same fields. The extent is a `u16` on disk
	/// (crates/pvcache/src/layout.rs, `write_slot`).
	pub fn parse(bytes: &[u8]) -> Option<Self> {
		let uuid: [u8; 16] = bytes
			.get(SLOT_OFF_UUID..SLOT_OFF_UUID + 16)?
			.try_into()
			.ok()?;
		Some(Record {
			seq: u32_at(bytes, SLOT_OFF_SEQ)?,
			flags: u32_at(bytes, SLOT_OFF_FLAGS)?,
			version: u64_at(bytes, SLOT_OFF_VERSION)?,
			uuid: Uuid::from_bytes(uuid),
			content_width: u32::from(u16_at(bytes, SLOT_OFF_CONTENT_W)?),
			content_height: u32::from(u16_at(bytes, SLOT_OFF_CONTENT_H)?),
		})
	}

	/// No write of the slot is in flight (layout.rs:216).
	pub fn settled(&self) -> bool {
		self.seq & 1 == 0
	}

	/// layout.rs:235.
	pub fn occupied(&self) -> bool {
		self.flags & FLAG_OCCUPIED != 0
	}

	/// Bytes of the stored extent's pixels, packed tight
	/// (crates/pvcache/src/lib.rs:97-100).
	pub fn pixels_len(&self) -> Option<u64> {
		u64::from(self.content_width)
			.checked_mul(u64::from(self.content_height))?
			.checked_mul(BYTES_PER_PIXEL)
	}
}

fn field<const N: usize>(bytes: &[u8], offset: usize) -> Option<[u8; N]> {
	bytes.get(offset..offset.checked_add(N)?)?.try_into().ok()
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
	field(bytes, offset).map(u16::from_le_bytes)
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
	field(bytes, offset).map(u32::from_le_bytes)
}

fn u64_at(bytes: &[u8], offset: usize) -> Option<u64> {
	field(bytes, offset).map(u64::from_le_bytes)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_stride_is_aligned_and_fits_a_record_and_a_full_tile() {
		let geometry = Geometry::new(128, 128).unwrap();
		assert_eq!(geometry.slot_stride % SLOT_ALIGN, 0);
		assert!(geometry.slot_stride >= SLOT_HEADER_LEN + 128 * 128 * 4);
		let odd = Geometry::new(3, 3).unwrap();
		assert_eq!(odd.slot_stride, 128);
		assert!(Geometry::new(0, 128).is_none());
		assert!(Geometry::new(128, 0).is_none());
		assert!(Geometry::new(MAX_TILE_DIM + 1, 128).is_none());
	}

	#[test]
	fn short_or_foreign_bytes_are_no_header_and_no_record() {
		assert!(parse_header(&[]).is_none());
		assert!(parse_header(&[0; HEADER_LEN]).is_none());
		let mut bytes = [0u8; HEADER_LEN];
		bytes[..8].copy_from_slice(&MAGIC);
		bytes[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
		// A zero envelope is not a geometry.
		assert!(parse_header(&bytes).is_none());
		assert!(parse_header(&bytes[..20]).is_none());
		// The extent ends at byte 36; anything shorter is no record.
		assert!(Record::parse(&[0; 35]).is_none());
		assert!(Record::parse(&[0; 36]).is_some());
		let empty = Record::parse(&[0; 64]).unwrap();
		assert!(empty.settled() && !empty.occupied());
	}

	#[test]
	fn offsets_past_u64_are_none_not_a_wrap() {
		let geometry = Geometry::new(8192, 8192).unwrap();
		assert!(geometry.slot_offset(u64::MAX / 2).is_none());
		assert!(geometry.file_len(u64::MAX).is_none());
	}
}
