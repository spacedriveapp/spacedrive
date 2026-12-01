//! # Thin mount client
//!
//! `service::mounts::client` mounts one granted folder from a Spacedrive node
//! without a library, pairing or a running daemon on this machine: it needs a
//! URL and a grant token, and nothing else. `sd mount <url> --token-file
//! <path> <dir>` is its command line face.
//!
//! [`RemoteFs`] serves the frontends' [`MountFs`] interface from a
//! [`Transport`], the only part that knows how to reach the node. Bytes go
//! through the same L1/L2 block cache the daemon uses for peer reads, so a
//! file is fetched once in 1 MiB blocks and read ahead when it is read in
//! order. Block keys include each file's size and modified time, so a file
//! that changes on the node is fetched again rather than served stale.
//!
//! Attributes learned from a listing are kept for a short validity period so
//! a long listing costs one round trip instead of one per name. Transports
//! that carry a change feed invalidate cached attributes and kernel caches
//! as soon as the node reports a change.
//!
//! ## Example
//! ```rust,no_run
//! # async fn demo() -> anyhow::Result<()> {
//! use sd_core::service::mounts::client;
//!
//! let fs = client::connect("http://127.0.0.1:7765", "sdg_...", None).await?;
//! let entries = sd_core::service::mounts::vfs::MountFs::list(&*fs, std::path::Path::new("")).await?;
//! # Ok(())
//! # }
//! ```

pub mod endpoint;
pub mod mcp;
mod scratch;
mod write;

pub use write::FencedWrite;

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use tokio::sync::{broadcast, watch};
use tracing::{info, warn};
use uuid::Uuid;

use crate::infra::source_dirs::SourceDirs;
use crate::service::mounts::cache::{BlockCache, CachedProvider};
use crate::service::mounts::provider::{
	ByteError, ByteProvider, ByteStat, ByteTarget, ProviderClass,
};
use crate::service::mounts::vfs::{DirEntry, MountError, MountFs, NodeAttr, NodeKind, OpenedFile};

/// How long the kernel and this client trust an answer from the node when
/// no change feed says otherwise.
const VALID_FOR: Duration = Duration::from_secs(1);

/// How long an answer is trusted when the node pushes changes: the feed
/// invalidates sooner, and this bounds staleness if an event is missed.
const VALID_FOR_WITH_FEED: Duration = Duration::from_secs(10);

/// How often an idle mount asks the node whether its grant still holds.
const GRANT_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// What every transport answers with when the node refuses the token, so
/// the client can tell a grant that ended from any other refusal.
pub const TOKEN_REFUSED: &str = "invalid, expired or revoked grant token";

/// Default ceiling for the client's block cache on disk.
pub const DEFAULT_CACHE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// One path as the node reports it.
#[derive(Debug, Clone)]
pub struct RemoteNode {
	/// `None` for what a mount does not show: symlinks, devices, sockets.
	pub kind: Option<NodeKind>,
	pub size: u64,
	pub modified: Option<SystemTime>,
	pub created: Option<SystemTime>,
	pub accessed: Option<SystemTime>,
	/// The node's version stamp for a file, sent back with every read so
	/// blocks from two versions are never stitched into one.
	pub etag: Option<String>,
	/// Permission bits, when the node reports them.
	pub mode: Option<u32>,
}

/// What a whole-file write may do with the name it is sent to.
#[derive(Debug, Clone, Copy)]
pub enum WriteMode<'a> {
	/// Replace a file that still has this content hash, and be refused as
	/// stale otherwise.
	Replace(&'a str),
	/// Create the file. A taken name keeps what is there and the file lands
	/// beside it under a conflict name.
	Create,
	/// Create the file only while the name is free, and be refused with
	/// [`MountError::Exists`] otherwise, writing nothing.
	CreateNew,
}

