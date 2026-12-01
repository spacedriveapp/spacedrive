//! When a dirty entry is due, and how long to wait after a failed upload.
//!
//! Kept free of tasks and channels so the cadence rules can be tested with
//! plain instants.

use std::time::Duration;

use tokio::time::Instant;

use crate::ops::worktree_snapshot::record::Trigger;

/// How quickly an entry with changes is captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cadence {
	/// Quiet time after the last change before a capture.
	pub debounce: Duration,
	/// Longest an entry stays dirty under a steady stream of changes.
	pub max_interval: Duration,
}

impl Default for Cadence {
	fn default() -> Self {
		Self {
			debounce: Duration::from_secs(5),
			max_interval: Duration::from_secs(30),
		}
	}
}

/// The span of one dirty period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirtyWindow {
	pub first: Instant,
	pub last: Instant,
}

impl DirtyWindow {
	pub fn new(at: Instant) -> Self {
		Self {
			first: at,
			last: at,
		}
	}

	pub fn touch(&mut self, at: Instant) {
		self.last = self.last.max(at);
	}

	/// The debounce bound, capped by the maximum interval so a stream of
	/// changes cannot postpone a capture forever.
	pub fn deadline(&self, cadence: &Cadence) -> Instant {
		(self.last + cadence.debounce).min(self.first + cadence.max_interval)
	}

	/// Which bound the deadline came from.
	pub fn trigger(&self, cadence: &Cadence) -> Trigger {
		if self.last + cadence.debounce <= self.first + cadence.max_interval {
			Trigger::Debounce
		} else {
			Trigger::MaxInterval
		}
	}
}

/// Exponential retry delay for an unreachable store.
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
	pub base: Duration,
	pub cap: Duration,
	attempt: u32,
}

impl Backoff {
	pub fn new(base: Duration, cap: Duration) -> Self {
		Self {
			base,
			cap,
			attempt: 0,
		}
	}

	/// The delay before the next attempt, doubling each call up to the cap.
	pub fn next_delay(&mut self) -> Duration {
		let factor = 1u32.checked_shl(self.attempt).unwrap_or(u32::MAX);
		self.attempt = self.attempt.saturating_add(1);
		self.base.saturating_mul(factor).min(self.cap)
	}

	pub fn reset(&mut self) {
		self.attempt = 0;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn secs(n: u64) -> Duration {
		Duration::from_secs(n)
	}

	#[test]
	fn debounce_follows_the_last_change() {
		let t0 = Instant::now();
		let cadence = Cadence::default();
		let mut window = DirtyWindow::new(t0);
		assert_eq!(window.deadline(&cadence), t0 + secs(5));
		window.touch(t0 + secs(3));
		assert_eq!(window.deadline(&cadence), t0 + secs(8));
		assert_eq!(window.trigger(&cadence), Trigger::Debounce);
	}

	#[test]
	fn a_steady_stream_is_capped_by_the_maximum_interval() {
		let t0 = Instant::now();
		let cadence = Cadence::default();
		let mut window = DirtyWindow::new(t0);
		for s in 1..=40 {
			window.touch(t0 + secs(s));
		}
		assert_eq!(window.deadline(&cadence), t0 + secs(30));
		assert_eq!(window.trigger(&cadence), Trigger::MaxInterval);
	}

	#[test]
	fn an_out_of_order_change_never_moves_the_window_back() {
		let t0 = Instant::now();
		let mut window = DirtyWindow::new(t0 + secs(2));
		window.touch(t0);
		assert_eq!(window.last, t0 + secs(2));
	}

	#[test]
	fn backoff_doubles_to_its_cap_and_resets() {
		let mut backoff = Backoff::new(secs(1), secs(60));
		let delays: Vec<u64> = (0..8).map(|_| backoff.next_delay().as_secs()).collect();
		assert_eq!(delays, vec![1, 2, 4, 8, 16, 32, 60, 60]);
		backoff.reset();
		assert_eq!(backoff.next_delay(), secs(1));
		for _ in 0..100 {
			backoff.next_delay();
		}
		assert_eq!(backoff.next_delay(), secs(60));
	}
}
