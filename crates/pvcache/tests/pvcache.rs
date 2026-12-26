use std::{
	fs::OpenOptions,
	io::{Seek, SeekFrom, Write},
	path::PathBuf,
	sync::{
		atomic::{AtomicBool, Ordering},
		Arc,
	},
	thread,
};

use sd_pvcache::{Error, FileIdentity, Frame, Pvcache, PvcacheReader, TileState};
use tempfile::TempDir;
use uuid::Uuid;

const TILE_W: u32 = 64;
const TILE_H: u32 = 64;
const TILE_LEN: usize = (TILE_W * TILE_H * 4) as usize;

/// A frame filling the whole envelope, which is what most of these tests store.
const FULL: Frame = Frame {
	content_width: TILE_W,
	content_height: TILE_H,
	source_width: TILE_W,
	source_height: TILE_H,
};

fn cache_path() -> (TempDir, PathBuf) {
	let dir = tempfile::tempdir().expect("tempdir");
	let path = dir.path().join("thumbs.pvcache");
	(dir, path)
}

fn tile(byte: u8) -> Vec<u8> {
	vec![byte; TILE_LEN]
}

fn assert_uniform(buf: &[u8], byte: u8, context: &str) {
	assert!(
		buf.iter().all(|b| *b == byte),
		"torn or wrong tile ({context}): expected uniform {byte:#04x}"
	);
}

#[test]
fn roundtrip_write_read() {
	let (_dir, path) = cache_path();
	let mut cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("open");
	assert_eq!(cache.tile_len(), TILE_LEN);

	let entries: Vec<(Uuid, u8)> = (0..8u8).map(|i| (Uuid::now_v7(), 0x10 + i)).collect();
	for (uuid, byte) in &entries {
		cache
			.write(*uuid, u64::from(*byte), FULL, &tile(*byte))
			.expect("write");
	}
	assert_eq!(cache.len(), entries.len());

	let mut buf = vec![0u8; TILE_LEN];
	for (uuid, byte) in &entries {
		let state = cache.get(*uuid, u64::from(*byte), &mut buf).expect("get");
		assert_eq!(state, TileState::Fresh { frame: FULL });
		assert_uniform(&buf, *byte, "roundtrip");
	}

	assert_eq!(
		cache.get(Uuid::now_v7(), 0, &mut buf).expect("get"),
		TileState::Absent
	);
}

#[test]
fn reopen_persists_slot_index() {
	let (_dir, path) = cache_path();
	let entries: Vec<(Uuid, u8)> = (0..5u8).map(|i| (Uuid::now_v7(), 0xA0 + i)).collect();

	{
		let mut cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("open");
		for (uuid, byte) in &entries {
			cache
				.write(*uuid, u64::from(*byte), FULL, &tile(*byte))
				.expect("write");
		}
	}

	let cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("reopen");
	assert_eq!(cache.len(), entries.len());
	let mut buf = vec![0u8; TILE_LEN];
	for (uuid, byte) in &entries {
		assert_eq!(
			cache.get(*uuid, u64::from(*byte), &mut buf).expect("get"),
			TileState::Fresh { frame: FULL }
		);
		assert_uniform(&buf, *byte, "reopen");
	}
}

#[test]
fn growth_across_doubling_preserves_earlier_slots() {
	let (_dir, path) = cache_path();
	let mut cache = Pvcache::open_or_create_with_capacity(&path, TILE_W, TILE_H, 2).expect("open");
	assert_eq!(cache.capacity(), 2);

	let entries: Vec<(Uuid, u8)> = (0..33u8).map(|i| (Uuid::now_v7(), i)).collect();
	for (uuid, byte) in &entries {
		cache
			.write(*uuid, u64::from(*byte), FULL, &tile(*byte))
			.expect("write");
	}
	assert!(cache.capacity() >= 33, "capacity doubled past demand");
	assert_eq!(cache.len(), 33);

	let mut buf = vec![0u8; TILE_LEN];
	for (uuid, byte) in &entries {
		assert_eq!(
			cache.get(*uuid, u64::from(*byte), &mut buf).expect("get"),
			TileState::Fresh { frame: FULL }
		);
		assert_uniform(&buf, *byte, "growth");
	}

	// The grown file reopens with everything intact.
	drop(cache);
	let cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("reopen");
	assert_eq!(cache.len(), 33);
	for (uuid, byte) in &entries {
		assert_eq!(
			cache.get(*uuid, u64::from(*byte), &mut buf).expect("get"),
			TileState::Fresh { frame: FULL }
		);
		assert_uniform(&buf, *byte, "growth reopen");
	}
}

