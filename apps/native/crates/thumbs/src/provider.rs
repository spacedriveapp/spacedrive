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
//! atlas and, when a row on screen got its tile, bumps the [`ThumbEpoch`] and
//! refreshes the windows, so the icon that was drawn first is replaced by the
//! thumbnail on the next frame.
//!
//! The rows on screen are pinned ([`Screen`]): the LRU never evicts them,
//! forgets them or drops their images, even when they alone pass the budget.
//! Evicting one would only bring it back on the next frame, which asks for it
//! again, lands it, redraws and evicts the next, forever. Eviction takes the
//! least recently used rows off screen, when a tile lands and again after
//! each frame, so rows that scrolled away go once they are two frames gone.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Entity, RenderImage, SharedString};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::Notify;

use sd_native_model::{Row, RowId, ThemeMode, ThumbEpoch, ThumbProvider};
use sd_native_services::wire::{ContentKind, SdPath, TileIdentity};
use sd_native_services::ThumbsClient;

use crate::batch::{Batcher, Screen};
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

/// What the worker sends the main thread.
#[derive(Default)]
pub struct Landing {
	/// Images evicted from the cache, none of them on screen, to drop from
	/// gpui's atlas.
	pub dropped: Vec<Arc<RenderImage>>,
	/// A row on screen got its tile, so the windows redraw.
	pub redraw: bool,
}

/// What the view side and the worker share.
pub struct Shared {
	state: Mutex<State>,
	wake: Notify,
}

struct State {
	batch: Batcher<RowId, SdPath, TileIdentity>,
	lru: Lru<RowId, Arc<RenderImage>>,
	screen: Screen<RowId>,
	/// Images replaced while their row was on screen, dropped once it leaves.
	retired: Vec<(RowId, Arc<RenderImage>)>,
	/// Whether the rows on screen passing the budget has been logged.
	over_logged: bool,
	landed: u64,
}

impl State {
	/// Evict the least recently used rows off screen until the budget is
	/// met. Returns the images to drop from the atlas.
	fn trim(&mut self) -> Vec<Arc<RenderImage>> {
		let State {
			batch,
			lru,
			screen,
			retired,
			over_logged,
			..
		} = self;
		let mut dropped = Vec::new();
		for (key, image) in lru.trim(|key| screen.is_drawn(key)) {
			batch.forget(&key);
			dropped.push(image);
		}
		let (kept, gone): (Vec<_>, Vec<_>) = std::mem::take(retired)
			.into_iter()
			.partition(|(key, _)| screen.is_drawn(key));
		*retired = kept;
		dropped.extend(gone.into_iter().map(|(_, image)| image));
		if !lru.over_budget() {
			*over_logged = false;
		} else if !*over_logged {
			*over_logged = true;
			tracing::debug!(
				tiles = lru.len(),
				mib = lru.bytes() as f64 / (1024.0 * 1024.0),
				budget_mib = lru.budget() / (1024 * 1024),
				"the rows on screen alone pass the thumbnail budget; keeping them"
			);
		}
		dropped
	}
}

