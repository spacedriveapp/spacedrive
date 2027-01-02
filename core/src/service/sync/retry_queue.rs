//! Retry queue for failed sync messages
//!
//! Handles automatic retry of failed message sends with exponential backoff.
//! A message stays queued until a send of it succeeds, its retries run out, its
//! data is replaced by newer data that reached the device, or the device is
//! unpaired.

use crate::infra::sync::NetworkTransport;
use crate::service::network::protocol::sync::messages::SyncMessage;
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio::time::{Duration, Instant};
use uuid::Uuid;

/// Maximum number of retry attempts before giving up
///
/// After this many failed attempts, messages are dropped to prevent
/// unbounded queue growth for persistently unreachable devices.
const MAX_RETRIES: u32 = 5;

/// Initial retry delay in seconds
///
/// Uses exponential backoff: 5s, 10s, 20s, 40s, 80s
const INITIAL_DELAY_SECS: u64 = 5;

/// Where a message falls in the order messages were made.
///
/// Wall-clock timestamps cannot tell this: the clock can step back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Order(u64);

/// Entry in the retry queue
#[derive(Debug)]
struct RetryEntry {
	id: u64,

	/// When the message was made, not when it was queued
	made: Order,

	/// Target device to send to
	target_device: Uuid,

	/// Message to send
	message: SyncMessage,

	/// Number of failed retries
	attempts: u32,

	/// Next retry time
	next_retry: Instant,

	/// Held by a [`Lease`], so no one else may send it
	sending: bool,
}

#[derive(Debug, Default)]
struct Entries {
	/// In the order they were enqueued
	queue: Vec<RetryEntry>,
	next_id: u64,
	next_order: u64,
}

/// Retry queue for failed message sends
pub struct RetryQueue {
	/// Never held across an await
	entries: Mutex<Entries>,
}

/// The right to send one queued message.
///
/// The message stays queued until the lease is confirmed. Dropping the lease
/// without confirming it, as a canceled or panicking sender does, leaves the
/// message due with the same attempt count.
struct Lease<'a> {
	queue: &'a RetryQueue,
	id: u64,
}

impl Lease<'_> {
	/// The device and message to send, unless the queue no longer needs it.
	fn message(&self) -> Option<(Uuid, SyncMessage, Order)> {
		let entries = self.queue.lock();
		let entry = entries.queue.iter().find(|entry| entry.id == self.id)?;
		Some((entry.target_device, entry.message.clone(), entry.made))
	}

	/// `sent` reached the device.
	fn succeeded(self, target_device: Uuid, sent: &SyncMessage, made: Order) {
		self.queue.lock().queue.retain(|entry| entry.id != self.id);
		self.queue.delivered(target_device, sent, made);
	}

	/// The send failed: back off, or give up after the last attempt.
	fn failed(self) {
		let mut entries = self.queue.lock();
		let Some(index) = entries.queue.iter().position(|entry| entry.id == self.id) else {
			return;
		};

		let entry = &mut entries.queue[index];
		entry.attempts += 1;
		entry.sending = false;

		if entry.attempts >= MAX_RETRIES {
			tracing::warn!(
				target_device = %entry.target_device,
				attempts = entry.attempts,
				"Max retries reached, dropping message"
			);
			entries.queue.remove(index);
		} else {
			entry.next_retry = Instant::now() + retry_delay(entry.attempts);
		}
	}
}

impl Drop for Lease<'_> {
	fn drop(&mut self) {
		let mut entries = self.queue.lock();
		if let Some(entry) = entries.queue.iter_mut().find(|entry| entry.id == self.id) {
			entry.sending = false;
		}
	}
}

fn retry_delay(attempts: u32) -> Duration {
	Duration::from_secs(INITIAL_DELAY_SECS << attempts)
}

/// Remove from `queued` whatever `delivered` carries an equal or newer version
/// of. Returns whether anything is left to send.
///
/// State data is ordered by wall-clock timestamps, so it is only replaced if
/// `delivered` was also made later (`made_later`). Shared changes carry a
/// logical clock and need no such check.
fn remove_replaced(queued: &mut SyncMessage, delivered: &SyncMessage, made_later: bool) -> bool {
	use SyncMessage::{SharedChange, StateBatch, StateChange};

	match queued {
		SharedChange { entry: old, .. } => !matches!(
			delivered,
			SharedChange { entry: new, .. }
				if new.model_type == old.model_type
					&& new.record_uuid == old.record_uuid
					&& new.hlc >= old.hlc
		),
		StateChange {
			model_type,
			device_id,
			record_uuid,
			timestamp,
			..
		} => {
			!(made_later
				&& delivers_state(delivered, model_type, *device_id, *record_uuid, *timestamp))
		}
		StateBatch {
			model_type,
			device_id,
			records,
			..
		} => {
			if !made_later {
				return true;
			}
			records.retain(|record| {
				!delivers_state(
					delivered,
					model_type,
					*device_id,
					record.uuid,
					record.timestamp,
				)
			});
			!records.is_empty()
		}
		_ => true,
	}
}

