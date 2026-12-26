//! Which rows to ask the daemon about, and when to stop caring.
//!
//! React batches every cell that asked during one frame into one
//! `thumbs.request`, in draw order (hooks/useHotThumb.ts:50-68@723724b). The
//! same here: every row a view draws this frame is wanted, visible rows
//! first and the prefetch margin after, since the daemon bakes in the order
//! it is given. A flush takes what was wanted since the last one, sends the
//! rows not yet asked about, and cancels pending work for every row that was
//! not drawn again: it scrolled away. The daemon has no cancel op, so a
//! cancelled row's answer and tile are dropped when they arrive.
//!
//! [`Screen`] keeps the rows on screen, which the cache must not evict,
//! counting frames per window.
//!
//! No gpui and no I/O here, so the rules are tested on their own.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::time::{Duration, Instant};

/// Where a row stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase<T> {
	/// Sent to the daemon, not answered.
	Requested,
	/// The daemon named its tile; waiting to read it from the cache.
	Waiting(T),
	/// Read and handed to the view's cache.
	Done,
	/// No tile: the daemon has none for this path, or it never baked.
	Missing,
	/// Evicted while on screen to keep the cache under its ceiling. The row
	/// keeps its icon and is not asked about again until it leaves the
	/// screen: asking would only land it and evict the next.
	Capped,
}

impl<T> Phase<T> {
	fn pending(&self) -> bool {
		matches!(self, Phase::Requested | Phase::Waiting(_))
	}
}

/// One flush: rows to request, in draw order, and rows whose pending work
/// was dropped because they were not drawn again.
#[derive(Debug, PartialEq, Eq)]
pub struct Flush<K, P> {
	pub request: Vec<(K, P)>,
	pub cancelled: Vec<K>,
}

pub struct Batcher<K, P, T> {
	/// Visible rows wanted since the last flush, in draw order.
	visible: Vec<(K, P)>,
	/// Margin rows wanted since the last flush, in the order given.
	margin: Vec<(K, P)>,
	/// Every key in `visible` and `margin`.
	seen: HashSet<K>,
	/// The rows the last flush found drawn.
	live: HashSet<K>,
	phases: HashMap<K, Phase<T>>,
}

impl<K, P, T> Default for Batcher<K, P, T> {
	fn default() -> Self {
		Batcher {
			visible: Vec::new(),
			margin: Vec::new(),
			seen: HashSet::new(),
			live: HashSet::new(),
			phases: HashMap::new(),
		}
	}
}