/// What one write left on the node, as its journal recorded it.
#[derive(Debug, Clone)]
pub struct Landed {
	/// The path the write asked for, relative to the granted folder.
	pub requested: String,
	/// Where the result is. It differs from `requested` when a create
	/// found the name taken and the node kept both.
	pub path: String,
	pub content_hash: Option<String>,
	/// Whether the result took a conflict name.
	pub conflict: bool,
	/// Pass to `files.undo` as `job` to reverse the write. `None` when
	/// the write changed nothing.
	pub undo: Option<Uuid>,
}

/// What a transport's change feed reports, with paths relative to the
/// granted folder.
#[derive(Debug, Clone)]
pub enum Change {
	/// This path's attributes, bytes and its parent's listing are stale.
	Path(PathBuf),
	/// As `Path`, for everything beneath it too: a move or a delete.
	Subtree(PathBuf),
	/// The node cannot say what changed; everything is stale.
	Reset,
	/// The grant was revoked or expired.
	End,
}

/// How a client reaches the node that holds the granted folder. Paths are
/// relative to the grant's folder, `/`-separated, and `""` names the folder.
#[async_trait]
pub trait Transport: Send + Sync + 'static {
	async fn stat(&self, path: &str) -> Result<RemoteNode, MountError>;

	/// Every child of the directory at `path`, with its attributes.
	async fn list(&self, path: &str) -> Result<Vec<(String, RemoteNode)>, MountError>;

	/// Up to `len` bytes from `offset`; fewer only at the end of the file or
	/// when the transport caps one request.
	/// `etag`, when the node gave one, is the version the bytes must come
	/// from; a read of another version fails rather than mixing the two.
	async fn read(
		&self,
		path: &str,
		offset: u64,
		len: u64,
		etag: Option<&str>,
	) -> Result<Bytes, MountError>;

	/// Largest read one request answers.
	fn max_read(&self) -> u64;

	/// What the node reports as changed, when the transport carries a feed.
	fn changes(&self) -> Option<broadcast::Receiver<Change>> {
		None
	}

	/// Release what the node holds for this client, such as a session.
	async fn close(&self) {}

	/// Whether the node takes writes from this client. The calls below
	/// answer [`MountError::ReadOnly`] when it does not.
	fn writable(&self) -> bool {
		false
	}

	/// The node's content hash of `path` now, the precondition a write
	/// names. `None` when nothing is there.
	async fn content_hash(&self, _path: &str) -> Result<Option<String>, MountError> {
		Err(MountError::ReadOnly)
	}

	/// Write the whole file, as `mode` says.
	async fn write_file(
		&self,
		_path: &str,
		_bytes: Bytes,
		_mode: WriteMode<'_>,
	) -> Result<Landed, MountError> {
		Err(MountError::ReadOnly)
	}

	async fn make_dir(&self, _path: &str) -> Result<Landed, MountError> {
		Err(MountError::ReadOnly)
	}

	/// Move `from` to `to` if `from` still has content hash `expect`.
	/// With `replace` the file at `to` is replaced if it still has that
	/// content hash; without it a taken `to` is kept and the item lands
	/// beside it, unless `exclusive` asks for the move to fail as `Exists`
	/// instead.
	async fn move_path(
		&self,
		_from: &str,
		_to: &str,
		_expect: &str,
		_replace: Option<&str>,
		_exclusive: bool,
	) -> Result<Landed, MountError> {
		Err(MountError::ReadOnly)
	}

	/// Move `path` to the trash if it still has content hash `expect`.
	async fn delete(&self, _path: &str, _expect: &str) -> Result<Landed, MountError> {
		Err(MountError::ReadOnly)
	}

	/// Set the permission bits of `path` if it still has content hash
	/// `expect`.
	async fn set_mode(&self, _path: &str, _mode: u32, _expect: &str) -> Result<Landed, MountError> {
		Err(MountError::ReadOnly)
	}
}

