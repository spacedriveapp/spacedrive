//! Acceptance for the thin mount client (`docs/core/mount-client.mdx`).
//!
//! A daemon lends one folder through a grant and serves it on its agent
//! endpoint. The client mounts that folder knowing only the endpoint's URL
//! and the token, with no library of its own, then lists, stats and reads
//! it, is refused writes, sees changes made at the origin, and is refused
//! once the grant is revoked.
//!
//! With `agent_mcp.mount_writes` on, a client on the node's own machine
//! mounts read-write: what it writes lands through the write tools, a
//! protected file is refused, a write against a file that changed on the
//! node keeps both, and every write can be undone.
//!
//! Each scenario runs through the frontend `sd mount` uses on Linux, FUSE,
//! and the one it uses on macOS, a localhost NFS server the system mounts.
//! FUSE needs `/dev/fuse` and `fusermount3`; NFS needs `/sbin/mount_nfs` on
//! macOS, or `mount.nfs` and root or passwordless sudo on Linux. Without them
//! a scenario skips with the reason, unless `SD_REQUIRE_FUSE` or
//! `SD_REQUIRE_NFS` is set, in which case it fails.

#![cfg(any(all(target_os = "linux", feature = "fuse"), all(unix, feature = "nfs")))]

mod helpers;

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use helpers::*;
use sd_core::{
	config::AppConfig,
	infra::action::LibraryAction,
	ops::{
		files::undo::UndoJob,
		grants::{
			create::{CreateGrantAction, CreateGrantInput},
			revoke::{RevokeGrantAction, RevokeGrantInput},
			GrantCap,
		},
	},
	service::{
		agent_mcp::{self, Limits},
		mounts::{
			client,
			client::RemoteFs,
			vfs::{MountError, MountFs},
		},
	},
};
use tracing::warn;

const EROFS: i32 = 30;
const EACCES: i32 = 13;
const EIO: i32 = 5;

/// The kernel-facing frontend a scenario mounts through.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Front {
	#[cfg(all(target_os = "linux", feature = "fuse"))]
	Fuse,
	#[cfg(feature = "nfs")]
	Nfs,
}

enum Mounted {
	#[cfg(all(target_os = "linux", feature = "fuse"))]
	Fuse(sd_core::service::mounts::fuse::fs::Mounted),
	#[cfg(feature = "nfs")]
	Nfs(sd_core::service::mounts::nfs::server::NfsServer),
}

impl Front {
	fn skip_reason(self) -> Option<String> {
		match self {
			#[cfg(all(target_os = "linux", feature = "fuse"))]
			Front::Fuse => fuse_skip_reason(),
			#[cfg(feature = "nfs")]
			Front::Nfs => nfs_skip_reason(),
		}
	}

	async fn mount(self, fs: Arc<RemoteFs>, dir: &Path) -> anyhow::Result<Mounted> {
		Ok(match self {
			#[cfg(all(target_os = "linux", feature = "fuse"))]
			Front::Fuse => Mounted::Fuse(sd_core::service::mounts::fuse::fs::mount(fs, dir).await?),
			#[cfg(feature = "nfs")]
			Front::Nfs => {
				use sd_core::service::mounts::nfs::server;
				let nfs = server::serve(fs).await?;
				server::mount(&nfs, dir).await?;
				Mounted::Nfs(nfs)
			}
		})
	}
}

impl Mounted {
	async fn unmount(self, dir: &Path) -> anyhow::Result<()> {
		match self {
			#[cfg(all(target_os = "linux", feature = "fuse"))]
			Mounted::Fuse(mounted) => blocking(move || mounted.umount_and_join()).await?,
			#[cfg(feature = "nfs")]
			Mounted::Nfs(nfs) => {
				sd_core::service::mounts::nfs::server::unmount(dir).await?;
				nfs.shutdown();
			}
		}
		Ok(())
	}
}

#[cfg(feature = "nfs")]
fn nfs_skip_reason() -> Option<String> {
	let works = |program: &str, args: &[&str]| {
		std::process::Command::new(program)
			.args(args)
			.output()
			.is_ok_and(|out| out.status.success())
	};
	let reason = if cfg!(target_os = "macos") {
		if Path::new("/sbin/mount_nfs").exists() {
			return None;
		}
		"/sbin/mount_nfs is missing".to_string()
	} else if !Path::new("/sbin/mount.nfs").exists() && !Path::new("/usr/sbin/mount.nfs").exists() {
		"mount.nfs is not installed (apt install nfs-common)".to_string()
	} else if unsafe { libc::geteuid() } != 0 && !works("sudo", &["-n", "true"]) {
		"mounting NFS on Linux needs root or passwordless sudo".to_string()
	} else {
		return None;
	};
	if std::env::var_os("SD_REQUIRE_NFS").is_some() {
		panic!("SD_REQUIRE_NFS is set but {reason}");
	}
	Some(reason)
}

#[cfg(all(target_os = "linux", feature = "fuse"))]
fn fuse_skip_reason() -> Option<String> {
	let reason = if let Err(err) = std::fs::OpenOptions::new()
		.read(true)
		.write(true)
		.open("/dev/fuse")
	{
		format!("/dev/fuse is not usable: {err}")
	} else if !std::process::Command::new("fusermount3")
		.arg("--version")
		.output()
		.is_ok_and(|out| out.status.success())
	{
		"fusermount3 is not installed (apt install fuse3)".to_string()
	} else {
		return None;
	};
	if std::env::var_os("SD_REQUIRE_FUSE").is_some() {
		panic!("SD_REQUIRE_FUSE is set but {reason}");
	}
	Some(reason)
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
	tokio::task::spawn_blocking(f).await.expect("blocking task")
}

fn names(dir: &Path) -> Vec<String> {
	let mut names: Vec<String> = std::fs::read_dir(dir)
		.unwrap_or_else(|err| panic!("list {}: {err}", dir.display()))
		.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
		.collect();
	names.sort();
	names
}

/// The error a listing of `dir` fails with. An NFS mount root stays
/// openable after a revoke, so the refusal can arrive with the first entry.
fn listing_error(dir: &Path) -> Option<i32> {
	match std::fs::read_dir(dir) {
		Err(err) => err.raw_os_error(),
		Ok(mut entries) => entries
			.find_map(Result::err)
			.and_then(|err| err.raw_os_error()),
	}
}

fn os_error<T: std::fmt::Debug>(result: std::io::Result<T>) -> Option<i32> {
	result.expect_err("expected an error").raw_os_error()
}

/// Poll `check` on a blocking thread until it holds or `within` passes.
async fn eventually(
	within: Duration,
	what: &str,
	check: impl Fn() -> bool + Send + Sync + 'static,
) {
	let check = Arc::new(check);
	let deadline = tokio::time::Instant::now() + within;
	loop {
		let check = check.clone();
		if blocking(move || check()).await {
			return;
		}
		assert!(tokio::time::Instant::now() < deadline, "{what}");
		tokio::time::sleep(Duration::from_millis(200)).await;
	}
}

#[cfg(all(target_os = "linux", feature = "fuse"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thin_client_mounts_a_granted_folder_over_the_space_endpoint() -> anyhow::Result<()> {
	scenario("mount_client_endpoint", false, Front::Fuse).await
}

#[cfg(all(target_os = "linux", feature = "fuse"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thin_client_mounts_a_granted_folder_over_mcp() -> anyhow::Result<()> {
	scenario("mount_client_mcp", true, Front::Fuse).await
}

#[cfg(feature = "nfs")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thin_client_mounts_a_granted_folder_over_nfs() -> anyhow::Result<()> {
	scenario("mount_client_nfs", false, Front::Nfs).await
}

