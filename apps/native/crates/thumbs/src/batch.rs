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
//! [`Screen`] keeps the rows on screen, which the cache must not evict.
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
/// A draw this long after the one before starts a frame. One frame's rows are
/// drawn in one burst on the main thread, microseconds apart, while frames
/// are at least 8 ms apart at 120 Hz and mostly idle.
pub const FRAME_GAP: Duration = Duration::from_millis(4);
/// A frame also ends once it has lasted this long, so draws that never
/// pause, as when heavy frames run into each other, still turn frames over.
/// A real frame would have to take twice this to lose its first rows' pins.
pub const FRAME_LIMIT: Duration = Duration::from_millis(100);

/// Which rows are on screen. A view draws every visible row each frame but
/// never says when a frame starts, so frames are told apart by time: a draw
/// [`FRAME_GAP`] after the last one, or [`FRAME_LIMIT`] into the frame,
/// starts the next. How often a row is drawn plays no part. A row drawn
/// several times in one frame, as the grid, the inspector and Quick Preview
/// all draw the selected file, starts nothing, and screens that share no row,
/// as a scrollbar drag draws, still turn frames over.
///
/// A row stays pinned in the frame it was drawn in and the two after: one so
/// the rows a new frame has not reached yet stay, and one more for a heavy
/// frame split by a pause or the limit.
pub struct Screen<K> {
	frame: u64,
	/// When the frame started, and when the last row was drawn.
	times: Option<(Instant, Instant)>,
	/// Draws so far, to order rows by when they were last drawn.
	draws: u64,
	/// Every pinned row, and the frame and draw it was last drawn in.
	drawn: HashMap<K, (u64, u64)>,
}

impl<K> Default for Screen<K> {
	fn default() -> Self {
		Screen {
			frame: 0,
			times: None,
			draws: 0,
			drawn: HashMap::new(),
		}
	}
}

impl<K: Clone + Eq + Hash> Screen<K> {
	/// A view drew `key` at `now`. True when that started a frame, which lets
	/// go of the rows not drawn for [`FRAMES_HELD`] frames.
	pub fn draw(&mut self, key: K, now: Instant) -> bool {
		let started = self.times.is_some_and(|(began, last)| {
			now.saturating_duration_since(last) >= FRAME_GAP
				|| now.saturating_duration_since(began) >= FRAME_LIMIT
		});
		if started {
			self.frame += 1;
			let frame = self.frame;
			self.drawn.retain(|_, (at, _)| *at + FRAMES_HELD >= frame);
		}
		let began = match self.times {
			Some((began, _)) if !started => began,
			_ => now,
		};
		self.times = Some((began, now));
		self.draws += 1;
		self.drawn.insert(key, (self.frame, self.draws));
		started
	}

	/// Whether `key` is pinned: drawn in this frame or one of the last two.
	pub fn is_drawn(&self, key: &K) -> bool {
		self.drawn.contains_key(key)
	}

	/// The frame being drawn, counting from 0.
	pub fn frame(&self) -> u64 {
		self.frame
	}

	/// The frame `key` was last drawn in, while it is pinned.
	pub fn drawn_in(&self, key: &K) -> Option<u64> {
		self.drawn.get(key).map(|(frame, _)| *frame)
	}

	/// Every pinned row, the one drawn longest ago first.
	pub fn oldest_first(&self) -> Vec<K> {
		let mut rows: Vec<(u64, K)> = self
			.drawn
			.iter()
			.map(|(key, (_, draw))| (*draw, key.clone()))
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
		assert_eq!(screen.frame(), 1);
		assert_eq!(screen.oldest_first(), [3, 2, 1]);
		assert_eq!(screen.drawn_in(&3), Some(0));
		assert_eq!(screen.drawn_in(&1), Some(1));
		assert_eq!(screen.drawn_in(&4), None);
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
}