/// Mount `url` with `token`, picking the transport the URL speaks. The block
/// cache lives under `cache_dir`, or the user's cache directory.
pub async fn connect(
	url: &str,
	token: &str,
	space: Option<&str>,
	cache_dir: Option<PathBuf>,
) -> Result<Arc<RemoteFs>, MountError> {
	// A URL that names the MCP path asks for MCP. Otherwise the space
	// endpoint is preferred, and a node that predates it is reached over MCP.
	let transport: Arc<dyn Transport> = if url.trim_end_matches('/').ends_with("/mcp") {
		Arc::new(mcp::McpTransport::connect(url, token).await?)
	} else {
		match endpoint::EndpointTransport::connect(url, token, space).await {
			Ok(transport) => Arc::new(transport),
			Err(endpoint::ConnectError::NoEndpoint) => {
				Arc::new(mcp::McpTransport::connect(url, token).await?)
			}
			Err(endpoint::ConnectError::Refused(err)) => return Err(err),
		}
	};
	let cache_dir = match cache_dir {
		Some(dir) => dir,
		None => default_cache_dir()?,
	};
	let dir = cache_dir.clone();
	let dirs = tokio::task::spawn_blocking(move || -> anyhow::Result<SourceDirs> {
		let dirs = SourceDirs::new(cache_dir.clone())?;
		// Blocks are copies of granted files, so only this user may reach
		// them, whatever the umask and however the directory was made before.
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt;
			std::fs::set_permissions(&cache_dir, std::fs::Permissions::from_mode(0o700))?;
		}
		Ok(dirs)
	})
	.await
	.map_err(|err| MountError::Unavailable(err.to_string()))?
	.map_err(|err| MountError::Unavailable(format!("block cache: {err}")))?;
	let cache = Arc::new(BlockCache::new(dirs, DEFAULT_CACHE_BYTES));
	cache.restore().await;
	// One cache namespace per node URL and grant, so two mounts never read
	// each other's blocks and a remount finds its own.
	let source = Uuid::new_v5(&Uuid::NAMESPACE_URL, format!("{url}#{token}").as_bytes());
	Ok(RemoteFs::new(transport, cache, source, dir))
}

fn default_cache_dir() -> Result<PathBuf, MountError> {
	dirs::cache_dir()
		.map(|dir| dir.join("spacedrive").join("mounts"))
		.ok_or_else(|| MountError::Unavailable("no cache directory for this user".to_string()))
}

/// A granted folder on another node, served as a [`MountFs`].
pub struct RemoteFs {
	transport: Arc<dyn Transport>,
	cache: Arc<BlockCache>,
	source: Uuid,
	attrs: Arc<Mutex<HashMap<PathBuf, (NodeAttr, Instant)>>>,
	changes: broadcast::Sender<PathBuf>,
	/// Set once the node refuses the token; nothing is served after that,
	/// cached blocks included.
	ended: Arc<AtomicBool>,
	ended_tx: watch::Sender<bool>,
	/// Set once the frontend reports the kernel dropped its caches after the
	/// grant ended.
	flushed_tx: watch::Sender<bool>,
	valid_for: Duration,
	staging: write::Staging,
	/// The space's epoch once the node refused a write as fenced. Every
	/// later write is refused here without asking the node.
	fenced: std::sync::OnceLock<u64>,
	/// Directories kept on this machine alone, set before mounting.
	scratch: std::sync::OnceLock<scratch::Scratch>,
	/// Where this mount keeps what lives on this machine: the block cache,
	/// scratch directories and writes kept after a fence.
	dir: PathBuf,
}

