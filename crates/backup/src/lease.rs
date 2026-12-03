//! # Leases
//!
//! A collector on a plain bucket cannot see what another device is about to
//! commit. A writer may find a chunk already stored and reference it, while
//! a collector decides in the same minute that the chunk is garbage. The
//! 24-hour grace window does not cover that chunk, because it is old. Leases
//! close the gap.
//!
//! Every upload run, restore and collector writes a lease under `leases/`
//! and then lists the others. A collector that sees a live upload or
//! restore lease deletes nothing. An upload or restore that sees a live
//! collector lease waits until it is gone before it reads the store. Each
//! side writes before it lists, so on a store with read-after-write listing
//! at least one of them sees the other.
//!
//! A lease is live while the service's time of its last write is within
//! [`LEASE_TTL`] of the observer's own last write. Both times come
//! from the service, so clock skew between devices does not matter.
//!
//! A holder renews its lease in the background. One that went more than
//! half the TTL without a renewal, for example because the machine slept,
//! cannot be sure a collector saw it, and [`Lease::intact`] says so. An
//! upload then starts over behind a new fence; a collector stops deleting.
//!
//! Every writer whose root reaches an object it did not upload under its
//! lease holds one: uploads, repair roots, roots that cite a removal and
//! worktree snapshot commits. [`Lease::write_fenced`] and
//! [`Lease::refence_if_lapsed`] are the two calls such a writer needs.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use futures::TryStreamExt;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use sd_backup_format::entropy::{random, OsEntropy};

use crate::error::{BackupError, Result};
use crate::store::{memory::Clock, BackupStore, LeaseMeta, StoreError};

/// Who holds a lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LeaseKind {
	/// An upload run, from its first look at the store to its commit.
	Write,
	/// A restore reading one pinned root.
	Read,
	/// A garbage collector, from its last head check to its last delete.
	Collect,
}

impl LeaseKind {
	fn prefix(self) -> &'static str {
		match self {
			LeaseKind::Write => "write",
			LeaseKind::Read => "read",
			LeaseKind::Collect => "gc",
		}
	}

	/// The kind a lease id names, or `None` for an id this engine did not
	/// write.
	pub fn of(id: &str) -> Option<Self> {
		match id.split_once('-')?.0 {
			"write" => Some(LeaseKind::Write),
			"read" => Some(LeaseKind::Read),
			"gc" => Some(LeaseKind::Collect),
			_ => None,
		}
	}
}

/// How long a lease stays live after its last write. Every client judges
/// every other client's lease with it, so it is fixed rather than a setting.
pub const LEASE_TTL: Duration = Duration::from_secs(60 * 60);

/// How long leases live and how often they are renewed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseTiming {
	ttl: Duration,
	pub renew_every: Duration,
	/// How long an upload or restore waits for a running collector before
	/// it gives up with [`BackupError::CollectorRunning`].
	pub wait_for_collector: Duration,
	pub poll: Duration,
}

impl Default for LeaseTiming {
	fn default() -> Self {
		Self {
			ttl: LEASE_TTL,
			renew_every: Duration::from_secs(5 * 60),
			wait_for_collector: Duration::from_secs(10 * 60),
			poll: Duration::from_secs(15),
		}
	}
}

impl LeaseTiming {
	/// A lease not written for this long is dead to every observer.
	pub fn ttl(&self) -> Duration {
		self.ttl
	}

	/// A holder whose renewals were further apart than this may have looked
	/// dead to a collector, so it no longer counts as protected.
	pub fn lapse_after(&self) -> Duration {
		self.ttl / 2
	}

	/// The same timing with another wait for a running collector, polled
	/// every `poll`.
	pub fn with_wait(self, wait_for_collector: Duration, poll: Duration) -> Self {
		Self {
			wait_for_collector,
			poll,
			..self
		}
	}

	/// The same timing renewed every `renew_every`.
	pub fn with_renew_every(self, renew_every: Duration) -> Self {
		Self {
			renew_every,
			..self
		}
	}