/// Over the space endpoint, changes arrive on its event stream, so they show
/// well inside the 10 s the client otherwise trusts an answer. Over MCP the
/// client trusts answers for 1 s.
async fn scenario(name: &str, over_mcp: bool, front: Front) -> anyhow::Result<()> {
	let _ = tracing_subscriber::fmt::try_init();
	if let Some(reason) = front.skip_reason() {
		warn!("Skipping: {reason}");
		return Ok(());
	}

	let harness = IndexingHarnessBuilder::new(name).build().await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked
		.write_file("shared/readme.md", "hello from the node\n")
		.await?;
	tracked
		.write_file("shared/deep/notes.txt", "0123456789")
		.await?;
	tracked.write_file("private/key.txt", "secret").await?;
	let base = std::fs::canonicalize(harness.temp_path())?;
	// Past one cache block and not UTF-8, so it crosses block edges and
	// travels as base64.
	let clip: Vec<u8> = (0..(2 * 1024 * 1024 + 300_000u32))
		.map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
		.collect();
	std::fs::write(base.join("tracked/shared/clip.bin"), &clip)?;
	tracked.track().await?;
	let context = harness.core.context.clone();

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(context.clone(), listener, Limits::default())?;
	let url = if over_mcp {
		format!("http://{bound}/mcp")
	} else {
		format!("http://{bound}")
	};
	// The macOS watcher holds a file modified again within 10 seconds until
	// it settles, and readme.md is written at setup and again below.
	let within = Duration::from_secs(if cfg!(target_os = "macos") {
		15
	} else if over_mcp {
		10
	} else {
		5
	});
	let grant = CreateGrantAction::from_input(CreateGrantInput {
		path: base.join("tracked/shared"),
		caps: Some(GrantCap::Read),
		ttl_seconds: None,
		label: Some("thin mount".to_string()),
		kind: None,
		token_format: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), context.clone())
	.await?;

	assert!(
		client::connect(&url, "sdg_not-a-token", None, Some(base.join("cache")))
			.await
			.is_err(),
		"a token the node does not know is refused before mounting"
	);
	let fs = client::connect(&url, &grant.token, None, Some(base.join("cache"))).await?;
	let mnt = base.join("mnt");
	std::fs::create_dir(&mnt)?;
	let mnt = std::fs::canonicalize(&mnt)?;
	let mounted = front.mount(fs.clone(), &mnt).await?;
	// The NFS client checks mode bits before the read-only flag, so a
	// refused write can surface as either.
	#[cfg(feature = "nfs")]
	let write_refusals: &[i32] = if front == Front::Nfs {
		&[EROFS, EACCES]
	} else {
		&[EROFS]
	};
	#[cfg(not(feature = "nfs"))]
	let write_refusals: &[i32] = &[EROFS];

	{
		let (mnt, clip, write_refusals) = (mnt.clone(), clip.clone(), write_refusals.to_vec());
		blocking(move || {
			assert_eq!(names(&mnt), ["clip.bin", "deep", "readme.md"]);
			assert_eq!(names(&mnt.join("deep")), ["notes.txt"]);
			let meta = std::fs::metadata(mnt.join("readme.md")).unwrap();
			assert!(meta.is_file() && meta.permissions().readonly());
			assert_eq!(meta.len(), "hello from the node\n".len() as u64);
			assert!(std::fs::metadata(mnt.join("deep")).unwrap().is_dir());
			assert_eq!(
				std::fs::read_to_string(mnt.join("readme.md")).unwrap(),
				"hello from the node\n"
			);

			let mut notes = std::fs::File::open(mnt.join("deep/notes.txt")).unwrap();
			notes.seek(SeekFrom::Start(4)).unwrap();
			let mut tail = String::new();
			notes.read_to_string(&mut tail).unwrap();
			assert_eq!(tail, "456789", "reads start where they are asked to");

			let read = std::fs::read(mnt.join("clip.bin")).unwrap();
			let first_wrong = read.iter().zip(clip.iter()).position(|(a, b)| a != b);
			assert!(
				read.len() == clip.len() && first_wrong.is_none(),
				"binary bytes arrive intact: read {} of {}, first wrong byte at {first_wrong:?}",
				read.len(),
				clip.len()
			);

			assert_eq!(
				std::fs::metadata(mnt.join("absent.md")).unwrap_err().kind(),
				std::io::ErrorKind::NotFound
			);
			let refused = |what: &str, errno: Option<i32>| {
				assert!(
					errno.is_some_and(|errno| write_refusals.contains(&errno)),
					"{what} is refused: {errno:?}"
				)
			};
			refused("create", os_error(std::fs::write(mnt.join("new.md"), "x")));
			refused(
				"append",
				os_error(
					std::fs::OpenOptions::new()
						.append(true)
						.open(mnt.join("readme.md")),
				),
			);
			refused(
				"remove",
				os_error(std::fs::remove_file(mnt.join("readme.md"))),
			);
		})
		.await;
	}

	// Changes at the origin show through the mount: new bytes, a new file, a
	// removed file.
	std::fs::write(
		base.join("tracked/shared/readme.md"),
		"changed at the origin, longer\n",
	)?;
	std::fs::write(base.join("tracked/shared/added.txt"), "new")?;
	std::fs::remove_file(base.join("tracked/shared/deep/notes.txt"))?;
	{
		// Checked before any open, since an open asks the node afresh.
		let want = "changed at the origin, longer\n".len() as u64;
		let deadline = tokio::time::Instant::now() + within;
		loop {
			let path = mnt.join("readme.md");
			let seen = blocking(move || std::fs::metadata(path).map(|meta| meta.len()).ok()).await;
			if seen == Some(want) {
				break;
			}
			if tokio::time::Instant::now() >= deadline {
				use sd_core::service::mounts::vfs::MountFs;
				let node = fs.stat(Path::new("readme.md")).await.map(|attr| attr.size);
				panic!(
					"the changed size shows without reopening: the mount reports {seen:?}, the client's view of the node {node:?}"
				);
			}
			tokio::time::sleep(Duration::from_millis(200)).await;
		}
	}
	{
		let mnt = mnt.clone();
		eventually(within, "the changed file is read again", move || {
			std::fs::read_to_string(mnt.join("readme.md"))
				.ok()
				.as_deref() == Some("changed at the origin, longer\n")
		})
		.await;
	}
	{
		let mnt = mnt.clone();
		eventually(within, "the listing follows the origin", move || {
			names(&mnt) == ["added.txt", "clip.bin", "deep", "readme.md"]
				&& names(&mnt.join("deep")).is_empty()
		})
		.await;
	}

	// Blocks of granted files are readable by this user alone.
	{
		use std::os::unix::fs::PermissionsExt;
		let mode = std::fs::metadata(base.join("cache"))?.permissions().mode();
		assert_eq!(mode & 0o777, 0o700, "the block cache is private: {mode:o}");
	}

	// A file opened and read while the grant held, so its bytes sit in the
	// block cache and the kernel's page cache.
	let held = {
		let (mnt, clip) = (mnt.clone(), clip.clone());
		blocking(move || {
			let mut file = std::fs::File::open(mnt.join("clip.bin")).unwrap();
			let mut head = vec![0u8; 4096];
			file.read_exact(&mut head).unwrap();
			assert_eq!(head, clip[..4096]);
			file
		})
		.await
	};
	let ended = tokio::spawn({
		let fs = fs.clone();
		async move { fs.grant_ended().await }
	});

	// Revoked: the client notices without being asked, and nothing is served
	// after that, not even bytes it already holds.
	RevokeGrantAction::from_input(RevokeGrantInput { id: grant.grant.id })
		.map_err(anyhow::Error::msg)?
		.execute(harness.library.clone(), context.clone())
		.await?;
	tokio::time::timeout(Duration::from_secs(15), ended)
		.await
		.expect("the client sees the grant end within its check interval")?;
	// NFSv3 has no way to take pages back from a client, so only FUSE can
	// refuse bytes a descriptor already holds; `sd mount` unmounts instead.
	#[cfg(feature = "nfs")]
	let check_held = front != Front::Nfs;
	#[cfg(not(feature = "nfs"))]
	let check_held = true;
	let held = blocking(move || {
		let mut held = held;
		if !check_held {
			return held;
		}
		held.seek(SeekFrom::Start(0)).unwrap();
		let mut head = vec![0u8; 4096];
		// Some kernels read through the page cache and report any refused
		// fill as EIO rather than passing EACCES on.
		let refused = os_error(held.read_exact(&mut head));
		assert!(
			matches!(refused, Some(EACCES) | Some(EIO)),
			"a descriptor opened before the revoke cannot read cached bytes: {refused:?}"
		);
		held
	})
	.await;
	drop(held);
	{
		// The NFS client may answer from its attribute cache for a second
		// before it asks the server again.
		let mnt = mnt.clone();
		eventually(
			Duration::from_secs(5),
			"a revoked grant is refused",
			move || {
				std::fs::read(mnt.join("added.txt"))
					.err()
					.and_then(|err| err.raw_os_error())
					== Some(EACCES) && listing_error(&mnt) == Some(EACCES)
			},
		)
		.await;
	}

	mounted.unmount(&mnt).await?;
	fs.close().await;
	assert!(
		names(&mnt).is_empty(),
		"unmounting leaves the empty directory"
	);
	Ok(())
}

