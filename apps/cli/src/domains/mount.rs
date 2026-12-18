//! # sd mount
//!
//! `sd mount` mounts a folder lent by a grant from any Spacedrive node. The
//! thin client needs no library, no pairing and no daemon on this machine:
//! the node's URL and a grant token are enough. The mount is read-only
//! unless the node is on this machine and has `agent_mcp.mount_writes` on,
//! in which case every write goes through the node's write tools and can be
//! undone there. It runs in the foreground and unmounts on Ctrl-C, on SIGTERM, or when the
//! node stops accepting the token.
//!
//! Linux mounts through FUSE. macOS has no FUSE without a kernel extension,
//! so there the client serves the folder over a localhost NFSv3 server and
//! the system's own `mount_nfs` mounts it, unprivileged.
//!
//! No command line argument carries the token, since other users can read
//! a process's arguments and shells keep them in history. It comes from a
//! file only its owner can read, from standard input, or from
//! `SD_GRANT_TOKEN`.
//!
//! `--scratch target` keeps a directory on this machine only, so a build
//! writing thousands of files there never sends them to the node.
//!
//! ## Logging
//!
//! Logs go to standard error, filtered by `RUST_LOG` and defaulting to
//! `warn`. `-v` shows what the mount is doing (`info`) and `-vv` every
//! request the kernel makes of it (`debug`: the operation, the path and the
//! result). `--log-file <path>` writes them to a file, readable only by you,
//! instead of the terminal. The token is never logged at any level.
//!
//! ## Example
//! ```bash
//! sd mount http://127.0.0.1:7765 --token-file ~/.sd-token ~/site --scratch target
//! ```

use std::{
	io::Read,
	path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use clap::Args;

/// The environment variable `sd mount` reads the token from when no file is
/// given.
pub const TOKEN_ENV: &str = "SD_GRANT_TOKEN";

/// More than any grant token, so a wrong path fails fast instead of reading
/// a large file into memory.
const MAX_TOKEN_BYTES: u64 = 4096;

#[derive(Args, Debug)]
pub struct MountArgs {
	/// The node's agent endpoint, for example http://127.0.0.1:7765
	pub url: String,
	/// An existing, empty directory to mount at
	pub dir: PathBuf,
	/// A file holding the grant token (sdg_...), readable only by you, or
	/// `-` to read it from standard input. Without it the token comes from
	/// SD_GRANT_TOKEN.
	#[arg(long, value_name = "PATH")]
	pub token_file: Option<PathBuf>,
	/// The space to mount, when the token reaches more than one
	#[arg(long)]
	pub space: Option<String>,
	/// Where to keep fetched blocks; defaults to the user's cache directory
	#[arg(long)]
	pub cache_dir: Option<PathBuf>,
	/// A directory inside the mount to keep on this machine only, such as a
	/// build's target. Nothing in it reaches the node. Repeat for more.
	#[arg(long = "scratch", value_name = "DIR")]
	pub scratch: Vec<PathBuf>,
	/// Log more: `-v` for what the mount does, `-vv` for every request.
	/// `RUST_LOG` overrides this.
	#[arg(short = 'v', long = "verbose", action = clap::ArgAction::Count)]
	pub verbose: u8,
	/// Write logs to this file instead of standard error
	#[arg(long, value_name = "PATH")]
	pub log_file: Option<PathBuf>,
}

#[cfg(any(
	all(target_os = "linux", feature = "fuse"),
	all(target_os = "macos", feature = "nfs")
))]
async fn mount(args: MountArgs, token: String) -> Result<()> {
	use sd_core::service::mounts::client;

	let dir = frontend::prepare(std::path::absolute(&args.dir)?).await?;
	let fs = client::connect(&args.url, &token, args.space.as_deref(), args.cache_dir).await?;
	fs.set_scratch(&args.scratch).await?;
	let mounted = frontend::mount(fs.clone(), &dir).await?;
	let access = if sd_core::service::mounts::vfs::MountFs::writable(&*fs) {
		"read-write"
	} else {
		"read-only"
	};
	println!(
		"Mounted {} at {} ({access}). Press Ctrl-C to unmount.",
		args.url,
		dir.display()
	);

	let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
	let grant_ended = tokio::select! {
		_ = tokio::signal::ctrl_c() => false,
		_ = terminate.recv() => false,
		_ = fs.grant_ended() => true,
	};
	if grant_ended {
		eprintln!("The node no longer accepts the grant token; unmounting");
	}
	frontend::unmount(mounted, &dir).await;
	let unsent = if grant_ended {
		Ok(())
	} else {
		fs.flush_all().await
	};
	fs.close().await;
	println!("Unmounted {}", dir.display());
	for kept in fs.fenced_writes() {
		eprintln!(
			"The space's authority moved on before {} was sent; its bytes are kept at {} for a day",
			kept.path,
			kept.kept_at.display()
		);
	}
	if grant_ended {
		anyhow::bail!("the grant was revoked or expired");
	}
	unsent.map_err(|err| anyhow::anyhow!("some writes did not reach the node: {err}"))
}