impl Shared {
	pub fn new(budget: usize) -> Arc<Self> {
		Arc::new(Shared {
			state: Mutex::new(State {
				batch: Batcher::default(),
				lru: Lru::new(budget),
				screen: Screen::default(),
				retired: Vec::new(),
				over_logged: false,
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
		// A new frame over the budget may have rows off screen to evict.
		let started = visible && state.screen.draw(row.id);
		let trim = started && state.lru.over_budget();
		if let Some(image) = state.lru.get(&row.id) {
			if visible {
				state.batch.want(row.id, row.sd_path.clone(), true);
			}
			drop(state);
			if trim {
				self.wake.notify_one();
			}
			return Some(image);
		}
		let wake = state.batch.want(row.id, row.sd_path.clone(), visible) || trim;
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
			while let Some(mut landing) = rx.recv().await {
				while let Ok(more) = rx.try_recv() {
					landing.dropped.extend(more.dropped);
					landing.redraw |= more.redraw;
				}
				cx.update(|cx| {
					for image in landing.dropped {
						cx.drop_image(image, None);
					}
					if landing.redraw {
						notify.update(cx, |epoch, cx| {
							epoch.0 += 1;
							cx.notify();
						});
						cx.refresh_windows();
					}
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

		// After a frame: evict the rows that left the screen.
		let mut landing = Landing {
			dropped: shared.lock().trim(),
			redraw: false,
		};
		let waiting = shared.lock().batch.all_waiting();
		for (key, tile) in waiting {
			match tiles.read(&tile) {
				Read::Fresh(image, bytes) => {
					deadlines.remove(&key);
					let mut state = shared.lock();
					if !state.batch.loaded(&key) {
						continue;
					}
					if let Some(old) = state.lru.put(key, image, bytes) {
						state.retired.push((key, old));
					}
					let dropped = state.trim();
					landing.dropped.extend(dropped);
					if !state.lru.contains(&key) {
						// Off screen with no room left: forgotten by the trim.
						continue;
					}
					landing.redraw |= state.screen.is_drawn(&key);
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
		if (landing.redraw || !landing.dropped.is_empty()) && tx.send(landing).is_err() {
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
		/// How many times each `/photos/<n>` was asked for.
		asked: Mutex<HashMap<u128, usize>>,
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
			let mut asked = self.asked.lock().unwrap();
			for index in paths.iter().filter_map(index_of) {
				*asked.entry(index).or_default() += 1;
			}
			drop(asked);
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
		for index in 0..count {
			let pixels = pixel(index).repeat(16 * 16);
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
			asked: Mutex::new(HashMap::new()),
		})
	}

	/// The flat color baked for `/photos/<index>`, distinct per row.
	fn pixel(index: u128) -> [u8; 4] {
		[index as u8, (index >> 8) as u8, 7, 255]
	}

	/// Which photo `image` shows, by its baked color.
	fn shows(image: &RenderImage) -> u128 {
		let bytes = image.as_bytes(0).expect("frame");
		bytes[0] as u128 | (bytes[1] as u128) << 8
	}

	const TILE: usize = 16 * 16 * 4;

	/// Draw `rows` as one frame: every row asks for its tile, in order.
	fn draw(shared: &Shared, rows: &[Row]) -> Vec<Option<Arc<RenderImage>>> {
		rows.iter().map(|row| shared.thumb(row, true)).collect()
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
	/// margin, through a cache that holds 150 tiles. Rows stay pinned for
	/// two frames after they leave, so the cache may hold up to three
	/// screens while scrolling, and comes back under its budget once the
	/// screen settles. Evicted rows are asked for again only when drawn.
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
			peak = peak.max(shared.held().0);
			// Keep drawing this screen until the rows that left are evicted.
			let mut frames = 0;
			while shared.held().0 > budget {
				draw(&shared, &rows[start..end]);
				peak = peak.max(shared.held().0);
				frames += 1;
				assert!(frames < 400, "never settled: {:?}", shared.held());
				tokio::time::sleep(Duration::from_millis(2)).await;
			}
			let (bytes, held) = shared.held();
			assert!(bytes <= budget, "{bytes} > {budget}");
			assert!(held <= 150);
		}
		let asked: usize = fake.requests.lock().unwrap().iter().sum();
		tracing::info!(peak, budget, asked, "scrolled 10k");
		assert!(
			peak <= 3 * 60 * tile,
			"at most three screens are pinned: {peak}"
		);
		assert!(asked >= 10_000, "every photo was asked for");
	}

	/// 40 rows on screen through a cache that holds 30 tiles. The rows on
	/// screen are pinned, so every row is asked for once, keeps its own
	/// tile, and the redraws stop once every tile has landed.
	#[tokio::test]
	async fn rows_on_screen_past_the_budget_settle() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(40, dir.path());
		let budget = 30 * TILE;
		let shared = Shared::new(budget);
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(shared.clone(), fake.clone(), tx));
		let rows: Vec<Row> = (0..40).map(|i| row(i, ContentKind::Image)).collect();

		// Draw a frame only when a landing asks for one, as the app does.
		draw(&shared, &rows);
		let mut frames = 1;
		let mut dropped = 0;
		loop {
			let next = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await;
			let Ok(Some(landing)) = next else {
				break;
			};
			dropped += landing.dropped.len();
			if landing.redraw {
				draw(&shared, &rows);
				frames += 1;
				assert!(frames < 50, "redraws never settle");
			}
		}

		// Then many more frames, as scrolling in place or hovering draws.
		let settled = fake.requests.lock().unwrap().iter().sum::<usize>();
		for _ in 0..100 {
			let drawn = draw(&shared, &rows);
			for (index, image) in drawn.iter().enumerate() {
				let image = image.as_ref().expect("every row on screen keeps its tile");
				assert_eq!(
					shows(image),
					index as u128,
					"row {index} shows its own tile"
				);
			}
			tokio::time::sleep(Duration::from_millis(2)).await;
		}
		while let Ok(landing) = rx.try_recv() {
			dropped += landing.dropped.len();
			assert!(!landing.redraw, "nothing new landed, so nothing redraws");
		}

		let asked = fake.asked.lock().unwrap().clone();
		let requests: usize = fake.requests.lock().unwrap().iter().sum();
		tracing::info!(frames, requests, "40 rows past a 30 tile budget");
		assert_eq!(requests, settled, "requests stop once every row landed");
		assert_eq!(requests, 40);
		assert!(
			(0..40).all(|index| asked.get(&index) == Some(&1)),
			"{asked:?}"
		);
		assert_eq!(dropped, 0, "no row on screen was evicted");
		assert_eq!(shared.held(), (40 * TILE, 40), "kept past the budget");
	}

	/// Scrolling off rows that passed the budget lets them go: the rows no
	/// longer drawn are evicted and the cache comes back under budget, while
	/// the rows on screen keep their tiles.
	#[tokio::test]
	async fn rows_scrolled_away_are_evicted_back_under_budget() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(50, dir.path());
		let budget = 30 * TILE;
		let shared = Shared::new(budget);
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(shared.clone(), fake.clone(), tx));
		let rows: Vec<Row> = (0..50).map(|i| row(i, ContentKind::Image)).collect();

		draw_until_loaded(&shared, &rows[..40]).await;
		assert_eq!(shared.held(), (40 * TILE, 40));

		// Scroll to rows 40..50.
		let screen = &rows[40..];
		let mut frames = 0;
		loop {
			let drawn = draw(&shared, screen);
			frames += 1;
			if drawn.iter().all(Option::is_some) && shared.held().0 <= budget {
				break;
			}
			assert!(
				frames < 400,
				"never came back under budget: {:?}",
				shared.held()
			);
			tokio::time::sleep(Duration::from_millis(5)).await;
		}
		// A few more frames: nothing else goes.
		for _ in 0..20 {
			for (row, image) in screen.iter().zip(draw(&shared, screen)) {
				let image = image.expect("rows on screen keep their tiles");
				assert_eq!(shows(&image), index_of(&row.sd_path).unwrap());
			}
			tokio::time::sleep(Duration::from_millis(5)).await;
		}

		let mut dropped = 0;
		while let Ok(landing) = rx.try_recv() {
			dropped += landing.dropped.len();
		}
		let state = shared.lock();
		assert!(state.lru.bytes() <= budget);
		assert_eq!(state.lru.len(), 30);
		assert!(rows[40..].iter().all(|row| state.lru.contains(&row.id)));
		drop(state);
		assert_eq!(dropped, 20, "the 20 oldest rows that left were dropped");
		let asked = fake.asked.lock().unwrap().clone();
		assert!(asked.values().all(|times| *times == 1), "{asked:?}");
		tracing::info!(frames, dropped, "scrolled away");
	}
}