#[cfg(all(target_os = "linux", feature = "fuse"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_loopback_mount_writes_back_over_fuse() -> anyhow::Result<()> {
	write_scenario("mount_client_writes_fuse", Front::Fuse).await
}

#[cfg(feature = "nfs")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_loopback_mount_writes_back_over_nfs() -> anyhow::Result<()> {
	write_scenario("mount_client_writes_nfs", Front::Nfs).await
}

fn origin_holds(path: std::path::PathBuf, want: &'static str) -> impl Fn() -> bool + Send + Sync {
	move || std::fs::read_to_string(&path).ok().as_deref() == Some(want)
}

/// NFSv3 has no close, so its bytes reach the node once a file has been
/// quiet for two seconds; FUSE sends them on close.
async fn write_scenario(name: &str, front: Front) -> anyhow::Result<()> {
	let _ = tracing_subscriber::fmt::try_init();
	if let Some(reason) = front.skip_reason() {
		warn!("Skipping: {reason}");
		return Ok(());
	}

	let harness = IndexingHarnessBuilder::new(name).build().await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("shared/notes.md", "first").await?;
	tracked.write_file("shared/.env", "SECRET=1").await?;
	tracked.track().await?;
	let context = harness.core.context.clone();
	let base = std::fs::canonicalize(harness.temp_path())?;
	let shared = base.join("tracked/shared");

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(context.clone(), listener, Limits::default())?;
	let url = format!("http://{bound}");
	let grant = CreateGrantAction::from_input(CreateGrantInput {
		path: shared.clone(),
		caps: Some(GrantCap::ReadWrite),
		ttl_seconds: None,
		label: Some("writable mount".to_string()),
		kind: None,
		token_format: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), context.clone())
	.await?;

	// Off by default: even a writable grant mounts read-only, and the upload
	// route refuses a mount client outright.
	let fs = client::connect(&url, &grant.token, None, Some(base.join("cache"))).await?;
	assert!(!fs.writable(), "mount writes are off by default");
	assert!(matches!(
		fs.create(Path::new("refused.md")).await,
		Err(MountError::ReadOnly)
	));
	fs.close().await;
	let spaces: serde_json::Value = serde_json::from_slice(
		&reqwest::Client::new()
			.get(format!("{url}/v1/spaces"))
			.bearer_auth(&grant.token)
			.send()
			.await?
			.bytes()
			.await?,
	)?;
	let space = spaces[0]["id"].as_str().unwrap().to_string();
	let refused = reqwest::Client::new()
		.put(format!("{url}/v1/spaces/{space}/files/notes.md"))
		.bearer_auth(&grant.token)
		.header(agent_mcp::MOUNT_HEADER, "1")
		.body("uploaded")
		.send()
		.await?;
	assert_eq!(refused.status(), reqwest::StatusCode::FORBIDDEN);
	assert_eq!(std::fs::read_to_string(shared.join("notes.md"))?, "first");

	let mut config = AppConfig::load_from(&context.data_dir)?;
	config.agent_mcp.mount_writes = true;
	config.save()?;

	let fs = client::connect(&url, &grant.token, None, Some(base.join("cache"))).await?;
	assert!(
		fs.writable(),
		"a loopback client may write once the key is on"
	);
	let mnt = base.join("mnt");
	std::fs::create_dir(&mnt)?;
	let mnt = std::fs::canonicalize(&mnt)?;
	let mounted = front.mount(fs.clone(), &mnt).await?;
	let within = Duration::from_secs(10);

	// A new file, and an overwrite of an existing one.
	{
		let mnt = mnt.clone();
		blocking(move || {
			std::fs::write(mnt.join("made.md"), "made here").unwrap();
			std::fs::write(mnt.join("notes.md"), "second").unwrap();
			assert_eq!(
				std::fs::read_to_string(mnt.join("notes.md")).unwrap(),
				"second",
				"a written file reads back at once"
			);
		})
		.await;
	}
	eventually(
		within,
		"a new file lands on the node",
		origin_holds(shared.join("made.md"), "made here"),
	)
	.await;
	eventually(
		within,
		"an overwrite lands on the node",
		origin_holds(shared.join("notes.md"), "second"),
	)
	.await;

	// An editor's save: write a temporary file, then rename it over the
	// original.
	{
		let mnt = mnt.clone();
		blocking(move || {
			std::fs::write(mnt.join("notes.md.tmp"), "third").unwrap();
			std::fs::rename(mnt.join("notes.md.tmp"), mnt.join("notes.md")).unwrap();
		})
		.await;
	}
	eventually(
		within,
		"a save through a temporary file replaces the original",
		{
			let shared = shared.clone();
			move || {
				std::fs::read_to_string(shared.join("notes.md"))
					.ok()
					.as_deref() == Some("third")
					&& !shared.join("notes.md.tmp").exists()
			}
		},
	)
	.await;

	// Every write is journaled, so the replace can be undone.
	let replaced = fs
		.landed()
		.into_iter()
		.rev()
		.find(|landed| landed.requested == "notes.md")
		.and_then(|landed| landed.undo)
		.expect("the replace has an undo id");
	let handle = harness
		.library
		.jobs()
		.dispatch(UndoJob::new(replaced, None))
		.await?;
	tokio::time::timeout(Duration::from_secs(30), handle.wait())
		.await
		.expect("the undo finishes in time")?;
	assert_eq!(
		std::fs::read_to_string(shared.join("notes.md"))?,
		"second",
		"undo restores the bytes the write replaced"
	);

	// chmod reaches the node, as git and build scripts need.
	{
		let mnt = mnt.clone();
		blocking(move || {
			use std::os::unix::fs::PermissionsExt;
			std::fs::set_permissions(mnt.join("notes.md"), std::fs::Permissions::from_mode(0o755))
				.unwrap();
		})
		.await;
	}
	eventually(within, "a chmod lands on the node", {
		let notes = shared.join("notes.md");
		move || {
			use std::os::unix::fs::PermissionsExt;
			std::fs::metadata(&notes).is_ok_and(|meta| meta.permissions().mode() & 0o777 == 0o755)
		}
	})
	.await;

	// Directories, moves and deletes.
	{
		let mnt = mnt.clone();
		blocking(move || {
			std::fs::create_dir(mnt.join("drafts")).unwrap();
			std::fs::rename(mnt.join("made.md"), mnt.join("drafts/made.md")).unwrap();
			assert_eq!(
				std::fs::read_to_string(mnt.join("drafts/made.md")).unwrap(),
				"made here"
			);
			assert_eq!(
				std::fs::remove_dir(mnt.join("drafts")).unwrap_err().kind(),
				std::io::ErrorKind::DirectoryNotEmpty,
				"rmdir keeps a directory that holds a file"
			);
			std::fs::remove_file(mnt.join("drafts/made.md")).unwrap();
			std::fs::remove_dir(mnt.join("drafts")).unwrap();
		})
		.await;
	}
	assert!(!shared.join("drafts").exists() && !shared.join("made.md").exists());

	// Protected files are refused, whichever call reaches them.
	{
		let mnt = mnt.clone();
		blocking(move || {
			assert_eq!(
				os_error(std::fs::File::create(mnt.join(".env.local"))),
				Some(EACCES),
				"a protected name cannot be created"
			);
			assert_eq!(
				os_error(std::fs::remove_file(mnt.join(".env"))),
				Some(EACCES),
				"a protected file cannot be deleted"
			);
		})
		.await;
	}
	#[cfg(all(target_os = "linux", feature = "fuse"))]
	if front == Front::Fuse {
		let mnt = mnt.clone();
		blocking(move || {
			use std::io::Write;
			let mut env = std::fs::File::create(mnt.join(".env")).unwrap();
			env.write_all(b"SECRET=2").unwrap();
			assert_eq!(
				os_error(env.sync_all()),
				Some(EACCES),
				"an overwrite of a protected file fails when it is sent"
			);
		})
		.await;
	}
	assert_eq!(std::fs::read_to_string(shared.join(".env"))?, "SECRET=1");
	assert!(!shared.join(".env.local").exists());

	// Bytes refused for good are dropped, and the drop is counted, so the NFS
	// server can change its write verifier and the client learns its
	// UNSTABLE writes did not survive.
	let lost = fs.staging_lost();
	let env = Path::new(".env");
	fs.open_write(env, false).await?;
	fs.write(env, 0, b"SECRET=3").await?;
	assert!(matches!(fs.flush(env).await, Err(MountError::Denied(_))));
	let _ = fs.release(env).await;
	assert_eq!(fs.staging_lost(), lost + 1, "the dropped bytes are counted");
	assert_eq!(std::fs::read_to_string(shared.join(".env"))?, "SECRET=1");

	// A create that finds the name taken on the node answers EEXIST and
	// writes nothing beside it.
	std::fs::write(shared.join("taken.md"), "origin")?;
	assert!(matches!(
		fs.create(Path::new("taken.md")).await,
		Err(MountError::Exists)
	));
	assert_eq!(std::fs::read_to_string(shared.join("taken.md"))?, "origin");
	assert!(!shared.join("taken (agent conflict 1).md").exists());

	// A write against bytes that changed on the node since it began keeps
	// both: the node's edit under the name, this one beside it.
	let notes = Path::new("notes.md");
	fs.open_write(notes, false).await?;
	fs.write(notes, 0, b"mount edit").await?;
	std::fs::write(shared.join("notes.md"), "origin edit")?;
	fs.flush(notes).await?;
	fs.release(notes).await?;
	let kept = fs.landed().pop().expect("the conflict copy landed");
	assert!(kept.conflict, "the stale write was kept as a conflict copy");
	assert_eq!(kept.path, "notes (agent conflict 1).md");
	assert_eq!(
		std::fs::read_to_string(shared.join("notes.md"))?,
		"origin edit"
	);
	assert_eq!(
		std::fs::read_to_string(shared.join("notes (agent conflict 1).md"))?,
		"mount edit"
	);

	mounted.unmount(&mnt).await?;
	fs.flush_all().await?;
	fs.close().await;
	Ok(())
}