impl RemoteFs {
	pub fn new(
		transport: Arc<dyn Transport>,
		cache: Arc<BlockCache>,
		source: Uuid,
		dir: PathBuf,
	) -> Arc<Self> {
		let feed = transport.changes();
		let fs = Arc::new(Self {
			transport,
			cache,
			source,
			attrs: Arc::default(),
			changes: broadcast::channel(1024).0,
			ended: Arc::new(AtomicBool::new(false)),
			ended_tx: watch::Sender::new(false),
			flushed_tx: watch::Sender::new(false),
			valid_for: if feed.is_some() {
				VALID_FOR_WITH_FEED
			} else {
				VALID_FOR
			},
			staging: write::Staging::default(),
			fenced: std::sync::OnceLock::new(),
			scratch: std::sync::OnceLock::new(),
			dir,
		});
		write::prune_fenced(fs.fenced_dir());
		if fs.transport.writable() {
			let fs = Arc::downgrade(&fs);
			tokio::spawn(async move {
				let mut tick = tokio::time::interval(write::QUIET / 4);
				loop {
					tick.tick().await;
					let Some(fs) = fs.upgrade() else {
						break;
					};
					fs.flush_quiet().await;
				}
			});
		}
		if let Some(mut feed) = feed {
			let fs = Arc::downgrade(&fs);
			tokio::spawn(async move {
				use broadcast::error::RecvError;
				loop {
					let change = feed.recv().await;
					let Some(fs) = fs.upgrade() else {
						break;
					};
					match change {
						Ok(change) => fs.apply(change),
						Err(RecvError::Lagged(_)) => fs.apply(Change::Reset),
						Err(RecvError::Closed) => break,
					}
				}
			});
		}
		fs
	}

	/// Forget cached attributes before the frontend hears of a change, so the
	/// kernel's next question gets a fresh answer.
	fn apply(&self, change: Change) {
		let path = match change {
			Change::End => return self.end(),
			Change::Reset => {
				if let Ok(mut attrs) = self.attrs.lock() {
					attrs.clear();
				}
				PathBuf::new()
			}
			Change::Path(path) => {
				self.scratch_tracked(&path);
				if let Ok(mut attrs) = self.attrs.lock() {
					attrs.remove(&path);
					if let Some(parent) = path.parent() {
						attrs.remove(parent);
					}
				}
				path
			}
			Change::Subtree(path) => {
				self.scratch_tracked(&path);
				if let Ok(mut attrs) = self.attrs.lock() {
					attrs.retain(|cached, _| !cached.starts_with(&path));
					if let Some(parent) = path.parent() {
						attrs.remove(parent);
					}
				}
				path
			}
		};
		let _ = self.changes.send(path);
	}

	/// Returns once the node refuses the token: the grant was revoked or
	/// expired. From then on every listing, open and read is refused, and
	/// the kernel is told to drop everything it cached, so a file opened
	/// before cannot be read from memory either. It returns only after every
	/// frontend listening for changes has reported that it did so. Callers
	/// unmount.
	pub async fn grant_ended(&self) {
		let mut ended = self.ended_tx.subscribe();
		loop {
			if *ended.borrow_and_update() {
				let mut flushed = self.flushed_tx.subscribe();
				let _ = flushed.wait_for(|done| *done).await;
				return;
			}
			tokio::select! {
				_ = ended.changed() => {}
				_ = tokio::time::sleep(GRANT_CHECK_INTERVAL) => {
					let _ = self.checked(self.transport.stat("").await);
				}
			}
		}
	}

	fn end(&self) {
		if self.ended.swap(true, Ordering::SeqCst) {
			return;
		}
		info!("the node refused the grant token; refusing everything on this mount");
		if let Ok(mut attrs) = self.attrs.lock() {
			attrs.clear();
		}
		// The root path stands for every path. With no frontend listening
		// there is nothing to flush.
		if self.changes.send(PathBuf::new()).is_err() {
			self.flushed_tx.send_replace(true);
		}
		self.ended_tx.send_replace(true);
	}

	fn refused() -> MountError {
		MountError::Denied(TOKEN_REFUSED.to_string())
	}

