//! The provider views read: kind icons at once, hot-tier tiles once loaded.
//! React's `Thumb` and `useHotThumb` (packages/interface/src/routes/explorer/
//! File/Thumb.tsx, hooks/useHotThumb.ts@723724b).
//!
//! A view asks [`ThumbProvider::thumb`] for every image or video row it
//! draws. A miss records the row with the [`Batcher`] and wakes the worker, a
//! thread with its own runtime that closes the frame after a short pause,
//! sends one `thumbs.request` for the new rows in draw order, and cancels the
//! rows that were not drawn again. The daemon answers with each tile's
//! identity and the pvcache file it lives in; the worker copies tiles out of
//! the file as they bake, off the main thread, into a byte-bounded LRU. Each
//! landing goes to a main-thread task that drops evicted images from gpui's
//! atlas, bumps the [`ThumbEpoch`] and refreshes the windows, so the icon
//! that was drawn first is replaced by the thumbnail on the next frame.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Entity, RenderImage, SharedString};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::Notify;

use sd_native_model::{Row, RowId, ThemeMode, ThumbEpoch, ThumbProvider};
use sd_native_services::wire::{ContentKind, SdPath, TileIdentity};
use sd_native_services::ThumbsClient;

use crate::batch::Batcher;
use crate::cache::{Lru, BUDGET};
use crate::icons::KindIcons;
use crate::tiles::{Read, Tiles};

/// How long the worker waits after a wake before closing the frame, so every
/// row a frame draws lands in one request.
const COALESCE: Duration = Duration::from_millis(8);
/// How often tiles the daemon has named but not baked yet are looked for.
const POLL: Duration = Duration::from_millis(150);
/// How long a named tile may take to bake before the row keeps its icon.
const BAKE_LIMIT: Duration = Duration::from_secs(60);
/// How long to wait after a failed request before asking again.
const RETRY: Duration = Duration::from_secs(1);
/// Log the cache's size every this many tiles.
const LOG_EVERY: u64 = 64;

/// Images dropped from the cache, sent to the main thread with each landing.
type Landing = Vec<Arc<RenderImage>>;

/// What the view side and the worker share.
pub struct Shared {
	state: Mutex<State>,
	wake: Notify,
}

struct State {
	batch: Batcher<RowId, SdPath, TileIdentity>,
	lru: Lru<RowId, Arc<RenderImage>>,
	landed: u64,
}

impl Shared {
	pub fn new(budget: usize) -> Arc<Self> {
		Arc::new(Shared {
			state: Mutex::new(State {
				batch: Batcher::default(),
				lru: Lru::new(budget),
				landed: 0,
			}),
			wake: Notify::new(),
		})
	}

	fn lock(&self) -> MutexGuard<'_, State> {
		self.state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
	}

	/// The row's tile if it is cached; else record that it is wanted.
	pub fn thumb(&self, row: &Row, visible: bool) -> Option<Arc<RenderImage>> {
		if !wants_tile(row) {
			return None;
		}
		let mut state = self.lock();
		if let Some(image) = state.lru.get(&row.id) {
			if visible {
				state.batch.want(row.id, row.sd_path.clone(), true);
			}
			return Some(image);
		}
		let wake = state.batch.want(row.id, row.sd_path.clone(), visible);
		drop(state);
		if wake {
			self.wake.notify_one();
		}
		None
	}

	/// Bytes of decoded tiles held, and how many.
	pub fn held(&self) -> (usize, usize) {
		let state = self.lock();
		(state.lru.bytes(), state.lru.len())
	}
}

/// Only image and video files get a hot tile, and only by physical path, as
/// in `Thumb.tsx` (`wantsHotTile`) and `useHotThumb.ts` (`pathKey`).
fn wants_tile(row: &Row) -> bool {
	!row.is_dir
		&& matches!(row.kind, ContentKind::Image | ContentKind::Video)
		&& matches!(row.sd_path, SdPath::Physical { .. })
}