/// Whether `message` carries this record as of `since` or later.
fn delivers_state(
	message: &SyncMessage,
	model: &str,
	owner: Uuid,
	record: Uuid,
	since: chrono::DateTime<chrono::Utc>,
) -> bool {
	match message {
		SyncMessage::StateChange {
			model_type,
			device_id,
			record_uuid,
			timestamp,
			..
		} => {
			model_type == model
				&& *device_id == owner
				&& *record_uuid == record
				&& *timestamp >= since
		}
		SyncMessage::StateBatch {
			model_type,
			device_id,
			records,
			..
		} => {
			model_type == model
				&& *device_id == owner
				&& records
					.iter()
					.any(|new| new.uuid == record && new.timestamp >= since)
		}
		_ => false,
	}
}

impl RetryQueue {
	/// Create a new empty retry queue
	pub fn new() -> Self {
		Self {
			entries: Mutex::new(Entries::default()),
		}
	}

	fn lock(&self) -> MutexGuard<'_, Entries> {
		// Every change leaves the entries consistent, so poison means nothing.
		self.entries.lock().unwrap_or_else(PoisonError::into_inner)
	}

	/// Take the place of a message in the order messages are made. Call this
	/// when building the message, before any send of it.
	pub fn next_order(&self) -> Order {
		let mut entries = self.lock();
		entries.next_order += 1;
		Order(entries.next_order)
	}

	/// Enqueue a message for retry
	pub async fn enqueue(&self, target_device: Uuid, message: SyncMessage, made: Order) {
		let mut entries = self.lock();
		let id = entries.next_id;
		entries.next_id += 1;
		entries.queue.push(RetryEntry {
			id,
			made,
			target_device,
			message,
			attempts: 0,
			next_retry: Instant::now() + retry_delay(0),
			sending: false,
		});
	}

	/// Note that `message`, made at `made`, reached `target_device`.
	///
	/// Queued data that it replaces is removed: sending it later would
	/// overwrite the newer data on that device.
	pub fn delivered(&self, target_device: Uuid, message: &SyncMessage, made: Order) {
		self.lock().queue.retain_mut(|entry| {
			entry.target_device != target_device
				|| remove_replaced(&mut entry.message, message, entry.made < made)
		});
	}

	/// Send the messages that are due, one at a time. A send that takes longer
	/// than `send_timeout` has failed, so it cannot hold up the others.
	pub async fn send_ready(&self, network: &dyn NetworkTransport, send_timeout: Duration) {
		let mut targets: Vec<Uuid> = self.lock().queue.iter().map(|e| e.target_device).collect();
		targets.sort_unstable();
		targets.dedup();
		for target_device in targets {
			if !network.is_device_paired(target_device).await {
				self.forget(target_device);
			}
		}

		let ready = self.take_ready();
		if !ready.is_empty() {
			tracing::debug!(count = ready.len(), "Processing retry queue");
		}

		for lease in ready {
			let Some((target_device, message, made)) = lease.message() else {
				continue;
			};
			if !network.is_device_paired(target_device).await {
				self.forget(target_device);
				continue;
			}

			let sent = tokio::time::timeout(
				send_timeout,
				network.send_sync_message(target_device, message.clone()),
			)
			.await
			.unwrap_or_else(|_| {
				Err(anyhow::anyhow!(
					"Send timeout after {}s",
					send_timeout.as_secs()
				))
			});

			match sent {
				Ok(()) => {
					tracing::debug!(target = %target_device, "Retry successful");
					lease.succeeded(target_device, &message, made);
				}
				Err(e) => {
					if !network.is_device_paired(target_device).await {
						self.forget(target_device);
						continue;
					}
					tracing::warn!(target = %target_device, error = %e, "Retry failed");
					lease.failed();
				}
			}
		}
	}

	/// Lease every message that is due and not already being sent.
	fn take_ready(&self) -> Vec<Lease<'_>> {
		let now = Instant::now();
		self.lock()
			.queue
			.iter_mut()
			.filter(|entry| !entry.sending && entry.next_retry <= now)
			.map(|entry| {
				entry.sending = true;
				Lease {
					queue: self,
					id: entry.id,
				}
			})
			.collect()
	}

	/// Drop everything queued for a device that is no longer paired.
	fn forget(&self, target_device: Uuid) {
		let mut entries = self.lock();
		let before = entries.queue.len();
		entries.queue.retain(|e| e.target_device != target_device);
		let removed = before - entries.queue.len();
		if removed > 0 {
			tracing::debug!(
				target_device = %target_device,
				removed,
				"Device is not paired, discarding its queued messages"
			);
		}
	}

	/// Get current queue size
	pub async fn len(&self) -> usize {
		self.lock().queue.len()
	}

	/// Check if queue is empty
	pub async fn is_empty(&self) -> bool {
		self.lock().queue.is_empty()
	}
}

#[cfg(test)]
pub(super) mod tests;
