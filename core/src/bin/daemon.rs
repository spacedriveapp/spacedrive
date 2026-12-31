use clap::Parser;
use sd_core::infra::daemon::addr::daemon_socket_addr;
use std::path::PathBuf;
use std::sync::LazyLock;
use tokio::signal;

/// Version for `sd-daemon --version`, in the same form as `sd --version`, so
/// a CLI and daemon built from one commit print the same line. CI passes the
/// full commit as `SD_GIT_SHA`; other builds fall back to the short one.
static VERSION: LazyLock<String> = LazyLock::new(|| {
	let sha = option_env!("SD_GIT_SHA")
		.filter(|sha| !sha.trim().is_empty())
		.unwrap_or(env!("VERGEN_GIT_SHA"));
	format!("{} ({sha})", env!("CARGO_PKG_VERSION"))
});

// musl's allocator gives each allocation group its own memory mapping, and a
// daemon holding replicas and hashing for hours runs into the kernel's
// per-process map limit, where an allocation fails and the process aborts.
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Validate instance name to prevent path traversal attacks
fn validate_instance_name(instance: &str) -> Result<(), String> {
	if instance.is_empty() {
		return Err("Instance name cannot be empty".to_string());
	}
	if instance.len() > 64 {
		return Err("Instance name too long (max 64 characters)".to_string());
	}
	if !instance
		.chars()
		.all(|c| c.is_alphanumeric() || c == '-' || c == '_')
	{
		return Err("Instance name contains invalid characters. Only alphanumeric, dash, and underscore allowed".to_string());
	}
	Ok(())
}

#[derive(Parser, Debug)]
#[command(name = "spacedrive-daemon", about = "Spacedrive daemon", version = VERSION.as_str())]
struct Args {
	/// Path to spacedrive data directory
	#[arg(long)]
	data_dir: Option<PathBuf>,

	/// Daemon instance name
	#[arg(long)]
	instance: Option<String>,

	/// Explicit loopback socket address to listen on; overrides the port
	/// derived from the instance name
	#[arg(long)]
	socket: Option<String>,

	/// Index only the sources added to this daemon's libraries, leaving out
	/// the system volume, the home folder and whole-drive maps
	#[arg(long)]
	no_default_sources: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
	sd_core::build_info::set(sd_core::build_info::BuildInfo {
		built_at: env!("BUILD_TIMESTAMP"),
		git_sha: env!("VERGEN_GIT_SHA"),
	});
	let args = Args::parse();

	// Resolve base data directory
	let base_data_dir = args
		.data_dir
		.unwrap_or(sd_core::config::default_data_dir()?);

	// Validate instance name for security
	if let Some(instance) = &args.instance {
		validate_instance_name(instance).map_err(|e| format!("Invalid instance name: {}", e))?;
	}

	// Calculate instance-specific data directory and socket address;
	// each named instance gets its own data directory and derived port
	// An explicit --socket wins over the port derived from the name.
	let socket_addr = match &args.socket {
		Some(addr) => sd_core::infra::daemon::addr::parse_listen_addr(addr)?,
		None => daemon_socket_addr(args.instance.as_deref()),
	}
	.to_string();
	let data_dir =
		sd_core::infra::daemon::addr::instance_data_dir(base_data_dir, args.instance.as_deref());

	// Set up signal handling for graceful shutdown
	let ctrl_c = async {
		signal::ctrl_c()
			.await
			.expect("failed to install Ctrl+C handler");
	};

	#[cfg(unix)]
	let terminate = async {
		signal::unix::signal(signal::unix::SignalKind::terminate())
			.expect("failed to install signal handler")
			.recv()
			.await;
	};

	#[cfg(not(unix))]
	let terminate = std::future::pending::<()>();

	// Run the daemon server with signal handling
	tokio::select! {
		result = sd_core::infra::daemon::bootstrap::start_default_server(
			socket_addr,
			data_dir,
			true, // Always enable networking
			!args.no_default_sources,
		) => {
			result
		}
		() = ctrl_c => {
			println!("Received Ctrl+C, shutting down gracefully...");
			Ok(())
		}
		() = terminate => {
			println!("Received SIGTERM, shutting down gracefully...");
			Ok(())
		}
	}
}
