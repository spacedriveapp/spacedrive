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
//!
//! Frames are counted per window. Each window root announces its paints
//! ([`crate::begin_paint`]), and a window's rows stay pinned for the two
//! paints of that window after the one that drew them, however many other
//! windows paint meanwhile and however long a paint stalls. A draw from no
//! announced window falls back to telling frames apart by the time between
//! draws, which is only sound for one window.
//!
//! Past a ceiling, [`CEILING`] budgets, the rows on screen drawn longest ago
//! go too, which bounds memory even if the rows on screen are misjudged.
//! Such a row is capped: it shows its icon and is not asked about again
//! until it leaves the screen, so the ceiling cannot restart the loop. Its
//! image is dropped only once a later frame has drawn the row without it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Entity, RenderImage, SharedString};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::Notify;

use sd_native_model::{Row, RowId, ThemeMode, ThumbEpoch, ThumbProvider};
use sd_native_services::wire::{ContentKind, SdPath, TileIdentity};
use sd_native_services::ThumbsClient;

use crate::batch::{Batcher, Screen, Stamp, WindowKey};
use crate::cache::{Lru, BUDGET, CEILING};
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
	/// Images evicted from the cache, none of them drawn in the frame being
	/// drawn, to drop from gpui's atlas.
	pub dropped: Vec<Arc<RenderImage>>,
	/// A row on screen got its tile, so the windows redraw.
	pub redraw: bool,
}

/// Where the provider reads the time a row is drawn, to tell frames apart.
pub type Clock = Box<dyn Fn() -> Instant + Send + Sync>;

/// What the view side and the worker share.
pub struct Shared {
	state: Mutex<State>,
	wake: Notify,
	clock: Clock,
	/// Woken passes the worker has started and finished, so tests wait on
	/// the worker instead of sleeping.
	#[cfg(test)]
	passes: tokio::sync::watch::Sender<(u64, u64)>,
}

struct State {
	batch: Batcher<RowId, SdPath, TileIdentity>,
	lru: Lru<RowId, Arc<RenderImage>>,
	screen: Screen<RowId>,
	/// Bytes the rows on screen may hold before the ones drawn longest ago
	/// are evicted anyway.
	ceiling: usize,
	/// The window whose paint is being drawn, once one has announced it.
	window: Option<WindowKey>,
	/// Images taken from the cache while their row was on screen, replaced
	/// or capped, and every window's frame when that happened. Each is
	/// dropped once its row is drawn in a later frame in each window that
	/// showed it, with its new tile or its icon, or has left the screen;
	/// never in a frame that may still draw it.
	retired: Vec<(RowId, Arc<RenderImage>, Stamp)>,
	/// Whether the rows on screen passing the budget has been logged.
	over_logged: bool,
	landed: u64,
}

impl State {
	/// A view drew `id`. True when that started a frame in its window. Rows
	/// the frame let go of stop being capped, so drawing one again asks for
	/// it, with no `trim` needed to notice.
	fn draw(&mut self, id: RowId, now: Instant) -> bool {
		let started = self.screen.draw_in(self.window, id, now);
		self.release_unpinned();
		started
	}

	fn release_unpinned(&mut self) {
		for key in self.screen.take_unpinned() {
			self.batch.release_capped(&key);
		}
	}

	/// Evict the least recently used rows off screen until the budget is
	/// met, then rows on screen down to the ceiling. Returns the images to
	/// drop from the atlas.
	fn trim(&mut self) -> Vec<Arc<RenderImage>> {
		let State {
			batch,
			lru,
			screen,
			ceiling,
			retired,
			over_logged,
			..
		} = self;
		let mut dropped = Vec::new();
		for (key, image) in lru.trim(|key| screen.is_drawn(key)) {
			batch.forget(&key);
			dropped.push(image);
		}
		if lru.bytes() > *ceiling {
			// The rows drawn longest ago go first; the ones drawn in this
			// frame go last. Each is capped, not forgotten, so drawing it
			// again asks for nothing, and its image is retired, not dropped,
			// since the frame being drawn may still show it.
			let stamp = screen.stamp();
			let mut capped = 0;
			for key in screen.oldest_first() {
				if lru.bytes() <= *ceiling {
					break;
				}
				if let Some(image) = lru.remove(&key) {
					batch.cap(key);
					retired.push((key, image, stamp.clone()));
					capped += 1;
				}
			}
			tracing::debug!(
				capped,
				tiles = lru.len(),
				ceiling_mib = *ceiling / (1024 * 1024),
				"the rows on screen pass the thumbnail ceiling; capping the oldest"
			);
		}
		batch.release(|key| screen.is_drawn(key));
		let (kept, gone): (Vec<_>, Vec<_>) = std::mem::take(retired)
			.into_iter()
			.partition(|(key, _, at)| screen.shown_since(key, at));
		*retired = kept;
		dropped.extend(gone.into_iter().map(|(_, image, _)| image));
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
		Self::with_clock(
			budget,
			budget.saturating_mul(CEILING),
			Box::new(Instant::now),
		)
	}