	/// Pass `result` on, ending the mount when it says the token is refused.
	fn checked<T>(&self, result: Result<T, MountError>) -> Result<T, MountError> {
		if self.ended.load(Ordering::SeqCst) {
			return Err(Self::refused());
		}
		match &result {
			Err(MountError::Denied(reason)) if reason == TOKEN_REFUSED => self.end(),
			Err(MountError::Fenced { current }) => {
				if self.fenced.set(*current).is_ok() {
					warn!(
						epoch = current,
						"the space's authority moved on; this mount takes no more writes"
					);
				}
			}
			_ => {}
		}
		result
	}

	/// Release the node's session for this client.
	pub async fn close(&self) {
		self.transport.close().await;
	}

	fn cached(&self, path: &Path) -> Option<NodeAttr> {
		let attrs = self.attrs.lock().ok()?;
		let (attr, at) = attrs.get(path)?;
		(at.elapsed() < attr.valid_for).then(|| attr.clone())
	}

	fn remember(&self, path: PathBuf, attr: NodeAttr) {
		if let Ok(mut attrs) = self.attrs.lock() {
			// Bounded by what the kernel has asked about recently; expired
			// answers are dropped as they are found.
			if attrs.len() > 100_000 {
				attrs.retain(|_, (attr, at)| at.elapsed() < attr.valid_for);
			}
			attrs.insert(path, (attr, Instant::now()));
		}
	}

	async fn fresh_stat(&self, path: &Path) -> Result<(NodeAttr, RemoteNode), MountError> {
		let node = self.checked(self.transport.stat(&wire_path(path)?).await)?;
		let attr = attr(&node, self.valid_for).ok_or(MountError::NotFound)?;
		self.remember(path.to_path_buf(), attr.clone());
		Ok((attr, node))
	}
}

/// A mount-relative path as the transport spells it.
fn wire_path(path: &Path) -> Result<String, MountError> {
	let mut out = String::new();
	for component in path.components() {
		let std::path::Component::Normal(name) = component else {
			return Err(MountError::NotFound);
		};
		let name = name.to_str().ok_or(MountError::NotFound)?;
		if !out.is_empty() {
			out.push('/');
		}
		out.push_str(name);
	}
	Ok(out)
}

fn attr(node: &RemoteNode, valid_for: Duration) -> Option<NodeAttr> {
	Some(NodeAttr {
		kind: node.kind?,
		size: if node.kind? == NodeKind::Directory {
			0
		} else {
			node.size
		},
		modified: node.modified,
		accessed: node.accessed,
		created: node.created,
		mode: node.mode,
		valid_for,
	})
}

#[async_trait]
impl MountFs for RemoteFs {
	async fn stat(&self, path: &Path) -> Result<NodeAttr, MountError> {
		if let Some(local) = self.scratch_of(path) {
			// Every path under a root is reached through the root, so asking
			// the node about the root alone catches one it gained since.
			let is_root = self
				.scratch
				.get()
				.and_then(|scratch| scratch.root_of(path))
				.is_some_and(|root| root == path);
			let tracked = is_root
				&& match self.checked(self.transport.stat(&wire_path(path)?).await) {
					Ok(node) => node.kind.is_some(),
					Err(MountError::NotFound) => false,
					Err(err) => return Err(err),
				};
			if !tracked {
				return scratch::stat(&local, self.valid_for).await;
			}
			self.scratch_tracked(path);
		}
		if let Some(attr) = self.staged_stat(path).await {
			return self.checked(Ok(attr));
		}
		if let Some(attr) = self.cached(path) {
			return self.checked(Ok(attr));
		}
		Ok(self.fresh_stat(path).await?.0)
	}