pub struct HotThumbs {
	shared: Arc<Shared>,
	epoch: Entity<ThumbEpoch>,
}

impl HotThumbs {
	/// Start the worker over `client` and the main-thread task that hands
	/// its tiles to the views.
	pub fn start(client: Arc<dyn ThumbsClient>, cx: &mut App) -> Self {
		let shared = Shared::new(BUDGET);
		let epoch = cx.new(|_| ThumbEpoch::default());
		let (tx, mut rx) = unbounded_channel::<Landing>();

		let notify = epoch.clone();
		cx.spawn(async move |cx| {
			while let Some(mut evicted) = rx.recv().await {
				while let Ok(more) = rx.try_recv() {
					evicted.extend(more);
				}
				cx.update(|cx| {
					for image in evicted {
						cx.drop_image(image, None);
					}
					notify.update(cx, |epoch, cx| {
						epoch.0 += 1;
						cx.notify();
					});
					cx.refresh_windows();
				});
			}
		})
		.detach();

		let worker = shared.clone();
		let spawned = std::thread::Builder::new()
			.name("sd-native-thumbs".into())
			.spawn(move || {
				let runtime = tokio::runtime::Builder::new_current_thread()
					.enable_all()
					.build();
				match runtime {
					Ok(runtime) => runtime.block_on(run(worker, client, tx)),
					Err(error) => tracing::warn!(%error, "could not start the thumbnail runtime"),
				}
			});
		if let Err(error) = spawned {
			tracing::warn!(%error, "could not start the thumbnail thread");
		}
		HotThumbs { shared, epoch }
	}
}

impl ThumbProvider for HotThumbs {
	fn icon(&self, kind: ContentKind, ext: Option<&str>, mode: ThemeMode) -> SharedString {
		KindIcons::bundled().resolve(kind, ext, false, mode)
	}

	fn row_icon(&self, row: &Row, mode: ThemeMode) -> SharedString {
		KindIcons::bundled().resolve(row.kind, row.ext.as_deref(), row.is_dir, mode)
	}

	fn thumb(&self, row: &Row, _px: u32) -> Option<Arc<RenderImage>> {
		// Every tile is baked into the daemon's one 384 px envelope, which
		// covers every size a view draws.
		self.shared.thumb(row, true)
	}

	fn prefetch(&self, rows: &[Row]) {
		for row in rows {
			self.shared.thumb(row, false);
		}
	}

	fn changes(&self) -> Option<Entity<ThumbEpoch>> {
		Some(self.epoch.clone())
	}
}

