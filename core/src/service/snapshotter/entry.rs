//! One registered worktree: its dirty state, its captures and its waiters.
//!
//! Each entry runs as its own task fed by a command channel, so captures of
//! one entry never overlap and every rule about ordering reduces to the
//! order commands arrive in. Change events carry the instant they were seen,
//! so events queued behind a running capture still open the next dirty
//! period at the right time.

use std::{
	mem,
	sync::{Arc, Mutex, RwLock},
	time::Duration,
};

use rand::Rng;
use tokio::{
	sync::{broadcast, mpsc, oneshot, Semaphore},
	time::{sleep_until, Instant},
};
use tracing::{debug, warn};
use uuid::Uuid;

use super::{
	capturer::{CaptureJob, Capturer, CommitGate, Located, Outcome, Progress, TrackingStore},
	dirty::{EventFilter, HeadMove, HeadSeen},
	epoch::EpochSource,
	status::{
		EntryState, EntryStatus, FlushError, FlushOptions, FlushReceipt, LastSnapshot,
		SnapshotEvent,
	},
	timer::{Backoff, Cadence, DirtyWindow},
	SchedulerConfig,
};
use crate::ops::worktree_snapshot::{
	capture::{CaptureError, CaptureOptions, PriorState, WorktreeEntry},
	record::{Trigger, Warning},
	store::{SnapshotStore, StoreError},
};

/// Most commands handled before the next overdue capture gets its turn.
const COMMAND_BATCH: usize = 1024;

pub(crate) enum Command {
	Dirty(Instant),
	Refs(Instant),
	Force(Trigger),
	Flush {
		opts: FlushOptions,
		reply: oneshot::Sender<Result<FlushReceipt, FlushError>>,
	},
	Resume,
}

struct Waiter {
	opts: FlushOptions,
	reply: oneshot::Sender<Result<FlushReceipt, FlushError>>,
}

/// What a finished attempt means for the entry.
enum Failure {
	/// The store could not be reached; retry with backoff, keep waiters.
	Unreachable(String),
	/// Authority moved on; stop until resumed.
	Fenced(u64),
	/// Retrying will not help until something changes.
	Hard(FlushError),
	/// The worktree moved under the capture; try again soon.
	Raced(String),
	/// Anything else; retry with backoff, fail waiters now.
	Other(String),
}

pub(crate) struct Entry {
	pub id: Uuid,
	pub entry: WorktreeEntry,
	pub options: CaptureOptions,
	pub cadence: Cadence,
	pub holder: String,
	pub actor: Option<String>,
	pub epoch: Arc<dyn EpochSource>,
	pub store: TrackingStore,
	pub located: Located,
	pub capturer: Arc<dyn Capturer>,
	pub config: Arc<SchedulerConfig>,
	pub permits: Arc<Semaphore>,
	pub events: broadcast::Sender<SnapshotEvent>,
	pub status: Arc<Mutex<EntryStatus>>,
	pub progress: Arc<Progress>,
	pub gate: Arc<CommitGate>,
	pub filter: Arc<RwLock<EventFilter>>,
	pub head_seen: Option<HeadSeen>,
	pub prior: PriorState,
	pub window: Option<DirtyWindow>,
	/// Due at registration, before any change event.
	pub startup: Option<Instant>,
	pub jitter: Duration,
	pub forced: Option<Trigger>,
	waiters: Vec<Waiter>,
	pub backoff: Backoff,
	pub retry_at: Option<Instant>,
	pub fenced: Option<u64>,
	/// A hard error stopped automatic captures until the next change or request.
	pub halted: bool,
	/// An error event went out and no capture has succeeded since.
	pub failing: bool,
	/// A ref event arrived in the current batch of commands.
	refs_changed: bool,
	/// The watch for this entry failed, so it is captured every maximum
	/// interval instead of on change.
	poll: bool,
	poll_at: Option<Instant>,
}