#[test]
fn version_staleness_detection() {
	let (_dir, path) = cache_path();
	let mut cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("open");
	let uuid = Uuid::now_v7();

	cache.write(uuid, 10, FULL, &tile(0x11)).expect("write v10");
	assert_eq!(cache.lookup(uuid, 10), TileState::Fresh { frame: FULL });
	assert_eq!(
		cache.lookup(uuid, 11),
		TileState::Stale {
			version: 10,
			frame: FULL
		}
	);

	// A stale hit still hands back the old pixels for display while rebaking.
	let mut buf = vec![0u8; TILE_LEN];
	assert_eq!(
		cache.get(uuid, 11, &mut buf).expect("get"),
		TileState::Stale {
			version: 10,
			frame: FULL
		}
	);
	assert_uniform(&buf, 0x11, "stale pixels");

	// Rebaking in place flips the slot back to fresh at the new version.
	cache
		.write(uuid, 11, FULL, &tile(0x22))
		.expect("rebake v11");
	assert_eq!(
		cache.get(uuid, 11, &mut buf).expect("get"),
		TileState::Fresh { frame: FULL }
	);
	assert_uniform(&buf, 0x22, "rebaked pixels");
	assert_eq!(
		cache.lookup(uuid, 10),
		TileState::Stale {
			version: 11,
			frame: FULL
		}
	);
}

#[test]
fn reader_discovers_entries_written_after_open() {
	let (_dir, path) = cache_path();
	let mut cache = Pvcache::open_or_create_with_capacity(&path, TILE_W, TILE_H, 1).expect("open");
	let first = Uuid::now_v7();
	cache.write(first, 1, FULL, &tile(0x01)).expect("write");

	let mut reader = PvcacheReader::open(&path).expect("reader open");
	let mut buf = vec![0u8; TILE_LEN];
	assert_eq!(
		reader.get(first, 1, &mut buf).expect("get"),
		TileState::Fresh { frame: FULL }
	);

	// Entries written after the reader opened, across several capacity
	// doublings, are discovered via the shared header.
	let later: Vec<(Uuid, u8)> = (0..10u8).map(|i| (Uuid::now_v7(), 0x30 + i)).collect();
	for (uuid, byte) in &later {
		cache
			.write(*uuid, u64::from(*byte), FULL, &tile(*byte))
			.expect("write");
	}
	assert!(cache.capacity() >= 11);

	for (uuid, byte) in &later {
		assert_eq!(
			reader.get(*uuid, u64::from(*byte), &mut buf).expect("get"),
			TileState::Fresh { frame: FULL }
		);
		assert_uniform(&buf, *byte, "reader discovery");
	}
	assert_eq!(
		reader.get(first, 1, &mut buf).expect("get"),
		TileState::Fresh { frame: FULL }
	);
	assert_uniform(&buf, 0x01, "reader old slot after remap");
}