	/// The same timing with a shorter TTL, so tests against a real service
	/// can watch a lease expire.
	#[cfg(any(test, feature = "test-support"))]
	pub fn with_ttl(self, ttl: Duration) -> Self {
		Self { ttl, ..self }
	}
}

/// Another holder's live lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
	pub id: String,
	pub kind: Option<LeaseKind>,
}

struct Renewal {
	wall: SystemTime,
	mono: Instant,
	lapsed: bool,
}

/// One lease this process holds. Dropping it stops the renewals and deletes
/// it in the background; [`Lease::release`] deletes it before returning.
pub struct Lease {
	store: Arc<dyn BackupStore>,
	id: String,
	kind: LeaseKind,
	timing: LeaseTiming,
	clock: Arc<dyn Clock>,
	renewal: Arc<Mutex<Renewal>>,
	renewer: Option<JoinHandle<()>>,
	released: bool,
}

impl Lease {
	/// Writes a new lease. Answers `None` when the store keeps no leases,
	/// which is a store that never runs client-side garbage collection.
	pub async fn take(
		store: Arc<dyn BackupStore>,
		kind: LeaseKind,
		timing: LeaseTiming,
		clock: Arc<dyn Clock>,
	) -> Result<Option<Lease>> {
		let suffix: [u8; 12] = random(&mut OsEntropy);
		let id = format!("{}-{}", kind.prefix(), hex(&suffix));
		match store.put_lease(&id).await {
			Ok(()) => {}
			Err(StoreError::Unsupported(_)) => return Ok(None),
			Err(e) => return Err(e.into()),
		}
		debug!(lease = %id, "lease taken");
		let renewal = Renewal {
			wall: clock.now(),
			mono: Instant::now(),
			lapsed: false,
		};
		Ok(Some(Lease {
			store,
			id,
			kind,
			timing,
			clock,
			renewal: Arc::new(Mutex::new(renewal)),
			renewer: None,
			released: false,
		}))
	}

	pub fn id(&self) -> &str {
		&self.id
	}

	pub fn kind(&self) -> LeaseKind {
		self.kind
	}

	/// Writes the lease again.
	pub async fn renew(&self) -> Result<()> {
		renew(
			self.store.as_ref(),
			&self.id,
			&self.renewal,
			self.clock.as_ref(),
			self.timing.lapse_after(),
		)
		.await
	}

	/// Takes a write lease, waits behind any running collector and keeps
	/// the lease renewed. `None` means the store keeps no leases, because it
	/// collects its own garbage.
	pub async fn write_fenced(
		store: Arc<dyn BackupStore>,
		timing: LeaseTiming,
		clock: Arc<dyn Clock>,
	) -> Result<Option<Lease>> {
		let Some(mut lease) = Lease::take(store, LeaseKind::Write, timing, clock).await? else {
			return Ok(None);
		};
		lease.fence().await?;
		lease.keep_renewed();
		Ok(Some(lease))
	}

	/// Answers `true` while the lease is intact. A lapsed lease is renewed
	/// and fenced again, and the answer is `false`: a collector may have run
	/// meanwhile, so the caller reads the store again and re-checks every
	/// object it reuses before it commits.
	pub async fn refence_if_lapsed(&self) -> Result<bool> {
		if self.intact() {
			return Ok(true);
		}
		warn!(lease = %self.id, "lease lapsed before a commit; fencing again");
		self.renew().await?;
		self.fence().await?;
		Ok(false)
	}

	/// Whether every renewal since the last fence came soon enough after
	/// the one before it, and the latest is still recent. Only then can the
	/// holder rely on every collector having seen it.
	pub fn intact(&self) -> bool {
		let renewal = self.renewal.lock().expect("lease renewal lock");
		!renewal.lapsed && since(&renewal, self.clock.as_ref()) < self.timing.lapse_after()
	}