impl<K, P, T> Batcher<K, P, T>
where
	K: Clone + Eq + Hash,
	T: Clone,
{
	/// A view drew `key` this frame (`visible`), or holds it in its margin.
	/// True when a flush has work to do: the row is not settled yet, or
	/// some other row is pending and may need cancelling.
	pub fn want(&mut self, key: K, path: P, visible: bool) -> bool {
		if self.seen.insert(key.clone()) {
			if visible {
				self.visible.push((key.clone(), path));
			} else {
				self.margin.push((key.clone(), path));
			}
		} else if visible {
			if let Some(at) = self.margin.iter().position(|(k, _)| *k == key) {
				let entry = self.margin.remove(at);
				self.visible.push(entry);
			}
		}
		match self.phases.get(&key) {
			Some(Phase::Done | Phase::Missing | Phase::Capped) => self.has_pending(),
			_ => true,
		}
	}

	/// Whether any row is waiting on the daemon or its cache.
	pub fn has_pending(&self) -> bool {
		self.phases.values().any(Phase::pending)
	}

	/// Close the frame: what to request, and what to cancel.
	pub fn flush(&mut self) -> Flush<K, P> {
		let wanted: Vec<(K, P)> = self
			.visible
			.drain(..)
			.chain(self.margin.drain(..))
			.collect();
		self.seen.clear();
		self.live = wanted.iter().map(|(key, _)| key.clone()).collect();

		let mut cancelled = Vec::new();
		let live = &self.live;
		self.phases.retain(|key, phase| {
			let drop = phase.pending() && !live.contains(key);
			if drop {
				cancelled.push(key.clone());
			}
			!drop
		});

		let request: Vec<(K, P)> = wanted
			.into_iter()
			.filter(|(key, _)| !self.phases.contains_key(key))
			.collect();
		for (key, _) in &request {
			self.phases.insert(key.clone(), Phase::Requested);
		}
		Flush { request, cancelled }
	}

	/// Whether `key` was drawn in the last flushed frame or since.
	pub fn is_live(&self, key: &K) -> bool {
		self.live.contains(key) || self.seen.contains(key)
	}

	/// The daemon answered for `key`. True when there is a tile to read; a
	/// cancelled row's answer is ignored.
	pub fn settle(&mut self, key: &K, tile: Option<T>) -> bool {
		if !matches!(self.phases.get(key), Some(Phase::Requested)) {
			return false;
		}
		let found = tile.is_some();
		let phase = match tile {
			Some(tile) => Phase::Waiting(tile),
			None => Phase::Missing,
		};
		self.phases.insert(key.clone(), phase);
		found
	}

	/// The tile to read for `key`, while the row still wants it.
	pub fn waiting(&self, key: &K) -> Option<T> {
		match self.phases.get(key) {
			Some(Phase::Waiting(tile)) if self.is_live(key) => Some(tile.clone()),
			_ => None,
		}
	}

	/// The tile for `key` was read. True when the view should keep it; false
	/// when the row was cancelled meanwhile, which forgets it so a later
	/// draw asks again.
	pub fn loaded(&mut self, key: &K) -> bool {
		let waiting = matches!(self.phases.get(key), Some(Phase::Waiting(_)));
		if waiting && self.is_live(key) {
			self.phases.insert(key.clone(), Phase::Done);
			return true;
		}
		if waiting {
			self.phases.remove(key);
		}
		false
	}

	/// The tile never appeared in the cache.
	pub fn give_up(&mut self, key: &K) {
		if matches!(self.phases.get(key), Some(Phase::Waiting(_))) {
			self.phases.insert(key.clone(), Phase::Missing);
		}
	}

	/// A cache file was reopened, so a row that found no tile in the old one
	/// may find one now: forget every [`Phase::Missing`] row, so the next
	/// draw asks again. Returns the rows forgotten.
	pub fn retry_missing(&mut self) -> Vec<K> {
		let mut retried = Vec::new();
		self.phases.retain(|key, phase| {
			let missing = matches!(phase, Phase::Missing);
			if missing {
				retried.push(key.clone());
			}
			!missing
		});
		retried
	}

	/// The view's cache dropped `key`; the next draw asks again.
	pub fn forget(&mut self, key: &K) {
		self.phases.remove(key);
	}

	/// The view's cache let `key` go while it was on screen, to stay under
	/// its ceiling: hold it as [`Phase::Capped`].
	pub fn cap(&mut self, key: K) {
		self.phases.insert(key, Phase::Capped);
	}

	/// Forget the capped rows `on_screen` no longer holds, so the next draw
	/// asks again.
	pub fn release(&mut self, on_screen: impl Fn(&K) -> bool) {
		self.phases
			.retain(|key, phase| !matches!(phase, Phase::Capped) || on_screen(key));
	}

	/// `key` left the screen: if it was capped, forget it so the next draw
	/// asks again, with no `trim` needed to notice.
	pub fn release_capped(&mut self, key: &K) {
		if matches!(self.phases.get(key), Some(Phase::Capped)) {
			self.phases.remove(key);
		}
	}

	pub fn phase(&self, key: &K) -> Option<&Phase<T>> {
		self.phases.get(key)
	}

	/// Every row whose tile the daemon named and that is still wanted.
	pub fn all_waiting(&self) -> Vec<(K, T)> {
		self.phases
			.iter()
			.filter_map(|(key, phase)| match phase {
				Phase::Waiting(tile) if self.is_live(key) => Some((key.clone(), tile.clone())),
				_ => None,
			})
			.collect()
	}
}