#[test]
fn concurrent_overwrite_has_no_torn_reads() {
	let (_dir, path) = cache_path();
	let target = Uuid::now_v7();
	let extras: Arc<Vec<Uuid>> = Arc::new((0..256).map(|_| Uuid::now_v7()).collect());

	let mut cache = Pvcache::open_or_create_with_capacity(&path, TILE_W, TILE_H, 4).expect("open");
	cache.write(target, 0, FULL, &tile(0)).expect("seed");

	let done = Arc::new(AtomicBool::new(false));
	const ITERATIONS: u64 = 3000;
	const EXTRA_VERSION: u64 = 7;

	let writer = {
		let done = Arc::clone(&done);
		let extras = Arc::clone(&extras);
		thread::spawn(move || {
			for version in 1..=ITERATIONS {
				let byte = (version % 251) as u8;
				cache
					.write(target, version, FULL, &tile(byte))
					.expect("overwrite");
				// Interleave inserts so growth (and reader remaps) happen
				// while the target slot is under sustained rewrite.
				if version % 16 == 0 {
					let extra = extras[(version / 16 - 1) as usize % extras.len()];
					cache
						.write(extra, EXTRA_VERSION, FULL, &tile(0xEE))
						.expect("insert");
				}
			}
			done.store(true, Ordering::Release);
			cache
		})
	};

	let reader = {
		let done = Arc::clone(&done);
		let extras = Arc::clone(&extras);
		let path = path.clone();
		thread::spawn(move || {
			let mut reader = PvcacheReader::open(&path).expect("reader open");
			let mut buf = vec![0u8; TILE_LEN];
			let mut consistent_reads = 0u64;
			let mut i = 0usize;
			while !done.load(Ordering::Acquire) {
				// The expected version is deliberately behind the writer, so
				// hits report Stale with the version the pixels were baked
				// at — which must match the pixel pattern exactly.
				match reader.get(target, 0, &mut buf).expect("read") {
					TileState::Fresh { .. } => {
						assert_uniform(&buf, 0, "target v0");
						consistent_reads += 1;
					}
					TileState::Stale { version, .. } => {
						assert_uniform(&buf, (version % 251) as u8, "target under overwrite");
						consistent_reads += 1;
					}
					TileState::Absent => {}
				}
				let extra = extras[i % extras.len()];
				i += 1;
				match reader.get(extra, EXTRA_VERSION, &mut buf).expect("read") {
					TileState::Fresh { .. } => assert_uniform(&buf, 0xEE, "extra insert"),
					TileState::Stale { version, .. } => {
						panic!("extra entry reported unexpected version {version}")
					}
					TileState::Absent => {}
				}
			}
			consistent_reads
		})
	};

	let cache = writer.join().expect("writer thread");
	let consistent_reads = reader.join().expect("reader thread");
	assert!(
		consistent_reads > 0,
		"reader never observed a consistent tile"
	);
	assert!(cache.capacity() > 4, "growth occurred during the run");

	// Settled state: a fresh reader sees the final version everywhere.
	let mut reader = PvcacheReader::open(&path).expect("reader reopen");
	let mut buf = vec![0u8; TILE_LEN];
	assert_eq!(
		reader.get(target, ITERATIONS, &mut buf).expect("read"),
		TileState::Fresh { frame: FULL }
	);
	assert_uniform(&buf, (ITERATIONS % 251) as u8, "final target");
	for extra in extras.iter().take((ITERATIONS / 16) as usize) {
		assert_eq!(
			reader.get(*extra, EXTRA_VERSION, &mut buf).expect("read"),
			TileState::Fresh { frame: FULL }
		);
		assert_uniform(&buf, 0xEE, "final extra");
	}
}

#[test]
fn truncated_file_is_treated_as_absent() {
	let (_dir, path) = cache_path();
	{
		let mut cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("open");
		cache
			.write(Uuid::now_v7(), 1, FULL, &tile(0x55))
			.expect("write");
	}
	OpenOptions::new()
		.write(true)
		.open(&path)
		.expect("open raw")
		.set_len(100)
		.expect("truncate");

	assert!(matches!(
		PvcacheReader::open(&path),
		Err(Error::Incompatible)
	));

	let cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("recreate");
	assert!(cache.is_empty());
}

