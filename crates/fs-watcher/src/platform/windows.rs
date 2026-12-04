//! Windows-specific event handler
//!
//! ReadDirectoryChangesW reports a rename as FILE_ACTION_RENAMED_OLD_NAME
//! followed immediately by FILE_ACTION_RENAMED_NEW_NAME. The notify crate
//! forwards them as two events with one path each (`From` then `To`) and never
//! pairs them, so this handler does. An old name with no new name means the
//! file left the watched tree and is a removal; a new name with no old name
//! means a file arrived from outside and is a creation. Deletes and creates are
//! never paired into renames: ReadDirectoryChangesW says when a rename
//! happened, and guessing from a remove and a create turns an unrelated pair
//! (or an atomic save that rewrites one path) into a bogus move.

use crate::event::{FsEvent, RawEventKind, RawNotifyEvent, RawRenameMode};
use crate::platform::EventHandler;
use crate::Result;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use tracing::{debug, trace};

/// Timeout for event stabilization
const STABILIZATION_TIMEOUT_MS: u64 = 100;

/// How long an old name waits for its new name before it becomes a Remove. The
/// two halves arrive back to back, so the window only has to cover delivery.
const RENAME_TIMEOUT_MS: u64 = 200;

/// Windows event handler
pub struct WindowsHandler {
	/// Files pending stabilization
	pending_updates: RwLock<HashMap<PathBuf, Instant>>,

	/// Old name of a rename, waiting for its new name
	pending_rename_from: RwLock<Option<(PathBuf, Instant)>>,
}

impl WindowsHandler {
	/// Create a new Windows handler
	pub fn new() -> Self {
		Self {
			pending_updates: RwLock::new(HashMap::new()),
			pending_rename_from: RwLock::new(None),
		}
	}

	/// Evict pending updates that have stabilized
	async fn evict_updates(&self, timeout: Duration) -> Vec<FsEvent> {
		let mut events = Vec::new();
		let mut updates = self.pending_updates.write().await;
		let mut to_remove = Vec::new();

		for (path, timestamp) in updates.iter() {
			if timestamp.elapsed() > timeout {
				to_remove.push(path.clone());
				events.push(FsEvent::modify(path.clone()));
				trace!("Evicting update (stabilized): {}", path.display());
			}
		}

		for path in to_remove {
			updates.remove(&path);
		}

		events
	}

	/// An old name that found no new name left the watched tree.
	async fn evict_pending_rename(&self, timeout: Duration) -> Vec<FsEvent> {
		let mut pending = self.pending_rename_from.write().await;

		match pending.take() {
			Some((path, timestamp)) if timestamp.elapsed() > timeout => {
				debug!(
					"Rename out of watched tree, emitting remove: {}",
					path.display()
				);
				vec![FsEvent::remove(path)]
			}
			other => {
				*pending = other;
				vec![]
			}
		}
	}
}

impl Default for WindowsHandler {
	fn default() -> Self {
		Self::new()
	}
}

#[async_trait::async_trait]
impl EventHandler for WindowsHandler {
	async fn process(&self, event: RawNotifyEvent) -> Result<Vec<FsEvent>> {
		let Some(path) = event.primary_path().cloned() else {
			return Ok(vec![]);
		};

		match event.kind {
			RawEventKind::Create => Ok(vec![FsEvent::create(path)]),
			RawEventKind::Remove => {
				// A buffered modify for a path that is gone would only be
				// reported after the removal and then point at nothing.
				self.pending_updates.write().await.remove(&path);
				Ok(vec![FsEvent::remove(path)])
			}
			RawEventKind::Modify => {
				let mut updates = self.pending_updates.write().await;
				updates.insert(path, Instant::now());
				Ok(vec![])
			}
			RawEventKind::Rename(_) if event.paths.len() >= 2 => {
				let from = event.paths[0].clone();
				let to = event.paths[1].clone();
				self.pending_updates.write().await.remove(&from);
				Ok(vec![FsEvent::rename(from, to)])
			}
			RawEventKind::Rename(RawRenameMode::From) => {
				self.pending_updates.write().await.remove(&path);
				let previous = self
					.pending_rename_from
					.write()
					.await
					.replace((path, Instant::now()));
				// Two old names in a row: the first one never got its new name.
				Ok(previous
					.map(|(orphan, _)| FsEvent::remove(orphan))
					.into_iter()
					.collect())
			}
			RawEventKind::Rename(RawRenameMode::To) => {
				let pending = self.pending_rename_from.write().await.take();
				Ok(vec![match pending {
					Some((from, _)) => FsEvent::rename(from, path),
					None => FsEvent::create(path),
				}])
			}
			RawEventKind::Rename(_) => {
				// No direction from the platform: the path's existence decides.
				if tokio::fs::metadata(&path).await.is_ok() {
					Ok(vec![FsEvent::create(path)])
				} else {
					Ok(vec![FsEvent::remove(path)])
				}
			}
			RawEventKind::Other(ref kind) => {
				trace!("Ignoring unknown event kind: {}", kind);
				Ok(vec![])
			}
		}
	}

