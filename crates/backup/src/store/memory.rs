//! # In-memory bucket
//!
//! [`MemBucket`] is an [`ObjectBucket`] held in a map, for tests of the store
//! and the engine. It enforces every [`PutCondition`] exactly as a conforming
//! service does. Its entity tags are opaque strings drawn from a counter and
//! a per-bucket random salt, never content hashes, so no caller can come to
//! depend on what a tag looks like.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{self, BoxStream, StreamExt};

use sd_backup_format::entropy::{random, OsEntropy};

use super::bucket::{BucketEntry, BucketError, ObjectBucket, PutCondition};

/// Where a [`MemBucket`] gets the creation time it records.
pub trait Clock: Send + Sync {
	fn now(&self) -> SystemTime;
}

/// The system clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
	fn now(&self) -> SystemTime {
		SystemTime::now()
	}
}

/// A clock that moves only when told to, so age-based logic can be tested
/// without sleeping.
#[derive(Debug)]
pub struct ManualClock(Mutex<SystemTime>);

impl ManualClock {
	pub fn new(start: SystemTime) -> Self {
		Self(Mutex::new(start))
	}

	pub fn advance(&self, by: Duration) {
		let mut now = lock(&self.0);
		*now += by;
	}

	pub fn set(&self, to: SystemTime) {
		*lock(&self.0) = to;
	}
}

impl Default for ManualClock {
	fn default() -> Self {
		Self::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
	}
}

impl Clock for ManualClock {
	fn now(&self) -> SystemTime {
		*lock(&self.0)
	}
}

struct Stored {
	bytes: Bytes,
	etag: String,
	created: SystemTime,
}

struct State {
	objects: BTreeMap<String, Stored>,
	next_tag: u64,
}

/// An in-memory [`ObjectBucket`].
pub struct MemBucket {
	state: Mutex<State>,
	clock: Arc<dyn Clock>,
	salt: String,
	report_created: bool,
}

impl MemBucket {
	pub fn new() -> Self {
		Self::with_clock(Arc::new(SystemClock))
	}

	pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
		let salt: String = random::<4>(&mut OsEntropy)
			.iter()
			.map(|b| format!("{b:02x}"))
			.collect();
		Self {
			state: Mutex::new(State {
				objects: BTreeMap::new(),
				next_tag: 1,
			}),
			clock,
			salt,
			report_created: true,
		}
	}

	/// Leaves the creation time out of listings, like a service whose
	/// listing carries no timestamps.
	pub fn without_creation_time(mut self) -> Self {
		self.report_created = false;
		self
	}

	/// Every key currently stored, in order.
	pub fn keys(&self) -> Vec<String> {
		lock(&self.state).objects.keys().cloned().collect()
	}

	fn state(&self) -> MutexGuard<'_, State> {
		lock(&self.state)
	}
}

impl Default for MemBucket {
	fn default() -> Self {
		Self::new()
	}
}

#[async_trait]
impl ObjectBucket for MemBucket {
	async fn put(
		&self,
		key: &str,
		bytes: Bytes,
		condition: PutCondition,
	) -> Result<String, BucketError> {
		let now = self.clock.now();
		let mut state = self.state();
		let current = state.objects.get(key).map(|stored| stored.etag.as_str());
		let allowed = match &condition {
			PutCondition::Unconditional => true,
			PutCondition::Absent => current.is_none(),
			PutCondition::Matches(tag) => current == Some(tag.as_str()),
		};
		if !allowed {
			return Err(BucketError::PreconditionFailed);
		}
		let etag = format!("\"{}-{}\"", self.salt, state.next_tag);
		state.next_tag += 1;
		state.objects.insert(
			key.to_string(),
			Stored {
				bytes,
				etag: etag.clone(),
				created: now,
			},
		);
		Ok(etag)
	}

	async fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Bytes, BucketError> {
		let state = self.state();
		let stored = state.objects.get(key).ok_or(BucketError::NotFound)?;
		let Some(range) = range else {
			return Ok(stored.bytes.clone());
		};
		let len = stored.bytes.len() as u64;
		if range.start > range.end || range.start > len || (range.start == len && len > 0) {
			return Err(BucketError::Other("range not satisfiable".into()));
		}
		let end = range.end.min(len);
		Ok(stored.bytes.slice(range.start as usize..end as usize))
	}

	async fn etag(&self, key: &str) -> Result<Option<String>, BucketError> {
		Ok(self.state().objects.get(key).map(|s| s.etag.clone()))
	}

	async fn delete(&self, key: &str) -> Result<(), BucketError> {
		self.state().objects.remove(key);
		Ok(())
	}

	fn list(&self, prefix: &str) -> BoxStream<'_, Result<BucketEntry, BucketError>> {
		let entries: Vec<_> = self
			.state()
			.objects
			.range(prefix.to_string()..)
			.take_while(|(key, _)| key.starts_with(prefix))
			.map(|(key, stored)| {
				Ok(BucketEntry {
					key: key.clone(),
					size: stored.bytes.len() as u64,
					created: self.report_created.then_some(stored.created),
				})
			})
			.collect();
		stream::iter(entries).boxed()
	}

	fn conditional_writes(&self) -> bool {
		true
	}
}

/// A poisoned lock only means a test panicked mid-update; the map itself is
/// still whole, so keep going rather than cascade the panic.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
	mutex.lock().unwrap_or_else(|e| e.into_inner())
}
