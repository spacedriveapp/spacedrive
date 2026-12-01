//! Time, behind a trait so tests can run expiry and backoff on a fake clock.

use std::sync::{
	atomic::{AtomicU64, Ordering},
	Mutex,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

#[async_trait]
pub trait Clock: Send + Sync {
	/// Unix seconds.
	fn now(&self) -> u64;
	async fn sleep(&self, duration: Duration);
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

#[async_trait]
impl Clock for SystemClock {
	fn now(&self) -> u64 {
		SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.map(|d| d.as_secs())
			.unwrap_or(0)
	}

	async fn sleep(&self, duration: Duration) {
		tokio::time::sleep(duration).await;
	}
}

/// A clock that moves only when slept on or advanced, and records every
/// sleep so a test can assert how long the client waited.
#[derive(Debug)]
pub struct FakeClock {
	now: AtomicU64,
	slept: Mutex<Vec<Duration>>,
}

impl FakeClock {
	pub fn new(start: u64) -> Self {
		FakeClock {
			now: AtomicU64::new(start),
			slept: Mutex::new(Vec::new()),
		}
	}

	pub fn advance(&self, secs: u64) {
		self.now.fetch_add(secs, Ordering::SeqCst);
	}

	pub fn slept(&self) -> Vec<Duration> {
		self.slept.lock().expect("clock").clone()
	}
}

#[async_trait]
impl Clock for FakeClock {
	fn now(&self) -> u64 {
		self.now.load(Ordering::SeqCst)
	}

	async fn sleep(&self, duration: Duration) {
		self.slept.lock().expect("clock").push(duration);
		self.now
			.fetch_add(duration.as_secs().max(1), Ordering::SeqCst);
		tokio::task::yield_now().await;
	}
}