impl Entry {
	#[allow(clippy::too_many_arguments)]
	pub fn new(
		id: Uuid,
		options: CaptureOptions,
		cadence: Cadence,
		holder: String,
		actor: Option<String>,
		epoch: Arc<dyn EpochSource>,
		store: Arc<dyn SnapshotStore>,
		located: Located,
		capturer: Arc<dyn Capturer>,
		config: Arc<SchedulerConfig>,
		permits: Arc<Semaphore>,
		events: broadcast::Sender<SnapshotEvent>,
		filter: Arc<RwLock<EventFilter>>,
		head_seen: Option<HeadSeen>,
		poll: bool,
	) -> Self {
		let progress = Arc::new(Progress::default());
		let gate = Arc::new(CommitGate::default());
		let mut status = EntryStatus::new();
		status.dirty = true;
		status.state = EntryState::Dirty { since: now_wall() };
		let backoff = Backoff::new(config.backoff_base, config.backoff_cap);
		let jitter = jitter(config.jitter);
		Self {
			id,
			entry: WorktreeEntry {
				id,
				root: located.root.clone(),
			},
			options,
			cadence,
			holder,
			actor,
			epoch,
			store: TrackingStore::new(store, progress.clone(), gate.clone()),
			located,
			capturer,
			config,
			permits,
			events,
			status: Arc::new(Mutex::new(status)),
			progress,
			gate,
			filter,
			head_seen,
			prior: PriorState::default(),
			window: None,
			startup: Some(Instant::now()),
			jitter,
			forced: None,
			waiters: Vec::new(),
			backoff,
			retry_at: None,
			fenced: None,
			halted: false,
			failing: false,
			refs_changed: false,
			poll,
			poll_at: None,
		}
	}

