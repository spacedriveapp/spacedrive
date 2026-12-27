//! The daemon a preview renders against: a real `sd-daemon` on a scratch
//! copy of a library snapshot, so a run never writes to the snapshot itself.

use std::fs::{self, File};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _};
use tempfile::TempDir;

use sd_client::{daemon_beside, daemon_socket_addr, is_daemon_running, CoreClient};

use sd_native_services::{rpc, wire};

use crate::expect;

/// The instance the published demo library's data is saved under.
const SNAPSHOT_INSTANCE: &str = "demo";

/// How many instance names a run tries before it gives up on finding a free
/// port.
const PORT_TRIES: u32 = 64;

/// How long the daemon may take to answer and open its libraries.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);

/// The daemon binary: `explicit`, else the one beside this executable (a
/// cargo target directory), else the first on `PATH`. Release asset names
/// such as `sd-daemon-macos-aarch64` count.
pub fn find_binary(explicit: Option<PathBuf>) -> anyhow::Result<PathBuf> {
	if let Some(path) = explicit {
		if !path.is_file() {
			bail!("--daemon {}: no such file", path.display());
		}
		return Ok(path);
	}
	let beside_exe = std::env::current_exe()
		.ok()
		.and_then(|exe| exe.parent().map(Path::to_path_buf));
	let path_dirs = std::env::var_os("PATH")
		.map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
		.unwrap_or_default();
	beside_exe
		.into_iter()
		.chain(path_dirs)
		.map(|dir| daemon_beside(&dir))
		.find(|candidate| candidate.is_file())
		.context("no sd-daemon next to this binary or on PATH; pass --daemon <path>")
}

pub struct Daemon {
	child: Child,
	binary: PathBuf,
	/// The base data directory the daemon is given: the scratch directory.
	base: PathBuf,
	/// The instance this run's daemon is: a name of its own, so its port is
	/// its own and renders on one machine can run side by side.
	pub instance: String,
	/// The scratch directory: the base data directory the daemon is given.
	/// Dropping it deletes it.
	work: Option<TempDir>,
	log: PathBuf,
	pub socket_addr: String,
	/// The instance's own data directory, where the snapshot was copied.
	pub data_dir: PathBuf,
	relocation: Option<Relocation>,
	/// The corpus the source was relocated to, when the snapshot has one.
	corpus: Option<PathBuf>,
}

/// Start `binary` as `instance` on the data directory `base`, appending its
/// output to `log`.
fn spawn(binary: &Path, base: &Path, instance: &str, log: &Path) -> anyhow::Result<Child> {
	let out = fs::OpenOptions::new().append(true).open(log)?;
	// No default sources: the daemon tracks only what the snapshot holds,
	// and never the volume or home folder of the machine it runs on.
	Command::new(binary)
		.arg("--data-dir")
		.arg(base)
		.arg("--instance")
		.arg(instance)
		.arg("--no-default-sources")
		.stdin(Stdio::null())
		.stdout(out.try_clone()?)
		.stderr(out)
		.spawn()
		.with_context(|| format!("start {}", binary.display()))
}

/// Mirrors `sd_core::ops::sources::relocate::RelocateSourceInput`.
#[derive(serde::Serialize)]
struct RelocateSourceInput {
	source_id: String,
	root: PathBuf,
}

impl wire::Op for RelocateSourceInput {
	const METHOD: &'static str = "action:sources.relocate.input";
}

/// The first library, by name, holding a filesystem source, and that source.
/// The scenes render under the same one.
async fn first_source(
	client: &CoreClient,
) -> anyhow::Result<(wire::LibraryInfo, wire::SourceInfo)> {
	let mut libraries: Vec<wire::LibraryInfo> = rpc::query(
		client,
		&wire::ListLibrariesInput {
			include_stats: false,
		},
		None,
	)
	.await?;
	libraries.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
	for library in libraries {
		let mut sources: Vec<wire::SourceInfo> = rpc::query(
			client,
			&wire::ListSourcesInput {
				data_type: Some("filesystem".to_string()),
				include_hidden: false,
			},
			Some(library.id),
		)
		.await?;
		sources.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
		if let Some(source) = sources.into_iter().next() {
			return Ok((library, source));
		}
	}
	bail!("no library in the demo snapshot has a filesystem source")
}

