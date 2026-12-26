//! Reading tiles out of the daemon's hot tier. `thumbs.request` names each
//! tile's source and the cache file it lives in; the file is a pvcache the
//! daemon writes and this process reads by position, never maps
//! ([`crate::cachefile`]). Tiles are stored as BGRA8, the layout gpui's
//! `RenderImage` holds, so a read is one copy and no decode.
//!
//! [`Tiles::refresh`] runs once per worker pass. It checks each open file
//! still is the one at its path and still matches its index, reopens the ones
//! that are not, and says whether any was, so the rows that found no tile in
//! the old file can be asked about again.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use uuid::Uuid;

use sd_native_services::wire::TileIdentity;

use crate::cachefile::{CacheFile, Step, TileRead};

/// What a read found.
pub enum Read {
	/// The tile at the version asked for, and its size in bytes.
	Fresh(Arc<RenderImage>, usize),
	/// Not baked yet, baked at another version, or not readable right now:
	/// ask again later.
	NotYet,
	/// No cache file is known for the tile's source.
	NoSource,
}

struct Source {
	path: PathBuf,
	file: Option<CacheFile>,
	/// An open was tried this pass, so a missing file is not opened again
	/// for every tile.
	tried: bool,
	/// An open was tried before, so the next one that succeeds is a reopen.
	opened_before: bool,
}

#[derive(Default)]
pub struct Tiles {
	sources: HashMap<Uuid, Source>,
	/// A file was let go or opened anew since the last [`Self::refresh`].
	reopened: bool,
}

impl Tiles {
	/// Where `source`'s tiles live, as `thumbs.request` answered.
	pub fn add_source(&mut self, source: Uuid, cache_path: PathBuf) {
		if self.sources.get(&source).map(|known| &known.path) != Some(&cache_path) {
			self.sources.insert(
				source,
				Source {
					path: cache_path,
					file: None,
					tried: false,
					opened_before: false,
				},
			);
		}
	}

	/// Once per pass: let go of every file that was replaced, reinitialized
	/// or cut short, and open its path again with a fresh index. True when a
	/// file was reopened, or let go, since the last call.
	pub fn refresh(&mut self) -> bool {
		let mut reopened = std::mem::take(&mut self.reopened);
		for source in self.sources.values_mut() {
			source.tried = false;
			let Some(file) = source.file.as_mut() else {
				continue;
			};
			if file.current() {
				continue;
			}
			tracing::debug!(path = %source.path.display(), "thumbnail cache changed; reopening");
			source.file = CacheFile::open(&source.path);
			source.tried = true;
			reopened = true;
		}
		reopened
	}

	/// Copy `tile` out of its cache into a drawable image.
	pub fn read(&mut self, tile: &TileIdentity) -> Read {
		self.read_with(tile, &mut |_| {})
	}

	/// [`Self::read`], calling `hook` at each step of the read, so a test
	/// can act as the daemon between them.
	pub fn read_with(&mut self, tile: &TileIdentity, hook: &mut dyn FnMut(Step)) -> Read {
		let Some(source) = self.sources.get_mut(&tile.source_id) else {
			return Read::NoSource;
		};
		if source.file.is_none() && !source.tried {
			// The file appears with the source's first bake.
			source.tried = true;
			source.file = CacheFile::open(&source.path);
			if source.file.is_some() && source.opened_before {
				self.reopened = true;
			}
			source.opened_before = true;
		}
		let Some(file) = source.file.as_mut() else {
			return Read::NotYet;
		};
		let (width, height, bgra) = match file.read(tile.uuid, tile.version, hook) {
			TileRead::Fresh {
				width,
				height,
				pixels,
			} => (width, height, pixels),
			TileRead::Miss(miss) => {
				tracing::trace!(?miss, "thumbnail cache read missed");
				return Read::NotYet;
			}
			TileRead::Stale | TileRead::Absent => return Read::NotYet,
		};
		let bytes = bgra.len();
		let Some(buffer) = RgbaImage::from_raw(width, height, bgra) else {
			return Read::NotYet;
		};
		let image = RenderImage::new(vec![Frame::new(buffer)]);
		Read::Fresh(Arc::new(image), bytes)
	}
}