	pub async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Command>) {
		loop {
			let due = self.due();
			// An overdue capture runs before more commands are read, so a
			// steady stream of events cannot hold it off.
			if due.is_some_and(|at| at <= Instant::now()) {
				self.attempt().await;
				continue;
			}
			let command = match due {
				Some(at) => {
					tokio::select! {
						biased;
						command = rx.recv() => command,
						_ = sleep_until(at) => continue,
					}
				}
				None => rx.recv().await,
			};
			let Some(command) = command else {
				break;
			};
			self.handle(command);
			for _ in 0..COMMAND_BATCH {
				match rx.try_recv() {
					Ok(command) => self.handle(command),
					Err(_) => break,
				}
			}
			if mem::take(&mut self.refs_changed) {
				self.check_head().await;
			}
		}
		for waiter in self.waiters.drain(..) {
			let _ = waiter.reply.send(Err(FlushError::ShuttingDown));
		}
	}

	/// When the next capture should start, if one is wanted.
	fn due(&mut self) -> Option<Instant> {
		self.waiters.retain(|w| !w.reply.is_closed());
		if self.fenced.is_some() {
			return None;
		}
		if let Some(at) = self.retry_at {
			return Some(at);
		}
		if self.forced.is_some() || !self.waiters.is_empty() {
			return Some(Instant::now());
		}
		if self.halted {
			return None;
		}
		if let Some(at) = self.startup {
			return Some(at + self.jitter);
		}
		self.window
			.map(|window| window.deadline(&self.cadence) + self.jitter)
			.or(self.poll_at)
	}

	fn handle(&mut self, command: Command) {
		match command {
			Command::Dirty(at) => self.mark_dirty(at),
			Command::Refs(at) => {
				self.mark_dirty(at);
				self.refs_changed = true;
			}
			Command::Force(trigger) => self.force(trigger),
			Command::Flush { opts, reply } => {
				if let Some(current_epoch) = self.fenced {
					let _ = reply.send(Err(FlushError::Fenced { current_epoch }));
					return;
				}
				self.halted = false;
				self.waiters.push(Waiter { opts, reply });
			}
			Command::Resume => {
				if self.fenced.take().is_some() {
					self.halted = false;
					self.forced = Some(Trigger::Manual);
					self.set_state(EntryState::Dirty { since: now_wall() });
				}
			}
		}
	}

	/// Reads `HEAD` once for a batch of ref changes and forces a capture when
	/// the commit or branch moved.
	async fn check_head(&mut self) {
		match self.capturer.head(&self.located, &self.options).await {
			Ok(seen) => {
				let moved = self
					.head_seen
					.as_ref()
					.map_or(HeadMove::None, |before| before.moved_to(&seen));
				self.head_seen = Some(seen);
				match moved {
					HeadMove::Commit => self.force(Trigger::Commit),
					HeadMove::BranchChange => self.force(Trigger::BranchChange),
					HeadMove::None => {}
				}
			}
			Err(e) => {
				debug!(entry = %self.id, error = %e, "could not read HEAD after a ref change")
			}
		}
	}

	fn force(&mut self, trigger: Trigger) {
		if self.fenced.is_some() {
			return;
		}
		self.halted = false;
		self.forced = Some(trigger);
	}

	fn mark_dirty(&mut self, at: Instant) {
		self.halted = false;
		match &mut self.window {
			Some(window) => window.touch(at),
			None => {
				self.window = Some(DirtyWindow::new(at));
				self.jitter = jitter(self.config.jitter);
				let was_dirty = {
					let mut status = self.status.lock().expect("status lock");
					let was = status.dirty;
					status.dirty = true;
					if matches!(status.state, EntryState::Idle) {
						status.state = EntryState::Dirty { since: now_wall() };
					}
					was
				};
				if !was_dirty {
					let _ = self.events.send(SnapshotEvent::Changed { id: self.id });
				}
			}
		}
	}

	fn trigger(&self) -> Trigger {
		if let Some(trigger) = self.forced {
			return trigger;
		}
		if let Some(waiter) = self.waiters.first() {
			return waiter.opts.trigger;
		}
		if self.startup.is_some() {
			return Trigger::Startup;
		}
		if self.window.is_none() && self.poll_at.is_some() {
			return Trigger::MaxInterval;
		}
		match &self.window {
			Some(window) => window.trigger(&self.cadence),
			None => Trigger::Startup,
		}
	}

	async fn attempt(&mut self) {
		let trigger = self.trigger();
		let riders = mem::take(&mut self.waiters);
		let window = self.window.take();
		self.forced = None;
		self.startup = None;
		self.retry_at = None;
		self.poll_at = None;

		let _permit = self
			.permits
			.clone()
			.acquire_owned()
			.await
			.expect("the capture semaphore is never closed");
		self.set_state(EntryState::Capturing);
		let result = self.capture(trigger).await;
		self.progress.set_uploading(false);
		drop(_permit);

		match result {
			Ok(outcome) => self.succeeded(outcome, riders, window),
			Err(failure) => self.failed(failure, riders, window),
		}
		if self.poll {
			self.poll_at = Some(Instant::now() + self.cadence.max_interval);
		}
	}

	async fn capture(&mut self, trigger: Trigger) -> Result<Outcome, Failure> {
		let epoch = self
			.epoch
			.current()
			.await
			.map_err(|e| Failure::Other(format!("authority epoch: {e}")))?;
		let job = CaptureJob {
			entry: &self.entry,
			options: &self.options,
			epoch,
			holder: &self.holder,
			trigger,
			actor: self.actor.clone(),
		};
		let outcome = self
			.capturer
			.snapshot(job, &mut self.prior, &self.store)
			.await
			.map_err(|e| classify(e, epoch))?;
		self.store
			.barrier()
			.await
			.map_err(|e| classify(CaptureError::Store(e), epoch))?;
		Ok(outcome)
	}

	fn succeeded(&mut self, outcome: Outcome, riders: Vec<Waiter>, window: Option<DirtyWindow>) {
		self.backoff.reset();
		self.failing = false;
		self.halted = false;
		self.filter
			.write()
			.expect("filter lock")
			.set_ignored(&outcome.ignored_dirs);
		let receipt = FlushReceipt {
			seq: outcome.head.seq,
			epoch: outcome.head.epoch,
			head_version: outcome.head.version.clone(),
			record_id: outcome.head.record,
			taken_at: outcome.taken_at.clone(),
			durable_at: now_wall(),
			complete: outcome.complete,
			unchanged: !outcome.committed,
			uploaded_bytes: outcome.uploaded_bytes,
			warnings: outcome.warnings.clone(),
		};
		let raced = outcome
			.warnings
			.contains(&Warning::FileChangedDuringCapture);
		if raced {
			// A file moved while it was read, so this capture may not hold the
			// caller's last write. Keep the entry dirty and try again.
			self.window = Some(window.unwrap_or_else(|| DirtyWindow::new(Instant::now())));
		}
		{
			let mut status = self.status.lock().expect("status lock");
			status.last_snapshot = Some(LastSnapshot {
				at: outcome.taken_at.clone(),
				seq: outcome.head.seq,
				head_version: outcome.head.version.clone(),
			});
			status.complete = outcome.complete;
			status.backend_reachable = true;
			status.dirty = self.window.is_some();
			status.state = if status.dirty {
				EntryState::Dirty { since: now_wall() }
			} else {
				EntryState::Idle
			};
		}
		if outcome.committed {
			let _ = self.events.send(SnapshotEvent::Snapshotted {
				id: self.id,
				seq: outcome.head.seq,
			});
		}
		for waiter in riders {
			if raced {
				self.waiters.push(waiter);
			} else if waiter.opts.require_complete && !outcome.complete {
				let _ = waiter.reply.send(Err(FlushError::Incomplete {
					skipped: outcome.skipped.clone(),
				}));
			} else {
				let _ = waiter.reply.send(Ok(receipt.clone()));
			}
		}
	}

	fn failed(&mut self, failure: Failure, riders: Vec<Waiter>, window: Option<DirtyWindow>) {
		// Nothing became durable, so whatever was dirty still is.
		self.window = Some(window.unwrap_or_else(|| DirtyWindow::new(Instant::now())));
		self.status.lock().expect("status lock").dirty = true;
		match failure {
			Failure::Unreachable(message) => {
				let delay = self.backoff.next_delay();
				self.retry_at = Some(Instant::now() + delay);
				self.waiters.extend(riders);
				{
					let mut status = self.status.lock().expect("status lock");
					status.backend_reachable = false;
					status.state = EntryState::Backoff {
						retry_at: wall_after(delay),
					};
				}
				self.report(format!("store unreachable: {message}"));
			}
			Failure::Fenced(current_epoch) => {
				self.fenced = Some(current_epoch);
				self.set_state(EntryState::Fenced { current_epoch });
				for waiter in riders.into_iter().chain(self.waiters.drain(..)) {
					let _ = waiter.reply.send(Err(FlushError::Fenced { current_epoch }));
				}
				warn!(entry = %self.id, current_epoch, "worktree snapshots fenced by a newer authority epoch");
				let _ = self.events.send(SnapshotEvent::Fenced {
					id: self.id,
					current_epoch,
				});
			}
			Failure::Hard(error) => {
				self.halted = true;
				self.set_state(EntryState::Error {
					message: error.to_string(),
				});
				self.report(error.to_string());
				for waiter in riders {
					let _ = waiter.reply.send(Err(error.clone()));
				}
			}
			Failure::Raced(message) => {
				debug!(entry = %self.id, %message, "worktree changed during capture");
				self.waiters.extend(riders);
				self.set_state(EntryState::Dirty { since: now_wall() });
			}
			Failure::Other(message) => {
				let delay = self.backoff.next_delay();
				self.retry_at = Some(Instant::now() + delay);
				self.set_state(EntryState::Error {
					message: message.clone(),
				});
				self.report(message.clone());
				for waiter in riders {
					let _ = waiter.reply.send(Err(FlushError::Capture(message.clone())));
				}
			}
		}
	}

	/// Sends one error event per run of failures.
	fn report(&mut self, message: String) {
		warn!(entry = %self.id, %message, "worktree snapshot failed");
		if !mem::replace(&mut self.failing, true) {
			let _ = self.events.send(SnapshotEvent::Error {
				id: self.id,
				message,
			});
		}
	}

	fn set_state(&self, state: EntryState) {
		self.status.lock().expect("status lock").state = state;
	}
}

