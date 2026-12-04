//! # Daemon launcher
//!
//! Decides how the app reaches a daemon: use whatever already answers, start
//! the bundled one when this is a packaged build, or wait for one to appear.
//! The decision runs against a [`Host`], so tests drive every branch with a
//! fake and the app runs it off the main thread with [`LiveHost`]. Whatever
//! answers is used, whoever started it, and a daemon this app did not start is
//! never stopped or replaced.

mod host;
mod target;

use std::time::Duration;

use async_trait::async_trait;

pub use host::{LiveHost, OwnedDaemon};
pub use target::Target;

/// How long a started daemon may take to answer before the launch fails.
pub const START_LIMIT: Duration = Duration::from_secs(60);

/// How often a build with no bundled daemon checks for one to appear.
pub const WAIT_POLL: Duration = Duration::from_millis(500);

/// How many lines of the daemon's stderr a failure keeps.
const TAIL_LINES: usize = 12;

/// Where a launch is, for the shell to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
	/// Asking whether a daemon already answers.
	Looking,
	/// No daemon answers and this build has none to start. It waits for one
	/// at this address.
	Waiting { addr: String },
	/// Started the bundled daemon; waiting for it to answer.
	Starting,
}

/// Why a launch gave up, as the shell shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
	/// One sentence for the person.
	pub reason: String,
	/// The last lines the daemon wrote to stderr, oldest first.
	pub log_tail: Vec<String>,
}

/// How a launch ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
	/// A daemon this app did not start answered.
	Attached,
	/// This app started the daemon, and it answered.
	Started,
	Failed(Failure),
}

/// What became of a daemon [`Host::start`] spawned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Started {
	Ready,
	/// The process exited before it answered; the string is its exit status.
	Exited(String),
	/// The process lived but never answered within [`START_LIMIT`].
	Unresponsive,
}

/// The side effects a launch needs. [`LiveHost`] is the real one.
#[async_trait]
pub trait Host: Send + Sync {
	/// Whether a daemon answers at the target address.
	async fn answers(&self) -> bool;
	/// Whether this build has a daemon of its own to start.
	fn can_start(&self) -> bool;
	/// Start the bundled daemon and wait for it to answer or exit.
	async fn start(&self) -> anyhow::Result<Started>;
	/// The daemon's stderr since this app last started it.
	fn stderr(&self) -> String;
	/// The address the daemon answers on, for messages.
	fn addr(&self) -> String;
}

/// Run a launch to its end, calling `report` as it moves between phases.
///
/// A build without a bundled daemon waits here until one answers, since a
/// developer starts theirs by hand. A started daemon that exits or never
/// answers ends the launch with a [`Failure`] that carries its stderr tail.
pub async fn launch(host: &dyn Host, report: &(dyn Fn(Phase) + Send + Sync)) -> Outcome {
	report(Phase::Looking);
	if host.answers().await {
		return Outcome::Attached;
	}
	if !host.can_start() {
		report(Phase::Waiting { addr: host.addr() });
		loop {
			tokio::time::sleep(WAIT_POLL).await;
			if host.answers().await {
				return Outcome::Attached;
			}
		}
	}
	report(Phase::Starting);
	let failed = |reason: String| {
		let stderr = host.stderr();
		let reason = port_in_use(&stderr, &host.addr()).unwrap_or(reason);
		Outcome::Failed(Failure {
			reason,
			log_tail: tail(&stderr),
		})
	};
	match host.start().await {
		Ok(Started::Ready) => Outcome::Started,
		Ok(Started::Exited(status)) => {
			failed(format!("The daemon exited while starting ({status})."))
		}
		Ok(Started::Unresponsive) => failed(format!(
			"The daemon did not answer within {} seconds.",
			START_LIMIT.as_secs()
		)),
		Err(error) => failed(format!("Could not start the daemon: {error:#}")),
	}
}

/// A clearer reason when the daemon died because its port was taken. The
/// daemon defines no exit codes, so this reads the OS error from its output.
fn port_in_use(stderr: &str, addr: &str) -> Option<String> {
	let taken = ["Address already in use", "os error 48", "os error 98"];
	taken
		.iter()
		.any(|needle| stderr.contains(needle))
		.then(|| format!("Another process is using {addr}, so the daemon could not start."))
}

fn tail(stderr: &str) -> Vec<String> {
	let lines: Vec<&str> = stderr
		.lines()
		.filter(|line| !line.trim().is_empty())
		.collect();
	lines[lines.len().saturating_sub(TAIL_LINES)..]
		.iter()
		.map(|line| (*line).to_owned())
		.collect()
}

#[cfg(test)]
mod tests {
	use std::sync::atomic::{AtomicUsize, Ordering};
	use std::sync::Mutex;

	use super::*;