/// A writable mount names the authority epoch it was made under on every
/// write. Once the space's authority moves on, the node refuses its next
/// write as fenced and nothing lands; from then on the mount refuses every
/// write itself and still reads. The frontends answer `EROFS`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mount_made_under_an_old_authority_epoch_cannot_write() -> anyhow::Result<()> {
	use sd_core::{
		domain::SpaceKind,
		ops::spaces::{store::advance_authority_epoch, SpaceCreateAction, SpaceCreateInput},
	};

	let _ = tracing_subscriber::fmt::try_init();
	let harness = IndexingHarnessBuilder::new("mount_client_epoch_fence")
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("shared/notes.md", "first").await?;
	tracked.track().await?;
	let context = harness.core.context.clone();
	let base = std::fs::canonicalize(harness.temp_path())?;
	let shared = base.join("tracked/shared");
	let space = SpaceCreateAction::from_input(SpaceCreateInput {
		name: Some("Shared".to_string()),
		kind: SpaceKind::Folder,
		path: Some(shared.clone()),
		content_indexing: None,
		protected: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), context.clone())
	.await?
	.space;
	let mut config = AppConfig::load_from(&context.data_dir)?;
	config.agent_mcp.mount_writes = true;
	config.save()?;

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(context.clone(), listener, Limits::default())?;
	let url = format!("http://{bound}");
	let grant = CreateGrantAction::from_input(CreateGrantInput {
		path: shared.clone(),
		caps: Some(GrantCap::ReadWrite),
		ttl_seconds: None,
		label: Some("fenced mount".to_string()),
		kind: None,
		token_format: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), context.clone())
	.await?;

	let fs = client::connect(&url, &grant.token, None, Some(base.join("cache"))).await?;
	assert!(fs.writable());
	let notes = Path::new("notes.md");
	fs.open_write(notes, false).await?;
	fs.write(notes, 0, b"second").await?;
	fs.flush(notes).await?;
	assert_eq!(std::fs::read_to_string(shared.join("notes.md"))?, "second");

	// Authority moves on while the file is open with unsent bytes.
	fs.write(notes, 0, b"stale!").await?;
	advance_authority_epoch(&context, &space)
		.await
		.map_err(anyhow::Error::msg)?;
	assert!(
		matches!(
			fs.flush(notes).await,
			Err(MountError::Fenced { current: 1 })
		),
		"a write under the old epoch is refused"
	);
	assert_eq!(std::fs::read_to_string(shared.join("notes.md"))?, "second");
	assert!(matches!(
		fs.create(Path::new("later.md")).await,
		Err(MountError::Fenced { current: 1 })
	));
	assert!(matches!(
		fs.make_dir(Path::new("later")).await,
		Err(MountError::Fenced { .. })
	));
	assert!(!shared.join("later.md").exists() && !shared.join("later").exists());
	assert!(matches!(
		fs.release(notes).await,
		Err(MountError::Fenced { .. })
	));

	// The unsent bytes are kept outside the mount, and the file reads as
	// the node has it.
	let kept = fs.fenced_writes();
	assert_eq!(kept.len(), 1, "{kept:?}");
	assert_eq!(kept[0].path, "notes.md");
	assert_eq!(kept[0].epoch, 1);
	assert!(!kept[0].kept_at.starts_with(&shared));
	assert_eq!(std::fs::read(&kept[0].kept_at)?, b"stale!");
	assert_eq!(fs.fenced(), Some(1));
	let opened = fs.open(notes).await?;
	assert_eq!(opened.read(0, 64).await?, b"second");

	fs.close().await;
	harness.shutdown().await?;
	Ok(())
}

