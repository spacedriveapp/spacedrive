//! Reading tiles out of the daemon's hot tier. `thumbs.request` names each
//! tile's source and the cache file it lives in; the file is a pvcache the
//! daemon writes and this process maps read-only. Tiles are stored as BGRA8,
//! the layout gpui's `RenderImage` holds, so a read is one copy and no decode.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use sd_pvcache::{PvcacheReader, TileState};
use uuid::Uuid;

use sd_native_services::wire::TileIdentity;

/// What a read found.
pub enum Read {
	/// The tile at the version asked for, and its size in bytes.
	Fresh(Arc<RenderImage>, usize),
	/// Not baked yet, or baked at another version: ask again later.
	NotYet,
	/// No cache file is known for the tile's source.
	NoSource,
}

#[derive(Default)]
pub struct Tiles {
	paths: HashMap<Uuid, PathBuf>,
	readers: HashMap<Uuid, PvcacheReader>,
}

impl Tiles {
	/// Where `source`'s tiles live, as `thumbs.request` answered.
	pub fn add_source(&mut self, source: Uuid, cache_path: PathBuf) {
		if self.paths.get(&source) != Some(&cache_path) {
			self.readers.remove(&source);
			self.paths.insert(source, cache_path);
		}
	}

	/// Copy `tile` out of its cache into a drawable image.
	pub fn read(&mut self, tile: &TileIdentity) -> Read {
		let Some(path) = self.paths.get(&tile.source_id) else {
			return Read::NoSource;
		};
		let reader = match self.readers.entry(tile.source_id) {
			Entry::Occupied(entry) => entry.into_mut(),
			// The file appears with the source's first bake.
			Entry::Vacant(entry) => match PvcacheReader::open(path) {
				Ok(reader) => entry.insert(reader),
				Err(_) => return Read::NotYet,
			},
		};
		let mut bgra = vec![0u8; reader.tile_len()];
		let frame = match reader.get(tile.uuid, tile.version, &mut bgra) {
			Ok(TileState::Fresh { frame }) if !frame.is_empty() => frame,
			Ok(_) => return Read::NotYet,
			Err(error) => {
				tracing::debug!(%error, "thumbnail cache read");
				self.readers.remove(&tile.source_id);
				return Read::NotYet;
			}
		};
		bgra.truncate(frame.len());
		bgra.shrink_to_fit();
		let bytes = bgra.len();
		let Some(buffer) = RgbaImage::from_raw(frame.content_width, frame.content_height, bgra)
		else {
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
}