impl Daemon {
	/// Copy `library` to a scratch directory and start `binary` on it, as an
	/// instance whose port nothing on this machine is using.
	///
	/// A port can still be taken between the check and the daemon binding
	/// it; [`Daemon::port_was_taken`] tells the caller to try again.
	pub fn start(library: &Path, binary: &Path) -> anyhow::Result<Self> {
		let snapshot = Snapshot::find(library)?;
		let (instance, socket_addr) = free_instance()?;

		// Created atomically and owner-only, and removed on any early return,
		// since it holds a copy of the library.
		let mut builder = tempfile::Builder::new();
		builder.prefix("sd-preview-");
		#[cfg(unix)]
		builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
		let scratch = builder.tempdir().context("create a scratch directory")?;
		let work = scratch.path().to_path_buf();
		let data_dir = wire::instance_data_dir(work.clone(), Some(&instance));
		copy_dir(&snapshot.data, &data_dir).with_context(|| {
			format!("copy {} to {}", snapshot.data.display(), data_dir.display())
		})?;

		let log = work.join("daemon.log");
		File::create(&log)?;
		let child = spawn(binary, &work, &instance, &log)?;

		Ok(Daemon {
			child,
			binary: binary.to_path_buf(),
			base: work,
			instance,
			work: Some(scratch),
			log,
			socket_addr: socket_addr.to_string(),
			data_dir,
			corpus: snapshot
				.relocation
				.as_ref()
				.map(|relocation| relocation.corpus.clone()),
			relocation: snapshot.relocation,
		})
	}

	/// Point the demo library's source at the corpus on this machine, once
	/// the daemon has opened it. A data directory needs nothing.
	///
	/// The source records the build machine's volume, so without this every
	/// folder in the corpus lists with no source. A daemon older than the
	/// `sources.relocate` op is stopped, re-pointed with the archive's
	/// `repoint.py` when it ships one, and started again.
	pub async fn relocate(&mut self, client: &CoreClient) -> anyhow::Result<()> {
		let Some(relocation) = self.relocation.take() else {
			return Ok(());
		};
		let (library, source) = first_source(client).await?;
		let input = RelocateSourceInput {
			source_id: source.id.to_string(),
			root: relocation.corpus.clone(),
		};
		match rpc::action(client, &input, Some(library.id)).await {
			Ok(_) => Ok(()),
			Err(error) if error.to_string().contains("Unknown method") => {
				let Some(script) = relocation.script else {
					bail!("this daemon has no sources.relocate and the archive ships no repoint.py; use a newer sd-daemon");
				};
				eprintln!(
					"sd-native-preview: the daemon predates sources.relocate; using repoint.py"
				);
				let _ = self.child.kill();
				let _ = self.child.wait();
				run_repoint(
					&script,
					&self.base,
					&self.instance,
					&volume_spelling(relocation.corpus),
				)?;
				self.child = spawn(&self.binary, &self.base, &self.instance, &self.log)?;
				self.wait_ready(client).await
			}
			Err(error) => Err(error).with_context(|| {
				format!(
					"relocate source {} to {}",
					source.name,
					relocation.corpus.display()
				)
			}),
		}
	}

	/// Fail unless the relocated library shows the frozen demo library's
	/// fixed content. Call it after [`Daemon::relocate`] and before anything
	/// else reads a folder.
	pub async fn check_content(&self, client: &CoreClient) -> anyhow::Result<()> {
		let Some(corpus) = &self.corpus else {
			bail!("--library is not an unpacked demo library, so its content cannot be checked; pass --unchecked-library to render from it anyway");
		};
		let (library, _) = first_source(client).await?;
		expect::check(client, &library, corpus).await
	}

