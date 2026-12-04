//! The real [`Host`]: pings over sd-client and starts the bundled daemon
//! with its stderr captured to a file.

use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tracing::{info, warn};

use sd_client::{is_daemon_running, CoreClient, DaemonRequest};

use super::{Host, Started, Target, START_LIMIT};

/// How long one ping may take. The client has no read timeout, so a daemon
/// that accepts and never answers would otherwise hold the launch.
const PING_LIMIT: Duration = Duration::from_secs(2);

/// How often a starting daemon is checked.
const START_POLL: Duration = Duration::from_millis(250);

/// How long quitting waits for the daemon to take its shutdown request.
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(2);

/// The most of the daemon's stderr a failure reads, from the end.
const STDERR_TAIL_BYTES: usize = 16 * 1024;

/// The daemon this app started, if any, shared by the launch and the quit.
///
/// The host spawns the daemon and records it under this lock, and quitting
/// takes the record under the same lock and marks the app as quitting, so a
/// quit either finds the child or stops the launch from spawning one. That
/// holds while the daemon is still starting, and after it never answered.
#[derive(Clone, Default)]
pub struct Owned(Arc<Mutex<Lifecycle>>);

#[derive(Default)]
enum Lifecycle {
	#[default]
	NotStarted,
	Running(OwnedDaemon),
	Quitting,
}

impl Owned {
	/// Stop the daemon this app started, if it started one, and keep any
	/// launch still in flight from starting one.
	pub fn shut_down(&self) {
		let previous = std::mem::replace(&mut *lock(&self.0), Lifecycle::Quitting);
		if let Lifecycle::Running(daemon) = previous {
			daemon.shut_down();
		}
	}
}

/// The host a running app launches with.
pub struct LiveHost {
	client: CoreClient,
	target: Target,
	owned: Owned,
}

impl LiveHost {
	pub fn new(target: Target, owned: Owned) -> Self {
		let client = CoreClient::new(target.socket_addr(), target.data_dir());
		LiveHost {
			client,
			target,
			owned,
		}
	}
}

#[async_trait]
impl Host for LiveHost {
	async fn answers(&self) -> bool {
		tokio::time::timeout(PING_LIMIT, is_daemon_running(&self.client))
			.await
			.unwrap_or(false)
	}

	fn can_start(&self) -> bool {
		self.target.launch().is_some()
	}

	async fn start(&self) -> anyhow::Result<Started> {
		let launch = self
			.target
			.launch()
			.ok_or_else(|| anyhow::anyhow!("this build has no daemon to start"))?;
		let log = self.target.stderr_log();
		if let Some(dir) = log.parent() {
			tokio::fs::create_dir_all(dir).await?;
		}
		let stderr = tokio::fs::File::create(&log).await?.into_std().await;
		let mut command = launch.command()?;
		command
			.stdin(Stdio::null())
			.stdout(Stdio::null())
			.stderr(stderr);
		let answered = Arc::new(AtomicBool::new(false));
		let (child, pid) = {
			let mut lifecycle = lock(&self.owned.0);
			if matches!(*lifecycle, Lifecycle::Quitting) {
				anyhow::bail!("the app is quitting");
			}
			let child = command.spawn().map_err(|error| {
				anyhow::anyhow!("could not run {}: {error}", launch.daemon_path.display())
			})?;
			let pid = child.id();
			let child = Arc::new(Mutex::new(child));
			*lifecycle = Lifecycle::Running(OwnedDaemon {
				client: self.client.clone(),
				child: child.clone(),
				answered: answered.clone(),
			});
			(child, pid)
		};
		info!(pid, dir = %self.target.base_dir.display(), "started the bundled daemon");

		let deadline = Instant::now() + START_LIMIT;
		loop {
			if let Ok(Some(status)) = lock(&child).try_wait() {
				return Ok(Started::Exited(status.to_string()));
			}
			if self.answers().await {
				answered.store(true, Ordering::SeqCst);
				return Ok(Started::Ready);
			}
			if Instant::now() >= deadline {
				return Ok(Started::Unresponsive);
			}
			tokio::time::sleep(START_POLL).await;
		}
	}

	async fn stderr(&self) -> String {
		let Ok(bytes) = tokio::fs::read(self.target.stderr_log()).await else {
			return String::new();
		};
		// Bytes, since the cut can land inside a multibyte character.
		let tail = &bytes[bytes.len().saturating_sub(STDERR_TAIL_BYTES)..];
		String::from_utf8_lossy(tail).into_owned()
	}

	fn addr(&self) -> String {
		self.target.socket_addr()
	}
}

/// A daemon this app started, which it stops when it quits.
struct OwnedDaemon {
	client: CoreClient,
	child: Arc<Mutex<Child>>,
	/// Set once the launch saw this child's daemon answer.
	answered: Arc<AtomicBool>,
}

impl OwnedDaemon {
	/// Stop the daemon this app started.
	///
	/// A daemon that answered during the launch and is still this app's
	/// running child gets the shutdown request, the daemon's graceful path:
	/// its core saves state and pauses running jobs after the reply, so the
	/// app does not wait for it to finish. The request runs on its own thread
	/// under a deadline, so a daemon that is already shutting down cannot hold
	/// the quit. Two daemons cannot hold one port, so while the child lives
	/// the request reaches it and not some other process's daemon.
	///
	/// A child that never answered (still starting, or past the start limit)
	/// has no RPC server to ask, and whatever answers on its port is not it,
	/// so it gets SIGTERM instead and nothing is sent over the socket.
	fn shut_down(&self) {
		if let Ok(Some(_)) = lock(&self.child).try_wait() {
			return;
		}
		if !self.answered.load(Ordering::SeqCst) {
			info!("stopping the bundled daemon, which never answered");
			terminate(&self.child);
			return;
		}
		let client = self.client.clone();
		let (done, finished) = std::sync::mpsc::channel();
		std::thread::spawn(move || {
			let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build()
			else {
				return;
			};
			let sent = runtime.block_on(async {
				tokio::time::timeout(
					SHUTDOWN_DEADLINE,
					client.send_raw_request(&DaemonRequest::Shutdown),
				)
				.await
			});
			match sent {
				Ok(Err(error)) => warn!(%error, "could not ask the bundled daemon to shut down"),
				Err(_) => warn!("the bundled daemon did not answer the shutdown request"),
				Ok(Ok(_)) => {}
			}
			let _ = done.send(());
		});
		let _ = finished.recv_timeout(SHUTDOWN_DEADLINE);
	}
}

/// SIGTERM the child if it is still running. The lock is held from the exit
/// check through the signal, so the launch cannot reap the child and free its
/// pid for reuse in between.
fn terminate(child: &Mutex<Child>) {
	let mut child = lock(child);
	if !matches!(child.try_wait(), Ok(None)) {
		return;
	}
	#[cfg(unix)]
	{
		let sent = std::process::Command::new("kill")
			.arg("-TERM")
			.arg(child.id().to_string())
			.status();
		if sent.is_ok_and(|status| status.success()) {
			return;
		}
	}
	if let Err(error) = child.kill() {
		warn!(%error, "could not stop the bundled daemon");
	}
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
	mutex
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
}