	async fn list(&self, path: &Path) -> Result<Vec<DirEntry>, MountError> {
		if let Some(local) = self.scratch_of(path) {
			return scratch::list(&local).await;
		}
		let children = self.checked(self.transport.list(&wire_path(path)?).await)?;
		let mut entries = Vec::with_capacity(children.len());
		for (name, node) in children {
			let Some(attr) = attr(&node, self.valid_for) else {
				continue;
			};
			entries.push(DirEntry {
				name: name.clone().into(),
				kind: attr.kind,
			});
			self.remember(path.join(&name), attr);
		}
		if let Some(scratch) = self.scratch.get() {
			for name in scratch.children_of(path).await {
				// A path the node has is tracked, and the node's is shown.
				if entries.iter().any(|entry| entry.name == name) {
					self.scratch_tracked(&path.join(&name));
					continue;
				}
				entries.push(DirEntry {
					name,
					kind: NodeKind::Directory,
				});
			}
		}
		Ok(entries)
	}

	async fn open(&self, path: &Path) -> Result<OpenedFile, MountError> {
		let target = ByteTarget {
			source_id: self.source,
			path: path.to_path_buf(),
		};
		if let Some(local) = self.scratch_of(path) {
			return scratch::open(&local, target).await;
		}
		if let Some(provider) = self.staged_provider(path).await {
			return self.checked(Ok(OpenedFile { provider, target }));
		}
		self.open_remote(path).await
	}

	fn changes(&self) -> Option<broadcast::Receiver<PathBuf>> {
		Some(self.changes.subscribe())
	}

	fn invalidated(&self, path: &Path) {
		if path.as_os_str().is_empty() && self.ended.load(Ordering::SeqCst) {
			self.flushed_tx.send_replace(true);
		}
	}

	fn writable(&self) -> bool {
		self.transport.writable()
	}

	fn staging_lost(&self) -> u64 {
		self.bytes_lost()
	}

	async fn create(&self, path: &Path) -> Result<NodeAttr, MountError> {
		if let Some(local) = self.scratch_of(path) {
			return scratch::create(path, &local, self.valid_for).await;
		}
		self.writes()?;
		self.scratch_free(path)?;
		self.write_create(path).await
	}

	async fn open_write(&self, path: &Path, truncate: bool) -> Result<(), MountError> {
		if let Some(scratch) = self.scratch.get() {
			if let Some(local) = scratch.reserve(path) {
				let opened = scratch::open_write(path, &local, truncate).await;
				if opened.is_err() {
					scratch.closed(path);
				}
				return opened;
			}
		}
		self.writes()?;
		self.scratch_free(path)?;
		self.write_open(path, truncate).await
	}

	async fn write(&self, path: &Path, offset: u64, data: &[u8]) -> Result<NodeAttr, MountError> {
		if let Some(local) = self.scratch_bound(path) {
			return scratch::write(path, &local, offset, data, self.valid_for).await;
		}
		self.writes()?;
		self.write_at(path, offset, data).await
	}

	async fn truncate(&self, path: &Path, size: u64) -> Result<NodeAttr, MountError> {
		if let Some(local) = self.scratch_bound(path) {
			return scratch::truncate(path, &local, size, self.valid_for).await;
		}
		self.writes()?;
		self.write_truncate(path, size).await
	}

	async fn flush(&self, path: &Path) -> Result<(), MountError> {
		if self.scratch_bound(path).is_some() {
			return Ok(());
		}
		self.write_flush(path).await
	}

	async fn release(&self, path: &Path) -> Result<(), MountError> {
		let scratch_handle = self
			.scratch
			.get()
			.is_some_and(|scratch| scratch.closed(path));
		if scratch_handle || self.scratch_of(path).is_some() {
			return Ok(());
		}
		self.write_release(path).await
	}

	async fn make_dir(&self, path: &Path) -> Result<NodeAttr, MountError> {
		if let Some(local) = self.scratch_of(path) {
			return scratch::make_dir(path, &local, self.valid_for).await;
		}
		self.writes()?;
		self.write_make_dir(path).await
	}