	/// Wait until the daemon answers and has opened the snapshot's libraries.
	pub async fn wait_ready(&mut self, client: &CoreClient) -> anyhow::Result<()> {
		let deadline = Instant::now() + STARTUP_TIMEOUT;
		loop {
			if let Some(status) = self.child.try_wait()? {
				bail!("the daemon exited during startup ({status})");
			}
			// The client has no read timeout, so a daemon that accepts and
			// never answers is cut off at the same deadline.
			let probe = async {
				if !is_daemon_running(client).await {
					return false;
				}
				let libraries: anyhow::Result<Vec<wire::LibraryInfo>> = rpc::query(
					client,
					&wire::ListLibrariesInput {
						include_stats: false,
					},
					None,
				)
				.await;
				libraries.is_ok_and(|libraries| !libraries.is_empty())
			};
			if tokio::time::timeout_at(deadline.into(), probe)
				.await
				.unwrap_or(false)
			{
				return Ok(());
			}
			if Instant::now() > deadline {
				bail!(
					"the daemon did not open a library within {}s",
					STARTUP_TIMEOUT.as_secs()
				);
			}
			tokio::time::sleep(Duration::from_millis(100)).await;
		}
	}

	/// Whether the daemon died because another process took its port first.
	pub fn port_was_taken(&self) -> bool {
		let tail = self.log_tail();
		["Address already in use", "os error 48", "os error 98"]
			.iter()
			.any(|needle| tail.contains(needle))
	}

	/// The last few kilobytes of the daemon's output, for an error message.
	pub fn log_tail(&self) -> String {
		const TAIL: u64 = 4096;
		let Ok(mut file) = File::open(&self.log) else {
			return String::new();
		};
		let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
		let _ = file.seek(SeekFrom::Start(len.saturating_sub(TAIL)));
		// Bytes, since the seek can land inside a multibyte character.
		let mut tail = Vec::new();
		let _ = file.read_to_end(&mut tail);
		String::from_utf8_lossy(&tail).into_owned()
	}
}

impl Drop for Daemon {
	fn drop(&mut self) {
		// The copy is scratch, so nothing needs a clean shutdown.
		let _ = self.child.kill();
		let _ = self.child.wait();
		let Some(work) = self.work.take() else {
			return;
		};
		if std::env::var_os("SD_PREVIEW_KEEP").is_some() {
			let kept = work.keep();
			eprintln!(
				"sd-native-preview: kept {} (SD_PREVIEW_KEEP)",
				kept.display()
			);
		}
	}
}

/// A library snapshot as `--library` names it.
struct Snapshot {
	/// The daemon data directory to copy: the one holding `libraries/`.
	data: PathBuf,
	relocation: Option<Relocation>,
}

/// Where the published demo library's source has to point on this machine.
/// Its source records the build machine's volume.
struct Relocation {
	corpus: PathBuf,
	/// The archive's own re-point script, for a daemon that predates
	/// `sources.relocate`.
	script: Option<PathBuf>,
}

impl Snapshot {
	/// The published demo library is unpacked as `demo-library/` with
	/// `data/instances/demo` and `corpus/`. Anything else must be a daemon
	/// data directory.
	fn find(library: &Path) -> anyhow::Result<Self> {
		let demo = library
			.join("data")
			.join("instances")
			.join(SNAPSHOT_INSTANCE);
		let script = library.join("repoint.py");
		let corpus = library.join("corpus");
		if demo.join("libraries").is_dir() && corpus.is_dir() {
			// The daemon reads the corpus in place, so it must not be able to
			// write to it.
			make_read_only(&corpus)
				.with_context(|| format!("make {} read-only", corpus.display()))?;
			return Ok(Snapshot {
				data: demo,
				relocation: Some(Relocation {
					corpus: fs::canonicalize(&corpus)?,
					script: script.is_file().then_some(script),
				}),
			});
		}
		if library.join("libraries").is_dir() {
			return Ok(Snapshot {
				data: library.to_path_buf(),
				relocation: None,
			});
		}
		bail!(
			"--library {}: neither an unpacked demo library nor a daemon data directory (no libraries/)",
			library.display()
		)
	}
}