#[test]
fn bad_magic_is_treated_as_absent() {
	let (_dir, path) = cache_path();
	let uuid = Uuid::now_v7();
	{
		let mut cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("open");
		cache.write(uuid, 1, FULL, &tile(0x55)).expect("write");
	}
	let mut file = OpenOptions::new()
		.write(true)
		.open(&path)
		.expect("open raw");
	file.seek(SeekFrom::Start(0)).expect("seek");
	file.write_all(b"NOTCACHE").expect("clobber magic");
	drop(file);

	assert!(matches!(
		PvcacheReader::open(&path),
		Err(Error::Incompatible)
	));

	let cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("recreate");
	assert!(cache.is_empty());
	assert!(!cache.contains(uuid));
}

#[test]
fn unsupported_format_version_is_refused() {
	let (_dir, path) = cache_path();
	{
		Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("open");
	}
	// The format version field sits directly after the 8-byte magic.
	let mut file = OpenOptions::new()
		.write(true)
		.open(&path)
		.expect("open raw");
	file.seek(SeekFrom::Start(8)).expect("seek");
	file.write_all(&999u32.to_le_bytes())
		.expect("clobber version");
	drop(file);

	assert!(matches!(
		PvcacheReader::open(&path),
		Err(Error::Incompatible)
	));

	let cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("recreate");
	assert!(cache.is_empty());
}

#[test]
fn missing_file_reader_fails_cleanly() {
	let (_dir, path) = cache_path();
	assert!(matches!(PvcacheReader::open(&path), Err(Error::Io(_))));
}

#[test]
fn tile_geometry_change_reinitializes() {
	let (_dir, path) = cache_path();
	let uuid = Uuid::now_v7();
	{
		let mut cache = Pvcache::open_or_create(&path, 64, 64).expect("open");
		cache
			.write(uuid, 1, FULL, &vec![0x77; 64 * 64 * 4])
			.expect("write");
	}

	let cache = Pvcache::open_or_create(&path, 128, 128).expect("reopen with new dims");
	assert!(cache.is_empty());
	assert_eq!(cache.tile_len(), 128 * 128 * 4);
	assert!(!cache.contains(uuid));
}

#[test]
fn mismatched_buffer_lengths_are_rejected() {
	let (_dir, path) = cache_path();
	let mut cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("open");
	let uuid = Uuid::now_v7();

	assert!(matches!(
		cache.write(uuid, 1, FULL, &[0u8; 16]),
		Err(Error::TileLengthMismatch { .. })
	));

	cache.write(uuid, 1, FULL, &tile(0x01)).expect("write");
	let mut short = vec![0u8; TILE_LEN - 1];
	assert!(matches!(
		cache.get(uuid, 1, &mut short),
		Err(Error::TileLengthMismatch { .. })
	));
}

/// An aspect-fit frame occupies part of the envelope and survives a reopen with
/// its extent and source dimensions intact.
#[test]
fn aspect_frame_roundtrips_with_its_dimensions() {
	let (_dir, path) = cache_path();
	let uuid = Uuid::now_v7();
	let frame = Frame {
		content_width: TILE_W,
		content_height: TILE_H / 4,
		source_width: 4032,
		source_height: 1008,
	};
	let pixels = vec![0x3C; frame.len()];

	{
		let mut cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("open");
		cache.write(uuid, 7, frame, &pixels).expect("write");
	}

	let cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("reopen");
	let mut buf = vec![0u8; TILE_LEN];
	assert_eq!(
		cache.get(uuid, 7, &mut buf).expect("read"),
		TileState::Fresh { frame }
	);
	assert_eq!(frame.row_stride(), TILE_W as usize * 4);
	assert_uniform(&buf[..frame.len()], 0x3C, "aspect frame");
	// Only the frame's bytes are written; the rest of the envelope is untouched.
	assert!(buf[frame.len()..].iter().all(|b| *b == 0));

	let mut reader = PvcacheReader::open(&path).expect("reader");
	let state = reader.get(uuid, 7, &mut buf).expect("reader read");
	assert_eq!(state.frame().expect("frame").source_width, 4032);
}