	async fn rename(&self, from: &Path, to: &Path) -> Result<(), MountError> {
		match (self.scratch_of(from), self.scratch_of(to)) {
			(Some(from_local), Some(to_local)) => {
				return scratch::rename(to, &from_local, &to_local).await
			}
			(None, None) => {}
			_ => return Err(MountError::CrossDevice),
		}
		self.writes()?;
		self.write_rename(from, to, true).await
	}

	async fn rename_noreplace(&self, from: &Path, to: &Path) -> Result<(), MountError> {
		match (self.scratch_of(from), self.scratch_of(to)) {
			(Some(from_local), Some(to_local)) => {
				return scratch::rename_noreplace(to, &from_local, &to_local).await
			}
			(None, None) => {}
			_ => return Err(MountError::CrossDevice),
		}
		self.writes()?;
		self.write_rename(from, to, false).await
	}

	async fn remove(&self, path: &Path) -> Result<(), MountError> {
		if let Some(local) = self.scratch_of(path) {
			return scratch::remove(&local).await;
		}
		self.writes()?;
		self.write_remove(path).await
	}

	async fn set_mode(&self, path: &Path, mode: u32) -> Result<NodeAttr, MountError> {
		if let Some(local) = self.scratch_of(path) {
			return scratch::set_mode(path, &local, mode, self.valid_for).await;
		}
		self.writes()?;
		self.write_set_mode(path, mode).await
	}
}

impl RemoteFs {
	/// Keep each of `roots`, directories relative to the mount, on this
	/// machine alone, under the mount's cache directory. Call before
	/// mounting. Refused on a
	/// read-only mount, and for a root the node already has, since a scratch
	/// directory must never hide tracked files.
	pub async fn set_scratch(&self, roots: &[PathBuf]) -> Result<(), MountError> {
		if roots.is_empty() {
			return Ok(());
		}
		if !self.transport.writable() {
			return Err(MountError::ReadOnly);
		}
		for root in roots {
			match self.checked(self.transport.stat(&wire_path(root)?).await) {
				Err(MountError::NotFound) => {}
				Ok(_) => {
					return Err(MountError::Denied(format!(
						"{} is in the space, so it cannot be a scratch directory",
						root.display()
					)))
				}
				Err(err) => return Err(err),
			}
		}
		let dir = self.dir.join("scratch").join(self.source.to_string());
		let scratch = scratch::Scratch::new(roots, dir).await?;
		info!(roots = ?scratch.roots(), "keeping scratch directories on this machine");
		self.scratch
			.set(scratch)
			.map_err(|_| MountError::Denied("scratch directories are already set".to_string()))
	}

	fn scratch_of(&self, path: &Path) -> Option<PathBuf> {
		self.scratch.get()?.local(path)
	}

	fn scratch_bound(&self, path: &Path) -> Option<PathBuf> {
		self.scratch.get()?.bound(path)
	}

	/// Handles reach the mount by path alone, so a node file cannot be
	/// opened for writing while a handle from before the cutover still writes
	/// the scratch file of the same name.
	fn scratch_free(&self, path: &Path) -> Result<(), MountError> {
		if self.scratch.get().is_some_and(|scratch| scratch.held(path)) {
			return Err(MountError::Stale(format!(
				"{} is still open as a scratch file; close it before writing the node's",
				path.display()
			)));
		}
		Ok(())
	}

	/// The node has a path at or under the scratch root above `path`: from
	/// now on the node's files show there, and the kernel is told to forget
	/// what it cached of the local ones.
	fn scratch_tracked(&self, path: &Path) {
		let Some(scratch) = self.scratch.get() else {
			return;
		};
		let Some(root) = scratch.root_of(path) else {
			return;
		};
		if scratch.track(&root) {
			if let Ok(mut attrs) = self.attrs.lock() {
				attrs.retain(|cached, _| !cached.starts_with(&root));
			}
			let _ = self.changes.send(root);
		}
	}

	/// Refuse a write before it reaches the node when the node takes none.
	fn writes(&self) -> Result<(), MountError> {
		if !self.transport.writable() {
			return Err(MountError::ReadOnly);
		}
		match self.fenced.get() {
			Some(current) => Err(MountError::Fenced { current: *current }),
			None => Ok(()),
		}
	}