#[cfg(all(target_os = "linux", feature = "fuse"))]
mod frontend {
	use std::path::{Path, PathBuf};
	use std::sync::Arc;

	use sd_core::service::mounts::{client::RemoteFs, fuse};

	pub type Mounted = fuse::fs::Mounted;

	pub async fn prepare(dir: PathBuf) -> anyhow::Result<PathBuf> {
		Ok(fuse::prepare_mountpoint(dir).await?)
	}

	pub async fn mount(fs: Arc<RemoteFs>, dir: &Path) -> anyhow::Result<Mounted> {
		Ok(fuse::fs::mount(fs, dir).await?)
	}

	pub async fn unmount(mounted: Mounted, dir: &Path) {
		let result = tokio::task::spawn_blocking(move || mounted.umount_and_join()).await;
		if let Ok(Err(err)) = result {
			// Something still has a file open; detach so the mount ends with it.
			eprintln!("Unmount refused ({err}); detaching");
			let _ = std::process::Command::new("fusermount3")
				.args(["-u", "-z"])
				.arg(dir)
				.status();
		}
	}
}

#[cfg(all(target_os = "macos", feature = "nfs"))]
mod frontend {
	use std::path::{Path, PathBuf};
	use std::sync::Arc;

	use sd_core::service::mounts::{client::RemoteFs, nfs};

	pub type Mounted = nfs::server::NfsServer;

	pub async fn prepare(dir: PathBuf) -> anyhow::Result<PathBuf> {
		Ok(nfs::prepare_mountpoint(dir).await?)
	}

	pub async fn mount(fs: Arc<RemoteFs>, dir: &Path) -> anyhow::Result<Mounted> {
		let server = nfs::server::serve(fs).await?;
		nfs::server::mount(&server, dir).await?;
		Ok(server)
	}

	pub async fn unmount(server: Mounted, dir: &Path) {
		// The unmount forces a busy mount off, so a program still holding a
		// file gets errors rather than keeping the server alive.
		if let Err(err) = nfs::server::unmount(dir).await {
			eprintln!("Unmount refused ({err}); the server stops answering");
		}
		server.shutdown();
	}
}

#[cfg(not(any(
	all(target_os = "linux", feature = "fuse"),
	all(target_os = "macos", feature = "nfs")
)))]
async fn mount(_args: MountArgs, _token: String) -> Result<()> {
	anyhow::bail!("sd mount needs Linux with the fuse feature or macOS with the nfs feature")
}

/// The filter a run logs under: `RUST_LOG` when it parses, else `warn`, or
/// the mount's own events at `info` for `-v` and `debug` for `-vv` and up.
fn log_filter(verbose: u8, env: Option<&str>) -> tracing_subscriber::EnvFilter {
	use tracing_subscriber::EnvFilter;

	if let Some(filter) = env.and_then(|spec| EnvFilter::try_new(spec).ok()) {
		return filter;
	}
	EnvFilter::new(match verbose {
		0 => "warn",
		1 => "warn,sd_core::service::mounts=info",
		_ => "warn,sd_core::service::mounts=debug",
	})
}

/// Install the subscriber for this command only, so every other command
/// keeps the output it has. Logging that cannot be set up is reported and
/// the mount goes on without it.
fn init_logging(args: &MountArgs) {
	use std::io::IsTerminal;

	let env = std::env::var("RUST_LOG").ok();
	let filter = log_filter(args.verbose, env.as_deref());
	let builder = tracing_subscriber::fmt().with_env_filter(filter);
	let result = match &args.log_file {
		Some(path) => match open_log_file(path) {
			Ok(file) => builder
				.with_ansi(false)
				.with_writer(std::sync::Mutex::new(file))
				.try_init(),
			Err(err) => {
				eprintln!("Cannot write logs to {}: {err}", path.display());
				return;
			}
		},
		None => builder
			.with_ansi(std::io::stderr().is_terminal())
			.with_writer(std::io::stderr)
			.try_init(),
	};
	if let Err(err) = result {
		eprintln!("Logging is not set up: {err}");
	}
}

/// Append to `path`, creating it readable only by its owner: the paths in a
/// debug log are as private as the files.
fn open_log_file(path: &Path) -> std::io::Result<std::fs::File> {
	let mut options = std::fs::OpenOptions::new();
	options.create(true).append(true);
	#[cfg(unix)]
	{
		use std::os::unix::fs::OpenOptionsExt;
		options.mode(0o600);
	}
	options.open(path)
}

pub async fn run(args: MountArgs) -> Result<()> {
	init_logging(&args);
	let token = match &args.token_file {
		Some(path) => {
			let path = path.clone();
			tokio::task::spawn_blocking(move || read_token_file(&path)).await??
		}
		None => {
			let token = std::env::var(TOKEN_ENV)
				.ok()
				.map(|token| token.trim().to_string())
				.filter(|token| !token.is_empty())
				.ok_or_else(|| {
					anyhow::anyhow!(
						"no grant token: pass --token-file <path>, --token-file - to read standard input, or set {TOKEN_ENV}"
					)
				})?;
			eprintln!(
				"Using the token in {TOKEN_ENV}. Only your own user can read this process's environment."
			);
			token
		}
	};
	mount(args, token).await
}

