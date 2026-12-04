//! # Bundled daemon
//!
//! A packaged test build ships `sd-daemon` beside the app binary, inside a
//! bundle whose `Info.plist` names `com.spacedrive.native`. A loose
//! `spacedrive-native` next to a built `sd-daemon`, as in a workspace
//! `target` directory, is not a packaged build and keeps the default daemon. Such a build
//! runs its own daemon instance against a separate data directory, so trying
//! a build never touches the library of a real install. Any explicit choice
//! turns that off: `SD_NATIVE_DATA_DIR` or `--data-dir <path>` picks the base
//! directory, and `SD_NATIVE_INSTANCE` picks the instance. A directory given
//! without an instance targets the default daemon, so
//! `--data-dir ~/.spacedrive` opens the real library on purpose.
//! The app stops a daemon it started when it quits, and never one it found.

use std::path::PathBuf;
use std::time::Duration;

use sd_client::{
	daemon_beside, daemon_socket_addr, ensure_daemon, instance_data_dir, CoreClient,
	DaemonLaunchConfig, DaemonRequest, EnsureDaemonOutcome,
};

use tracing::{info, warn};

use sd_native::wire;

/// The instance a bundled build runs, which gives it a port of its own.
const TEST_INSTANCE: &str = "native-test";

/// How long quitting waits for the daemon to take its shutdown request.
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(2);

const BUNDLE_ID: &str = "com.spacedrive.native";

/// The daemon this process talks to, and how to start one.
pub struct Target {
	pub instance: Option<String>,
	pub base_dir: PathBuf,
	launch: Option<DaemonLaunchConfig>,
}

impl Target {
	pub fn resolve() -> Self {
		let bundled = std::env::current_exe().ok().and_then(bundled_daemon);
		let chosen_dir = data_dir_override();
		let chosen_instance = std::env::var("SD_NATIVE_INSTANCE").ok();

		let (base_dir, instance) = match (&chosen_dir, chosen_instance, &bundled) {
			(Some(dir), instance, _) => (dir.clone(), instance),
			(None, instance, Some(_)) => (
				test_data_dir(),
				instance.or_else(|| Some(TEST_INSTANCE.into())),
			),
			(None, instance, None) => (wire::default_data_dir().unwrap_or_default(), instance),
		};
		let launch = bundled.map(|daemon_path| DaemonLaunchConfig {
			daemon_path,
			base_data_dir: base_dir.clone(),
			instance: instance.clone(),
			no_default_sources: true,
		});
		Target {
			instance,
			base_dir,
			launch,
		}
	}

	/// Start the bundled daemon when nothing answers at the socket, and return
	/// a handle to stop it. Whatever answers is used as it is and never
	/// stopped, so a daemon someone else started is left alone. Without a
	/// bundled daemon this does nothing, and the app waits for one to appear.
	pub fn ensure_daemon(&self) -> Option<StartedDaemon> {
		let launch = self.launch.as_ref()?;
		let runtime = match tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
		{
			Ok(runtime) => runtime,
			Err(error) => {
				warn!(%error, "could not start the bundled daemon");
				return None;
			}
		};
		let addr = daemon_socket_addr(self.instance.as_deref()).to_string();
		let data_dir = instance_data_dir(self.base_dir.clone(), self.instance.as_deref());
		let client = CoreClient::new(addr, data_dir);
		match runtime.block_on(ensure_daemon(&client, launch)) {
			Ok(EnsureDaemonOutcome::AlreadyRunning) => {
				info!("a daemon is already running");
				None
			}
			Ok(EnsureDaemonOutcome::Started { pid, responsive }) => {
				info!(pid, responsive, dir = %self.base_dir.display(), "started the bundled daemon");
				Some(StartedDaemon { client })
			}
			Err(error) => {
				warn!(%error, "could not start the bundled daemon");
				None
			}
		}
	}
}

/// A daemon this process started, which it asks to shut down when it quits.
pub struct StartedDaemon {
	client: CoreClient,
}

impl StartedDaemon {
	/// Ask the daemon to shut down. Its core saves state and pauses running
	/// jobs after the reply, so the app does not wait for it to finish.
	///
	/// The request runs on its own thread under a deadline, so a daemon that
	/// is already shutting down cannot hold the quit.
	pub fn shut_down(&self) {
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

/// The `sd-daemon` inside the bundle `exe` belongs to, when it is a packaged
/// build of this app.
fn bundled_daemon(exe: PathBuf) -> Option<PathBuf> {
	let macos = exe.parent()?;
	let plist = std::fs::read_to_string(macos.parent()?.join("Info.plist")).ok()?;
	let daemon = daemon_beside(macos);
	(plist.contains(BUNDLE_ID) && daemon.exists()).then_some(daemon)
}

fn data_dir_override() -> Option<PathBuf> {
	let mut args = std::env::args().skip(1);
	while let Some(arg) = args.next() {
		if arg == "--data-dir" {
			return args.next().map(PathBuf::from);
		}
		if let Some(dir) = arg.strip_prefix("--data-dir=") {
			return Some(PathBuf::from(dir));
		}
	}
	std::env::var_os("SD_NATIVE_DATA_DIR").map(PathBuf::from)
}

fn test_data_dir() -> PathBuf {
	dirs::data_dir()
		.unwrap_or_default()
		.join("Spacedrive Native Test")
}
