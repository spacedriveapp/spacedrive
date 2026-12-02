//! A store wrapper that corrupts or hides chosen objects on read and
//! records which objects were read, for reader tests.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Mutex;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::BoxStream;

use sd_backup_format::ids::{DeviceId, Epoch, Incarnation, ObjectName};

use crate::restore::StoreHandle;
use crate::store::{
	BackupStore, CommitContext, CommitOutcome, Head, HeadRead, HeadTag, LeaseMeta, ObjectMeta,
	Result, SlotWrite, StoreError, StoreInfo,
};

pub struct TamperStore {
	inner: StoreHandle,
	flipped: Mutex<HashSet<ObjectName>>,
	hidden: Mutex<HashSet<ObjectName>>,
	reads: Mutex<Vec<ObjectName>>,
}

impl TamperStore {
	pub fn new(inner: StoreHandle) -> Self {
		Self {
			inner,
			flipped: Mutex::new(HashSet::new()),
			hidden: Mutex::new(HashSet::new()),
			reads: Mutex::new(Vec::new()),
		}
	}

	/// Flips one bit in every later read of `name`.
	pub fn flip(&self, name: ObjectName) {
		self.flipped.lock().unwrap().insert(name);
	}

	/// Answers `NotFound` for `name`, as if retention deleted it.
	pub fn hide(&self, name: ObjectName) {
		self.hidden.lock().unwrap().insert(name);
	}

	pub fn heal(&self) {
		self.flipped.lock().unwrap().clear();
		self.hidden.lock().unwrap().clear();
	}

	/// Every object read since the last call, in order.
	pub fn take_reads(&self) -> Vec<ObjectName> {
		std::mem::take(&mut self.reads.lock().unwrap())
	}
}

#[async_trait]
impl BackupStore for TamperStore {
	fn info(&self) -> StoreInfo {
		self.inner.info()
	}

	async fn probe(&self) -> Result<StoreInfo> {
		self.inner.probe().await
	}

	async fn put_object(&self, name: &ObjectName, bytes: Bytes) -> Result<()> {
		self.inner.put_object(name, bytes).await
	}

	async fn has_object(&self, name: &ObjectName) -> Result<bool> {
		self.inner.has_object(name).await
	}

	async fn have_objects(&self, names: &[ObjectName]) -> Result<Vec<bool>> {
		self.inner.have_objects(names).await
	}

	async fn get_object(&self, name: &ObjectName, range: Option<Range<u64>>) -> Result<Bytes> {
		self.reads.lock().unwrap().push(*name);
		if self.hidden.lock().unwrap().contains(name) {
			return Err(StoreError::NotFound);
		}
		let bytes = self.inner.get_object(name, range).await?;
		if self.flipped.lock().unwrap().contains(name) && !bytes.is_empty() {
			let mut copy = bytes.to_vec();
			let at = copy.len() / 2;
			copy[at] ^= 0x01;
			return Ok(Bytes::from(copy));
		}
		Ok(bytes)
	}

	async fn read_head(&self, head: Head) -> Result<Option<HeadRead>> {
		self.inner.read_head(head).await
	}

	async fn commit_head(
		&self,
		head: Head,
		bytes: Bytes,
		expected: Option<HeadTag>,
		ctx: CommitContext,
	) -> Result<CommitOutcome> {
		self.inner.commit_head(head, bytes, expected, ctx).await
	}

	async fn create_wrapped_key(
		&self,
		incarnation: Incarnation,
		device: &DeviceId,
		epoch: Epoch,
		bytes: Bytes,
	) -> Result<SlotWrite> {
		self.inner
			.create_wrapped_key(incarnation, device, epoch, bytes)
			.await
	}

	async fn get_wrapped_key(
		&self,
		incarnation: Incarnation,
		device: &DeviceId,
		epoch: Epoch,
	) -> Result<Option<Bytes>> {
		self.inner.get_wrapped_key(incarnation, device, epoch).await
	}

	async fn put_recovery(&self, incarnation: Incarnation, id: &str, bytes: Bytes) -> Result<()> {
		self.inner.put_recovery(incarnation, id, bytes).await
	}

	fn list_objects(&self) -> BoxStream<'_, Result<ObjectMeta>> {
		self.inner.list_objects()
	}

	async fn delete_object(&self, name: &ObjectName) -> Result<()> {
		self.inner.delete_object(name).await
	}

	async fn put_lease(&self, id: &str) -> Result<()> {
		self.inner.put_lease(id).await
	}

	fn list_leases(&self) -> BoxStream<'_, Result<LeaseMeta>> {
		self.inner.list_leases()
	}

	async fn delete_lease(&self, id: &str) -> Result<()> {
		self.inner.delete_lease(id).await
	}
}
