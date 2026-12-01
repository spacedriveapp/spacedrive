//! Sleep and wake notices from the operating system.
//!
//! Before the machine sleeps, the scheduler gets a [`PowerEvent::WillSleep`]
//! with the time the platform allows, runs a bounded flush of every entry,
//! then acknowledges. Sleep goes ahead whether or not the flush finished: a
//! notice is a chance to save work, never a way to hold the machine awake.
//!
//! macOS uses IOKit's system power notifications. Linux takes a logind delay
//! inhibitor and listens for `PrepareForSleep`. Other platforms get no
//! notices, and say so once in the log.

use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

pub enum PowerEvent {
	WillSleep(SleepNotice),
	DidWake,
}

/// A pending sleep. Sleep is held until [`SleepNotice::ack`] or until the
/// notice is dropped, whichever comes first.
pub struct SleepNotice {
	/// How long the platform waits for the acknowledgment.
	pub budget: Duration,
	ack: Option<oneshot::Sender<()>>,
}

impl SleepNotice {
	pub fn new(budget: Duration) -> (Self, oneshot::Receiver<()>) {
		let (tx, rx) = oneshot::channel();
		(
			Self {
				budget,
				ack: Some(tx),
			},
			rx,
		)
	}

	pub fn ack(mut self) {
		if let Some(tx) = self.ack.take() {
			let _ = tx.send(());
		}
	}
}

impl Drop for SleepNotice {
	fn drop(&mut self) {
		if let Some(tx) = self.ack.take() {
			let _ = tx.send(());
		}
	}
}

/// A source of power notices. `start` is called once and hands back the
/// stream; dropping the receiver stops listening.
pub trait PowerEvents: Send + Sync {
	fn start(&self) -> mpsc::Receiver<PowerEvent>;
}

/// The platform's power notices.
pub struct SystemPower;

impl PowerEvents for SystemPower {
	fn start(&self) -> mpsc::Receiver<PowerEvent> {
		let (tx, rx) = mpsc::channel(4);
		#[cfg(target_os = "linux")]
		linux::spawn(tx);
		#[cfg(target_os = "macos")]
		macos::spawn(tx);
		#[cfg(not(any(target_os = "linux", target_os = "macos")))]
		{
			drop(tx);
			tracing::info!(
				"sleep notices are not supported on this platform; worktree snapshots rely on their normal cadence"
			);
		}
		rx
	}
}