/// The envelope is a ceiling: a frame past it on either axis is refused rather
/// than clipped, since a clipped frame would report an extent it does not hold.
#[test]
fn frame_larger_than_the_envelope_is_refused() {
	let (_dir, path) = cache_path();
	let mut cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("open");

	for (w, h) in [(TILE_W + 1, TILE_H), (TILE_W, TILE_H + 1), (0, TILE_H)] {
		let frame = Frame {
			content_width: w,
			content_height: h,
			source_width: w,
			source_height: h,
		};
		assert!(
			matches!(
				cache.write(Uuid::now_v7(), 1, frame, &vec![0u8; frame.len()]),
				Err(Error::FrameOutOfEnvelope { .. })
			),
			"{w}x{h} should not fit a {TILE_W}x{TILE_H} envelope"
		);
	}
}

/// The pixel buffer is measured against the frame, not the envelope.
#[test]
fn pixel_length_is_measured_against_the_frame() {
	let (_dir, path) = cache_path();
	let mut cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("open");
	let frame = Frame {
		content_width: TILE_W,
		content_height: TILE_H / 2,
		source_width: TILE_W,
		source_height: TILE_H / 2,
	};

	assert!(matches!(
		cache.write(Uuid::now_v7(), 1, frame, &vec![0u8; TILE_LEN]),
		Err(Error::TileLengthMismatch { .. })
	));
	cache
		.write(Uuid::now_v7(), 1, frame, &vec![0u8; frame.len()])
		.expect("frame-sized buffer is accepted");
}

/// A v1 file predates the frame fields, so its slots describe an extent that
/// was never stored. It is rejected and rebuilt rather than read.
#[test]
fn format_v1_is_rejected() {
	let (_dir, path) = cache_path();
	let uuid = Uuid::now_v7();
	{
		let mut cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("open");
		cache.write(uuid, 1, FULL, &tile(0x55)).expect("write");
	}
	let mut file = OpenOptions::new()
		.write(true)
		.open(&path)
		.expect("open raw");
	file.seek(SeekFrom::Start(8)).expect("seek");
	file.write_all(&1u32.to_le_bytes()).expect("stamp v1");
	drop(file);

	assert!(matches!(
		PvcacheReader::open(&path),
		Err(Error::Incompatible)
	));
	let cache = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("recreate");
	assert!(cache.is_empty());
	assert!(!cache.contains(uuid));
}

/// Packed writing is what keeps an aspect-fit envelope affordable: the slot is
/// allocated at full size but only the frame's pages are ever dirtied, so the
/// tail costs no disk.
///
/// The file has to be large enough to be worth sparsifying — APFS materializes
/// a whole file on first write below roughly 20MB, so a one-slot cache would
/// report full allocation no matter how little of it was touched.
#[cfg(unix)]
#[test]
fn the_tail_of_an_aspect_slot_stays_sparse() {
	use std::os::unix::fs::MetadataExt;

	const ENVELOPE: u32 = 384;
	const SLOTS: u64 = 64;
	let (_dir, path) = cache_path();
	let frame = Frame {
		content_width: ENVELOPE,
		content_height: ENVELOPE / 4,
		source_width: 4032,
		source_height: 1008,
	};

	{
		let mut cache =
			Pvcache::open_or_create_with_capacity(&path, ENVELOPE, ENVELOPE, SLOTS).expect("open");
		for _ in 0..4 {
			cache
				.write(Uuid::now_v7(), 1, frame, &vec![0x11; frame.len()])
				.expect("write");
		}
		cache.flush().expect("flush");
	}

	let metadata = std::fs::metadata(&path).expect("stat");
	let allocated = metadata.blocks() * 512;
	let apparent = metadata.len();
	assert!(
		apparent > 24 * 1024 * 1024,
		"file must clear the sparse threshold to test anything: {apparent} bytes"
	);
	assert!(
		allocated < apparent / 4,
		"expected a sparse tail: {allocated} bytes allocated of {apparent} apparent"
	);
}

