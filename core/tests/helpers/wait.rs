//! Condition waits for integration tests.
//!
//! A fixed `sleep` either wastes the time the condition did not need or fails
//! when the machine is slower than the number. These helpers poll the real
//! condition on a short interval and give up at a deadline, so a test spends
//! only as long as the thing it waits for. The subprocess suites include this
//! file on its own with `#[path]`, which is why it depends on nothing else in
//! `helpers`.

#![allow(dead_code)]

use sd_core::{
	infra::event::{Event, EventSubscriber},
	service::file_sharing::{TransferId, TransferState},
	Core,
};
use std::{future::Future, path::Path, time::Duration};
use tokio::time::Instant;
use uuid::Uuid;

/// How often a wait re-checks its condition.
pub const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Poll `check` until it returns `Some`, failing with `what` at the deadline.
pub async fn wait_until<T, F, Fut>(
	what: &str,
	deadline: Duration,
	mut check: F,
) -> anyhow::Result<T>
where
	F: FnMut() -> Fut,
	Fut: Future<Output = Option<T>>,
{
	let started = Instant::now();
	loop {
		if let Some(value) = check().await {
			return Ok(value);
		}
		if started.elapsed() >= deadline {
			anyhow::bail!("timed out after {deadline:?} waiting for {what}");
		}
		tokio::time::sleep(POLL_INTERVAL).await;
	}
}

/// Wait for a marker file another process writes and return its trimmed
/// content.
///
/// A read that lands between the writer's truncate and its write sees an
/// empty file, so an empty read counts as not written yet.
pub async fn wait_for_file(path: impl AsRef<Path>, deadline: Duration) -> anyhow::Result<String> {
	wait_for_file_matching(path, deadline, |_| true).await
}

/// Wait for a marker file whose trimmed content satisfies `matches` and
/// return that content.
///
/// The predicate runs on every poll, so a file caught mid-write or holding
/// an earlier value is retried rather than reported.
pub async fn wait_for_file_matching(
	path: impl AsRef<Path>,
	deadline: Duration,
	matches: impl Fn(&str) -> bool,
) -> anyhow::Result<String> {
	let path = path.as_ref();
	wait_until(&format!("file {}", path.display()), deadline, || async {
		let content = tokio::fs::read_to_string(path).await.ok()?;
		let content = content.trim();
		(!content.is_empty() && matches(content)).then(|| content.to_string())
	})
	.await
}

/// Wait until the core reports at least one connected device and return the
/// first one.
pub async fn wait_for_connected_device(core: &Core, deadline: Duration) -> anyhow::Result<Uuid> {
	wait_until("a connected device", deadline, || async {
		core.services
			.device
			.get_connected_devices()
			.await
			.ok()
			.and_then(|devices| devices.first().copied())
	})
	.await
}

/// Wait until the core has a paired peer and return its id.
///
/// A connected device wins; a device that paired but whose persistent
/// connection has not come up yet is enough to address a transfer, which
/// dials on demand.
pub async fn wait_for_paired_device(core: &Core, deadline: Duration) -> anyhow::Result<Uuid> {
	wait_until("a paired device", deadline, || async {
		if let Some(device) = core
			.services
			.device
			.get_connected_devices()
			.await
			.ok()
			.and_then(|devices| devices.first().copied())
		{
			return Some(device);
		}
		let networking = core.networking()?;
		let registry = networking.device_registry();
		let paired = registry.read().await.get_paired_devices();
		paired.first().map(|device| device.device_id)
	})
	.await
}

/// Wait until a file sharing transfer leaves its in-progress states and
/// return whether it completed.
pub async fn wait_for_transfer(
	core: &Core,
	transfer_id: &TransferId,
	deadline: Duration,
) -> anyhow::Result<bool> {
	wait_until("the transfer to finish", deadline, || async {
		match core
			.services
			.file_sharing
			.get_transfer_status(transfer_id)
			.await
		{
			Ok(status) => match status.state {
				TransferState::Completed => Some(true),
				TransferState::Failed => {
					println!("transfer {transfer_id:?} failed: {:?}", status.error);
					Some(false)
				}
				_ => None,
			},
			Err(e) => {
				println!("could not read transfer status: {e}");
				None
			}
		}
	})
	.await
}