	/// The service's time of this lease's last write, and every other lease
	/// that was live at that time.
	pub async fn others(&self) -> Result<(SystemTime, Vec<Holder>)> {
		let leases: Vec<LeaseMeta> = self.store.list_leases().try_collect().await?;
		let own = leases
			.iter()
			.find(|l| l.id == self.id)
			.map(|l| l.written)
			.ok_or_else(|| {
				StoreError::Backend("the store did not list a lease it had just written".into())
			})?;
		let live = leases
			.into_iter()
			.filter(|l| l.id != self.id && l.written + self.timing.ttl > own)
			.map(|l| Holder {
				kind: LeaseKind::of(&l.id),
				id: l.id,
			})
			.collect();
		Ok((own, live))
	}

	/// Waits until no collector holds a live lease, renewing this one while
	/// it waits, and then counts the lease as intact again. Everything the
	/// holder reads from the store after this returns is safe from every
	/// collector for as long as the lease stays intact.
	pub async fn fence(&self) -> Result<()> {
		let started = Instant::now();
		loop {
			let (_, others) = self.others().await?;
			if !others.iter().any(|h| h.kind == Some(LeaseKind::Collect)) {
				self.renewal.lock().expect("lease renewal lock").lapsed = false;
				return Ok(());
			}
			if started.elapsed() >= self.timing.wait_for_collector {
				return Err(BackupError::CollectorRunning);
			}
			debug!(lease = %self.id, "waiting for a garbage collector to finish");
			tokio::time::sleep(self.timing.poll).await;
			self.renew().await?;
		}
	}

	/// Renews the lease in the background until it is released or dropped.
	pub fn keep_renewed(&mut self) {
		if self.renewer.is_some() {
			return;
		}
		let store = self.store.clone();
		let id = self.id.clone();
		let renewal = self.renewal.clone();
		let clock = self.clock.clone();
		let timing = self.timing;
		self.renewer = Some(tokio::spawn(async move {
			loop {
				tokio::time::sleep(timing.renew_every).await;
				// A failed renewal shows up as a lapse once enough of them
				// fail in a row, and the holder stops relying on the lease.
				if let Err(e) = renew(
					store.as_ref(),
					&id,
					&renewal,
					clock.as_ref(),
					timing.lapse_after(),
				)
				.await
				{
					warn!(lease = %id, error = %e, "could not renew a lease");
				}
			}
		}));
	}

	/// Stops renewing and deletes the lease.
	pub async fn release(mut self) {
		if let Some(task) = self.renewer.take() {
			task.abort();
		}
		self.released = true;
		if let Err(e) = self.store.delete_lease(&self.id).await {
			warn!(lease = %self.id, error = %e, "could not delete a lease; it expires on its own");
		}
	}
}

impl Drop for Lease {
	fn drop(&mut self) {
		if let Some(task) = self.renewer.take() {
			task.abort();
		}
		if self.released {
			return;
		}
		if let Ok(runtime) = tokio::runtime::Handle::try_current() {
			let store = self.store.clone();
			let id = std::mem::take(&mut self.id);
			runtime.spawn(async move {
				let _ = store.delete_lease(&id).await;
			});
		}
	}
}

fn since(renewal: &Renewal, clock: &dyn Clock) -> Duration {
	let wall = clock.now().duration_since(renewal.wall).unwrap_or_default();
	wall.max(renewal.mono.elapsed())
}

async fn renew(
	store: &dyn BackupStore,
	id: &str,
	renewal: &Mutex<Renewal>,
	clock: &dyn Clock,
	lapse_after: Duration,
) -> Result<()> {
	store.put_lease(id).await?;
	let mut renewal = renewal.lock().expect("lease renewal lock");
	if since(&renewal, clock) >= lapse_after {
		renewal.lapsed = true;
	}
	renewal.wall = clock.now();
	renewal.mono = Instant::now();
	Ok(())
}

fn hex(bytes: &[u8]) -> String {
	bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_ttl_is_fixed_at_one_hour() {
		assert_eq!(LEASE_TTL, Duration::from_secs(3600));
		assert_eq!(LeaseTiming::default().ttl(), LEASE_TTL);
		assert_eq!(LeaseTiming::default().lapse_after(), LEASE_TTL / 2);
	}
}