/// How many frames after the one it was last drawn in a row stays pinned.
const FRAMES_HELD: u64 = 2;
/// A draw this long after the one before starts a frame, in a window that
/// does not announce its paints. One frame's rows are drawn in one burst on
/// the main thread, microseconds apart, while frames are at least 8 ms apart
/// at 120 Hz and mostly idle.
pub const FRAME_GAP: Duration = Duration::from_millis(4);
/// A frame also ends once it has lasted this long, so draws that never
/// pause, as when heavy frames run into each other, still turn frames over.
/// A real frame would have to take twice this to lose its first rows' pins.
pub const FRAME_LIMIT: Duration = Duration::from_millis(100);

/// A window, by gpui's `WindowId::as_u64`.
pub type WindowKey = u64;

/// One window's frames and the rows it drew in them.
struct Win<K> {
	/// The frame being drawn, counting from 0.
	frame: u64,
	/// Whether any row has been drawn here yet.
	drawn_any: bool,
	/// The window announced a paint that has not drawn a row yet.
	paint_began: bool,
	/// For a window that does not announce its paints: when the frame
	/// started, and when the last row was drawn.
	times: Option<(Instant, Instant)>,
	/// Every pinned row, and the frame and draw it was last drawn in.
	drawn: HashMap<K, (u64, u64)>,
}

impl<K> Default for Win<K> {
	fn default() -> Self {
		Win {
			frame: 0,
			drawn_any: false,
			paint_began: false,
			times: None,
			drawn: HashMap::new(),
		}
	}
}

/// Every window's frame, taken when an image was retired. See
/// [`Screen::shown_since`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stamp(Vec<(Option<WindowKey>, u64)>);

/// Which rows are on screen, counted in frames per window.
///
/// A window that announces its paints with [`Screen::begin`] has one frame
/// per paint, however long the paint takes or however many windows paint
/// between its own paints: the first row drawn after the announcement starts
/// the next frame, and a paint that draws no row starts none, so a window
/// that nothing repaints keeps its rows pinned. Draws that name no window
/// fall back to telling frames apart by time: a draw [`FRAME_GAP`] after the
/// last one, or [`FRAME_LIMIT`] into the frame, starts the next, which is
/// only sound while one window draws. How often a row is drawn plays no
/// part. A row drawn several times in one frame, as the grid, the inspector
/// and Quick Preview all draw the selected file, starts nothing, and screens
/// that share no row, as a scrollbar drag draws, still turn frames over.
///
/// A row stays pinned in the frame it was drawn in and the two after, in
/// each window that drew it: one so the rows a new frame has not reached yet
/// stay, and one more for a heavy frame split by a pause or the limit. A row
/// is on screen while any window pins it.
pub struct Screen<K> {
	/// Windows that announce their paints are `Some`; the one `None` is the
	/// timed fallback for draws that name no window.
	windows: HashMap<Option<WindowKey>, Win<K>>,
	/// Draws so far, to order rows by when they were last drawn.
	draws: u64,
	/// Rows no window pins any more since the last [`Screen::take_unpinned`].
	unpinned: Vec<K>,
}

impl<K> Default for Screen<K> {
	fn default() -> Self {
		Screen {
			windows: HashMap::new(),
			draws: 0,
			unpinned: Vec::new(),
		}
	}
}

impl<K: Clone + Eq + Hash> Screen<K> {
	/// `window` is about to paint: the next row drawn in it starts a frame.
	pub fn begin(&mut self, window: WindowKey) {
		self.windows.entry(Some(window)).or_default().paint_began = true;
	}

	/// A view drew `key` at `now`, in no window that announces its paints.
	/// True when that started a frame, which lets go of the rows not drawn
	/// for [`FRAMES_HELD`] frames.
	pub fn draw(&mut self, key: K, now: Instant) -> bool {
		self.draw_in(None, key, now)
	}

