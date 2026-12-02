use std::collections::HashMap;
use std::ops::Range;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{self, BoxStream, StreamExt};

use sd_backup_format::entropy::{random, OsEntropy};

use crate::store::bucket::{BucketEntry, BucketError, ObjectBucket, PutCondition};

/// A request kind on the raw bucket API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Op {
	Put,
	Get,
	Etag,
	Delete,
	List,
}

/// What an injected fault does to one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
	/// The request fails with this error and never reaches the inner bucket.
	Fail(BucketError),
	/// The request reaches the inner bucket and takes effect, but the caller
	/// sees an error, like a response lost on the way back.
	DropResponse,
}

#[derive(Debug, Clone)]
struct Rule {
	op: Op,
	/// The 0-based count of `op` requests the rule fires on, or every one.
	nth: Option<u64>,
	key_contains: Option<String>,
	fault: Fault,
}

#[derive(Default)]
struct State {
	ignore_conditions: bool,
	rules: Vec<Rule>,
	latency: Option<(Duration, Duration)>,
	age_shift: Duration,
	keyed_age_shifts: Vec<(String, Duration)>,
	hide_ages: bool,
	calls: HashMap<Op, u64>,
}

/// An [`ObjectBucket`] wrapper that misbehaves on request.
///
/// Settings take effect for every request after they are made. Faults match
/// on the request kind, optionally the n-th request of that kind (counted
/// from 0 when the bucket was created) and optionally a key substring.
pub struct FaultBucket<B> {
	inner: B,
	state: Mutex<State>,
}

impl<B: ObjectBucket> FaultBucket<B> {
	pub fn new(inner: B) -> Self {
		Self {
			inner,
			state: Mutex::new(State::default()),
		}
	}

	pub fn inner(&self) -> &B {
		&self.inner
	}

	fn state(&self) -> std::sync::MutexGuard<'_, State> {
		self.state.lock().expect("fault state lock")
	}

	/// Every put writes unconditionally and succeeds, like a server that
	/// accepts `If-Match` and `If-None-Match` and ignores them.
	pub fn ignore_conditions(&self) {
		self.state().ignore_conditions = true;
	}

	/// Injects `fault` on the `nth` request of kind `op` (0-based).
	pub fn fault_nth(&self, op: Op, nth: u64, fault: Fault) {
		self.state().rules.push(Rule {
			op,
			nth: Some(nth),
			key_contains: None,
			fault,
		});
	}

	/// Injects `fault` on every request of kind `op` whose key contains
	/// `key_part`.
	pub fn fault_matching(&self, op: Op, key_part: &str, fault: Fault) {
		self.state().rules.push(Rule {
			op,
			nth: None,
			key_contains: Some(key_part.to_owned()),
			fault,
		});
	}

	/// Removes every injected fault.
	pub fn clear_faults(&self) {
		self.state().rules.clear();
	}

	/// Delays every request by a random time in `[min, max]`.
	pub fn latency(&self, min: Duration, max: Duration) {
		self.state().latency = Some((min, max.max(min)));
	}

	/// Makes every listed object look older by `by`, without touching a
	/// clock, so a test can age a real server's objects.
	pub fn age_by(&self, by: Duration) {
		self.state().age_shift += by;
	}

	/// Makes listed keys that contain `key_part` look older by `by`, on
	/// top of [`FaultBucket::age_by`]. Aging only `/objects/` lets a test
	/// cross the grace window while leases keep their real ages.
	pub fn age_matching(&self, key_part: &str, by: Duration) {
		self.state()
			.keyed_age_shifts
			.push((key_part.to_owned(), by));
	}

	/// Lists objects with no creation time, like a service that does not
	/// report one.
	pub fn hide_ages(&self) {
		self.state().hide_ages = true;
	}

	/// How many requests of kind `op` were made so far.
	pub fn calls(&self, op: Op) -> u64 {
		self.state().calls.get(&op).copied().unwrap_or(0)
	}

	/// Counts the request and answers the fault it should suffer and the
	/// delay before it.
	fn enter(&self, op: Op, key: &str) -> (Option<Fault>, Option<Duration>) {
		let mut state = self.state();
		let count = state.calls.entry(op).or_default();
		let nth = *count;
		*count += 1;
		let fault = state
			.rules
			.iter()
			.find(|r| {
				r.op == op
					&& r.nth.is_none_or(|n| n == nth)
					&& r.key_contains.as_deref().is_none_or(|k| key.contains(k))
			})
			.map(|r| r.fault.clone());
		let delay = state.latency.map(|(min, max)| {
			let spread = (max - min).as_micros() as u64;
			let pick = u64::from_le_bytes(random(&mut OsEntropy)) % (spread + 1);
			min + Duration::from_micros(pick)
		});
		(fault, delay)
	}

	async fn run<T>(
		&self,
		op: Op,
		key: &str,
		call: impl std::future::Future<Output = Result<T, BucketError>>,
	) -> Result<T, BucketError> {
		let (fault, delay) = self.enter(op, key);
		if let Some(delay) = delay {
			tokio::time::sleep(delay).await;
		}
		match fault {
			Some(Fault::Fail(e)) => Err(e),
			Some(Fault::DropResponse) => {
				let _ = call.await;
				Err(BucketError::Other("response lost (injected)".into()))
			}
			None => call.await,
		}
	}
}

#[async_trait]
impl<B: ObjectBucket> ObjectBucket for FaultBucket<B> {
	async fn put(
		&self,
		key: &str,
		bytes: Bytes,
		condition: PutCondition,
	) -> Result<String, BucketError> {
		let condition = if self.state().ignore_conditions {
			PutCondition::Unconditional
		} else {
			condition
		};
		self.run(Op::Put, key, self.inner.put(key, bytes, condition))
			.await
	}

	async fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Bytes, BucketError> {
		self.run(Op::Get, key, self.inner.get(key, range)).await
	}

	async fn etag(&self, key: &str) -> Result<Option<String>, BucketError> {
		self.run(Op::Etag, key, self.inner.etag(key)).await
	}

	async fn delete(&self, key: &str) -> Result<(), BucketError> {
		self.run(Op::Delete, key, self.inner.delete(key)).await
	}

	fn list(&self, prefix: &str) -> BoxStream<'_, Result<BucketEntry, BucketError>> {
		let (fault, delay) = self.enter(Op::List, prefix);
		if let Some(fault) = fault {
			let error = match fault {
				Fault::Fail(e) => e,
				Fault::DropResponse => BucketError::Other("response lost (injected)".into()),
			};
			return stream::once(async move { Err(error) }).boxed();
		}
		let (shift, keyed, hide) = {
			let state = self.state();
			(
				state.age_shift,
				state.keyed_age_shifts.clone(),
				state.hide_ages,
			)
		};
		let mut listing = Some(self.inner.list(prefix).map(move |entry| {
			entry.map(|mut e| {
				let shift = keyed
					.iter()
					.filter(|(part, _)| e.key.contains(part.as_str()))
					.fold(shift, |total, (_, by)| total + *by);
				e.created = if hide {
					None
				} else {
					e.created.and_then(|t| t.checked_sub(shift))
				};
				e
			})
		}));
		stream::once(async move {
			if let Some(delay) = delay {
				tokio::time::sleep(delay).await;
			}
		})
		.map(move |()| listing.take().expect("one listing per stream"))
		.flatten()
		.boxed()
	}

	fn conditional_writes(&self) -> bool {
		self.inner.conditional_writes()
	}
}
