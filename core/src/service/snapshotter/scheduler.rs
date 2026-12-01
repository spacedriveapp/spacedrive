//! The registry of entries, the shared capture cap and event routing.

use std::{
	collections::HashMap,
	path::{Path, PathBuf},
	sync::{
		atomic::{AtomicBool, Ordering},
		Arc, Mutex, RwLock, Weak,
	},
};

use sd_fs_watcher::{EventFilters, FsEvent, FsEventKind, FsWatcher, WatchConfig, WatcherConfig};
use tokio::{
	sync::{broadcast, mpsc, oneshot, Semaphore},
	time::{timeout, Instant},
};
use tracing::{debug, info, warn};
use uuid::Uuid;

use super::{
	capturer::{Capturer, CommitGate, GitCapturer, Located, Progress},
	dirty::{EventFilter, Signal},
	entry::{Command, Entry},
	power::{PowerEvent, PowerEvents, SystemPower},
	status::{
		EntryState, EntryStatus, FlushError, FlushOptions, FlushReceipt, RegisterError,
		SnapshotEvent,
	},
	EntrySpec, SchedulerConfig,
};
use crate::ops::worktree_snapshot::{capture::CaptureError, record::Trigger};

struct Handle {
	tx: mpsc::UnboundedSender<Command>,
	status: Arc<Mutex<EntryStatus>>,
	progress: Arc<Progress>,
	filter: Arc<RwLock<EventFilter>>,
	watched: Vec<PathBuf>,
	gate: Arc<CommitGate>,
	task: tokio::task::JoinHandle<()>,
}

impl Handle {
	/// Stops the entry's task and waits until it is gone, so no capture of
	/// it can commit after this returns. A capture in progress is dropped;
	/// its uploaded objects stay unreferenced. A head commit already sent to
	/// the store is let finish first.
	async fn stop(self) {
		drop(self.tx);
		self.task.abort();
		let _ = self.task.await;
		self.gate.close().await;
	}
}

struct Inner {
	config: Arc<SchedulerConfig>,
	capturer: Arc<dyn Capturer>,
	power: Option<Arc<dyn PowerEvents>>,
	permits: Arc<Semaphore>,
	events: broadcast::Sender<SnapshotEvent>,
	entries: RwLock<HashMap<Uuid, Handle>>,
	registering: tokio::sync::Mutex<()>,
	watcher: tokio::sync::Mutex<Option<FsWatcher>>,
	power_started: AtomicBool,
	closed: AtomicBool,
}

/// Decides when registered worktrees are captured, and answers flushes.
#[derive(Clone)]
pub struct SnapshotScheduler {
	inner: Arc<Inner>,
}

impl SnapshotScheduler {
	/// A scheduler that captures with git and listens for the platform's
	/// sleep notices once an entry is registered.
	pub fn new(config: SchedulerConfig) -> Self {
		Self::with_parts(config, Arc::new(GitCapturer), Some(Arc::new(SystemPower)))
	}

	/// A scheduler with its capture and power notices supplied, as tests do.
	pub fn with_parts(
		config: SchedulerConfig,
		capturer: Arc<dyn Capturer>,
		power: Option<Arc<dyn PowerEvents>>,
	) -> Self {
		let (events, _) = broadcast::channel(256);
		Self {
			inner: Arc::new(Inner {
				permits: Arc::new(Semaphore::new(config.max_concurrent.max(1))),
				config: Arc::new(config),
				capturer,
				power,
				events,
				entries: RwLock::new(HashMap::new()),
				registering: tokio::sync::Mutex::new(()),
				watcher: tokio::sync::Mutex::new(None),
				power_started: AtomicBool::new(false),
				closed: AtomicBool::new(false),
			}),
		}
	}

	/// Starts scheduling a worktree. Its first capture runs right away with
	/// [`Trigger::Startup`], since nothing about earlier runs is kept.
	pub async fn register(&self, spec: EntrySpec) -> Result<(), RegisterError> {
		if self.inner.closed.load(Ordering::SeqCst) {
			return Err(RegisterError::ShuttingDown);
		}
		if !spec.store.capabilities().encrypts_before_upload {
			return Err(RegisterError::StoreNotEncrypted);
		}
		let _registering = self.inner.registering.lock().await;
		if self.read().contains_key(&spec.id) {
			return Err(RegisterError::AlreadyRegistered);
		}
		let located = self
			.inner
			.capturer
			.locate(&spec.root, &spec.options)
			.await
			.map_err(|e| match e {
				CaptureError::NotAGitWorktree => RegisterError::NotAGitWorktree,
				CaptureError::RootNotToplevel => RegisterError::RootNotToplevel,
				other => RegisterError::Invalid(other.to_string()),
			})?;
		let filter = EventFilter::new(
			located.root.clone(),
			located.git_dir.clone(),
			located.common_dir.clone(),
			&spec.options.scratch,
		)
		.map_err(|e| RegisterError::Invalid(e.to_string()))?;
		let filter = Arc::new(RwLock::new(filter));
		let head_seen = self.inner.capturer.head(&located, &spec.options).await.ok();
		let (watched, poll) = if self.inner.config.watch {
			let (watched, complete) = self.watch(&located).await;
			(watched, !complete)
		} else {
			(Vec::new(), false)
		};
		let entry = Entry::new(
			spec.id,
			spec.options,
			spec.cadence,
			spec.holder,
			spec.actor,
			spec.epoch,
			spec.store,
			located,
			self.inner.capturer.clone(),
			self.inner.config.clone(),
			self.inner.permits.clone(),
			self.inner.events.clone(),
			filter.clone(),
			head_seen,
			poll,
		);
		let (tx, rx) = mpsc::unbounded_channel();
		let status = entry.status.clone();
		let progress = entry.progress.clone();
		let gate = entry.gate.clone();
		let handle = Handle {
			gate,
			tx,
			status,
			progress,
			filter,
			watched,
			task: tokio::spawn(entry.run(rx)),
		};
		self.write().insert(spec.id, handle);
		self.start_power();
		Ok(())
	}

