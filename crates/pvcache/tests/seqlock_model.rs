//! A Miri weak-memory model of the slot seqlock in `src/layout.rs`.
//!
//! `write_slot` and `read_slot` race on plain (volatile) bytes by design,
//! which Miri reports as a data race before any weak-memory effect shows. So
//! this models them with the same atomic accesses and fences, in the same
//! order, and stands in relaxed atomics for the plain record and pixel
//! accesses:
//!
//! - writer: `seq.fetch_add(1, ORD)`, then (fixed writer only)
//!   `fence(Release)`, then the record field and the pixels, then
//!   `seq.store(opened + 2, Release)`;
//! - reader: `seq.load(Acquire)` (odd retries), the record field,
//!   `fence(Acquire)`, `seq.load(Relaxed)` re-check, the pixels,
//!   `fence(Acquire)`, `seq.load(Relaxed)` re-check.
//!
//! A read is torn when it is accepted while its pixels disagree with the
//! record it accepted. Run (nightly with Miri; not part of normal runs):
//!
//! ```text
//! MIRIFLAGS="-Zmiri-many-seeds=0..2000 -Zmiri-many-seeds-keep-going" \
//!   cargo +nightly miri test -p sd-pvcache --test seqlock_model -- --include-ignored
//! ```
//!
//! The fixed writer must hold on every seed. The original writer
//! (`fetch_add(1, Acquire)`, no fence) is `#[ignore]`d because it is
//! expected to fail on some seeds; the failing-seed count is the evidence
//! recorded in `docs/core/design/pvcache-reinit.md`.
#![cfg(miri)]

use std::{
	sync::{
		atomic::{fence, AtomicU32, AtomicU64, Ordering},
		Arc,
	},
	thread,
};

const PIXELS: usize = 2;

struct Slot {
	seq: AtomicU32,
	version: AtomicU64,
	pixels: [AtomicU64; PIXELS],
}

fn write_slot(slot: &Slot, version: u64, fixed: bool) {
	let opened = if fixed {
		let opened = slot.seq.fetch_add(1, Ordering::Relaxed);
		fence(Ordering::Release);
		opened
	} else {
		slot.seq.fetch_add(1, Ordering::Acquire)
	};
	slot.version.store(version, Ordering::Relaxed);
	for pixel in &slot.pixels {
		pixel.store(version, Ordering::Relaxed);
	}
	slot.seq.store(opened.wrapping_add(2), Ordering::Release);
}

/// `Some((version, pixels))` for an accepted read, `None` if it gave up.
fn read_slot(slot: &Slot) -> Option<(u64, [u64; PIXELS])> {
	for _ in 0..4 {
		let observed = slot.seq.load(Ordering::Acquire);
		if observed & 1 == 1 {
			thread::yield_now();
			continue;
		}
		let version = slot.version.load(Ordering::Relaxed);
		fence(Ordering::Acquire);
		if slot.seq.load(Ordering::Relaxed) != observed {
			continue;
		}
		let pixels = std::array::from_fn(|i| slot.pixels[i].load(Ordering::Relaxed));
		fence(Ordering::Acquire);
		if slot.seq.load(Ordering::Relaxed) != observed {
			continue;
		}
		return Some((version, pixels));
	}
	None
}

/// Writes the writer issues, versions `1..=WRITES`.
const WRITES: u64 = 3;
/// Reads the reader attempts while the writer runs.
const READS: usize = 6;

fn run(fixed: bool) {
	let slot = Arc::new(Slot {
		seq: AtomicU32::new(0),
		version: AtomicU64::new(0),
		pixels: std::array::from_fn(|_| AtomicU64::new(0)),
	});
	let writer = {
		let slot = Arc::clone(&slot);
		thread::spawn(move || {
			for version in 1..=WRITES {
				write_slot(&slot, version, fixed);
			}
		})
	};
	for _ in 0..READS {
		if let Some((version, pixels)) = read_slot(&slot) {
			assert!(
				pixels.iter().all(|p| *p == version),
				"torn read accepted: version {version}, pixels {pixels:?}"
			);
		}
	}
	writer.join().unwrap();
}

#[test]
fn the_fixed_writer_never_accepts_a_torn_read() {
	run(true);
}

#[test]
#[ignore = "expected to fail on some seeds: the original ordering, kept as evidence"]
fn the_original_writer_ordering() {
	run(false);
}