/// A writable mount sets permission bits on the node, and keeps scratch
/// directories on this machine alone: nothing written there reaches the
/// node, a rename out of one is a cross-device rename, protected names stay
/// refused, and a directory the node already has cannot be scratch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mount_sets_modes_and_keeps_scratch_local() -> anyhow::Result<()> {
	use std::os::unix::fs::PermissionsExt;

	let _ = tracing_subscriber::fmt::try_init();
	let harness = IndexingHarnessBuilder::new("mount_client_modes_scratch")
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("shared/run.sh", "#!/bin/sh\n").await?;
	tracked.write_file("shared/docs/a.md", "a").await?;
	tracked.track().await?;
	let context = harness.core.context.clone();
	let base = std::fs::canonicalize(harness.temp_path())?;
	let shared = base.join("tracked/shared");
	std::fs::set_permissions(
		shared.join("run.sh"),
		std::fs::Permissions::from_mode(0o644),
	)?;
	let mut config = AppConfig::load_from(&context.data_dir)?;
	config.agent_mcp.mount_writes = true;
	config.save()?;

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(context.clone(), listener, Limits::default())?;
	let url = format!("http://{bound}");
	let grant = CreateGrantAction::from_input(CreateGrantInput {
		path: shared.clone(),
		caps: Some(GrantCap::ReadWrite),
		ttl_seconds: None,
		label: Some("modes and scratch".to_string()),
		kind: None,
		token_format: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), context.clone())
	.await?;
	let fs = client::connect(&url, &grant.token, None, Some(base.join("cache"))).await?;
	assert!(fs.writable());

	// Modes.
	let script = Path::new("run.sh");
	assert_eq!(fs.stat(script).await?.mode, Some(0o644));
	let attr = fs.set_mode(script, 0o755).await?;
	assert_eq!(attr.mode, Some(0o755));
	assert_eq!(
		std::fs::metadata(shared.join("run.sh"))?
			.permissions()
			.mode() & 0o777,
		0o755
	);
	assert_eq!(
		std::fs::read_to_string(shared.join("run.sh"))?,
		"#!/bin/sh\n"
	);

	// Scratch.
	assert!(matches!(
		fs.set_scratch(&["docs".into()]).await,
		Err(MountError::Denied(_))
	));
	fs.set_scratch(&["target".into()]).await?;
	let listed = fs.list(Path::new("")).await?;
	assert!(listed.iter().any(|entry| entry.name == "target"));
	fs.make_dir(Path::new("target/debug")).await?;
	let object = Path::new("target/debug/main.o");
	fs.create(object).await?;
	fs.open_write(object, false).await?;
	fs.write(object, 0, b"object code").await?;
	fs.flush(object).await?;
	fs.release(object).await?;
	assert_eq!(fs.stat(object).await?.size, 11);
	assert_eq!(fs.open(object).await?.read(0, 64).await?, b"object code");
	assert!(
		!shared.join("target").exists(),
		"scratch never reaches the node"
	);
	fs.rename(object, Path::new("target/main.o")).await?;
	assert!(matches!(
		fs.rename(Path::new("target/main.o"), Path::new("main.o"))
			.await,
		Err(MountError::CrossDevice)
	));
	assert!(matches!(
		fs.create(Path::new("target/.env")).await,
		Err(MountError::Denied(_))
	));
	fs.remove(Path::new("target/main.o")).await?;
	fs.remove(Path::new("target/debug")).await?;
	assert!(fs.list(Path::new("target")).await?.is_empty());
	assert!(!shared.join("target").exists());

	// A handle open on a scratch file keeps writing to it after the cutover.
	let held = Path::new("target/result.txt");
	fs.create(held).await?;
	fs.open_write(held, false).await?;

	// Once the node has the path, it is tracked: the node's files show and
	// nothing is hidden behind the local directory.
	std::fs::create_dir_all(shared.join("target"))?;
	std::fs::write(shared.join("target/result.txt"), "node")?;
	assert!(fs.stat(Path::new("target")).await?.is_dir());
	assert_eq!(fs.stat(Path::new("target/result.txt")).await?.size, 4);
	let listed = fs.list(Path::new("target")).await?;
	assert!(listed.iter().any(|entry| entry.name == "result.txt"));
	assert!(
		matches!(fs.open_write(held, false).await, Err(MountError::Stale(_))),
		"the node's file cannot be opened while the scratch handle is open"
	);
	fs.write(held, 0, b"local output").await?;
	fs.flush(held).await?;
	fs.release(held).await?;
	assert_eq!(
		std::fs::read_to_string(shared.join("target/result.txt"))?,
		"node"
	);
	fs.open_write(held, false).await?;
	fs.release(held).await?;

	fs.close().await;
	harness.shutdown().await?;
	Ok(())
}

/// A connected writable client over a granted folder, with
/// `agent_mcp.mount_writes` on.
#[cfg(feature = "nfs")]
async fn writable_client(
	harness: &IndexingHarness,
	shared: &Path,
	label: &str,
) -> anyhow::Result<Arc<RemoteFs>> {
	let context = harness.core.context.clone();
	let mut config = AppConfig::load_from(&context.data_dir)?;
	config.agent_mcp.mount_writes = true;
	config.save()?;
	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(context.clone(), listener, Limits::default())?;
	let grant = CreateGrantAction::from_input(CreateGrantInput {
		path: shared.to_path_buf(),
		caps: Some(GrantCap::ReadWrite),
		ttl_seconds: None,
		label: Some(label.to_string()),
		kind: None,
		token_format: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), context.clone())
	.await?;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let fs = client::connect(
		&format!("http://{bound}"),
		&grant.token,
		None,
		Some(base.join("cache")),
	)
	.await?;
	assert!(fs.writable());
	Ok(fs)
}

/// Finder's `.DS_Store` and the `._` files the macOS NFS client keeps
/// extended attributes in stay on this machine: they read, write, list,
/// rename and delete like files, and none of them reaches the node. A
/// litter name the node already has is the node's.
#[cfg(feature = "nfs")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn finder_litter_stays_local_over_nfs() -> anyhow::Result<()> {
	let _ = tracing_subscriber::fmt::try_init();
	if let Some(reason) = Front::Nfs.skip_reason() {
		warn!("Skipping: {reason}");
		return Ok(());
	}
	let harness = IndexingHarnessBuilder::new("mount_client_finder_litter")
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("shared/notes.md", "notes").await?;
	tracked
		.write_file("shared/kept/.DS_Store", "node view")
		.await?;
	tracked.track().await?;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let shared = base.join("tracked/shared");
	let fs = writable_client(&harness, &shared, "finder litter").await?;
	let mnt = base.join("mnt");
	std::fs::create_dir(&mnt)?;
	let mnt = std::fs::canonicalize(&mnt)?;
	let mounted = Front::Nfs.mount(fs.clone(), &mnt).await?;

	{
		let mnt = mnt.clone();
		blocking(move || {
			std::fs::write(mnt.join(".DS_Store"), "view state").unwrap();
			std::fs::write(mnt.join("._notes.md"), "attributes").unwrap();
			std::fs::create_dir(mnt.join("drafts")).unwrap();
			std::fs::write(mnt.join("drafts/.DS_Store"), "drafts view").unwrap();
			assert_eq!(
				std::fs::read_to_string(mnt.join(".DS_Store")).unwrap(),
				"view state"
			);
			let listed = names(&mnt);
			assert!(listed.contains(&".DS_Store".to_string()), "{listed:?}");
			assert!(listed.contains(&"._notes.md".to_string()), "{listed:?}");
			// macOS refuses to rename a `._` file on its own and moves it with
			// its file instead; elsewhere a program renames it directly.
			#[cfg(target_os = "macos")]
			std::fs::rename(mnt.join("notes.md"), mnt.join("renamed.md")).unwrap();
			#[cfg(not(target_os = "macos"))]
			{
				std::fs::rename(mnt.join("._notes.md"), mnt.join("._renamed.md")).unwrap();
				assert_eq!(
					std::fs::rename(mnt.join("._renamed.md"), mnt.join("other.md"))
						.unwrap_err()
						.raw_os_error(),
					Some(libc::EXDEV),
					"litter cannot become a tracked file by rename"
				);
			}
			assert_eq!(
				std::fs::read_to_string(mnt.join("._renamed.md")).unwrap(),
				"attributes"
			);
			std::fs::rename(mnt.join("drafts"), mnt.join("final")).unwrap();
			assert_eq!(
				std::fs::read_to_string(mnt.join("final/.DS_Store")).unwrap(),
				"drafts view",
				"litter follows its directory"
			);
			assert_eq!(
				std::fs::read_to_string(mnt.join("kept/.DS_Store")).unwrap(),
				"node view",
				"a litter name the node has is the node's"
			);
		})
		.await;
	}
	// Past the quiet period, so anything staged would have been sent.
	tokio::time::sleep(Duration::from_secs(4)).await;
	for litter in [".DS_Store", "._notes.md", "._renamed.md", "final/.DS_Store"] {
		assert!(!shared.join(litter).exists(), "{litter} reached the node");
	}
	assert!(shared.join("final").is_dir());
	#[cfg(target_os = "macos")]
	let notes = "renamed.md";
	#[cfg(not(target_os = "macos"))]
	let notes = "notes.md";
	eventually(
		Duration::from_secs(10),
		"the tracked file is where the mount put it",
		origin_holds(shared.join(notes), "notes"),
	)
	.await;

	{
		let mnt = mnt.clone();
		blocking(move || {
			std::fs::remove_file(mnt.join("._renamed.md")).unwrap();
			std::fs::remove_file(mnt.join("final/.DS_Store")).unwrap();
			std::fs::remove_dir(mnt.join("final")).unwrap();
			assert!(!names(&mnt).contains(&"._renamed.md".to_string()));
		})
		.await;
	}
	assert!(!shared.join("final").exists());

	mounted.unmount(&mnt).await?;
	fs.flush_all().await?;
	fs.close().await;
	harness.shutdown().await?;
	Ok(())
}