/// The worker: batch, request, read, until the main thread goes away.
pub async fn run(shared: Arc<Shared>, client: Arc<dyn ThumbsClient>, tx: UnboundedSender<Landing>) {
	let mut tiles = Tiles::default();
	let mut deadlines: HashMap<RowId, Instant> = HashMap::new();
	loop {
		let pending = shared.lock().batch.has_pending();
		// Only a wake closes a frame. A poll tick with no frame drawn since
		// must not cancel rows that are still on screen.
		let woken = if pending {
			tokio::select! {
				_ = shared.wake.notified() => true,
				_ = tokio::time::sleep(POLL) => false,
			}
		} else {
			shared.wake.notified().await;
			true
		};
		if tx.is_closed() {
			return;
		}

		if woken {
			tokio::time::sleep(COALESCE).await;
			let flush = shared.lock().batch.flush();
			for key in &flush.cancelled {
				deadlines.remove(key);
			}
			if !flush.request.is_empty() {
				let (keys, paths): (Vec<RowId>, Vec<SdPath>) = flush.request.into_iter().unzip();
				let answer = client.request(paths).await;
				let failed = {
					let mut state = shared.lock();
					match answer {
						Ok(output) => {
							for source in output.sources {
								tiles.add_source(source.id, source.cache_path);
							}
							for (index, key) in keys.iter().enumerate() {
								let tile = output.tiles.get(index).copied().flatten();
								if state.batch.settle(key, tile) {
									deadlines.insert(*key, Instant::now() + BAKE_LIMIT);
								}
							}
							false
						}
						Err(error) => {
							// The daemon is down, still starting, or too old for the
							// op. The rows keep their icons and are forgotten, so the
							// next frame that draws them asks again after a pause.
							tracing::debug!(%error, "thumbs.request");
							for key in &keys {
								state.batch.forget(key);
							}
							true
						}
					}
				};
				if failed {
					tokio::time::sleep(RETRY).await;
					continue;
				}
			}
		}

		let waiting = shared.lock().batch.all_waiting();
		let mut evicted = Vec::new();
		let mut landed = false;
		for (key, tile) in waiting {
			match tiles.read(&tile) {
				Read::Fresh(image, bytes) => {
					deadlines.remove(&key);
					let mut state = shared.lock();
					if !state.batch.loaded(&key) {
						continue;
					}
					for (old_key, old) in state.lru.insert(key, image, bytes) {
						if old_key != key {
							state.batch.forget(&old_key);
						}
						evicted.push(old);
					}
					landed = true;
					state.landed += 1;
					if state.landed.is_multiple_of(LOG_EVERY) {
						tracing::info!(
							tiles = state.lru.len(),
							mib = state.lru.bytes() as f64 / (1024.0 * 1024.0),
							budget_mib = BUDGET / (1024 * 1024),
							"thumbnail cache"
						);
					}
				}
				Read::NoSource => {
					deadlines.remove(&key);
					shared.lock().batch.give_up(&key);
				}
				Read::NotYet => {
					let expired = deadlines
						.get(&key)
						.is_none_or(|limit| Instant::now() > *limit);
					if expired {
						deadlines.remove(&key);
						shared.lock().batch.give_up(&key);
					}
				}
			}
		}
		if (landed || !evicted.is_empty()) && tx.send(evicted).is_err() {
			return;
		}
	}
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use async_trait::async_trait;
	use sd_native_services::wire::{EntryKind, ThumbRequestOutput, ThumbSource};
	use uuid::Uuid;

	use super::*;

	/// A daemon whose every `/photos/<n>` has a tile baked in one cache.
	struct FakeDaemon {
		source: Uuid,
		cache: PathBuf,
		requests: Mutex<Vec<usize>>,
	}

	fn tile_uuid(index: u128) -> Uuid {
		Uuid::from_u128(index + 1)
	}

	fn index_of(path: &SdPath) -> Option<u128> {
		let SdPath::Physical { path, .. } = path else {
			return None;
		};
		path.file_name()?.to_str()?.parse().ok()
	}

	#[async_trait]
	impl ThumbsClient for FakeDaemon {
		async fn request(&self, paths: Vec<SdPath>) -> anyhow::Result<ThumbRequestOutput> {
			self.requests.lock().unwrap().push(paths.len());
			let tiles = paths
				.iter()
				.map(|path| {
					index_of(path).map(|index| TileIdentity {
						source_id: self.source,
						uuid: tile_uuid(index),
						version: 1,
					})
				})
				.collect();
			Ok(ThumbRequestOutput {
				sources: vec![ThumbSource {
					id: self.source,
					cache_path: self.cache.clone(),
				}],
				tiles,
			})
		}
	}

	fn row(index: u128, kind: ContentKind) -> Row {
		let dir = sd_native_services::memory::local("/photos");
		let mut file = sd_native_services::memory::file(&dir, &index.to_string(), EntryKind::File);
		file.content_kind = kind;
		let mut row = Row::from(&file);
		row.sd_path = SdPath::Physical {
			device_slug: "here".into(),
			path: PathBuf::from(format!("/photos/{index}")),
		};
		row
	}

	fn daemon(count: u128, dir: &std::path::Path) -> Arc<FakeDaemon> {
		let cache = dir.join("thumbs.pvcache");
		let mut writer = sd_pvcache::Pvcache::open_or_create(&cache, 16, 16).expect("cache");
		let pixels = [1u8, 2, 3, 255].repeat(16 * 16);
		for index in 0..count {
			let frame = sd_pvcache::Frame {
				content_width: 16,
				content_height: 16,
				source_width: 1600,
				source_height: 1600,
			};
			writer
				.write(tile_uuid(index), 1, frame, &pixels)
				.expect("write");
		}
		writer.flush().expect("flush");
		Arc::new(FakeDaemon {
			source: Uuid::new_v4(),
			cache,
			requests: Mutex::new(Vec::new()),
		})
	}

	/// Draw `rows` as one frame until every tile is cached.
	async fn draw_until_loaded(shared: &Shared, rows: &[Row]) {
		for _ in 0..400 {
			let loaded = rows
				.iter()
				.filter(|row| shared.thumb(row, true).is_some())
				.count();
			if loaded == rows.len() {
				return;
			}
			tokio::time::sleep(Duration::from_millis(5)).await;
		}
		panic!("tiles never loaded");
	}

	#[tokio::test]
	async fn a_frame_is_one_request_and_its_tiles_land() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(20, dir.path());
		let shared = Shared::new(BUDGET);
		let (tx, mut rx) = unbounded_channel();
		tokio::spawn(run(shared.clone(), fake.clone(), tx));

		let rows: Vec<Row> = (0..20).map(|i| row(i, ContentKind::Image)).collect();
		for row in &rows {
			assert!(shared.thumb(row, true).is_none(), "the icon shows first");
		}
		draw_until_loaded(&shared, &rows).await;
		assert_eq!(fake.requests.lock().unwrap().first(), Some(&20));
		assert!(rx.recv().await.is_some(), "the main thread hears of it");
		let image = shared.thumb(&rows[0], true).unwrap();
		assert_eq!(image.size(0).width.0, 16);
	}

	#[tokio::test]
	async fn folders_and_other_kinds_ask_for_nothing() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(1, dir.path());
		let shared = Shared::new(BUDGET);
		let (tx, _rx) = unbounded_channel();
		tokio::spawn(run(shared.clone(), fake.clone(), tx));

		let mut folder = row(0, ContentKind::Image);
		folder.is_dir = true;
		for row in [
			folder,
			row(0, ContentKind::Document),
			row(0, ContentKind::Audio),
		] {
			assert!(shared.thumb(&row, true).is_none());
		}
		tokio::time::sleep(Duration::from_millis(50)).await;
		assert!(fake.requests.lock().unwrap().is_empty());
	}

	/// Scroll 10,000 photos 60 rows at a time, with a 20-row prefetch
	/// margin, through a cache that holds 150 tiles. The cache never passes
	/// its budget and evicted rows are asked for again only when drawn.
	#[tokio::test]
	async fn scrolling_ten_thousand_photos_stays_bounded() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(10_000, dir.path());
		let tile = 16 * 16 * 4;
		let budget = 150 * tile;
		let shared = Shared::new(budget);
		let (tx, mut rx) = unbounded_channel();
		tokio::spawn(run(shared.clone(), fake.clone(), tx));
		tokio::spawn(async move { while rx.recv().await.is_some() {} });

		let rows: Vec<Row> = (0..10_000).map(|i| row(i, ContentKind::Image)).collect();
		let mut peak = 0;
		for start in (0..10_000).step_by(60) {
			let end = (start + 60).min(rows.len());
			let margin = &rows[end..(end + 20).min(rows.len())];
			for row in margin {
				shared.thumb(row, false);
			}
			draw_until_loaded(&shared, &rows[start..end]).await;
			let (bytes, held) = shared.held();
			peak = peak.max(bytes);
			assert!(bytes <= budget, "{bytes} > {budget}");
			assert!(held <= 150);
		}
		let asked: usize = fake.requests.lock().unwrap().iter().sum();
		tracing::info!(peak, budget, asked, "scrolled 10k");
		assert!(peak <= budget);
		assert!(asked >= 10_000, "every photo was asked for");
	}
}