#[cfg(test)]
pub(crate) mod tests {
	use std::path::Path;

	use sd_pvcache::Pvcache;

	use super::*;
	use crate::cachefile::tests::{bake_all, pixels, reinit_in_place, replacement, writer, EDGE};

	/// Bake one `w` by `h` tile of a flat BGRA color into a cache at `path`.
	pub fn bake(path: &Path, uuid: Uuid, version: u64, w: u32, h: u32) {
		let mut cache = Pvcache::open_or_create(path, 384, 384).expect("cache");
		let frame = sd_pvcache::Frame {
			content_width: w,
			content_height: h,
			source_width: w * 4,
			source_height: h * 4,
		};
		let pixels: Vec<u8> = [10u8, 20, 30, 255].repeat((w * h) as usize);
		cache.write(uuid, version, frame, &pixels).expect("write");
		cache.flush().expect("flush");
	}

	fn uuid(index: u128) -> Uuid {
		Uuid::from_u128(index + 1)
	}

	fn tile(source: Uuid, index: u128) -> TileIdentity {
		TileIdentity {
			source_id: source,
			uuid: uuid(index),
			version: 1,
		}
	}

	/// The pixels a read served, or `None` for anything but a fresh tile.
	fn served(read: Read) -> Option<Vec<u8>> {
		match read {
			Read::Fresh(image, _) => Some(image.as_bytes(0).expect("frame").to_vec()),
			_ => None,
		}
	}

	fn tiles_over(path: &Path) -> (Tiles, Uuid) {
		let mut tiles = Tiles::default();
		let source = Uuid::new_v4();
		tiles.add_source(source, path.to_path_buf());
		(tiles, source)
	}

	#[test]
	fn a_fresh_tile_reads_at_its_own_size_in_bgra() {
		let dir = tempfile::tempdir().expect("tempdir");
		let path = dir.path().join("thumbs.pvcache");
		let source = Uuid::new_v4();
		let uuid = Uuid::new_v4();
		bake(&path, uuid, 7, 120, 80);

		let mut tiles = Tiles::default();
		let tile = TileIdentity {
			source_id: source,
			uuid,
			version: 7,
		};
		assert!(matches!(tiles.read(&tile), Read::NoSource));
		tiles.add_source(source, path);
		let Read::Fresh(image, bytes) = tiles.read(&tile) else {
			panic!("no tile");
		};
		assert_eq!(bytes, 120 * 80 * 4);
		let size = image.size(0);
		assert_eq!((size.width.0, size.height.0), (120, 80));
		assert_eq!(&image.as_bytes(0).expect("frame")[..4], &[10, 20, 30, 255]);

		let stale = TileIdentity { version: 8, ..tile };
		assert!(matches!(tiles.read(&stale), Read::NotYet));
	}

	#[test]
	fn a_missing_cache_file_is_not_yet() {
		let mut tiles = Tiles::default();
		let source = Uuid::new_v4();
		tiles.add_source(source, "/nonexistent/thumbs.pvcache".into());
		let tile = TileIdentity {
			source_id: source,
			uuid: Uuid::new_v4(),
			version: 1,
		};
		assert!(matches!(tiles.read(&tile), Read::NotYet));
	}

	/// The file replaced by a rename, as a reinit through a temporary file
	/// does: the new inode is noticed, the path reopened, and the tiles
	/// written to the new file served.
	#[test]
	fn a_file_replaced_by_rename_is_reopened() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		bake_all(&mut writer(&path, 4), &[(uuid(0), 1)]);
		let (mut tiles, source) = tiles_over(&path);
		assert!(served(tiles.read(&tile(source, 0))).is_some());
		assert!(!tiles.refresh(), "nothing changed");