/// Run `program` in `dir` and return its status and output, failing the
/// test if it runs past a minute: a tool that hangs on the mount is a bug.
#[cfg(feature = "nfs")]
async fn run_in(
	dir: &Path,
	program: &str,
	args: &[&str],
	env: &[(&str, &str)],
) -> std::process::Output {
	let mut command = tokio::process::Command::new(program);
	command.args(args).current_dir(dir).kill_on_drop(true);
	for (key, value) in env {
		command.env(key, value);
	}
	tokio::time::timeout(Duration::from_secs(60), command.output())
		.await
		.unwrap_or_else(|_| panic!("{program} {args:?} hung on the mount"))
		.unwrap_or_else(|err| panic!("{program} could not start: {err}"))
}

#[cfg(feature = "nfs")]
fn has_tool(program: &str) -> bool {
	std::process::Command::new(program)
		.arg("--version")
		.output()
		.is_ok_and(|out| out.status.success())
}

/// git and cargo inside a writable NFS mount, as agents run them. git reads
/// work, and `.git` is protected, so a git write is refused at its first
/// write and changes nothing on the node. cargo builds with its target
/// directory in scratch, which never reaches the node, and the Cargo.lock it
/// writes lands as a tracked write.
#[cfg(feature = "nfs")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn git_and_cargo_work_in_a_writable_nfs_mount() -> anyhow::Result<()> {
	let _ = tracing_subscriber::fmt::try_init();
	if let Some(reason) = Front::Nfs.skip_reason() {
		warn!("Skipping: {reason}");
		return Ok(());
	}
	let required = std::env::var_os("SD_REQUIRE_NFS").is_some();
	for tool in ["git", "cargo"] {
		if !has_tool(tool) {
			assert!(!required, "{tool} is not installed");
			warn!("Skipping: {tool} is not installed");
			return Ok(());
		}
	}
	let harness = IndexingHarnessBuilder::new("mount_client_git_cargo")
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked
		.write_file(
			"repo/Cargo.toml",
			"[package]\nname = \"mounted\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
		)
		.await?;
	tracked
		.write_file(
			"repo/src/main.rs",
			"fn main() {\n\tprintln!(\"built in a mount\");\n}\n",
		)
		.await?;
	tracked.write_file("repo/.gitignore", "/target\n").await?;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let repo = base.join("tracked/repo");
	let git_env = [
		("GIT_AUTHOR_NAME", "Mount Test"),
		("GIT_AUTHOR_EMAIL", "mount@test.invalid"),
		("GIT_COMMITTER_NAME", "Mount Test"),
		("GIT_COMMITTER_EMAIL", "mount@test.invalid"),
		("GIT_CONFIG_NOSYSTEM", "1"),
		("GIT_CONFIG_GLOBAL", "/dev/null"),
	];
	for args in [
		&["init", "-q", "-b", "main"][..],
		&["add", "."],
		&["commit", "-q", "-m", "first"],
	] {
		let out = run_in(&repo, "git", args, &git_env).await;
		assert!(out.status.success(), "git {args:?}: {out:?}");
	}
	tracked.track().await?;
	let fs = writable_client(&harness, &repo, "git and cargo").await?;
	fs.set_scratch(&["target".into()]).await?;
	let mnt = base.join("mnt");
	std::fs::create_dir(&mnt)?;
	let mnt = std::fs::canonicalize(&mnt)?;
	let mounted = Front::Nfs.mount(fs.clone(), &mnt).await?;
	let head = std::fs::read(repo.join(".git/HEAD"))?;
	let index = std::fs::read(repo.join(".git/index"))?;

	// Reads work without taking git's optional index lock.
	let mut read_env = git_env.to_vec();
	read_env.push(("GIT_OPTIONAL_LOCKS", "0"));
	let out = run_in(&mnt, "git", &["status", "--porcelain"], &read_env).await;
	assert!(out.status.success(), "git status: {out:?}");
	assert!(out.stdout.is_empty(), "a clean tree: {out:?}");
	for args in [
		&["log", "--oneline"][..],
		&["ls-files"],
		&["diff", "--exit-code"],
		&["blame", "src/main.rs"],
	] {
		let out = run_in(&mnt, "git", args, &read_env).await;
		assert!(out.status.success(), "git {args:?}: {out:?}");
	}
	// Plain status tries to refresh the index; it finishes either way.
	run_in(&mnt, "git", &["status"], &git_env).await;

	// An edit through the mount shows in git's view.
	{
		let mnt = mnt.clone();
		blocking(move || {
			std::fs::write(
				mnt.join("src/main.rs"),
				"fn main() {\n\tprintln!(\"edited in a mount\");\n}\n",
			)
			.unwrap();
		})
		.await;
	}
	let out = run_in(&mnt, "git", &["status", "--porcelain"], &read_env).await;
	assert_eq!(
		String::from_utf8_lossy(&out.stdout).trim(),
		"M src/main.rs",
		"{out:?}"
	);

	// git writes are refused at `.git` and change nothing there.
	for args in [
		&["add", "src/main.rs"][..],
		&["commit", "-q", "-am", "second"],
	] {
		let out = run_in(&mnt, "git", args, &git_env).await;
		assert!(!out.status.success(), "git {args:?} wrote to .git: {out:?}");
	}
	assert_eq!(std::fs::read(repo.join(".git/HEAD"))?, head);
	assert_eq!(std::fs::read(repo.join(".git/index"))?, index);
	assert!(!repo.join(".git/index.lock").exists());

	// cargo builds into scratch; its Cargo.lock is a tracked write.
	let target = mnt.join("target");
	let target = target.to_str().unwrap();
	let out = run_in(
		&mnt,
		"cargo",
		&["build", "--offline", "--quiet"],
		&[("CARGO_TARGET_DIR", target)],
	)
	.await;
	assert!(out.status.success(), "cargo build: {out:?}");
	let built = mnt.join("target/debug/mounted");
	let out = run_in(&mnt, built.to_str().unwrap(), &[], &[]).await;
	assert_eq!(String::from_utf8_lossy(&out.stdout), "edited in a mount\n");
	eventually(Duration::from_secs(10), "Cargo.lock lands on the node", {
		let lock = repo.join("Cargo.lock");
		move || std::fs::read_to_string(&lock).is_ok_and(|lock| lock.contains("mounted"))
	})
	.await;
	eventually(
		Duration::from_secs(10),
		"the edit lands on the node",
		origin_holds(
			repo.join("src/main.rs"),
			"fn main() {\n\tprintln!(\"edited in a mount\");\n}\n",
		),
	)
	.await;
	assert!(
		!repo.join("target").exists(),
		"scratch never reaches the node"
	);

	mounted.unmount(&mnt).await?;
	fs.flush_all().await?;
	fs.close().await;
	harness.shutdown().await?;
	Ok(())
}

/// A writable FUSE mount and the folder on the node behind it.
#[cfg(all(target_os = "linux", feature = "fuse"))]
struct FuseWrites {
	harness: IndexingHarness,
	fs: Arc<RemoteFs>,
	mounted: Mounted,
	shared: std::path::PathBuf,
	mnt: std::path::PathBuf,
}