	/// Stops scheduling an entry, after one last flush when asked.
	pub async fn unregister(&self, id: Uuid, final_flush: bool) -> Result<(), FlushError> {
		let flushed = if final_flush {
			self.flush(id, FlushOptions::default()).await.map(|_| ())
		} else {
			Ok(())
		};
		// Held so the same id cannot register again until the old task is gone.
		let _registering = self.inner.registering.lock().await;
		let handle = self.write().remove(&id).ok_or(FlushError::NotRegistered)?;
		self.unwatch(&handle.watched).await;
		handle.stop().await;
		flushed
	}

	/// Marks an entry dirty as if the watcher had seen a change.
	pub fn notify_dirty(&self, id: Uuid) {
		self.send(id, Command::Dirty(Instant::now()));
	}

	/// Routes one changed path to every entry it concerns.
	pub fn notify_path(&self, path: &Path) {
		route(&self.inner, path);
	}

	/// Starts a capture now, ignoring the cadence, without waiting for it.
	pub async fn force(&self, id: Uuid, trigger: Trigger) -> Result<(), FlushError> {
		let tx = self.sender(id)?;
		tx.send(Command::Force(trigger))
			.map_err(|_| FlushError::ShuttingDown)
	}

	/// Returns once a capture that started after this call is durable, so it
	/// covers every change on disk before the call. The capture reads the
	/// disk itself; nothing depends on the watcher having reported a change.
	pub async fn flush(&self, id: Uuid, opts: FlushOptions) -> Result<FlushReceipt, FlushError> {
		let (tx, progress) = {
			let entries = self.read();
			let handle = entries.get(&id).ok_or(FlushError::NotRegistered)?;
			(handle.tx.clone(), handle.progress.clone())
		};
		let deadline = opts.deadline;
		let (reply, rx) = oneshot::channel();
		tx.send(Command::Flush { opts, reply })
			.map_err(|_| FlushError::ShuttingDown)?;
		match timeout(deadline, rx).await {
			Ok(Ok(result)) => result,
			Ok(Err(_)) => Err(FlushError::ShuttingDown),
			Err(_) => Err(FlushError::Timeout {
				pending_bytes: progress.pending_bytes(),
			}),
		}
	}

	/// Flushes every entry at once.
	pub async fn flush_all(
		&self,
		opts: FlushOptions,
	) -> Vec<(Uuid, Result<FlushReceipt, FlushError>)> {
		let ids: Vec<Uuid> = self.read().keys().copied().collect();
		futures::future::join_all(ids.into_iter().map(|id| {
			let opts = opts.clone();
			async move { (id, self.flush(id, opts).await) }
		}))
		.await
	}

	/// Lets a fenced entry capture again. Call it only once authority over
	/// the entry is verified to be back on this device.
	pub fn resume(&self, id: Uuid) {
		self.send(id, Command::Resume);
	}

	pub fn status(&self, id: Uuid) -> Option<EntryStatus> {
		let entries = self.read();
		let handle = entries.get(&id)?;
		let mut status = handle.status.lock().expect("status lock").clone();
		if status.state == EntryState::Capturing && handle.progress.uploading() {
			status.state = EntryState::Uploading;
		}
		status.pending_bytes = handle.progress.pending_bytes();
		Some(status)
	}

	pub fn registered(&self) -> Vec<Uuid> {
		self.read().keys().copied().collect()
	}

	pub fn subscribe(&self) -> broadcast::Receiver<SnapshotEvent> {
		self.inner.events.subscribe()
	}

	/// Stops every entry. A graceful stop does not flush unless
	/// [`SchedulerConfig::shutdown_flush`] asks for it.
	pub async fn shutdown(&self) {
		if self.inner.closed.swap(true, Ordering::SeqCst) {
			return;
		}
		if let Some(opts) = self.inner.config.shutdown_flush.clone() {
			let bound = opts.deadline;
			let _ = timeout(bound, self.flush_all(opts)).await;
		}
		let _registering = self.inner.registering.lock().await;
		let handles: Vec<Handle> = self.write().drain().map(|(_, handle)| handle).collect();
		for handle in handles {
			self.unwatch(&handle.watched).await;
			handle.stop().await;
		}
		if let Some(watcher) = self.inner.watcher.lock().await.take() {
			let _ = watcher.stop().await;
		}
	}

