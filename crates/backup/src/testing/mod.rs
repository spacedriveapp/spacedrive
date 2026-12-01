//! # Test harness
//!
//! Wrappers that make an [`ObjectBucket`](crate::store::bucket::ObjectBucket)
//! misbehave or report what it was asked, for tests that need failures a
//! real server will not produce on demand. Enable the `test-support` feature
//! to use them from another crate's tests.
//!
//! - [`FaultBucket`] injects errors, lost responses, latency and skewed
//!   object ages, and can ignore write conditions like a server that does
//!   not enforce them.
//! - [`RecordingBucket`] records every request, for assertions about what a
//!   store sent and how many writes it made.
//! - [`FakeClock`] moves time for [`MemBucket`](crate::store::memory::MemBucket)
//!   object ages.
//! - [`fixture::DriveFixture`] commits signed, encrypted test drives, and
//!   [`chain`] holds test providers for the reader's key and device list
//!   seams. Both use public test keys only.
//! - [`unique_prefix`] gives each test its own key space, so tests sharing
//!   one bucket never see each other's objects.
//!
//! ## Example
//! ```rust
//! use sd_backup::store::{bucket::BucketStore, memory::MemBucket, BackupStore, ProbeStep, StoreError};
//! use sd_backup::testing::{unique_prefix, FaultBucket};
//!
//! # tokio_test_block(async {
//! let bucket = FaultBucket::new(MemBucket::new());
//! bucket.ignore_conditions();
//! let store = BucketStore::new(bucket, &unique_prefix("doc"));
//! let refused = store.probe().await;
//! let step = match refused {
//!     Err(StoreError::ProbeFailed { step, .. }) => step,
//!     other => panic!("{other:?}"),
//! };
//! assert_eq!(step, ProbeStep::RefuseSecondCreate);
//! # });
//! # fn tokio_test_block(f: impl std::future::Future<Output = ()>) {
//! #     tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
//! # }
//! ```

pub mod chain;
mod fault;
pub mod fixture;
mod recording;
mod tamper;

pub use fault::{Fault, FaultBucket, Op};
pub use recording::{RecordingBucket, Request};
pub use tamper::TamperStore;

pub use crate::store::memory::ManualClock as FakeClock;

use sd_backup_format::entropy::{random, OsEntropy};

/// A key prefix no other test run will pick: the label, then 16 random hex
/// characters.
pub fn unique_prefix(label: &str) -> String {
	let bytes: [u8; 8] = random(&mut OsEntropy);
	let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
	format!("{label}/{suffix}")
}