#[cfg(all(target_os = "linux", feature = "fuse"))]
impl FuseWrites {
	/// Track `shared` after `prepare` fills it, lend it read-write and mount
	/// it over FUSE with `scratch` kept local. None when FUSE is missing.
	async fn mount(
		name: &str,
		scratch: &[&str],
		prepare: impl FnOnce(&Path),
	) -> anyhow::Result<Option<Self>> {
		let _ = tracing_subscriber::fmt::try_init();
		if let Some(reason) = Front::Fuse.skip_reason() {
			warn!("Skipping: {reason}");
			return Ok(None);
		}
		let harness = IndexingHarnessBuilder::new(name).build().await?;
		let tracked = harness.create_test_dir("tracked").await?;
		tracked.write_file("shared/notes.md", "first").await?;
		let base = std::fs::canonicalize(harness.temp_path())?;
		let shared = base.join("tracked/shared");
		prepare(&shared);
		tracked.track().await?;
		let context = harness.core.context.clone();
		let mut config = AppConfig::load_from(&context.data_dir)?;
		config.agent_mcp.mount_writes = true;
		config.save()?;

		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
		let bound = agent_mcp::serve(context.clone(), listener, Limits::default())?;
		let grant = CreateGrantAction::from_input(CreateGrantInput {
			path: shared.clone(),
			caps: Some(GrantCap::ReadWrite),
			ttl_seconds: None,
			label: Some(name.to_string()),
			kind: None,
			token_format: None,
		})
		.map_err(anyhow::Error::msg)?
		.execute(harness.library.clone(), context.clone())
		.await?;
		let fs = client::connect(
			&format!("http://{bound}"),
			&grant.token,
			None,
			Some(base.join("cache")),
		)
		.await?;
		assert!(fs.writable());
		let scratch: Vec<std::path::PathBuf> = scratch.iter().map(Into::into).collect();
		fs.set_scratch(&scratch).await?;
		let mnt = base.join("mnt");
		std::fs::create_dir(&mnt)?;
		let mnt = std::fs::canonicalize(&mnt)?;
		let mounted = Front::Fuse.mount(fs.clone(), &mnt).await?;
		Ok(Some(Self {
			harness,
			fs,
			mounted,
			shared,
			mnt,
		}))
	}

	async fn finish(self) -> anyhow::Result<()> {
		self.mounted.unmount(&self.mnt).await?;
		self.fs.flush_all().await?;
		self.fs.close().await;
		self.harness.shutdown().await?;
		Ok(())
	}
}

#[cfg(all(target_os = "linux", feature = "fuse"))]
fn c_path(path: &Path) -> std::ffi::CString {
	use std::os::unix::ffi::OsStrExt;
	std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap()
}

#[cfg(all(target_os = "linux", feature = "fuse"))]
fn rename2(from: &Path, to: &Path, flags: libc::c_uint) -> std::io::Result<()> {
	let (from, to) = (c_path(from), c_path(to));
	let done = unsafe {
		libc::renameat2(
			libc::AT_FDCWD,
			from.as_ptr(),
			libc::AT_FDCWD,
			to.as_ptr(),
			flags,
		)
	};
	if done == 0 {
		Ok(())
	} else {
		Err(std::io::Error::last_os_error())
	}
}

#[cfg(all(target_os = "linux", feature = "fuse"))]
fn mode_of(path: &Path) -> u32 {
	use std::os::unix::fs::PermissionsExt;
	std::fs::metadata(path)
		.unwrap_or_else(|err| panic!("stat {}: {err}", path.display()))
		.permissions()
		.mode()
		& 0o777
}

/// The calls programs make beyond open, write and close: renameat2 with
/// RENAME_NOREPLACE, mknod, modes given at creation, fallocate, a copy the
/// kernel would hand to copy_file_range, and writes larger than one request.
#[cfg(all(target_os = "linux", feature = "fuse"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fuse_mount_takes_the_calls_tools_make() -> anyhow::Result<()> {
	const EEXIST: i32 = 17;
	const EINVAL: i32 = 22;
	const EPERM: i32 = 1;
	const EOPNOTSUPP: i32 = 95;
	let Some(mount) = FuseWrites::mount("fuse_calls", &[], |_| {}).await? else {
		return Ok(());
	};
	let (mnt, shared) = (mount.mnt.clone(), mount.shared.clone());
	let within = Duration::from_secs(10);

	blocking(move || {
		use std::io::Write;
		use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

		std::fs::write(mnt.join("a.md"), "a").unwrap();
		std::fs::write(mnt.join("b.md"), "b").unwrap();
		assert_eq!(
			os_error(rename2(
				&mnt.join("a.md"),
				&mnt.join("b.md"),
				libc::RENAME_NOREPLACE
			)),
			Some(EEXIST),
			"RENAME_NOREPLACE keeps a name that is taken"
		);
		assert_eq!(std::fs::read_to_string(mnt.join("a.md")).unwrap(), "a");
		assert_eq!(std::fs::read_to_string(mnt.join("b.md")).unwrap(), "b");
		rename2(&mnt.join("a.md"), &mnt.join("c.md"), libc::RENAME_NOREPLACE)
			.expect("RENAME_NOREPLACE moves onto a free name");
		assert_eq!(std::fs::read_to_string(mnt.join("c.md")).unwrap(), "a");
		assert_eq!(
			os_error(rename2(
				&mnt.join("b.md"),
				&mnt.join("c.md"),
				libc::RENAME_EXCHANGE
			)),
			Some(EINVAL),
			"exchanging two names is refused"
		);

		let mut script = std::fs::OpenOptions::new()
			.write(true)
			.create_new(true)
			.mode(0o755)
			.open(mnt.join("run.sh"))
			.unwrap();
		script.write_all(b"#!/bin/sh\necho ok\n").unwrap();
		drop(script);
		assert_eq!(mode_of(&mnt.join("run.sh")), 0o755);
		std::fs::DirBuilder::new()
			.mode(0o700)
			.create(mnt.join("private"))
			.unwrap();
		assert_eq!(mode_of(&mnt.join("private")), 0o700);

		let node = c_path(&mnt.join("made-by-mknod"));
		assert_eq!(
			unsafe { libc::mknod(node.as_ptr(), libc::S_IFREG | 0o600, 0) },
			0,
			"mknod makes a regular file: {}",
			std::io::Error::last_os_error()
		);
		assert_eq!(mode_of(&mnt.join("made-by-mknod")), 0o600);
		let fifo = c_path(&mnt.join("pipe"));
		assert_eq!(
			unsafe { libc::mknod(fifo.as_ptr(), libc::S_IFIFO | 0o600, 0) },
			-1
		);
		assert_eq!(
			std::io::Error::last_os_error().raw_os_error(),
			Some(EPERM),
			"a FIFO has nothing on the node to land on"
		);
		assert!(!mnt.join("pipe").exists());

		let file = std::fs::File::create(mnt.join("sized.bin")).unwrap();
		{
			use std::os::fd::AsRawFd;
			let fd = file.as_raw_fd();
			assert_eq!(unsafe { libc::fallocate(fd, 0, 0, 4096) }, 0);
			assert_eq!(file.metadata().unwrap().len(), 4096);
			assert_eq!(
				unsafe { libc::fallocate(fd, libc::FALLOC_FL_KEEP_SIZE, 0, 8192) },
				0
			);
			assert_eq!(file.metadata().unwrap().len(), 4096);
			assert_eq!(
				unsafe {
					libc::fallocate(
						fd,
						libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE,
						0,
						4096,
					)
				},
				-1
			);
			assert_eq!(
				std::io::Error::last_os_error().raw_os_error(),
				Some(EOPNOTSUPP)
			);
		}
		drop(file);

		let big: Vec<u8> = (0..3 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
		std::fs::write(mnt.join("big.bin"), &big).unwrap();
		std::fs::copy(mnt.join("big.bin"), mnt.join("copy.bin")).unwrap();
		assert_eq!(std::fs::read(mnt.join("copy.bin")).unwrap(), big);
	})
	.await;

	eventually(within, "every file lands on the node", {
		let shared = shared.clone();
		move || {
			[
				"c.md",
				"b.md",
				"run.sh",
				"made-by-mknod",
				"sized.bin",
				"copy.bin",
			]
			.iter()
			.all(|name| shared.join(name).exists())
				&& std::fs::metadata(shared.join("copy.bin"))
					.is_ok_and(|meta| meta.len() == 3 * 1024 * 1024)
		}
	})
	.await;
	assert!(!shared.join("a.md").exists());
	assert_eq!(std::fs::read_to_string(shared.join("b.md"))?, "b");
	assert_eq!(std::fs::read_to_string(shared.join("c.md"))?, "a");
	assert_eq!(mode_of(&shared.join("run.sh")), 0o755);
	assert_eq!(
		std::fs::read_to_string(shared.join("run.sh"))?,
		"#!/bin/sh\necho ok\n"
	);
	assert_eq!(mode_of(&shared.join("private")), 0o700);
	assert_eq!(mode_of(&shared.join("made-by-mknod")), 0o600);
	assert_eq!(std::fs::read(shared.join("sized.bin"))?, vec![0u8; 4096]);
	assert_eq!(
		std::fs::read(shared.join("copy.bin"))?,
		std::fs::read(shared.join("big.bin"))?
	);

	// A no-replace rename refuses a name the node gained after the mount saw
	// it free: nothing moves and nothing lands beside it.
	let fs = mount.fs.clone();
	assert!(matches!(
		fs.stat(Path::new("racy.md")).await,
		Err(MountError::NotFound)
	));
	std::fs::write(shared.join("racy.md"), "origin")?;
	std::fs::write(shared.join("mover.md"), "mover")?;
	assert!(matches!(
		fs.rename_noreplace(Path::new("mover.md"), Path::new("racy.md"))
			.await,
		Err(MountError::Exists)
	));
	assert_eq!(std::fs::read_to_string(shared.join("mover.md"))?, "mover");
	assert!(!shared.join("racy (agent conflict 1).md").exists());
	assert_eq!(std::fs::read_to_string(shared.join("racy.md"))?, "origin");

	mount.finish().await
}