	async fn tick(&self) -> Result<Vec<FsEvent>> {
		let stabilization_timeout = Duration::from_millis(STABILIZATION_TIMEOUT_MS);
		let rename_timeout = Duration::from_millis(RENAME_TIMEOUT_MS);
		let mut events = Vec::new();

		events.extend(self.evict_updates(stabilization_timeout).await);
		events.extend(self.evict_pending_rename(rename_timeout).await);

		Ok(events)
	}

	async fn reset(&self) {
		self.pending_updates.write().await.clear();
		*self.pending_rename_from.write().await = None;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn raw(kind: RawEventKind, paths: &[&str]) -> RawNotifyEvent {
		RawNotifyEvent {
			kind,
			paths: paths.iter().map(PathBuf::from).collect(),
			timestamp: std::time::SystemTime::now(),
		}
	}

	#[tokio::test]
	async fn test_handler_creation() {
		let handler = WindowsHandler::new();
		assert!(handler.pending_updates.read().await.is_empty());
		assert!(handler.pending_rename_from.read().await.is_none());
	}

	#[tokio::test]
	async fn test_create_event() {
		let handler = WindowsHandler::new();
		let events = handler
			.process(raw(RawEventKind::Create, &["C:\\test\\file.txt"]))
			.await
			.unwrap();
		assert_eq!(events.len(), 1);
		assert!(events[0].kind.is_create());
	}

	#[tokio::test]
	async fn a_remove_followed_by_a_create_is_not_a_rename() {
		let handler = WindowsHandler::new();

		let events = handler
			.process(raw(RawEventKind::Remove, &["C:\\test\\old.txt"]))
			.await
			.unwrap();
		assert_eq!(events.len(), 1);
		assert!(events[0].kind.is_remove());

		let events = handler
			.process(raw(RawEventKind::Create, &["C:\\test\\new.txt"]))
			.await
			.unwrap();
		assert_eq!(events.len(), 1);
		assert!(events[0].kind.is_create());
	}

	#[tokio::test]
	async fn old_and_new_name_events_pair_into_one_rename() {
		let handler = WindowsHandler::new();

		let events = handler
			.process(raw(
				RawEventKind::Rename(RawRenameMode::From),
				&["C:\\test\\old.txt"],
			))
			.await
			.unwrap();
		assert!(events.is_empty());

		let events = handler
			.process(raw(
				RawEventKind::Rename(RawRenameMode::To),
				&["C:\\test\\new.txt"],
			))
			.await
			.unwrap();
		assert_eq!(events.len(), 1);
		match &events[0].kind {
			crate::event::FsEventKind::Rename { from, to } => {
				assert_eq!(from, &PathBuf::from("C:\\test\\old.txt"));
				assert_eq!(to, &PathBuf::from("C:\\test\\new.txt"));
			}
			other => panic!("expected a rename, got {other:?}"),
		}
		assert!(handler.pending_rename_from.read().await.is_none());

		let events = handler.tick().await.unwrap();
		assert!(events.is_empty());
	}

	#[tokio::test]
	async fn a_lone_new_name_is_a_create() {
		let handler = WindowsHandler::new();
		let events = handler
			.process(raw(
				RawEventKind::Rename(RawRenameMode::To),
				&["C:\\test\\arrived.txt"],
			))
			.await
			.unwrap();
		assert_eq!(events.len(), 1);
		assert!(events[0].kind.is_create());
	}

	#[tokio::test]
	async fn a_lone_old_name_becomes_a_remove_after_the_window() {
		let handler = WindowsHandler::new();
		let events = handler
			.process(raw(
				RawEventKind::Rename(RawRenameMode::From),
				&["C:\\test\\left.txt"],
			))
			.await
			.unwrap();
		assert!(events.is_empty());
		assert!(handler.tick().await.unwrap().is_empty());

		tokio::time::sleep(Duration::from_millis(RENAME_TIMEOUT_MS + 50)).await;
		let events = handler.tick().await.unwrap();
		assert_eq!(events.len(), 1);
		assert!(events[0].kind.is_remove());
		assert_eq!(events[0].path, PathBuf::from("C:\\test\\left.txt"));
	}
}
