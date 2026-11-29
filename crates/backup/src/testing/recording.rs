use std::ops::Range;
use std::sync::Mutex;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::BoxStream;

use crate::store::bucket::{BucketEntry, BucketError, ObjectBucket, PutCondition};

use super::Op;

/// One request as a [`RecordingBucket`] saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
	pub op: Op,
	pub key: String,
	/// The condition of a put; `None` for other requests.
	pub condition: Option<PutCondition>,
	/// The body of a put, kept so tests can check nothing in plaintext left
	/// the store; empty for other requests.
	pub body: Bytes,
}

/// An [`ObjectBucket`] wrapper that records every request it passes on.
pub struct RecordingBucket<B> {
	inner: B,
	requests: Mutex<Vec<Request>>,
}

impl<B: ObjectBucket> RecordingBucket<B> {
	pub fn new(inner: B) -> Self {
		Self {
			inner,
			requests: Mutex::new(Vec::new()),
		}
	}

	pub fn inner(&self) -> &B {
		&self.inner
	}

	/// Every request so far, oldest first.
	pub fn requests(&self) -> Vec<Request> {
		self.requests.lock().expect("recording lock").clone()
	}

	/// The puts whose key contains `key_part`.
	pub fn puts_to(&self, key_part: &str) -> Vec<Request> {
		self.requests()
			.into_iter()
			.filter(|r| r.op == Op::Put && r.key.contains(key_part))
			.collect()
	}

	/// Whether any put body contains `needle`, for checks that plaintext
	/// never reached the bucket.
	pub fn any_put_contains(&self, needle: &[u8]) -> bool {
		!needle.is_empty()
			&& self
				.requests()
				.iter()
				.filter(|r| r.op == Op::Put)
				.any(|r| r.body.windows(needle.len()).any(|w| w == needle))
	}

	pub fn clear(&self) {
		self.requests.lock().expect("recording lock").clear();
	}

	fn record(&self, op: Op, key: &str, condition: Option<PutCondition>, body: Bytes) {
		self.requests.lock().expect("recording lock").push(Request {
			op,
			key: key.to_owned(),
			condition,
			body,
		});
	}
}

#[async_trait]
impl<B: ObjectBucket> ObjectBucket for RecordingBucket<B> {
	async fn put(
		&self,
		key: &str,
		bytes: Bytes,
		condition: PutCondition,
	) -> Result<String, BucketError> {
		self.record(Op::Put, key, Some(condition.clone()), bytes.clone());
		self.inner.put(key, bytes, condition).await
	}

	async fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Bytes, BucketError> {
		self.record(Op::Get, key, None, Bytes::new());
		self.inner.get(key, range).await
	}

	async fn etag(&self, key: &str) -> Result<Option<String>, BucketError> {
		self.record(Op::Etag, key, None, Bytes::new());
		self.inner.etag(key).await
	}

	async fn delete(&self, key: &str) -> Result<(), BucketError> {
		self.record(Op::Delete, key, None, Bytes::new());
		self.inner.delete(key).await
	}

	fn list(&self, prefix: &str) -> BoxStream<'_, Result<BucketEntry, BucketError>> {
		self.record(Op::List, prefix, None, Bytes::new());
		self.inner.list(prefix)
	}

	fn conditional_writes(&self) -> bool {
		self.inner.conditional_writes()
	}
}