#[cfg(all(target_os = "linux", feature = "fuse"))]
fn run(dir: &Path, program: &str, args: &[&str]) -> std::process::Output {
	let mut command = std::process::Command::new(program);
	command
		.args(args)
		.current_dir(dir)
		.env("GIT_CONFIG_NOSYSTEM", "1")
		.env("GIT_AUTHOR_NAME", "test")
		.env("GIT_AUTHOR_EMAIL", "test@example.com")
		.env("GIT_COMMITTER_NAME", "test")
		.env("GIT_COMMITTER_EMAIL", "test@example.com")
		.env_remove("CARGO_TARGET_DIR")
		.env_remove("CARGO_BUILD_TARGET_DIR")
		.env_remove("RUSTC_WRAPPER")
		.env_remove("CARGO_BUILD_RUSTC_WRAPPER");
	command
		.output()
		.unwrap_or_else(|err| panic!("run {program}: {err}"))
}

#[cfg(all(target_os = "linux", feature = "fuse"))]
fn succeeds(dir: &Path, program: &str, args: &[&str]) -> String {
	let out = run(dir, program, args);
	assert!(
		out.status.success(),
		"{program} {args:?} failed: {}",
		String::from_utf8_lossy(&out.stderr)
	);
	String::from_utf8_lossy(&out.stdout).into_owned()
}

/// git reads a checked-out repository inside the mount and sees edits made
/// through it, while its own writes under the protected .git are refused.
/// cargo builds a crate in the mount with its target directory kept as
/// scratch, so object files never reach the node and only Cargo.lock does.
#[cfg(all(target_os = "linux", feature = "fuse"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn git_and_cargo_work_inside_a_fuse_mount() -> anyhow::Result<()> {
	let has = |program: &str| {
		std::process::Command::new(program)
			.arg("--version")
			.output()
			.is_ok_and(|out| out.status.success())
	};
	if !has("git") || !has("cargo") {
		warn!("Skipping: git and cargo are both needed");
		return Ok(());
	}
	let Some(mount) = FuseWrites::mount("fuse_git_cargo", &["target"], |shared| {
		std::fs::write(
			shared.join("Cargo.toml"),
			"[package]\nname = \"hello\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
		)
		.unwrap();
		std::fs::create_dir_all(shared.join("src")).unwrap();
		std::fs::write(
			shared.join("src/main.rs"),
			"fn main() {\n\tprintln!(\"hello from the mount\");\n}\n",
		)
		.unwrap();
		std::fs::write(shared.join(".gitignore"), "/target\n").unwrap();
		succeeds(shared, "git", &["init", "-q", "-b", "main"]);
		succeeds(shared, "git", &["add", "."]);
		succeeds(shared, "git", &["commit", "-q", "-m", "first"]);
	})
	.await?
	else {
		return Ok(());
	};
	let (mnt, shared) = (mount.mnt.clone(), mount.shared.clone());
	let head = succeeds(&shared, "git", &["rev-parse", "HEAD"]);

	let git_ok = {
		let mnt = mnt.clone();
		let head = head.clone();
		blocking(move || {
			let status = succeeds(
				&mnt,
				"git",
				&["--no-optional-locks", "status", "--porcelain"],
			);
			assert_eq!(status, "", "the checkout is clean through the mount");
			let files = succeeds(&mnt, "git", &["ls-files"]);
			assert_eq!(
				files.lines().collect::<Vec<_>>(),
				vec![".gitignore", "Cargo.toml", "notes.md", "src/main.rs"]
			);
			assert_eq!(succeeds(&mnt, "git", &["rev-parse", "HEAD"]), head);
			assert!(succeeds(&mnt, "git", &["log", "--oneline"]).contains("first"));

			std::fs::write(mnt.join("notes.md"), "edited through the mount").unwrap();
			let diff = succeeds(&mnt, "git", &["--no-optional-locks", "diff"]);
			assert!(diff.contains("+edited through the mount"), "{diff}");
			// Plain status may try to refresh the index; that write is refused
			// and git still answers.
			let status = run(&mnt, "git", &["status", "--porcelain"]);
			assert!(
				String::from_utf8_lossy(&status.stdout).contains(" M notes.md"),
				"{}",
				String::from_utf8_lossy(&status.stderr)
			);

			let add = run(&mnt, "git", &["add", "notes.md"]);
			assert!(!add.status.success(), "git add writes under .git");
		})
	};
	git_ok.await;
	assert_eq!(
		succeeds(&shared, "git", &["status", "--porcelain"]),
		" M notes.md\n",
		"the node's index is untouched"
	);
	assert_eq!(succeeds(&shared, "git", &["rev-parse", "HEAD"]), head);

	{
		let mnt = mnt.clone();
		blocking(move || {
			succeeds(&mnt, "cargo", &["build", "--offline", "--quiet"]);
			let out = succeeds(&mnt.join("target/debug"), "./hello", &[]);
			assert_eq!(out, "hello from the mount\n");
			std::fs::write(
				mnt.join("src/main.rs"),
				"fn main() {\n\tprintln!(\"rebuilt\");\n}\n",
			)
			.unwrap();
			succeeds(&mnt, "cargo", &["build", "--offline", "--quiet"]);
			let out = succeeds(&mnt.join("target/debug"), "./hello", &[]);
			assert_eq!(out, "rebuilt\n");
		})
		.await;
	}
	eventually(
		Duration::from_secs(10),
		"Cargo.lock and the edited source land on the node",
		{
			let shared = shared.clone();
			move || {
				shared.join("Cargo.lock").exists()
					&& std::fs::read_to_string(shared.join("src/main.rs"))
						.is_ok_and(|src| src.contains("rebuilt"))
			}
		},
	)
	.await;
	assert!(
		!shared.join("target").exists(),
		"build output stays in scratch"
	);

	mount.finish().await
}