	async fn open_remote(&self, path: &Path) -> Result<OpenedFile, MountError> {
		// An open always asks the node, so the cache key below names the
		// bytes the node has now.
		let (attr, node) = self.fresh_stat(path).await?;
		if attr.is_dir() {
			return Err(MountError::IsADirectory);
		}
		let file = Arc::new(RemoteFile {
			transport: self.transport.clone(),
			path: wire_path(path)?,
			stat: ByteStat {
				size: attr.size,
				// A file without a time still needs a stable cache key.
				modified: Some(attr.modified.unwrap_or(SystemTime::UNIX_EPOCH)),
				version: node.etag.as_deref().map(|etag| {
					let hash = blake3::hash(etag.as_bytes());
					u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap_or_default())
				}),
			},
			etag: node.etag,
		});
		Ok(OpenedFile {
			provider: Arc::new(Gated {
				inner: CachedProvider::new(file, self.cache.clone()),
				ended: self.ended.clone(),
			}),
			target: ByteTarget {
				source_id: self.source,
				path: path.to_path_buf(),
			},
		})
	}
}

/// Refuses every read once the grant has ended, before the block cache can
/// answer from blocks fetched while it held.
struct Gated {
	inner: CachedProvider,
	ended: Arc<AtomicBool>,
}

#[async_trait]
impl ByteProvider for Gated {
	async fn stat(&self, target: &ByteTarget) -> Result<ByteStat, ByteError> {
		self.inner.stat(target).await
	}

	async fn read_range(&self, target: &ByteTarget, range: Range<u64>) -> Result<Bytes, ByteError> {
		if self.ended.load(Ordering::SeqCst) {
			return Err(ByteError::Unsupported(TOKEN_REFUSED.to_string()));
		}
		self.inner.read_range(target, range).await
	}

	fn class(&self) -> ProviderClass {
		self.inner.class()
	}

	fn max_read(&self) -> u64 {
		self.inner.max_read()
	}
}

/// One open file's bytes through the transport.
struct RemoteFile {
	transport: Arc<dyn Transport>,
	path: String,
	stat: ByteStat,
	etag: Option<String>,
}

impl From<MountError> for ByteError {
	fn from(err: MountError) -> Self {
		match err {
			MountError::NotFound => ByteError::NotFound(String::new()),
			MountError::Denied(reason) => ByteError::Unsupported(reason),
			other => ByteError::Io(other.to_string()),
		}
	}
}

#[async_trait]
impl ByteProvider for RemoteFile {
	async fn stat(&self, _target: &ByteTarget) -> Result<ByteStat, ByteError> {
		Ok(self.stat)
	}

	async fn read_range(
		&self,
		_target: &ByteTarget,
		range: Range<u64>,
	) -> Result<Bytes, ByteError> {
		let end = range.end.min(self.stat.size);
		let mut out = BytesMut::new();
		let mut cursor = range.start;
		while cursor < end {
			let chunk = self
				.transport
				.read(&self.path, cursor, end - cursor, self.etag.as_deref())
				.await?;
			if chunk.is_empty() {
				break;
			}
			cursor += chunk.len() as u64;
			out.extend_from_slice(&chunk);
		}
		Ok(out.freeze())
	}

	fn class(&self) -> ProviderClass {
		ProviderClass::Peer
	}

	fn max_read(&self) -> u64 {
		self.transport.max_read()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn wire_paths_are_slash_separated_and_relative() {
		assert_eq!(wire_path(Path::new("")).unwrap(), "");
		assert_eq!(wire_path(Path::new("a/b.txt")).unwrap(), "a/b.txt");
		assert!(wire_path(Path::new("../x")).is_err());
		assert!(wire_path(Path::new("/etc")).is_err());
	}
}