	/// A provider over `clock`, whose rows on screen may hold `ceiling`
	/// bytes.
	pub fn with_clock(budget: usize, ceiling: usize, clock: Clock) -> Arc<Self> {
		Arc::new(Shared {
			state: Mutex::new(State {
				batch: Batcher::default(),
				lru: Lru::new(budget),
				screen: Screen::default(),
				ceiling: ceiling.max(budget),
				window: None,
				retired: Vec::new(),
				over_logged: false,
				landed: 0,
			}),
			wake: Notify::new(),
			clock,
			#[cfg(test)]
			passes: tokio::sync::watch::channel((0, 0)).0,
		})
	}

	/// A woken pass begins; it reads every draw made before this.
	#[cfg(test)]
	fn pass_started(&self) {
		self.passes.send_modify(|(started, _)| *started += 1);
	}

	/// The pass is done: its request answered, its tiles read, its landing
	/// sent.
	#[cfg(test)]
	fn pass_finished(&self) {
		self.passes
			.send_modify(|(started, finished)| *finished = *started);
	}

	fn lock(&self) -> MutexGuard<'_, State> {
		self.state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
	}

	/// `window` is about to paint, so the rows drawn from now on are its
	/// frame. Call it once per paint, before any view draws, as
	/// [`crate::begin_paint`] does for the window root. Frames are then
	/// counted per window, not by the time between draws.
	pub fn begin_paint(&self, window: WindowKey) {
		let mut state = self.lock();
		state.window = Some(window);
		state.screen.begin(window);
	}

	/// The frame each window that announced its paints is in.
	pub fn frames(&self) -> Vec<(WindowKey, u64)> {
		self.lock().screen.frames()
	}

	/// Windows that announced a paint and are not `open` have closed: the
	/// rows only they drew are no longer on screen.
	pub fn retain_windows(&self, open: impl Fn(WindowKey) -> bool) {
		let mut state = self.lock();
		state.screen.retain_windows(open);
		state.release_unpinned();
	}

	/// The row's tile if it is cached; else record that it is wanted.
	pub fn thumb(&self, row: &Row, visible: bool) -> Option<Arc<RenderImage>> {
		if !wants_tile(row) {
			return None;
		}
		let now = visible.then(|| (self.clock)());
		let mut state = self.lock();
		// A new frame over the budget may have rows off screen to evict, and
		// images retired in the last frame may be free to drop.
		let started = now.is_some_and(|now| state.draw(row.id, now));
		let trim = started && (state.lru.over_budget() || !state.retired.is_empty());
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
	/// What the views and the worker share, for [`crate::begin_paint`].
	pub fn shared(&self) -> Arc<Shared> {
		self.shared.clone()
	}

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
			#[cfg(test)]
			shared.pass_started();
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
					#[cfg(test)]
					shared.pass_finished();
					continue;
				}
			}
		}

		// After a frame: evict the rows that left the screen.
		let mut landing = Landing {
			dropped: shared.lock().trim(),
			redraw: false,
		};
		// Once a pass, not once a tile: follow cache files the daemon
		// replaced or reinitialized. Rows that found no tile in the old file
		// are asked about again, and the windows redraw so the ones on
		// screen are.
		if tiles.refresh() {
			let mut state = shared.lock();
			let retried = state.batch.retry_missing();
			for key in &retried {
				deadlines.remove(key);
			}
			landing.redraw |= retried.iter().any(|key| state.screen.is_drawn(key));
		}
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
						let stamp = state.screen.stamp();
						state.retired.push((key, old, stamp));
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
		#[cfg(test)]
		shared.pass_finished();
	}
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;
	use std::sync::atomic::{AtomicU64, Ordering};

	use async_trait::async_trait;
	use sd_native_services::wire::{EntryKind, ThumbRequestOutput, ThumbSource};
	use uuid::Uuid;

	use super::*;
	use crate::batch::Phase;

	/// A daemon whose every `/photos/<n>` has a tile baked in one cache.
	struct FakeDaemon {
		source: Uuid,
		cache: PathBuf,
		requests: Mutex<Vec<usize>>,
		/// How many times each `/photos/<n>` was asked for.
		asked: Mutex<HashMap<u128, usize>>,
		/// The `/photos/<n>` the daemon answers with no tile.
		withheld: Mutex<Vec<u128>>,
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
					let withheld = self.withheld.lock().unwrap();
					index_of(path)
						.filter(|index| !withheld.contains(index))
						.map(|index| TileIdentity {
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
		daemon_of(count, dir, 16)
	}

	/// A daemon whose tiles are `edge` px square.
	fn daemon_of(count: u128, dir: &std::path::Path, edge: u32) -> Arc<FakeDaemon> {
		let cache = dir.join("thumbs.pvcache");
		let mut writer = sd_pvcache::Pvcache::open_or_create(&cache, edge, edge).expect("cache");
		for index in 0..count {
			let pixels = pixel(index).repeat((edge * edge) as usize);
			let frame = sd_pvcache::Frame {
				content_width: edge,
				content_height: edge,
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
			withheld: Mutex::new(Vec::new()),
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

	/// A frame's length on the test clock, 60 fps.
	const FRAME_MICROS: u64 = 16_000;

	/// The time between two windows' paints, or between two stalls in one
	/// paint, in the tests that need more than `FRAME_GAP` (4 ms).
	const WINDOW_GAP_MICROS: u64 = 5_000;

	/// A provider on a clock only the test moves, so frames are told apart
	/// the same way however fast the machine runs. A frame's draws share one
	/// instant; the next frame starts a frame's length later. The tests never
	/// sleep: they wait for the worker's passes with [`pass`].
	struct Rig {
		shared: Arc<Shared>,
		micros: Arc<AtomicU64>,
	}

	impl Rig {
		fn new(budget: usize) -> Self {
			Self::with_ceiling(budget, budget * CEILING)
		}

		fn with_ceiling(budget: usize, ceiling: usize) -> Self {
			let base = Instant::now();
			let micros = Arc::new(AtomicU64::new(0));
			let read = micros.clone();
			let clock: Clock =
				Box::new(move || base + Duration::from_micros(read.load(Ordering::Relaxed)));
			Rig {
				shared: Shared::with_clock(budget, ceiling, clock),
				micros,
			}
		}

		/// Move the clock to the next frame.
		fn next_frame(&self) {
			self.micros.fetch_add(FRAME_MICROS, Ordering::Relaxed);
		}

		fn advance(&self, micros: u64) {
			self.micros.fetch_add(micros, Ordering::Relaxed);
		}

		/// `window` paints `rows`, announced as the window root does: one
		/// [`WINDOW_GAP_MICROS`] after whatever painted before it, with
		/// every draw of the paint at one instant.
		fn paint(&self, window: WindowKey, rows: &[Row]) -> Vec<Option<Arc<RenderImage>>> {
			self.advance(WINDOW_GAP_MICROS);
			self.shared.begin_paint(window);
			rows.iter()
				.map(|row| self.shared.thumb(row, true))
				.collect()
		}

		/// One paint of `window` whose draws stall `stalls` times for
		/// [`WINDOW_GAP_MICROS`], as a heavy frame's draws can: rows drawn
		/// either side of a stall are further apart than `FRAME_GAP`.
		fn paint_stalling(
			&self,
			window: WindowKey,
			rows: &[Row],
			stalls: usize,
		) -> Vec<Option<Arc<RenderImage>>> {
			self.advance(FRAME_MICROS);
			self.shared.begin_paint(window);
			let mut drawn = Vec::new();
			for (index, part) in rows.chunks(rows.len().div_ceil(stalls + 1)).enumerate() {
				if index > 0 {
					self.advance(WINDOW_GAP_MICROS);
				}
				drawn.extend(part.iter().map(|row| self.shared.thumb(row, true)));
			}
			drawn
		}

		/// Draw `rows` as the next frame: every row asks for its tile, in
		/// order.
		fn draw(&self, rows: &[Row]) -> Vec<Option<Arc<RenderImage>>> {
			self.next_frame();
			rows.iter()
				.map(|row| self.shared.thumb(row, true))
				.collect()
		}
	}

	/// How long a test waits on the worker before it fails. Only a guard
	/// against a hang; no test relies on it to pass.
	const STUCK: Duration = Duration::from_secs(10);

	/// Wake the worker and wait until a pass that began after every draw so
	/// far has finished: its request answered, its tiles read and its
	/// landing sent.
	async fn pass(shared: &Shared) {
		let mut passes = shared.passes.subscribe();
		let after = passes.borrow().0;
		shared.wake.notify_one();
		let finished = passes.wait_for(|(_, finished)| *finished > after);
		tokio::time::timeout(STUCK, finished)
			.await
			.expect("the worker never finished a pass")
			.expect("the provider is gone");
	}

	/// Draw `rows` a frame at a time until every tile is cached.
	async fn draw_until_loaded(rig: &Rig, rows: &[Row]) {
		for _ in 0..400 {
			let loaded = rig
				.draw(rows)
				.iter()
				.filter(|image| image.is_some())
				.count();
			if loaded == rows.len() {
				return;
			}
			pass(&rig.shared).await;
		}
		panic!("tiles never loaded");
	}

	#[tokio::test]
	async fn a_frame_is_one_request_and_its_tiles_land() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(20, dir.path());
		let rig = Rig::new(BUDGET);
		let shared = rig.shared.clone();
		let (tx, mut rx) = unbounded_channel();
		tokio::spawn(run(shared.clone(), fake.clone(), tx));

		let rows: Vec<Row> = (0..20).map(|i| row(i, ContentKind::Image)).collect();
		for image in rig.draw(&rows) {
			assert!(image.is_none(), "the icon shows first");
		}
		draw_until_loaded(&rig, &rows).await;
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
		pass(&shared).await;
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
		let rig = Rig::new(budget);
		let shared = rig.shared.clone();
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
			draw_until_loaded(&rig, &rows[start..end]).await;
			peak = peak.max(shared.held().0);
			// Keep drawing this screen until the rows that left are evicted.
			let mut frames = 0;
			while shared.held().0 > budget {
				rig.draw(&rows[start..end]);
				peak = peak.max(shared.held().0);
				frames += 1;
				assert!(frames < 400, "never settled: {:?}", shared.held());
				pass(&shared).await;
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
		let rig = Rig::new(budget);
		let shared = rig.shared.clone();
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(shared.clone(), fake.clone(), tx));
		let rows: Vec<Row> = (0..40).map(|i| row(i, ContentKind::Image)).collect();

		// Draw a frame only when a landing asks for one, as the app does.
		let (frames, mut dropped, _) = settle(&rig, &mut rx, &rows).await;

		// Then many more frames, as scrolling in place or hovering draws.
		let settled = fake.requests.lock().unwrap().iter().sum::<usize>();
		for _ in 0..100 {
			let drawn = rig.draw(&rows);
			for (index, image) in drawn.iter().enumerate() {
				let image = image.as_ref().expect("every row on screen keeps its tile");
				assert_eq!(
					shows(image),
					index as u128,
					"row {index} shows its own tile"
				);
			}
			pass(&shared).await;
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
		let rig = Rig::new(budget);
		let shared = rig.shared.clone();
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(shared.clone(), fake.clone(), tx));
		let rows: Vec<Row> = (0..50).map(|i| row(i, ContentKind::Image)).collect();

		draw_until_loaded(&rig, &rows[..40]).await;
		assert_eq!(shared.held(), (40 * TILE, 40));

		// Scroll to rows 40..50.
		let screen = &rows[40..];
		let mut frames = 0;
		loop {
			let drawn = rig.draw(screen);
			frames += 1;
			if drawn.iter().all(Option::is_some) && shared.held().0 <= budget {
				break;
			}
			assert!(
				frames < 400,
				"never came back under budget: {:?}",
				shared.held()
			);
			pass(&shared).await;
		}
		// A few more frames: nothing else goes.
		for _ in 0..20 {
			for (row, image) in screen.iter().zip(rig.draw(screen)) {
				let image = image.expect("rows on screen keep their tiles");
				assert_eq!(shows(&image), index_of(&row.sd_path).unwrap());
			}
			pass(&shared).await;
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

	/// Drives `rows` the way the app does: a frame now, then another each
	/// time the worker's landings ask for one, until a pass after the last
	/// frame asks for none. Returns the frames drawn, the images dropped and
	/// the most bytes held after a frame.
	async fn settle(
		rig: &Rig,
		rx: &mut tokio::sync::mpsc::UnboundedReceiver<Landing>,
		rows: &[Row],
	) -> (usize, usize, usize) {
		rig.draw(rows);
		let mut frames = 1;
		let mut dropped = 0;
		let mut peak = rig.shared.held().0;
		loop {
			pass(&rig.shared).await;
			let mut redraw = false;
			while let Ok(landing) = rx.try_recv() {
				dropped += landing.dropped.len();
				redraw |= landing.redraw;
			}
			if !redraw {
				break;
			}
			rig.draw(rows);
			peak = peak.max(rig.shared.held().0);
			frames += 1;
			assert!(frames < 50, "redraws never settle");
		}
		(frames, dropped, peak)
	}

	/// B1: the selected file drawn by the grid cell, the inspector and Quick
	/// Preview in one frame. Row 39 is drawn three extra times each frame,
	/// among 40 rows past a 30-tile budget. A repeat starts no frame, so no
	/// row on screen loses its pin: each is asked for once, keeps its own
	/// tile and is never dropped, and the redraws stop.
	#[tokio::test]
	async fn a_row_drawn_four_times_a_frame_keeps_the_screen_pinned() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(40, dir.path());
		let budget = 30 * TILE;
		let rig = Rig::new(budget);
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(rig.shared.clone(), fake.clone(), tx));
		let rows: Vec<Row> = (0..40).map(|i| row(i, ContentKind::Image)).collect();
		let mut drawn = rows.clone();
		for at in [30, 20, 10] {
			drawn.insert(at, rows[39].clone());
		}
		assert_eq!(drawn.len(), 43);

		let (frames, mut dropped, _) = settle(&rig, &mut rx, &drawn).await;
		let settled: usize = fake.requests.lock().unwrap().iter().sum();
		for _ in 0..200 {
			for (row, image) in drawn.iter().zip(rig.draw(&drawn)) {
				let image = image.expect("every row on screen keeps its tile");
				assert_eq!(shows(&image), index_of(&row.sd_path).unwrap());
			}
			pass(&rig.shared).await;
		}
		while let Ok(landing) = rx.try_recv() {
			dropped += landing.dropped.len();
			assert!(!landing.redraw, "nothing new landed, so nothing redraws");
		}

		let asked = fake.asked.lock().unwrap().clone();
		let requests: usize = fake.requests.lock().unwrap().iter().sum();
		tracing::info!(frames, requests, dropped, "row 39 drawn four times a frame");
		assert_eq!(requests, settled, "requests stop once every row landed");
		assert_eq!(requests, 40);
		assert!(
			(0..40).all(|index| asked.get(&index) == Some(&1)),
			"{asked:?}"
		);
		assert_eq!(dropped, 0, "no row on screen was dropped");
		assert_eq!(rig.shared.held(), (40 * TILE, 40));
	}

	/// B2: a scrollbar drag. 100 screens of 40 rows that share no row, one a
	/// frame, through a 60-tile budget and a 100-tile ceiling. Frames still
	/// turn over, so the rows that left are let go: the cache never passes
	/// the ceiling, and once the drag stops it comes back under budget.
	#[tokio::test]
	async fn disjoint_screens_stay_under_the_ceiling() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(4_000, dir.path());
		let budget = 60 * TILE;
		let ceiling = 100 * TILE;
		let rig = Rig::with_ceiling(budget, ceiling);
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(rig.shared.clone(), fake.clone(), tx));
		tokio::spawn(async move { while rx.recv().await.is_some() {} });
		let rows: Vec<Row> = (0..4_000).map(|i| row(i, ContentKind::Image)).collect();

		let mut peak = 0;
		for screen in rows.chunks(40) {
			rig.draw(screen);
			peak = peak.max(rig.shared.held().0);
			// The worker lands the screen before the next frame.
			pass(&rig.shared).await;
			peak = peak.max(rig.shared.held().0);
			assert!(
				peak <= ceiling,
				"{} tiles held past a {}-tile ceiling",
				peak / TILE,
				ceiling / TILE
			);
		}
		assert!(peak > budget, "the drag passed the budget: {}", peak / TILE);

		// The drag stops on the last screen.
		let screen = &rows[3_960..];
		let mut frames = 0;
		loop {
			let drawn = rig.draw(screen);
			peak = peak.max(rig.shared.held().0);
			frames += 1;
			if drawn.iter().all(Option::is_some) && rig.shared.held().0 <= budget {
				break;
			}
			assert!(
				frames < 400,
				"never came back under budget: {:?}",
				rig.shared.held()
			);
			pass(&rig.shared).await;
		}
		assert!(peak <= ceiling);
		let asked: usize = fake.requests.lock().unwrap().iter().sum();
		tracing::info!(peak_tiles = peak / TILE, asked, frames, "scrollbar drag");
	}

	/// 60 rows on screen through a 10-tile budget, so a 40-tile ceiling:
	/// more rows on screen than fit under it. The 20 drawn longest ago are
	/// capped and keep their icons. None is asked for again while it stays
	/// on screen, so the cache sits at the ceiling frame after frame with
	/// one request per row and no redraws, not the loop B1 brought back.
	#[tokio::test]
	async fn rows_on_screen_past_the_ceiling_are_capped_without_a_loop() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(60, dir.path());
		let budget = 10 * TILE;
		let ceiling = budget * CEILING;
		let rig = Rig::new(budget);
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(rig.shared.clone(), fake.clone(), tx));
		let rows: Vec<Row> = (0..60).map(|i| row(i, ContentKind::Image)).collect();

		let (frames, mut dropped, mut peak) = settle(&rig, &mut rx, &rows).await;
		let settled: usize = fake.requests.lock().unwrap().iter().sum();
		for _ in 0..200 {
			let drawn = rig.draw(&rows);
			peak = peak.max(rig.shared.held().0);
			let mut shown = 0;
			for (row, image) in rows.iter().zip(drawn) {
				if let Some(image) = image {
					assert_eq!(shows(&image), index_of(&row.sd_path).unwrap());
					shown += 1;
				}
			}
			assert_eq!(shown, 40, "the rows under the ceiling keep their tiles");
			pass(&rig.shared).await;
		}
		while let Ok(landing) = rx.try_recv() {
			dropped += landing.dropped.len();
			assert!(!landing.redraw, "nothing new landed, so nothing redraws");
		}

		let asked = fake.asked.lock().unwrap().clone();
		let requests: usize = fake.requests.lock().unwrap().iter().sum();
		tracing::info!(frames, requests, dropped, "60 rows past a 40-tile ceiling");
		assert!(peak <= ceiling, "{} tiles held", peak / TILE);
		assert_eq!(rig.shared.held(), (ceiling, 40), "held at the ceiling");
		assert_eq!(requests, settled, "no request after the screen settled");
		assert_eq!(requests, 60);
		assert!(
			(0..60).all(|index| asked.get(&index) == Some(&1)),
			"each row asked for once: {asked:?}"
		);
		assert_eq!(dropped, 20, "each capped row's image dropped once");
	}

	/// What one of the big tests below sees of its windows.
	struct Outcome {
		/// Frames drawn before the redraws stopped.
		settle_frames: usize,
		requests: usize,
		asked_once: bool,
		dropped: usize,
		held: (usize, usize),
		/// Rows missing their tile, and redraws asked for, over the frames
		/// drawn after that.
		missing: usize,
		redraws: usize,
		frames: usize,
	}

	/// Paint `windows`, one slice of `rows` each, as the app does: every
	/// window in turn each frame, a frame now and another each time a
	/// landing asks for one, until a pass after the last frame asks for
	/// none; then `after` more frames, as hovering or an animation paints,
	/// checking every row shows its own tile.
	async fn paint_windows(
		rig: &Rig,
		fake: &FakeDaemon,
		rx: &mut tokio::sync::mpsc::UnboundedReceiver<Landing>,
		windows: &[&[Row]],
		after: usize,
		paint: impl Fn(&Rig, WindowKey, &[Row]) -> Vec<Option<Arc<RenderImage>>>,
	) -> Outcome {
		let mut dropped = 0;
		let mut settle_frames = 0;
		loop {
			for (window, rows) in windows.iter().enumerate() {
				paint(rig, window as WindowKey + 1, rows);
			}
			settle_frames += 1;
			pass(&rig.shared).await;
			let mut redraw = false;
			while let Ok(landing) = rx.try_recv() {
				dropped += landing.dropped.len();
				redraw |= landing.redraw;
			}
			if !redraw {
				break;
			}
			assert!(settle_frames < 50, "redraws never settle");
		}
		let settled: usize = fake.requests.lock().unwrap().iter().sum();

		let mut missing = 0;
		let mut redraws = 0;
		for _ in 0..after {
			for (window, rows) in windows.iter().enumerate() {
				for (row, image) in rows.iter().zip(paint(rig, window as WindowKey + 1, rows)) {
					match image {
						Some(image) => assert_eq!(shows(&image), index_of(&row.sd_path).unwrap()),
						None => missing += 1,
					}
				}
			}
			pass(&rig.shared).await;
			while let Ok(landing) = rx.try_recv() {
				dropped += landing.dropped.len();
				redraws += usize::from(landing.redraw);
			}
		}
		let asked = fake.asked.lock().unwrap().clone();
		let requests: usize = fake.requests.lock().unwrap().iter().sum();
		assert_eq!(requests, settled, "no request after the screen settled");
		Outcome {
			settle_frames,
			requests,
			asked_once: asked.len() == windows.iter().map(|rows| rows.len()).sum::<usize>()
				&& asked.values().all(|times| *times == 1),
			dropped,
			held: rig.shared.held(),
			missing,
			redraws,
			frames: settle_frames + after,
		}
	}

	/// The full 384 px tile the daemon bakes, decoded.
	const FULL_TILE: usize = 384 * 384 * 4;

	/// N1: four windows, each showing its own 60 rows of a listing whose
	/// tiles pass the 128 MiB budget together, painted 5 ms apart, as gpui
	/// paints windows. Each window paints once every four of the old
	/// logic's frames, so its rows lost their pins before it painted
	/// again, were evicted, asked for again, landed, redrew every window,
	/// and so on forever. Counted per window, every row is asked for once,
	/// keeps its tile, and the redraws stop.
	#[tokio::test]
	async fn four_windows_painted_apart_keep_their_rows() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon_of(240, dir.path(), 384);
		let rig = Rig::new(BUDGET);
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(rig.shared.clone(), fake.clone(), tx));
		let rows: Vec<Row> = (0..240).map(|i| row(i, ContentKind::Image)).collect();
		let windows: Vec<&[Row]> = rows.chunks(60).collect();
		const {
			assert!(
				240 * FULL_TILE > BUDGET,
				"together the windows pass the budget"
			)
		};
		assert!(windows.iter().all(|rows| rows.len() * FULL_TILE < BUDGET));

		let outcome = paint_windows(&rig, &fake, &mut rx, &windows, 200, Rig::paint).await;
		tracing::info!(
			frames = outcome.frames,
			requests = outcome.requests,
			"four windows"
		);
		assert_eq!(outcome.requests, 240, "each row is requested once");
		assert!(outcome.asked_once);
		assert_eq!(outcome.missing, 0, "no row on screen is missing its tile");
		assert_eq!(outcome.redraws, 0, "no redraw loop");
		assert_eq!(outcome.dropped, 0);
		assert_eq!(outcome.held, (240 * FULL_TILE, 240));
		assert!(outcome.frames >= 200 && outcome.settle_frames < 50);
	}

	/// N1: one window whose paint stalls three times for 5 ms, each stall
	/// the old logic's frame boundary, so one real frame was four of its
	/// frames and the rows drawn first lost their pins before the frame was
	/// over. A paint is one frame however long it stalls.
	#[tokio::test]
	async fn three_stalls_in_one_paint_keep_the_screen_pinned() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon_of(240, dir.path(), 384);
		let rig = Rig::new(BUDGET);
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(rig.shared.clone(), fake.clone(), tx));
		let rows: Vec<Row> = (0..240).map(|i| row(i, ContentKind::Image)).collect();

		let outcome = paint_windows(&rig, &fake, &mut rx, &[&rows], 200, |rig, window, rows| {
			rig.paint_stalling(window, rows, 3)
		})
		.await;
		tracing::info!(
			frames = outcome.frames,
			requests = outcome.requests,
			"three stalls"
		);
		assert_eq!(outcome.requests, 240, "each row is requested once");
		assert!(outcome.asked_once);
		assert_eq!(outcome.missing, 0, "no row on screen is missing its tile");
		assert_eq!(outcome.redraws, 0, "no redraw loop");
		assert_eq!(outcome.dropped, 0);
		assert_eq!(outcome.held, (240 * FULL_TILE, 240));
		assert!(outcome.frames >= 200 && outcome.settle_frames < 50);
	}

	/// N3: a paint that takes longer than a frame's gap is still one
	/// frame, however many times it stalls. Small tiles, a 60-tile
	/// budget, nine stalls.
	#[tokio::test]
	async fn a_slow_paint_is_still_one_frame() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(100, dir.path());
		let rig = Rig::new(60 * TILE);
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(rig.shared.clone(), fake.clone(), tx));
		let rows: Vec<Row> = (0..100).map(|i| row(i, ContentKind::Image)).collect();

		let outcome = paint_windows(&rig, &fake, &mut rx, &[&rows], 100, |rig, window, rows| {
			rig.paint_stalling(window, rows, 9)
		})
		.await;
		assert_eq!(outcome.requests, 100);
		assert!(outcome.asked_once);
		assert_eq!(
			(outcome.missing, outcome.redraws, outcome.dropped),
			(0, 0, 0)
		);
		assert_eq!(outcome.held, (100 * TILE, 100));
	}

	/// N4: a window that does not paint keeps its rows pinned however
	/// often another paints, and lets go once it has painted without them.
	#[tokio::test]
	async fn a_window_that_does_not_paint_keeps_its_rows() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(80, dir.path());
		let rig = Rig::new(30 * TILE);
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(rig.shared.clone(), fake.clone(), tx));
		let rows: Vec<Row> = (0..80).map(|i| row(i, ContentKind::Image)).collect();
		let (idle, busy) = (&rows[..40], &rows[40..]);

		let outcome = paint_windows(&rig, &fake, &mut rx, &[idle, busy], 0, Rig::paint).await;
		assert_eq!(outcome.held, (80 * TILE, 80), "pinned past the budget");
		// Window 2 paints on its own 50 times; window 1 never does.
		for _ in 0..50 {
			rig.paint(2, busy);
			pass(&rig.shared).await;
		}
		assert_eq!(rig.shared.held(), (80 * TILE, 80), "window 1's rows stay");
		// Window 2 paints only 10 of its rows: the other 30 are let go, and
		// window 1's 40, still never repainted, stay.
		for _ in 0..4 {
			rig.paint(2, &busy[..10]);
			pass(&rig.shared).await;
		}
		assert_eq!(rig.shared.held().1, 50);
	}

	/// N2: a capped row keeps its icon only while it is on screen. Once it
	/// has been off screen for the frames a pin lasts, drawing it again
	/// asks for it, with no pass of the worker, and so no `trim`, between.
	#[tokio::test]
	async fn a_capped_row_that_comes_back_asks_again_without_a_trim() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(60, dir.path());
		let budget = 10 * TILE;
		let rig = Rig::new(budget);
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(rig.shared.clone(), fake.clone(), tx));
		let rows: Vec<Row> = (0..60).map(|i| row(i, ContentKind::Image)).collect();

		let (frames, _, _) = settle(&rig, &mut rx, &rows).await;
		assert!(frames < 50);
		let capped =
			|row: &Row| matches!(rig.shared.lock().batch.phase(&row.id), Some(Phase::Capped));
		let first = rows.iter().filter(|row| capped(row)).count();
		assert_eq!(first, 20, "the 20 drawn longest ago were capped");
		// Scroll away for the frames a pin lasts, then straight back.
		let elsewhere: Vec<Row> = (100..110).map(|i| row(i, ContentKind::Image)).collect();
		for _ in 0..4 {
			rig.draw(&elsewhere);
		}
		rig.draw(&rows);
		assert_eq!(
			rows.iter().filter(|row| capped(row)).count(),
			0,
			"the rows that came back are asked for again"
		);
	}

	/// A row the daemon had no tile for stays `Missing` while the cache file
	/// stays the same, and is asked about again once the file is replaced, as
	/// a daemon restart does, and then served from the new file.
	#[tokio::test]
	async fn missing_rows_are_retried_after_a_reopen() {
		let dir = tempfile::tempdir().unwrap();
		let fake = daemon(4, dir.path());
		fake.withheld.lock().unwrap().push(3);
		let rig = Rig::new(BUDGET);
		let (tx, mut rx) = unbounded_channel::<Landing>();
		tokio::spawn(run(rig.shared.clone(), fake.clone(), tx));
		tokio::spawn(async move { while rx.recv().await.is_some() {} });
		let rows: Vec<Row> = (0..4).map(|i| row(i, ContentKind::Image)).collect();

		draw_until_loaded(&rig, &rows[..3]).await;
		for _ in 0..3 {
			rig.draw(&rows);
			pass(&rig.shared).await;
		}
		let phase = |row: &Row| rig.shared.lock().batch.phase(&row.id).cloned();
		assert_eq!(phase(&rows[3]), Some(Phase::Missing));
		assert_eq!(fake.asked.lock().unwrap().get(&3), Some(&1), "asked once");

		// The daemon restarts on a new file, which has the tile.
		fake.withheld.lock().unwrap().clear();
		let next = dir.path().join("thumbs.pvcache.tmp");
		let mut writer = sd_pvcache::Pvcache::open_or_create(&next, 16, 16).expect("cache");
		let frame = sd_pvcache::Frame {
			content_width: 16,
			content_height: 16,
			source_width: 1600,
			source_height: 1600,
		};
		// Baked in reverse, so the sampled slots hold other uuids than the old
		// file's. Identical content would rely on the file's creation time to
		// tell the files apart, and NTFS tunneling can carry that over a
		// rename onto the same name.
		for index in (0..4).rev() {
			let pixels = pixel(index).repeat(16 * 16);
			writer
				.write(tile_uuid(index), 1, frame, &pixels)
				.expect("write");
		}
		writer.flush().expect("flush");
		std::fs::rename(&next, &fake.cache).unwrap();

		draw_until_loaded(&rig, &rows).await;
		assert_eq!(fake.asked.lock().unwrap().get(&3), Some(&2), "asked again");
		let image = rig.shared.thumb(&rows[3], true).expect("served");
		assert_eq!(shows(&image), 3);
	}
}