	/// A view drew `key` at `now` in `window`; `None` names no window. True
	/// when that started a frame in that window.
	pub fn draw_in(&mut self, window: Option<WindowKey>, key: K, now: Instant) -> bool {
		self.draws += 1;
		let draw = self.draws;
		let win = self.windows.entry(window).or_default();
		let started = match window {
			Some(_) => std::mem::take(&mut win.paint_began) && win.drawn_any,
			None => win.times.is_some_and(|(began, last)| {
				now.saturating_duration_since(last) >= FRAME_GAP
					|| now.saturating_duration_since(began) >= FRAME_LIMIT
			}),
		};
		let mut gone = Vec::new();
		if started {
			win.frame += 1;
			let frame = win.frame;
			win.drawn.retain(|key, (at, _)| {
				let keep = *at + FRAMES_HELD >= frame;
				if !keep {
					gone.push(key.clone());
				}
				keep
			});
		}
		let began = match win.times {
			Some((began, _)) if !started => began,
			_ => now,
		};
		win.times = Some((began, now));
		win.drawn_any = true;
		let frame = win.frame;
		self.unpin(gone);
		if let Some(win) = self.windows.get_mut(&window) {
			win.drawn.insert(key, (frame, draw));
		}
		started
	}

	/// Remember the rows `gone` from one window that no other window pins.
	fn unpin(&mut self, gone: Vec<K>) {
		for key in gone {
			if !self.is_drawn(&key) {
				self.unpinned.push(key);
			}
		}
	}

	/// `window` closed: it pins nothing any more.
	pub fn close(&mut self, window: WindowKey) {
		if let Some(win) = self.windows.remove(&Some(window)) {
			self.unpin(win.drawn.into_keys().collect());
		}
	}

	/// Close every window that announced its paints and is not `open`.
	pub fn retain_windows(&mut self, open: impl Fn(WindowKey) -> bool) {
		let closed: Vec<WindowKey> = self
			.windows
			.keys()
			.filter_map(|window| *window)
			.filter(|window| !open(*window))
			.collect();
		for window in closed {
			self.close(window);
		}
	}

	/// The rows that stopped being pinned, in any window, since the last
	/// call.
	pub fn take_unpinned(&mut self) -> Vec<K> {
		std::mem::take(&mut self.unpinned)
	}

	/// Whether `key` is pinned: drawn in this frame or one of the last two,
	/// in some window.
	pub fn is_drawn(&self, key: &K) -> bool {
		self.windows.values().any(|win| win.drawn.contains_key(key))
	}

	/// The frame being drawn in `window`, counting from 0; `None` is the
	/// timed fallback.
	pub fn frame(&self, window: Option<WindowKey>) -> u64 {
		self.windows.get(&window).map_or(0, |win| win.frame)
	}

	/// The frame `key` was last drawn in `window`, while it is pinned there.
	pub fn drawn_in(&self, window: Option<WindowKey>, key: &K) -> Option<u64> {
		let win = self.windows.get(&window)?;
		win.drawn.get(key).map(|(frame, _)| *frame)
	}

	/// The frame each window that announces its paints is in, by window.
	pub fn frames(&self) -> Vec<(WindowKey, u64)> {
		let mut frames: Vec<(WindowKey, u64)> = self
			.windows
			.iter()
			.filter_map(|(window, win)| Some(((*window)?, win.frame)))
			.collect();
		frames.sort_unstable();
		frames
	}

	/// Every window's frame now.
	pub fn stamp(&self) -> Stamp {
		Stamp(
			self.windows
				.iter()
				.map(|(window, win)| (*window, win.frame))
				.collect(),
		)
	}

	/// Whether some window may still show what it drew of `key` before
	/// `stamp`: it has not drawn the row in a frame after the one it was in
	/// then, and still pins it.
	pub fn shown_since(&self, key: &K, stamp: &Stamp) -> bool {
		stamp.0.iter().any(|(window, at)| {
			self.drawn_in(*window, key)
				.is_some_and(|frame| frame <= *at)
		})
	}