	fn read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<Uuid, Handle>> {
		self.inner.entries.read().expect("entries lock")
	}

	fn write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<Uuid, Handle>> {
		self.inner.entries.write().expect("entries lock")
	}

	fn sender(&self, id: Uuid) -> Result<mpsc::UnboundedSender<Command>, FlushError> {
		self.read()
			.get(&id)
			.map(|handle| handle.tx.clone())
			.ok_or(FlushError::NotRegistered)
	}

	fn send(&self, id: Uuid, command: Command) {
		if let Ok(tx) = self.sender(id) {
			let _ = tx.send(command);
		}
	}

	/// Watches the worktree and whichever git directories sit outside it.
	/// Answers the paths watched and whether every one of them was.
	async fn watch(&self, located: &Located) -> (Vec<PathBuf>, bool) {
		let mut paths = vec![located.root.clone()];
		if !located.common_dir.starts_with(&located.root) {
			paths.push(located.common_dir.clone());
		}
		if !located.git_dir.starts_with(&located.root)
			&& !located.git_dir.starts_with(&located.common_dir)
		{
			paths.push(located.git_dir.clone());
		}
		let mut slot = self.inner.watcher.lock().await;
		if slot.is_none() {
			let watcher = FsWatcher::new(WatcherConfig::default());
			if let Err(e) = watcher.start().await {
				warn!(error = %e, "worktree watcher did not start; snapshots fall back to the maximum interval");
				return (Vec::new(), false);
			}
			tokio::spawn(listen(Arc::downgrade(&self.inner), watcher.subscribe()));
			*slot = Some(watcher);
		}
		let watcher = slot.as_ref().expect("watcher just set");
		let config = WatchConfig::recursive().with_filters(EventFilters::allow_all());
		let mut watched = Vec::new();
		let mut complete = true;
		for path in paths {
			match watcher.watch_path(&path, config.clone()).await {
				Ok(()) => watched.push(path),
				Err(e) => {
					complete = false;
					warn!(path = %path.display(), error = %e, "could not watch a worktree path; it is captured every maximum interval instead");
				}
			}
		}
		(watched, complete)
	}

	async fn unwatch(&self, paths: &[PathBuf]) {
		let slot = self.inner.watcher.lock().await;
		if let Some(watcher) = slot.as_ref() {
			for path in paths {
				let _ = watcher.unwatch(path).await;
			}
		}
	}

	fn start_power(&self) {
		let Some(power) = self.inner.power.clone() else {
			return;
		};
		if self.inner.power_started.swap(true, Ordering::SeqCst) {
			return;
		}
		let mut notices = power.start();
		let inner = Arc::downgrade(&self.inner);
		tokio::spawn(async move {
			while let Some(event) = notices.recv().await {
				match event {
					PowerEvent::WillSleep(notice) => {
						let Some(inner) = inner.upgrade() else {
							break;
						};
						let scheduler = SnapshotScheduler { inner };
						let budget = notice.budget;
						info!(?budget, "flushing worktree snapshots before sleep");
						let opts = FlushOptions {
							deadline: budget,
							require_complete: false,
							trigger: Trigger::Sleep,
						};
						let _ = timeout(budget, scheduler.flush_all(opts)).await;
						notice.ack();
					}
					PowerEvent::DidWake => debug!("woke from sleep"),
				}
			}
		});
	}
}

fn route(inner: &Inner, path: &Path) {
	let at = Instant::now();
	let entries = inner.entries.read().expect("entries lock");
	for handle in entries.values() {
		let signal = handle.filter.read().expect("filter lock").classify(path);
		let command = match signal {
			Signal::Ignore => continue,
			Signal::Dirty => Command::Dirty(at),
			Signal::Refs => Command::Refs(at),
		};
		let _ = handle.tx.send(command);
	}
}

async fn listen(inner: Weak<Inner>, mut events: broadcast::Receiver<FsEvent>) {
	loop {
		match events.recv().await {
			Ok(event) => {
				let Some(inner) = inner.upgrade() else {
					break;
				};
				route(&inner, &event.path);
				if let FsEventKind::Rename { from, .. } = &event.kind {
					route(&inner, from);
				}
			}
			Err(broadcast::error::RecvError::Lagged(missed)) => {
				let Some(inner) = inner.upgrade() else {
					break;
				};
				// Missed events could be anywhere, so every entry may have changes.
				debug!(missed, "worktree watcher lagged; marking every entry dirty");
				let at = Instant::now();
				for handle in inner.entries.read().expect("entries lock").values() {
					let _ = handle.tx.send(Command::Refs(at));
				}
			}
			Err(broadcast::error::RecvError::Closed) => break,
		}
	}
}