/// Slot capacity the live-reader tests create their files with, so a
/// reinitialization at capacity 1 shrinks the file well below the pages the
/// reader still touches.
const LIVE_SLOTS: u64 = 8;

/// Every file in `path`'s directory, by name, so tests can assert that
/// reinitialization leaves no temp files behind.
fn dir_listing(path: &std::path::Path) -> Vec<String> {
	let mut names: Vec<String> = std::fs::read_dir(path.parent().expect("parent"))
		.expect("read dir")
		.map(|entry| {
			entry
				.expect("entry")
				.file_name()
				.to_string_lossy()
				.into_owned()
		})
		.collect();
	names.sort();
	names
}

/// Write `count` tiles, tile `i` filled with `0xA0 + i`, and return their keys.
fn fill(cache: &mut Pvcache, count: u8) -> Vec<(Uuid, u8)> {
	(0..count)
		.map(|i| {
			let uuid = Uuid::now_v7();
			let byte = 0xA0 + i;
			cache.write(uuid, 1, FULL, &tile(byte)).expect("write");
			(uuid, byte)
		})
		.collect()
}

/// The #3506 restart case. A reader maps a file left by a previous daemon run;
/// the new daemon cannot adopt it and reinitializes. Truncating that file in
/// place would SIGBUS the reader on its next touch of a page past the new end,
/// so the old file must stay intact under the reader's mapping.
#[cfg(unix)]
#[test]
fn live_reader_survives_reinitialize_after_header_corruption() {
	let (_dir, path) = cache_path();
	let entries = {
		let mut cache =
			Pvcache::open_or_create_with_capacity(&path, TILE_W, TILE_H, LIVE_SLOTS).expect("open");
		let entries = fill(&mut cache, 6);
		cache.flush().expect("flush");
		entries
	};

	let mut reader = PvcacheReader::open(&path).expect("reader");
	let old_identity = reader.identity();
	assert!(!reader.is_replaced(&path).expect("stat"));

	// Corrupt the magic the way a bad write or an unreadable file would.
	let mut file = OpenOptions::new()
		.write(true)
		.open(&path)
		.expect("open raw");
	file.seek(SeekFrom::Start(0)).expect("seek");
	file.write_all(b"NOTCACHE").expect("clobber magic");
	drop(file);

	// Capacity 1 makes the replacement a single slot long: an in-place
	// `set_len` would cut the file far below the last slot the reader reads.
	let fresh = Pvcache::open_or_create_with_capacity(&path, TILE_W, TILE_H, 1).expect("reinit");
	assert!(fresh.is_empty());

	// The reader's mapping still covers the old file, tile for tile.
	let mut buf = vec![0u8; TILE_LEN];
	for (uuid, byte) in &entries {
		let state = reader.get(*uuid, 1, &mut buf).expect("read old mapping");
		assert!(
			matches!(state, TileState::Fresh { .. }),
			"old tile must stay readable"
		);
		assert_uniform(&buf, *byte, "old mapping after reinitialize");
	}

	// The swap is detectable, and a fresh open sees the new, empty file.
	assert!(reader.is_replaced(&path).expect("stat"));
	assert_ne!(
		FileIdentity::of_path(&path).expect("identity"),
		old_identity
	);
	let reopened = PvcacheReader::open(&path).expect("fresh reader");
	assert!(reopened.is_empty());
	assert!(!reopened.is_replaced(&path).expect("stat"));
	assert_eq!(
		reopened.identity(),
		fresh.identity().expect("writer identity")
	);
}

