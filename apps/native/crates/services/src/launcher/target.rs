//! # Which daemon to use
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

use sd_client::{daemon_beside, daemon_socket_addr, instance_data_dir, DaemonLaunchConfig};

use crate::wire;

/// The instance a bundled build runs, which gives it a port of its own.
const TEST_INSTANCE: &str = "native-test";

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

	/// The loopback address the daemon answers on.
	pub fn socket_addr(&self) -> String {
		daemon_socket_addr(self.instance.as_deref()).to_string()
	}

	/// The instance's own data directory, which the client reads its device
	/// identity from.
	pub fn data_dir(&self) -> PathBuf {
		instance_data_dir(self.base_dir.clone(), self.instance.as_deref())
	}

	/// How to start the bundled daemon, when this is a packaged build.
	pub fn launch(&self) -> Option<&DaemonLaunchConfig> {
		self.launch.as_ref()
	}

	/// Where the daemon's stderr goes when this app starts it. It sits in the
	/// user cache folder, never in the daemon's data directory, which only
	/// the daemon writes.
	pub fn stderr_log(&self) -> PathBuf {
		let name = self.instance.as_deref().unwrap_or("default");
		dirs::cache_dir()
			.unwrap_or_else(std::env::temp_dir)
			.join("Spacedrive Native")
			.join(format!("daemon-{name}.stderr.log"))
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