/// Wait until the core reports `peer` as connected.
pub async fn wait_for_peer(core: &Core, peer: Uuid, deadline: Duration) -> anyhow::Result<()> {
	wait_until(&format!("peer {peer} to connect"), deadline, || async {
		core.services
			.device
			.get_connected_devices()
			.await
			.ok()
			.filter(|devices| devices.contains(&peer))
			.map(|_| ())
	})
	.await
}

/// True for in-flight staged-receive partials (`.sd-<id>.sdpart`), which are
/// renamed over the destination once complete and must never count as files.
pub fn is_staging_name(name: &str) -> bool {
	name.starts_with(".sd-") && name.ends_with(".sdpart")
}

fn list_dir_names(dir: &Path) -> Option<Vec<String>> {
	Some(
		std::fs::read_dir(dir)
			.ok()?
			.filter_map(|entry| entry.ok())
			.map(|entry| entry.file_name().to_string_lossy().to_string())
			.collect(),
	)
}

/// Wait until a directory holds `expected` entries and return their names.
///
/// Staging partials are ignored, so only fully landed files are counted.
pub async fn wait_for_dir_entries(
	dir: impl AsRef<Path>,
	expected: usize,
	deadline: Duration,
) -> anyhow::Result<Vec<String>> {
	let dir = dir.as_ref();
	wait_until(
		&format!("{expected} entries in {}", dir.display()),
		deadline,
		|| async {
			let names: Vec<String> = list_dir_names(dir)?
				.into_iter()
				.filter(|name| !is_staging_name(name))
				.collect();
			(names.len() >= expected).then_some(names)
		},
	)
	.await
}

/// Wait until every name in `expected` is present in `dir` and return the
/// names of all non-staging entries.
pub async fn wait_for_dir_files<S: AsRef<str>>(
	dir: impl AsRef<Path>,
	expected: &[S],
	deadline: Duration,
) -> anyhow::Result<Vec<String>> {
	let dir = dir.as_ref();
	wait_until(
		&format!("{} expected files in {}", expected.len(), dir.display()),
		deadline,
		|| async {
			let names: Vec<String> = list_dir_names(dir)?
				.into_iter()
				.filter(|name| !is_staging_name(name))
				.collect();
			expected
				.iter()
				.all(|want| names.iter().any(|name| name == want.as_ref()))
				.then_some(names)
		},
	)
	.await
}

/// Wait for the first event on `subscriber` that `matches`.
///
/// Take the subscriber from `core.events.subscribe()` before causing the
/// event: a broadcast subscriber only sees what is emitted after it exists,
/// so subscribing inside this function would miss anything the caller
/// already triggered.
pub async fn wait_for_event<F>(
	subscriber: &mut EventSubscriber,
	deadline: Duration,
	mut matches: F,
) -> anyhow::Result<Event>
where
	F: FnMut(&Event) -> bool,
{
	let wait = async {
		loop {
			match subscriber.recv().await {
				Ok(event) if matches(&event) => return Ok(event),
				Ok(_) => continue,
				Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
				Err(tokio::sync::broadcast::error::RecvError::Closed) => {
					anyhow::bail!("event bus closed before the event arrived")
				}
			}
		}
	};
	tokio::time::timeout(deadline, wait)
		.await
		.map_err(|_| anyhow::anyhow!("timed out after {deadline:?} waiting for an event"))?
}

#[cfg(test)]
mod dir_wait_tests {
	use super::*;

	#[tokio::test]
	async fn staging_partial_is_not_a_landed_file() {
		let dir = tempfile::tempdir().unwrap();
		std::fs::write(dir.path().join("a.txt"), b"a").unwrap();
		std::fs::write(dir.path().join("b.txt"), b"b").unwrap();
		std::fs::write(dir.path().join(".sd-x.sdpart"), b"partial").unwrap();

		// Two real files plus a partial must not satisfy "3 entries".
		assert!(
			wait_for_dir_entries(dir.path(), 3, Duration::from_millis(400))
				.await
				.is_err()
		);
		assert!(wait_for_dir_files(
			dir.path(),
			&["a.txt", "b.txt", "c.txt"],
			Duration::from_millis(400)
		)
		.await
		.is_err());

		std::fs::write(dir.path().join("c.txt"), b"c").unwrap();
		let names = wait_for_dir_files(
			dir.path(),
			&["a.txt", "b.txt", "c.txt"],
			Duration::from_secs(2),
		)
		.await
		.unwrap();
		assert_eq!(names.len(), 3);
	}
}
