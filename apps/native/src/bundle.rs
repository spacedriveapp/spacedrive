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
//! `--stop-daemon` shuts the bundled daemon down and exits, for the installer.

use std::path::PathBuf;
use std::time::Duration;

use sd_client::{
	daemon_beside, daemon_socket_addr, ensure_daemon, instance_data_dir, is_daemon_running,
	wait_for_daemon_exit, CoreClient, DaemonLaunchConfig, DaemonRequest, EnsureDaemonOutcome,
};

use tracing::{info, warn};

use crate::wire;

/// The instance a bundled build runs, which gives it a port of its own.
const TEST_INSTANCE: &str = "native-test";

/// Records the daemon this app started, the only one it will ever stop.
const STARTED_PID_FILE: &str = "native-daemon.pid";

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

	fn client(&self) -> (CoreClient, String) {
		let addr = daemon_socket_addr(self.instance.as_deref()).to_string();
		let data_dir = instance_data_dir(self.base_dir.clone(), self.instance.as_deref());
		(CoreClient::new(addr.clone(), data_dir), addr)
	}

	fn pid_file(&self) -> PathBuf {
		self.base_dir.join(STARTED_PID_FILE)
	}

	/// Shut the daemon this app started down through its RPC, so its core
	/// saves state and pauses running jobs, and wait for it to exit. The
	/// installer runs this before it replaces the app. A daemon that someone
	/// else started, or that answers here without a recorded pid of ours, is
	/// left alone.
	pub fn stop_daemon(&self) {
		let Some(pid) = std::fs::read_to_string(self.pid_file())
			.ok()
			.and_then(|text| text.trim().parse::<u32>().ok())
		else {
			return;
		};
		if !process_alive(pid) {
			let _ = std::fs::remove_file(self.pid_file());
			return;
		}
		let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
		else {
			return;
		};
		let (client, addr) = self.client();
		runtime.block_on(async {
			if !is_daemon_running(&client).await {
				return;
			}
			if let Err(error) = client.send_raw_request(&DaemonRequest::Shutdown).await {
				warn!(%error, "could not ask the bundled daemon to shut down");
				return;
			}
			if wait_for_daemon_exit(&addr, Duration::from_secs(60)).await {
				let _ = std::fs::remove_file(self.pid_file());
			} else {
				warn!("the bundled daemon is still shutting down");
			}
		});
	}

	/// Start the bundled daemon when nothing answers at the socket. Without a
	/// bundled daemon this does nothing, and the app waits for one to appear.
	pub fn ensure_daemon(&self) {
		let Some(launch) = &self.launch else { return };
		let runtime = match tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
		{
			Ok(runtime) => runtime,
			Err(error) => return warn!(%error, "could not start the bundled daemon"),
		};
		let (client, _) = self.client();
		match runtime.block_on(ensure_daemon(&client, launch)) {
			Ok(EnsureDaemonOutcome::AlreadyRunning) => info!("a daemon is already running"),
			Ok(EnsureDaemonOutcome::Started { pid, responsive }) => {
				info!(pid, responsive, dir = %self.base_dir.display(), "started the bundled daemon");
				let _ = std::fs::create_dir_all(&self.base_dir);
				let _ = std::fs::write(self.pid_file(), pid.to_string());
			}
			Err(error) => warn!(%error, "could not start the bundled daemon"),
		}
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

fn process_alive(pid: u32) -> bool {
	std::process::Command::new("kill")
		.args(["-0", &pid.to_string()])
		.stderr(std::process::Stdio::null())
		.status()
		.is_ok_and(|status| status.success())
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
