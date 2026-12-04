//! The real [`Host`]: pings over sd-client and starts the bundled daemon
//! with its stderr captured to a file.

use std::process::{Child, Stdio};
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

/// The daemon this app started, if any. The host fills it the moment the
/// process spawns, so quitting while the daemon is still starting, or after
/// it never answered, still stops it.
pub type Owned = Arc<Mutex<Option<OwnedDaemon>>>;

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
		let child = command.spawn().map_err(|error| {
			anyhow::anyhow!("could not run {}: {error}", launch.daemon_path.display())
		})?;
		let pid = child.id();
		let child = Arc::new(Mutex::new(child));
		*lock(&self.owned) = Some(OwnedDaemon {
			client: self.client.clone(),
			child: child.clone(),
		});
		info!(pid, dir = %self.target.base_dir.display(), "started the bundled daemon");

		let deadline = Instant::now() + START_LIMIT;
		loop {
			if let Ok(Some(status)) = lock(&child).try_wait() {
				return Ok(Started::Exited(status.to_string()));
			}
			if self.answers().await {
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
pub struct OwnedDaemon {
	client: CoreClient,
	child: Arc<Mutex<Child>>,
}

impl OwnedDaemon {
	/// Ask the daemon to shut down. Its core saves state and pauses running
	/// jobs after the reply, so the app does not wait for it to finish. A
	/// daemon that cannot take the request, because it is still starting or
	/// never answered, gets SIGTERM instead.
	///
	/// The request runs on its own thread under a deadline, so a daemon that
	/// is already shutting down cannot hold the quit.
	pub fn shut_down(&self) {
		if let Ok(Some(_)) = lock(&self.child).try_wait() {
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
			let _ = done.send(matches!(sent, Ok(Ok(_))));
		});
		if finished.recv_timeout(SHUTDOWN_DEADLINE).unwrap_or(false) {
			return;
		}
		warn!("the bundled daemon did not take the shutdown request; terminating it");
		terminate(&mut lock(&self.child));
	}
}

/// SIGTERM where there is one, so the daemon can still close its stores.
fn terminate(child: &mut Child) {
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