/// Reads a token from `path`, or from standard input when `path` is `-`.
///
/// On Unix a file that its group or other users can read or write is
/// refused, the way ssh refuses a private key: a token another user could
/// read is already leaked, and one they could write lets them choose which
/// grant this mount uses. The mode is read from the opened file, so the
/// check and the read see the same file.
fn read_token_file(path: &Path) -> Result<String> {
	let mut raw = String::new();
	if path == Path::new("-") {
		std::io::stdin()
			.take(MAX_TOKEN_BYTES)
			.read_to_string(&mut raw)
			.context("read the token from standard input")?;
	} else {
		let file = std::fs::File::open(path)
			.with_context(|| format!("open the token file {}", path.display()))?;
		check_private(&file, path)?;
		file.take(MAX_TOKEN_BYTES)
			.read_to_string(&mut raw)
			.with_context(|| format!("read the token file {}", path.display()))?;
	}
	let token = raw.trim();
	if token.is_empty() {
		anyhow::bail!("no token in {}", path.display());
	}
	Ok(token.to_string())
}

#[cfg(unix)]
fn check_private(file: &std::fs::File, path: &Path) -> Result<()> {
	use std::os::unix::fs::PermissionsExt;

	let mode = file.metadata()?.permissions().mode();
	if mode & 0o077 != 0 {
		anyhow::bail!(
			"the token file {} has mode {:o}, so other users can reach it; run `chmod 600 {}` and try again",
			path.display(),
			mode & 0o777,
			path.display()
		);
	}
	Ok(())
}

#[cfg(not(unix))]
fn check_private(_file: &std::fs::File, _path: &Path) -> Result<()> {
	Ok(())
}

#[cfg(test)]
mod tests {
	use clap::Parser;

	use super::*;

	#[derive(Parser)]
	struct Cli {
		#[command(flatten)]
		mount: MountArgs,
	}

	fn token_file(contents: &str, mode: u32) -> (tempfile::TempDir, PathBuf) {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("token");
		std::fs::write(&path, contents).unwrap();
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt;
			std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
		}
		#[cfg(not(unix))]
		let _ = mode;
		(dir, path)
	}

	#[test]
	fn a_private_file_is_read_and_trimmed() {
		let (_dir, path) = token_file("sdg_abc\n", 0o600);
		assert_eq!(read_token_file(&path).unwrap(), "sdg_abc");
	}

	#[cfg(unix)]
	#[test]
	fn a_file_others_can_read_is_refused() {
		let (_dir, path) = token_file("sdg_abc", 0o644);
		let err = read_token_file(&path).unwrap_err().to_string();
		assert!(err.contains("chmod 600"), "{err}");
	}

	#[cfg(unix)]
	#[test]
	fn a_file_the_group_can_write_is_refused() {
		let (_dir, path) = token_file("sdg_abc", 0o620);
		assert!(read_token_file(&path).is_err());
	}

	#[test]
	fn an_empty_file_is_refused() {
		let (_dir, path) = token_file(" \n", 0o600);
		assert!(read_token_file(&path).is_err());
	}

	#[test]
	fn logs_default_to_warn_and_rust_log_wins() {
		assert_eq!(log_filter(0, None).to_string(), "warn");
		assert_eq!(
			log_filter(1, None).to_string(),
			"sd_core::service::mounts=info,warn"
		);
		assert_eq!(
			log_filter(2, None).to_string(),
			"sd_core::service::mounts=debug,warn"
		);
		assert_eq!(log_filter(0, Some("debug")).to_string(), "debug");
		// A RUST_LOG that does not parse falls back instead of failing.
		assert_eq!(log_filter(0, Some("=[")).to_string(), "warn");
	}

	#[test]
	fn verbosity_and_log_file_parse() {
		let parsed = Cli::try_parse_from([
			"sd",
			"http://127.0.0.1:7765",
			"dir",
			"-vv",
			"--log-file",
			"mount.log",
		])
		.unwrap();
		assert_eq!(parsed.mount.verbose, 2);
		assert_eq!(parsed.mount.log_file, Some(PathBuf::from("mount.log")));
	}

	#[cfg(unix)]
	#[test]
	fn a_log_file_is_private() {
		use std::os::unix::fs::PermissionsExt;

		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("mount.log");
		open_log_file(&path).unwrap();
		let mode = std::fs::metadata(&path).unwrap().permissions().mode();
		assert_eq!(mode & 0o077, 0, "{mode:o}");
	}

	#[test]
	fn the_token_is_not_an_argument() {
		let parsed =
			Cli::try_parse_from(["sd", "http://127.0.0.1:7765", "dir", "--token", "sdg_abc"]);
		assert!(parsed.is_err());
		let parsed =
			Cli::try_parse_from(["sd", "http://127.0.0.1:7765", "dir", "--token-file", "-"])
				.unwrap();
		assert_eq!(parsed.mount.token_file, Some(PathBuf::from("-")));
	}
}