	/// Answers after `answers_after` pings, and starts as told.
	struct FakeHost {
		answers_after: usize,
		pings: AtomicUsize,
		can_start: bool,
		start: Option<Started>,
		stderr: String,
		starts: AtomicUsize,
	}

	impl FakeHost {
		fn new(answers_after: usize, can_start: bool, start: Option<Started>) -> Self {
			FakeHost {
				answers_after,
				pings: AtomicUsize::new(0),
				can_start,
				start,
				stderr: String::new(),
				starts: AtomicUsize::new(0),
			}
		}
	}

	#[async_trait]
	impl Host for FakeHost {
		async fn answers(&self) -> bool {
			self.pings.fetch_add(1, Ordering::SeqCst) >= self.answers_after
		}
		fn can_start(&self) -> bool {
			self.can_start
		}
		async fn start(&self) -> anyhow::Result<Started> {
			self.starts.fetch_add(1, Ordering::SeqCst);
			self.start
				.clone()
				.ok_or_else(|| anyhow::anyhow!("no such file"))
		}
		fn stderr(&self) -> String {
			self.stderr.clone()
		}
		fn addr(&self) -> String {
			"127.0.0.1:7000".into()
		}
	}

	async fn run(host: &FakeHost) -> (Outcome, Vec<Phase>) {
		let phases = Mutex::new(Vec::new());
		let outcome = launch(host, &|phase| phases.lock().unwrap().push(phase)).await;
		(outcome, phases.into_inner().unwrap())
	}

	#[tokio::test]
	async fn a_running_daemon_is_used_and_nothing_starts() {
		let host = FakeHost::new(0, true, Some(Started::Ready));
		let (outcome, phases) = run(&host).await;
		assert_eq!(outcome, Outcome::Attached);
		assert_eq!(phases, [Phase::Looking]);
		assert_eq!(host.starts.load(Ordering::SeqCst), 0);
	}

	#[tokio::test(start_paused = true)]
	async fn a_build_without_a_daemon_waits_for_one() {
		let host = FakeHost::new(3, false, None);
		let (outcome, phases) = run(&host).await;
		assert_eq!(outcome, Outcome::Attached);
		assert_eq!(
			phases,
			[
				Phase::Looking,
				Phase::Waiting {
					addr: "127.0.0.1:7000".into()
				}
			]
		);
		assert_eq!(host.starts.load(Ordering::SeqCst), 0);
	}

	#[tokio::test]
	async fn the_bundled_daemon_starts_when_none_answers() {
		let host = FakeHost::new(usize::MAX, true, Some(Started::Ready));
		let (outcome, phases) = run(&host).await;
		assert_eq!(outcome, Outcome::Started);
		assert_eq!(phases, [Phase::Looking, Phase::Starting]);
		assert_eq!(host.starts.load(Ordering::SeqCst), 1);
	}

	#[tokio::test]
	async fn a_daemon_that_exits_fails_with_its_stderr_tail() {
		let mut host = FakeHost::new(
			usize::MAX,
			true,
			Some(Started::Exited("exit status: 1".into())),
		);
		host.stderr = (1..=20).map(|n| format!("line {n}\n")).collect();
		let (outcome, _) = run(&host).await;
		let Outcome::Failed(failure) = outcome else {
			panic!("expected a failure, got {outcome:?}");
		};
		assert_eq!(
			failure.reason,
			"The daemon exited while starting (exit status: 1)."
		);
		assert_eq!(failure.log_tail.len(), TAIL_LINES);
		assert_eq!(failure.log_tail.last().map(String::as_str), Some("line 20"));
	}

	#[tokio::test]
	async fn a_taken_port_says_so() {
		let mut host = FakeHost::new(
			usize::MAX,
			true,
			Some(Started::Exited("exit status: 1".into())),
		);
		host.stderr = "Error: Address already in use (os error 48)\n".into();
		let (outcome, _) = run(&host).await;
		let Outcome::Failed(failure) = outcome else {
			panic!("expected a failure, got {outcome:?}");
		};
		assert!(
			failure.reason.contains("127.0.0.1:7000"),
			"{}",
			failure.reason
		);
	}

	#[tokio::test]
	async fn a_daemon_that_cannot_spawn_fails() {
		let host = FakeHost::new(usize::MAX, true, None);
		let (outcome, _) = run(&host).await;
		assert!(
			matches!(&outcome, Outcome::Failed(failure) if failure.reason.contains("no such file")),
			"{outcome:?}"
		);
	}

	#[tokio::test]
	async fn a_silent_daemon_fails() {
		let host = FakeHost::new(usize::MAX, true, Some(Started::Unresponsive));
		let (outcome, _) = run(&host).await;
		assert!(
			matches!(&outcome, Outcome::Failed(failure) if failure.reason.contains("did not answer")),
			"{outcome:?}"
		);
	}
}