/// An upgrade that changes the envelope is the other reinitialization trigger.
#[cfg(unix)]
#[test]
fn live_reader_survives_reinitialize_after_geometry_change() {
	let (_dir, path) = cache_path();
	let entries = {
		let mut cache =
			Pvcache::open_or_create_with_capacity(&path, TILE_W, TILE_H, LIVE_SLOTS).expect("open");
		fill(&mut cache, 6)
	};
	let mut reader = PvcacheReader::open(&path).expect("reader");

	let mut replacement =
		Pvcache::open_or_create_with_capacity(&path, 32, 32, 1).expect("reinit with new dims");
	assert!(replacement.is_empty());
	assert_eq!(replacement.tile_len(), 32 * 32 * 4);
	assert!(reader.is_replaced(&path).expect("stat"));

	let mut buf = vec![0u8; TILE_LEN];
	for (uuid, byte) in &entries {
		reader.get(*uuid, 1, &mut buf).expect("read old mapping");
		assert_uniform(&buf, *byte, "old mapping after geometry change");
	}
	assert_eq!(reader.tile_width(), TILE_W);

	// The new file works end to end for a fresh reader.
	let uuid = Uuid::now_v7();
	let small = Frame {
		content_width: 32,
		content_height: 32,
		source_width: 32,
		source_height: 32,
	};
	replacement
		.write(uuid, 7, small, &vec![0x3C; small.len()])
		.expect("write new");
	let mut fresh_reader = PvcacheReader::open(&path).expect("fresh reader");
	assert_eq!(fresh_reader.tile_width(), 32);
	let mut small_buf = vec![0u8; 32 * 32 * 4];
	let state = fresh_reader.get(uuid, 7, &mut small_buf).expect("read new");
	assert!(matches!(state, TileState::Fresh { .. }));
	assert_uniform(&small_buf, 0x3C, "new file");
}

/// A file that adopts cleanly is reopened in place: same inode, nothing for a
/// reader to chase.
#[test]
fn adopted_file_keeps_its_identity() {
	let (_dir, path) = cache_path();
	let first = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("create");
	let identity = first.identity().expect("identity");
	drop(first);
	let reader = PvcacheReader::open(&path).expect("reader");
	assert_eq!(reader.identity(), identity);

	let second = Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("adopt");
	assert_eq!(second.identity().expect("identity"), identity);
	assert!(!reader.is_replaced(&path).expect("stat"));
}

#[test]
fn reader_reports_a_missing_path_as_an_error() {
	let (_dir, path) = cache_path();
	drop(Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("create"));
	let reader = PvcacheReader::open(&path).expect("reader");
	std::fs::remove_file(&path).expect("remove");
	assert!(matches!(reader.is_replaced(&path), Err(Error::Io(_))));
}

#[test]
fn reinitialize_leaves_no_temp_files_and_clears_stale_ones() {
	let (_dir, path) = cache_path();
	let dir = path.parent().expect("parent");
	drop(Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("create"));
	assert_eq!(dir_listing(&path), vec!["thumbs.pvcache".to_string()]);

	// Leftovers from a run that died mid-reinitialize, plus bystanders that
	// must survive.
	std::fs::write(dir.join("thumbs.pvcache.deadbeef.pvtmp"), b"half a header").expect("stale");
	std::fs::write(dir.join("thumbs.pvcache.cafe.pvtmp"), b"").expect("stale");
	std::fs::write(dir.join("other.pvcache.1234.pvtmp"), b"keep").expect("other");
	std::fs::write(dir.join("thumbs.pvcache.bak"), b"keep").expect("bak");

	// Adopting the file still sweeps the stale temp files.
	drop(Pvcache::open_or_create(&path, TILE_W, TILE_H).expect("adopt"));
	assert_eq!(
		dir_listing(&path),
		vec![
			"other.pvcache.1234.pvtmp".to_string(),
			"thumbs.pvcache".to_string(),
			"thumbs.pvcache.bak".to_string(),
		]
	);

	// So does a reinitialization, which leaves only the installed file.
	std::fs::write(dir.join("thumbs.pvcache.0000.pvtmp"), b"stale").expect("stale");
	drop(Pvcache::open_or_create(&path, 32, 32).expect("reinit"));
	assert_eq!(
		dir_listing(&path),
		vec![
			"other.pvcache.1234.pvtmp".to_string(),
			"thumbs.pvcache".to_string(),
			"thumbs.pvcache.bak".to_string(),
		]
	);
}
