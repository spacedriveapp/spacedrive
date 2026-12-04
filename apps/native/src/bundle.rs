//! # Bundled daemon
//!
//! A packaged test build ships `sd-daemon` beside the app binary. Such a build
//! runs its own daemon instance against a separate data directory, so trying
//! a build never touches the library of a real install. Any explicit choice
//! turns that off: `SD_NATIVE_DATA_DIR` or `--data-dir <path>` picks the base
//! directory, and `SD_NATIVE_INSTANCE` picks the instance. A directory given
//! without an instance targets the default daemon, so
//! `--data-dir ~/.spacedrive` opens the real library on purpose.

use std::path::PathBuf;

use sd_client::{
	daemon_beside, daemon_socket_addr, ensure_daemon, instance_data_dir, CoreClient,
	DaemonLaunchConfig, EnsureDaemonOutcome,
};

use crate::wire;

/// The instance a bundled build runs, which gives it a port of its own.
const TEST_INSTANCE: &str = "native-test";

/// The daemon this process talks to, and how to start one.
pub struct Target {
	pub instance: Option<String>,
	pub base_dir: PathBuf,
	launch: Option<DaemonLaunchConfig>,
}

impl Target {
	pub fn resolve() -> Self {
		let bundled = std::env::current_exe()
			.ok()
			.and_then(|exe| exe.parent().map(daemon_beside))
			.filter(|daemon| daemon.exists());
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

	/// Start the bundled daemon when nothing answers at the socket. Without a
	/// bundled daemon this does nothing, and the app waits for one to appear.
	pub fn ensure_daemon(&self) {
		let Some(launch) = &self.launch else { return };
		let runtime = match tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
		{
			Ok(runtime) => runtime,
			Err(error) => return eprintln!("could not start the bundled daemon: {error}"),
		};
		let addr = daemon_socket_addr(self.instance.as_deref()).to_string();
		let data_dir = instance_data_dir(self.base_dir.clone(), self.instance.as_deref());
		let client = CoreClient::new(addr, data_dir);
		match runtime.block_on(ensure_daemon(&client, launch)) {
			Ok(EnsureDaemonOutcome::AlreadyRunning) => eprintln!("a daemon is already running"),
			Ok(EnsureDaemonOutcome::Started { pid, responsive }) => {
				eprintln!(
					"started the bundled daemon (pid {pid}, responsive {responsive}), data dir {}",
					self.base_dir.display()
				)
			}
			Err(error) => eprintln!("could not start the bundled daemon: {error}"),
		}
	}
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