	/// Every pinned row, the one drawn longest ago first.
	pub fn oldest_first(&self) -> Vec<K> {
		let mut last: HashMap<&K, u64> = HashMap::new();
		for win in self.windows.values() {
			for (key, (_, draw)) in &win.drawn {
				let seen = last.entry(key).or_insert(*draw);
				*seen = (*seen).max(*draw);
			}
		}
		let mut rows: Vec<(u64, K)> = last
			.into_iter()
			.map(|(key, draw)| (draw, key.clone()))
			.collect();
		rows.sort_unstable_by_key(|(draw, _)| *draw);
		rows.into_iter().map(|(_, key)| key).collect()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	type B = Batcher<u32, &'static str, u64>;

	fn keys(request: &[(u32, &'static str)]) -> Vec<u32> {
		request.iter().map(|(key, _)| *key).collect()
	}

	#[test]
	fn one_frame_is_one_batch_visible_rows_first() {
		let mut batcher = B::default();
		batcher.want(10, "m10", false);
		batcher.want(1, "a", true);
		batcher.want(2, "b", true);
		batcher.want(11, "m11", false);
		batcher.want(1, "a", true);
		let flush = batcher.flush();
		assert_eq!(keys(&flush.request), [1, 2, 10, 11]);
		assert!(flush.cancelled.is_empty());
		assert_eq!(batcher.phase(&1), Some(&Phase::Requested));
	}

	#[test]
	fn a_margin_row_drawn_later_in_the_frame_moves_up() {
		let mut batcher = B::default();
		batcher.want(5, "e", false);
		batcher.want(1, "a", true);
		batcher.want(5, "e", true);
		assert_eq!(keys(&batcher.flush().request), [1, 5]);
	}

	#[test]
	fn rows_already_asked_about_are_not_sent_again() {
		let mut batcher = B::default();
		batcher.want(1, "a", true);
		batcher.flush();
		batcher.want(1, "a", true);
		batcher.want(2, "b", true);
		assert_eq!(keys(&batcher.flush().request), [2]);
	}

	#[test]
	fn rows_that_scroll_away_are_cancelled() {
		let mut batcher = B::default();
		for key in 0..4 {
			batcher.want(key, "row", true);
		}
		batcher.flush();
		assert!(batcher.settle(&0, Some(100)));
		batcher.settle(&1, None);

		// The next frame draws rows 2 and 4. Row 0 was waiting on its tile
		// and row 3 on the daemon, so both are cancelled; row 1 had settled
		// as missing and is kept.
		batcher.want(2, "row", true);
		batcher.want(4, "row", true);
		let flush = batcher.flush();
		let mut cancelled = flush.cancelled.clone();
		cancelled.sort();
		assert_eq!(cancelled, [0, 3]);
		assert_eq!(keys(&flush.request), [4]);

		// Their answers and tiles, arriving late, are dropped.
		assert!(!batcher.settle(&3, Some(103)));
		assert_eq!(batcher.waiting(&0), None);
		assert!(!batcher.loaded(&0));
		// A settled row is not cancelled.
		assert_eq!(batcher.phase(&1), Some(&Phase::Missing));

		// Scrolling back asks again.
		batcher.want(0, "row", true);
		assert_eq!(keys(&batcher.flush().request), [0]);
	}

	#[test]
	fn a_tile_read_after_its_row_left_is_not_kept() {
		let mut batcher = B::default();
		batcher.want(1, "a", true);
		batcher.flush();
		batcher.settle(&1, Some(7));
		assert_eq!(batcher.waiting(&1), Some(7));
		// Row 1 is not drawn in the next frame.
		batcher.want(2, "b", true);
		batcher.flush();
		assert!(!batcher.loaded(&1));
		assert_eq!(batcher.phase(&1), None);
	}

	#[test]
	fn a_live_row_keeps_its_tile_and_then_needs_nothing() {
		let mut batcher = B::default();
		assert!(batcher.want(1, "a", true));
		batcher.flush();
		batcher.settle(&1, Some(7));
		// Drawn again while its tile is read.
		batcher.want(1, "a", true);
		assert!(batcher.loaded(&1));
		batcher.flush();
		assert_eq!(batcher.phase(&1), Some(&Phase::Done));
		assert!(!batcher.want(1, "a", true));
		assert!(batcher.flush().request.is_empty());
	}

	#[test]
	fn a_settled_row_still_wakes_the_flush_while_others_are_pending() {
		let mut batcher = B::default();
		batcher.want(1, "a", true);
		batcher.want(2, "b", true);
		batcher.flush();
		batcher.settle(&1, None);
		assert!(batcher.want(1, "a", true), "row 2 is pending");
		batcher.settle(&2, None);
		assert!(!batcher.want(1, "a", true));
	}

	#[test]
	fn a_capped_row_is_not_asked_again_until_it_leaves() {
		let mut batcher = B::default();
		batcher.want(1, "a", true);
		batcher.want(2, "b", true);
		batcher.flush();
		batcher.settle(&1, Some(1));
		assert!(batcher.loaded(&1));
		batcher.cap(1);
		// Drawn again with nothing pending: no work, no request.
		batcher.settle(&2, None);
		assert!(!batcher.want(1, "a", true));
		assert!(batcher.flush().request.is_empty());
		// Still on screen: held.
		batcher.release(|_| true);
		assert_eq!(batcher.phase(&1), Some(&Phase::Capped));
		// Gone from the screen: the next draw asks again.
		batcher.release(|_| false);
		assert_eq!(batcher.phase(&1), None);
		assert_eq!(batcher.phase(&2), Some(&Phase::Missing));
		batcher.want(1, "a", true);
		assert_eq!(keys(&batcher.flush().request), [1]);
	}

	/// Draws within one frame, this far apart.
	const BURST: Duration = Duration::from_micros(20);
	const FRAME: Duration = Duration::from_millis(16);

	#[test]
	fn a_row_stays_pinned_two_frames_after_it_was_last_drawn() {
		let mut screen = Screen::default();
		let mut now = Instant::now();
		for key in [1, 2, 3] {
			assert!(!screen.draw(key, now));
			now += BURST;
		}
		// Rows 1 and 2 scroll away; row 3 and a new row 4 stay.
		now += FRAME;
		assert!(screen.draw(3, now), "a pause starts a frame");
		assert!(!screen.draw(4, now + BURST));
		assert!(screen.is_drawn(&1));
		now += FRAME;
		assert!(screen.draw(3, now));
		screen.draw(4, now + BURST);
		assert!(screen.is_drawn(&1), "held two frames");
		now += FRAME;
		assert!(screen.draw(3, now));
		assert!(!screen.is_drawn(&1) && !screen.is_drawn(&2));
		assert!(screen.is_drawn(&3) && screen.is_drawn(&4));
	}

	#[test]
	fn a_row_drawn_twice_in_a_frame_does_not_unpin_its_neighbors() {
		let mut screen = Screen::default();
		let mut now = Instant::now();
		// Each frame draws 1, 2, then 1 three more times, then 3: the grid,
		// the inspector and Quick Preview all drawing the selected row.
		for frame in 0..10 {
			now += FRAME;
			let mut started = 0;
			for key in [1, 2, 1, 1, 1, 3] {
				started += usize::from(screen.draw(key, now));
				now += BURST;
				if frame > 0 {
					assert!(
						[1, 2, 3].iter().all(|key| screen.is_drawn(key)),
						"every row on screen stays pinned"
					);
				}
			}
			assert_eq!(started, usize::from(frame > 0), "one frame starts once");
		}
	}

	#[test]
	fn screens_that_share_no_row_still_turn_frames_over() {
		let mut screen = Screen::default();
		let mut now = Instant::now();
		for page in 0..10u32 {
			now += FRAME;
			for key in page * 10..page * 10 + 10 {
				screen.draw(key, now);
				now += BURST;
			}
		}
		// Pages 7, 8 and 9 are pinned; the rest let go.
		assert!((70..100).all(|key| screen.is_drawn(&key)));
		assert!((0..70).all(|key| !screen.is_drawn(&key)));
	}

	#[test]
	fn draws_that_never_pause_turn_over_at_the_limit() {
		let mut screen = Screen::default();
		let mut now = Instant::now();
		let mut started = 0;
		// A new row every millisecond for 400 ms, never pausing long enough.
		for key in 0..400u32 {
			started += usize::from(screen.draw(key, now));
			now += Duration::from_millis(1);
		}
		assert_eq!(started, 3, "a frame every {FRAME_LIMIT:?}");
		assert!(!screen.is_drawn(&0));
		assert!(screen.is_drawn(&399));
	}

	#[test]
	fn pinned_rows_oldest_first_and_their_frames() {
		let mut screen = Screen::default();
		let mut now = Instant::now();
		for key in [1, 2, 3] {
			screen.draw(key, now);
			now += BURST;
		}
		now += FRAME;
		screen.draw(2, now);
		screen.draw(1, now + BURST);
		assert_eq!(screen.frame(None), 1);
		assert_eq!(screen.oldest_first(), [3, 2, 1]);
		assert_eq!(screen.drawn_in(None, &3), Some(0));
		assert_eq!(screen.drawn_in(None, &1), Some(1));
		assert_eq!(screen.drawn_in(None, &4), None);
	}

	#[test]
	fn forgetting_and_giving_up() {
		let mut batcher = B::default();
		batcher.want(1, "a", true);
		batcher.flush();
		batcher.settle(&1, Some(1));
		batcher.give_up(&1);
		assert_eq!(batcher.phase(&1), Some(&Phase::Missing));
		batcher.forget(&1);
		batcher.want(1, "a", true);
		assert_eq!(keys(&batcher.flush().request), [1]);
	}

	/// Window `window` paints `rows` at `now`, announced.
	fn paint(screen: &mut Screen<u32>, window: WindowKey, rows: &[u32], now: Instant) {
		screen.begin(window);
		for row in rows {
			screen.draw_in(Some(window), *row, now);
		}
	}

	#[test]
	fn each_window_counts_its_own_frames() {
		let mut screen = Screen::default();
		let mut now = Instant::now();
		// Four windows, each painting its own rows, 5 ms apart, so the old
		// global clock saw 40 frames while each window painted ten times.
		for _ in 0..10 {
			for window in 1..=4u64 {
				now += Duration::from_millis(5);
				let rows: Vec<u32> = (0..10).map(|row| window as u32 * 100 + row).collect();
				paint(&mut screen, window, &rows, now);
			}
		}
		for window in 1..=4u32 {
			assert!((0..10).all(|row| screen.is_drawn(&(window * 100 + row))));
			assert_eq!(screen.frame(Some(window.into())), 9, "one frame per paint");
		}
	}

	#[test]
	fn a_window_nothing_repaints_keeps_its_rows_pinned() {
		let mut screen = Screen::default();
		let now = Instant::now();
		paint(&mut screen, 1, &[1, 2, 3], now);
		for frame in 0..50u32 {
			paint(&mut screen, 2, &[100 + frame], now + FRAME * frame);
		}
		assert!([1, 2, 3].iter().all(|row| screen.is_drawn(row)));
		// It repaints without row 3 and lets go of it two frames later.
		for _ in 0..3 {
			paint(&mut screen, 1, &[1, 2], now);
		}
		assert!(screen.is_drawn(&2) && !screen.is_drawn(&3));
		assert!(screen.take_unpinned().contains(&3));
	}

	#[test]
	fn a_paint_is_one_frame_however_long_it_stalls() {
		let mut screen = Screen::default();
		let mut now = Instant::now();
		screen.begin(1);
		for row in 0..40u32 {
			// 30 ms stalls, past FRAME_GAP and a quarter of FRAME_LIMIT.
			now += Duration::from_millis(30);
			assert!(!screen.draw_in(Some(1), row, now));
		}
		assert_eq!(screen.frame(Some(1)), 0);
		assert!((0..40).all(|row| screen.is_drawn(&row)));
	}

	/// N3: at 120 Hz a frame is 8.3 ms; a paint of 4.5 ms leaves 3.8 ms
	/// before the next, under FRAME_GAP, which merged the two.
	#[test]
	fn paints_closer_than_the_gap_are_still_frames() {
		let mut screen = Screen::default();
		let mut now = Instant::now();
		for frame in 0..5u64 {
			screen.begin(1);
			assert_eq!(
				screen.draw_in(Some(1), 7, now),
				frame > 0,
				"a paint starts a frame"
			);
			now += Duration::from_micros(4_500);
			screen.draw_in(Some(1), 8, now);
			now += Duration::from_micros(3_800);
		}
		assert_eq!(screen.frame(Some(1)), 4);
	}

	#[test]
	fn a_paint_that_draws_no_row_starts_no_frame() {
		let mut screen = Screen::default();
		let now = Instant::now();
		paint(&mut screen, 1, &[1], now);
		for _ in 0..10 {
			screen.begin(1);
		}
		assert_eq!(screen.frame(Some(1)), 0);
		paint(&mut screen, 1, &[1], now);
		assert_eq!(screen.frame(Some(1)), 1);
	}

	#[test]
	fn a_row_stays_pinned_while_any_window_draws_it() {
		let mut screen = Screen::default();
		let now = Instant::now();
		paint(&mut screen, 1, &[1, 2], now);
		paint(&mut screen, 2, &[2, 3], now);
		// Window 1 drops rows 1 and 2; window 2 still draws 2.
		for _ in 0..3 {
			paint(&mut screen, 1, &[9], now);
		}
		assert!(!screen.is_drawn(&1));
		assert!(screen.is_drawn(&2), "window 2 still draws it");
		assert_eq!(screen.take_unpinned(), [1]);
	}

	#[test]
	fn a_closed_window_pins_nothing() {
		let mut screen = Screen::default();
		let now = Instant::now();
		paint(&mut screen, 1, &[1, 2], now);
		paint(&mut screen, 2, &[2, 3], now);
		screen.retain_windows(|window| window == 2);
		assert!(!screen.is_drawn(&1) && screen.is_drawn(&2) && screen.is_drawn(&3));
		assert_eq!(screen.take_unpinned(), [1]);
		screen.close(2);
		assert!(!screen.is_drawn(&3));
	}

	#[test]
	fn an_image_may_still_show_until_every_window_that_drew_it_draws_again() {
		let mut screen = Screen::default();
		let now = Instant::now();
		paint(&mut screen, 1, &[1], now);
		paint(&mut screen, 2, &[1], now);
		let stamp = screen.stamp();
		assert!(screen.shown_since(&1, &stamp));
		paint(&mut screen, 1, &[1], now);
		assert!(screen.shown_since(&1, &stamp), "window 2 has not drawn it");
		paint(&mut screen, 2, &[1], now);
		assert!(!screen.shown_since(&1, &stamp), "both drew it again");
		assert!(!screen.shown_since(&2, &stamp), "never drawn");
	}

	#[test]
	fn a_row_scrolled_back_is_released_from_capped() {
		let mut batcher = B::default();
		batcher.want(1, "a", true);
		batcher.flush();
		batcher.settle(&1, Some(1));
		batcher.loaded(&1);
		batcher.cap(1);
		batcher.release_capped(&2);
		assert_eq!(batcher.phase(&1), Some(&Phase::Capped));
		batcher.release_capped(&1);
		assert_eq!(batcher.phase(&1), None);
		// Only capped rows are let go.
		batcher.want(3, "c", true);
		batcher.flush();
		batcher.release_capped(&3);
		assert_eq!(batcher.phase(&3), Some(&Phase::Requested));
	}
}