fn classify(error: CaptureError, epoch: u64) -> Failure {
	match error {
		CaptureError::Store(store) => match store {
			StoreError::Unreachable(message) => Failure::Unreachable(message),
			StoreError::StaleEpoch { current } | StoreError::EpochSkip { current } => {
				Failure::Fenced(current)
			}
			StoreError::NotHolder { epoch, .. } => Failure::Fenced(epoch),
			StoreError::Conflict { current } => {
				Failure::Fenced(current.map_or(epoch, |head| head.epoch))
			}
			StoreError::KeyUnavailable(message) => {
				Failure::Hard(FlushError::KeyUnavailable(message))
			}
			StoreError::NotEncrypted => Failure::Hard(FlushError::Capture(
				"the store does not encrypt before upload".into(),
			)),
			other => Failure::Other(other.to_string()),
		},
		CaptureError::NotEncrypted => Failure::Hard(FlushError::Capture(error.to_string())),
		CaptureError::GitUnavailable(message) => Failure::Hard(FlushError::GitUnavailable(message)),
		CaptureError::NotAGitWorktree | CaptureError::RootNotToplevel => {
			Failure::Hard(FlushError::Capture(error.to_string()))
		}
		CaptureError::ConcurrentChange(message) => Failure::Raced(message),
		other => Failure::Other(other.to_string()),
	}
}

fn jitter(max: Duration) -> Duration {
	if max.is_zero() {
		return Duration::ZERO;
	}
	let millis = max.as_millis().min(u64::MAX as u128) as u64;
	Duration::from_millis(rand::thread_rng().gen_range(0..=millis))
}

fn now_wall() -> String {
	chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn wall_after(delay: Duration) -> String {
	let at = chrono::Utc::now() + chrono::Duration::from_std(delay).unwrap_or_default();
	at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