/// Point the copy of `instance` under `base` at `corpus` with the archive's
/// script. The corpus itself is read in place and never written.
fn run_repoint(script: &Path, base: &Path, instance: &str, corpus: &Path) -> anyhow::Result<()> {
	// -I keeps the script's own folder off the import path: the archive is
	// downloaded data, so a module planted beside the script never loads.
	let output = Command::new("python3")
		.arg("-I")
		.arg(script)
		.arg("--data-dir")
		.arg(base)
		.arg("--instance")
		.arg(instance)
		.arg("--corpus")
		.arg(corpus)
		.output()
		.context("run python3 repoint.py")?;
	// Stdout is reserved for PNG paths.
	eprint!("{}", String::from_utf8_lossy(&output.stdout));
	eprint!("{}", String::from_utf8_lossy(&output.stderr));
	if !output.status.success() {
		bail!("repoint.py failed ({})", output.status);
	}
	Ok(())
}

/// An instance name for this run whose port is free, and that port.
///
/// A named instance's port is a hash of its name, so trying names is how a
/// run picks a port. The starting name varies by process, so parallel runs
/// rarely try the same one first.
fn free_instance() -> anyhow::Result<(String, std::net::SocketAddr)> {
	let seed = std::process::id()
		^ std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map(|since| since.subsec_nanos())
			.unwrap_or(0);
	for attempt in 0..PORT_TRIES {
		let instance = format!("preview-{}", seed.wrapping_add(attempt) % 10_000);
		let addr = daemon_socket_addr(Some(&instance));
		let listening = TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok();
		if !listening && TcpListener::bind(addr).is_ok() {
			return Ok((instance, addr));
		}
	}
	bail!("no free port for a preview daemon after {PORT_TRIES} tries")
}

/// `path` as the daemon spells it on its volume.
///
/// On macOS the daemon spells a path on the data volume from that volume's
/// mount point, `/System/Volumes/Data/Users/...`, and a folder is matched
/// against a source root by spelling. `repoint.py` writes the corpus root as
/// given, so it is given this spelling, or no folder in it would match.
fn volume_spelling(path: PathBuf) -> PathBuf {
	#[cfg(target_os = "macos")]
	{
		use std::os::unix::fs::MetadataExt as _;

		let data = Path::new("/System/Volumes/Data");
		if path.starts_with(data) {
			return path;
		}
		let Ok(relative) = path.strip_prefix("/") else {
			return path;
		};
		let spelled = data.join(relative);
		// Only a folder on the data volume itself; one on another disk keeps
		// the spelling its own mount gives it.
		let same = match (
			fs::metadata(&path),
			fs::metadata(&spelled),
			fs::metadata(data),
		) {
			(Ok(a), Ok(b), Ok(volume)) => {
				a.dev() == volume.dev() && a.dev() == b.dev() && a.ino() == b.ino()
			}
			_ => false,
		};
		if same {
			return spelled;
		}
	}
	path
}

/// Clear every write bit under `dir`, children before their folder.
fn make_read_only(dir: &Path) -> anyhow::Result<()> {
	for entry in fs::read_dir(dir)? {
		let entry = entry?;
		let kind = entry.file_type()?;
		if kind.is_dir() {
			make_read_only(&entry.path())?;
		} else if kind.is_file() {
			set_read_only(&entry.path())?;
		}
	}
	set_read_only(dir)
}

fn set_read_only(path: &Path) -> anyhow::Result<()> {
	let mut permissions = fs::metadata(path)?.permissions();
	if !permissions.readonly() {
		permissions.set_readonly(true);
		fs::set_permissions(path, permissions)?;
	}
	Ok(())
}

/// Copy a directory tree. Symlinks are copied as links; sockets and other
/// special files a daemon leaves behind are skipped.
fn copy_dir(from: &Path, to: &Path) -> anyhow::Result<()> {
	fs::create_dir_all(to)?;
	for entry in fs::read_dir(from)? {
		let entry = entry?;
		let kind = entry.file_type()?;
		let target = to.join(entry.file_name());
		if kind.is_dir() {
			copy_dir(&entry.path(), &target)?;
		} else if kind.is_file() {
			fs::copy(entry.path(), &target)?;
		} else if kind.is_symlink() {
			// A link could lead the daemon to open and migrate a database
			// outside the scratch copy.
			bail!(
				"{} is a symlink; a library snapshot must not hold any",
				entry.path().display()
			);
		}
	}
	Ok(())
}