		let next = dir.path().join("thumbs.pvcache.tmp");
		bake_all(&mut writer(&next, 4), &[(uuid(0), 9), (uuid(1), 2)]);
		std::fs::rename(&next, &path).unwrap();
		// The old handle still reads the old file, which is whole.
		assert_eq!(
			served(tiles.read(&tile(source, 0))),
			Some(pixels(1, EDGE, EDGE))
		);
		assert!(tiles.refresh(), "a new file at the path");
		assert_eq!(
			served(tiles.read(&tile(source, 0))),
			Some(pixels(9, EDGE, EDGE))
		);
		assert_eq!(
			served(tiles.read(&tile(source, 1))),
			Some(pixels(2, EDGE, EDGE))
		);
	}

	/// nit 6: a file reinitialized in place at the same generation, by a
	/// daemon from before SD-174, holding other tiles in its low slots, is
	/// indexed again rather than kept on the old index, whether it holds
	/// fewer slots, as many, or more.
	#[test]
	fn a_same_generation_reinit_in_place_is_indexed_again() {
		for (old, new) in [(2u128, 1u128), (1, 1), (2, 3)] {
			let dir = tempfile::tempdir().unwrap();
			let path = dir.path().join("thumbs.pvcache");
			let first: Vec<(Uuid, u8)> = (0..old).map(|i| (uuid(i), i as u8)).collect();
			bake_all(&mut writer(&path, 4), &first);
			let (mut tiles, source) = tiles_over(&path);
			assert!(served(tiles.read(&tile(source, 0))).is_some());

			let second: Vec<(Uuid, u8)> = (0..new).map(|i| (uuid(10 + i), 40 + i as u8)).collect();
			bake_all(&mut reinit_in_place(&path, 4), &second);
			assert!(tiles.refresh(), "{old} then {new} slots");
			for index in 0..new {
				assert_eq!(
					served(tiles.read(&tile(source, 10 + index))),
					Some(pixels(40 + index as u8, EDGE, EDGE)),
					"{old} then {new} slots: tile {index}"
				);
			}
			assert!(served(tiles.read(&tile(source, 0))).is_none());
		}
	}

	/// SD-174: a reinit by replacement lands while a batch of reads is in
	/// flight, and the daemon rebakes the same uuids at the same slots into
	/// the new file. Every read through the old handle serves the old tile
	/// whole or misses, never a new tile or a mix, and once the pass notices
	/// the new file it reopens and serves the new tiles.
	#[test]
	fn a_replacement_during_a_batch_keeps_the_old_tiles_then_serves_the_new() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		let old: Vec<(Uuid, u8)> = (0..4).map(|i| (uuid(i), i as u8)).collect();
		bake_all(&mut writer(&path, 4), &old);
		let (mut tiles, source) = tiles_over(&path);
		assert!(!tiles.refresh());

		let new: Vec<(Uuid, u8)> = (0..4).map(|i| (uuid(i), 60 + i as u8)).collect();
		let mut daemon: Option<Pvcache> = None;
		let mut results = Vec::new();
		for index in 0..4 {
			let read = tiles.read_with(&tile(source, index), &mut |step| {
				if index == 1 && step == Step::Record {
					bake_all(daemon.insert(replacement(&path, 4)), &new);
				}
			});
			results.push(served(read));
		}
		assert!(daemon.is_some(), "the replacement landed mid batch");
		assert_eq!(results[0], Some(pixels(0, EDGE, EDGE)));
		for (index, result) in results.iter().enumerate() {
			if let Some(served) = result {
				assert_eq!(
					served,
					&pixels(index as u8, EDGE, EDGE),
					"tile {index}: the old init whole, or a miss"
				);
			}
		}

		assert!(tiles.refresh(), "the pass after the batch reopens");
		for index in 0..4 {
			assert_eq!(
				served(tiles.read(&tile(source, index))),
				Some(pixels(60 + index as u8, EDGE, EDGE))
			);
		}
	}

	/// A file that was missing and then appears counts as a reopen once a
	/// read had tried it, so rows given up on under no file are asked again.
	#[test]
	fn a_file_that_appears_after_a_failed_open_is_a_reopen() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("thumbs.pvcache");
		let (mut tiles, source) = tiles_over(&path);
		assert!(served(tiles.read(&tile(source, 0))).is_none());
		assert!(!tiles.refresh());
		bake_all(&mut writer(&path, 4), &[(uuid(0), 5)]);
		assert!(served(tiles.read(&tile(source, 0))).is_some());
		assert!(tiles.refresh());
		assert!(!tiles.refresh());
	}
}
