//! The kernel side of a FUSE mount: inode numbers, attributes and replies.
//!
//! fuser calls every method on its session thread and expects no async. Each
//! call becomes a task on the runtime that owns its reply, so a slow remote
//! read never holds up a listing on the same mount. Everything the mount
//! shows comes from a [`MountFs`], so the daemon's sources and a thin
//! client's remote space mount through the same code.
//!
//! Inode numbers are a hash of the path, so a path keeps its number for as
//! long as the kernel remembers it and a listing can report one without
//! allocating anything. Only looked-up paths are kept, and each is dropped
//! when the kernel forgets it.
//!
//! A backend that takes writes is mounted read-write. Writes go to the
//! backend by path, and close(2) and fsync(2) wait for the backend to make
//! them durable, so an error the node returns reaches the program that
//! wrote.

use crate::service::mounts::vfs::{
	permissions, plain, MountError, MountFs, NodeAttr, NodeKind, OpenedFile,
};
use fuser::{
	BackgroundSession, Config, CopyFileRangeFlags, Errno, FileAttr, FileHandle, FileType,
	Filesystem, FopenFlags, Generation, INodeNo, KernelConfig, LockOwner, MountOption, OpenAccMode,
	OpenFlags, Owner, RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty,
	ReplyEntry, ReplyOpen, ReplyStatfs, ReplyWrite, Request, TimeOrNow, WriteFlags,
};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use tokio::runtime::Handle;
use tracing::{debug, warn};

const ROOT: u64 = 1;
/// Reported as the preferred I/O size, so tools read in large ranges.
const BLOCK_SIZE: u32 = 128 * 1024;

/// The most one write request carries. Each request is copied into its own
/// task, so a smaller cap than fuser's 16 MiB bounds what concurrent writers
/// hold in memory, while staying large enough that a big file is not sent to
/// staging in thousands of pieces.
const MAX_WRITE: u32 = 1024 * 1024;

/// A running mount. Dropping it unmounts.
pub struct Mounted {
	session: Option<BackgroundSession>,
	invalidations: Option<tokio::task::JoinHandle<()>>,
}

impl Mounted {
	/// Unmount, waiting for the kernel to let go.
	pub fn umount_and_join(mut self) -> std::io::Result<()> {
		match self.session.take() {
			Some(session) => session.umount_and_join(),
			None => Ok(()),
		}
	}
}

impl Drop for Mounted {
	fn drop(&mut self) {
		if let Some(task) = &self.invalidations {
			task.abort();
		}
	}
}

/// Mount `fs` at `mountpoint`, read-write only when the backend takes
/// writes. The mount lasts until the returned
/// session is unmounted or dropped.
pub async fn mount(fs: Arc<dyn MountFs>, mountpoint: &Path) -> std::io::Result<Mounted> {
	let fs = crate::service::mounts::traced::Traced::wrap(fs);
	let changes = fs.changes();
	let writable = fs.writable();
	let inner = Arc::new(Inner {
		fs,
		inodes: Mutex::new(Inodes::new()),
		files: Mutex::new(HashMap::new()),
		dirs: Mutex::new(HashMap::new()),
		next_fh: AtomicU64::new(1),
		// Owned by the mounting user, the only one the kernel lets in without
		// allow_other.
		uid: unsafe { libc::getuid() },
		gid: unsafe { libc::getgid() },
		mounted_at: SystemTime::now(),
		writable,
	});
	let driver = SpacedriveFs {
		inner: inner.clone(),
		runtime: Handle::current(),
	};
	let mut config = Config::default();
	config.mount_options = vec![
		if writable {
			MountOption::RW
		} else {
			MountOption::RO
		},
		MountOption::NoAtime,
		MountOption::DefaultPermissions,
		MountOption::FSName("spacedrive".to_string()),
		MountOption::Subtype("spacedrive".to_string()),
	];
	let mountpoint = mountpoint.to_path_buf();
	let session =
		tokio::task::spawn_blocking(move || fuser::spawn_mount(driver, &mountpoint, &config))
			.await
			.map_err(std::io::Error::other)??;
	let invalidations = changes.map(|changes| {
		let notifier = session.notifier();
		tokio::spawn(invalidate(inner, notifier, changes))
	});
	Ok(Mounted {
		session: Some(session),
		invalidations,
	})
}

/// Tell the kernel to drop what it cached for each changed path: the file's
/// attributes and pages, everything the kernel holds beneath it, and the name
/// in its parent so a lookup asks again. The root path stands for every path
/// the kernel holds.
async fn invalidate(
	inner: Arc<Inner>,
	notifier: fuser::Notifier,
	mut changes: tokio::sync::broadcast::Receiver<PathBuf>,
) {
	use tokio::sync::broadcast::error::RecvError;
	loop {
		let path = match changes.recv().await {
			Ok(path) => path,
			// Missed changes are covered by each answer's validity period.
			Err(RecvError::Lagged(_)) => continue,
			Err(RecvError::Closed) => break,
		};
		if path.as_os_str().is_empty() {
			let all: Vec<u64> = match inner.inodes.lock() {
				Ok(inodes) => inodes.nodes.keys().copied().collect(),
				Err(_) => continue,
			};
			let notifier = notifier.clone();
			let _ = tokio::task::spawn_blocking(move || {
				for ino in all {
					let _ = notifier.inval_inode(INodeNo(ino), 0, 0);
				}
			})
			.await;
			inner.fs.invalidated(&path);
			continue;
		}
		let (beneath, parent) = {
			let Ok(inodes) = inner.inodes.lock() else {
				continue;
			};
			let parent = path
				.parent()
				.and_then(|parent| inodes.known(parent))
				.zip(path.file_name().map(OsStr::to_os_string));
			let beneath: Vec<u64> = inodes
				.nodes
				.iter()
				.filter(|(_, node)| node.path.starts_with(&path))
				.map(|(ino, _)| *ino)
				.collect();
			(beneath, parent)
		};
		let notifier = notifier.clone();
		let _ = tokio::task::spawn_blocking(move || {
			for ino in beneath {
				let _ = notifier.inval_inode(INodeNo(ino), 0, 0);
			}
			if let Some((parent, name)) = parent {
				let _ = notifier.inval_entry(INodeNo(parent), &name);
				let _ = notifier.inval_inode(INodeNo(parent), 0, 0);
			}
		})
		.await;
		inner.fs.invalidated(&path);
	}
}

struct Node {
	path: PathBuf,
	lookups: u64,
}

struct Inodes {
	nodes: HashMap<u64, Node>,
}

impl Inodes {
	fn new() -> Self {
		let mut nodes = HashMap::new();
		nodes.insert(
			ROOT,
			Node {
				path: PathBuf::new(),
				lookups: 1,
			},
		);
		Self { nodes }
	}

	fn get(&self, ino: u64) -> Option<PathBuf> {
		self.nodes.get(&ino).map(|node| node.path.clone())
	}

	/// The number `path` has, or would get if it were looked up now.
	fn number(&self, path: &Path) -> u64 {
		if path.as_os_str().is_empty() {
			return ROOT;
		}
		let mut hasher = DefaultHasher::new();
		path.hash(&mut hasher);
		let mut ino = hasher.finish().max(ROOT + 1);
		while let Some(node) = self.nodes.get(&ino) {
			if node.path == path {
				break;
			}
			ino = ino.wrapping_add(1).max(ROOT + 1);
		}
		ino
	}

	/// The number of `path` if the kernel holds it.
	fn known(&self, path: &Path) -> Option<u64> {
		let ino = self.number(path);
		self.nodes.contains_key(&ino).then_some(ino)
	}

	fn remember(&mut self, path: PathBuf) -> u64 {
		let ino = self.number(&path);
		if ino == ROOT {
			return ROOT;
		}
		self.nodes
			.entry(ino)
			.or_insert(Node { path, lookups: 0 })
			.lookups += 1;
		ino
	}

	fn forget(&mut self, ino: u64, count: u64) {
		if ino == ROOT {
			return;
		}
		if let Some(node) = self.nodes.get_mut(&ino) {
			node.lookups = node.lookups.saturating_sub(count);
			if node.lookups == 0 {
				self.nodes.remove(&ino);
			}
		}
	}
}

struct Listed {
	ino: u64,
	kind: FileType,
	name: OsString,
}

struct Inner {
	fs: Arc<dyn MountFs>,
	inodes: Mutex<Inodes>,
	files: Mutex<HashMap<u64, OpenHandle>>,
	dirs: Mutex<HashMap<u64, Arc<Vec<Listed>>>>,
	next_fh: AtomicU64,
	uid: u32,
	gid: u32,
	mounted_at: SystemTime,
	writable: bool,
}

/// What an open file handle reads from.
#[derive(Clone)]
enum OpenHandle {
	Read(Arc<OpenedFile>),
	/// Opened for writing: reads go to the backend each time, so they see
	/// what this handle wrote.
	Write(PathBuf),
}

struct SpacedriveFs {
	inner: Arc<Inner>,
	runtime: Handle,
}

/// Log a request the frontend refuses itself, before the filesystem is
/// asked, and hand back the error to reply with. `target` is the handle,
/// inode, or parent and name the kernel sent.
fn refused(op: &'static str, target: &dyn std::fmt::Debug, errno: Errno) -> Errno {
	debug!(op, ?target, result = "refused", ?errno, "fuse request");
	errno
}

fn errno(err: &MountError) -> Errno {
	match err {
		MountError::NotFound => Errno::ENOENT,
		MountError::Denied(_) => Errno::EACCES,
		MountError::Unavailable(_) => Errno::EIO,
		MountError::NotADirectory => Errno::ENOTDIR,
		MountError::IsADirectory => Errno::EISDIR,
		MountError::ReadOnly => Errno::EROFS,
		// The path changed under the caller; reading it again resolves it.
		MountError::Stale(_) => Errno::EBUSY,
		MountError::TooLarge => Errno::EFBIG,
		MountError::NotEmpty => Errno::ENOTEMPTY,
		// Unlike a stale write, retrying cannot help: the mount lost the right
		// to write, as a filesystem remounted read-only does.
		MountError::Fenced { .. } => Errno::EROFS,
		MountError::Exists => Errno::EEXIST,
		MountError::CrossDevice => Errno::EXDEV,
	}
}

fn file_type(kind: NodeKind) -> FileType {
	match kind {
		NodeKind::File => FileType::RegularFile,
		NodeKind::Directory => FileType::Directory,
	}
}

impl Inner {
	fn path(&self, ino: u64) -> Option<PathBuf> {
		self.inodes.lock().ok()?.get(ino)
	}

	fn number(&self, path: &Path) -> u64 {
		self.inodes
			.lock()
			.map(|inodes| inodes.number(path))
			.unwrap_or(ROOT)
	}

	fn remember(&self, path: PathBuf) -> u64 {
		self.inodes
			.lock()
			.map(|mut inodes| inodes.remember(path))
			.unwrap_or(ROOT)
	}

	fn next_fh(&self) -> u64 {
		self.next_fh.fetch_add(1, Ordering::Relaxed)
	}

	fn handle(&self, fh: u64) -> Option<OpenHandle> {
		self.files.lock().ok()?.get(&fh).cloned()
	}

	fn open_handle(&self, handle: OpenHandle) -> u64 {
		let fh = self.next_fh();
		if let Ok(mut files) = self.files.lock() {
			files.insert(fh, handle);
		}
		fh
	}

	/// The path of `name` in `parent`, when it is one a write may name.
	fn child(&self, parent: u64, name: &OsStr) -> Result<PathBuf, Errno> {
		if !self.writable {
			return Err(Errno::EROFS);
		}
		if !plain(name) {
			return Err(Errno::EINVAL);
		}
		Ok(self.path(parent).ok_or(Errno::ENOENT)?.join(name))
	}

	/// Keep the kernel's numbers, and files open for writing, for what was
	/// renamed pointing at it.
	fn moved(&self, from: &Path, to: &Path) {
		if let Ok(mut files) = self.files.lock() {
			for handle in files.values_mut() {
				if let OpenHandle::Write(path) = handle {
					if let Ok(rest) = path.strip_prefix(from) {
						*path = if rest.as_os_str().is_empty() {
							to.to_path_buf()
						} else {
							to.join(rest)
						};
					}
				}
			}
		}
		if let Ok(mut inodes) = self.inodes.lock() {
			for node in inodes.nodes.values_mut() {
				if let Ok(rest) = node.path.strip_prefix(from) {
					node.path = if rest.as_os_str().is_empty() {
						to.to_path_buf()
					} else {
						to.join(rest)
					};
				}
			}
		}
	}

	fn attr(&self, ino: u64, node: &NodeAttr) -> FileAttr {
		let (perm, nlink) = match (node.kind, self.writable) {
			(NodeKind::File, false) => (0o444, 1),
			(NodeKind::Directory, false) => (0o555, 2),
			(NodeKind::File, true) => (0o644, 1),
			(NodeKind::Directory, true) => (0o755, 2),
		};
		// At most 0o777, so it fits.
		let perm = permissions(perm, node.mode, self.writable) as u16;
		let mtime = node.modified.unwrap_or(self.mounted_at);
		FileAttr {
			ino: INodeNo(ino),
			size: node.size,
			blocks: node.size.div_ceil(512),
			atime: node.accessed.unwrap_or(mtime),
			mtime,
			ctime: mtime,
			crtime: node.created.unwrap_or(mtime),
			kind: file_type(node.kind),
			perm,
			nlink,
			uid: self.uid,
			gid: self.gid,
			rdev: 0,
			blksize: BLOCK_SIZE,
			flags: 0,
		}
	}

	/// Give a file or directory just made the permission bits its caller
	/// asked for, so `install -m`, `mkdir -m` and executables written by
	/// tools keep their modes. A node already at those bits costs no write.
	async fn made_with_mode(&self, path: &Path, node: NodeAttr, mode: u32, umask: u32) -> NodeAttr {
		let wanted = mode & !umask & 0o777;
		let default = match node.kind {
			NodeKind::File => 0o644,
			NodeKind::Directory => 0o755,
		};
		if node.mode.unwrap_or(default) == wanted {
			return node;
		}
		// The node exists either way. Failing the call now would leave a file
		// the caller was told was never made, so it keeps the node's bits.
		match self.fs.set_mode(path, wanted).await {
			Ok(node) => node,
			Err(err) => {
				warn!(%err, path = %path.display(), mode = format_args!("{wanted:o}"), "fuse could not set the mode of a new node");
				node
			}
		}
	}

	async fn lookup(&self, parent: PathBuf, name: &OsStr) -> Result<(NodeAttr, u64), MountError> {
		if !plain(name) {
			return Err(MountError::NotFound);
		}
		let child = parent.join(name);
		let node = self.fs.stat(&child).await?;
		let ino = self.remember(child);
		Ok((node, ino))
	}

	async fn list(&self, ino: u64, path: PathBuf) -> Result<Vec<Listed>, MountError> {
		let parent = path
			.parent()
			.map(|parent| self.number(parent))
			.unwrap_or(ROOT);
		let mut listed = vec![
			Listed {
				ino,
				kind: FileType::Directory,
				name: OsString::from("."),
			},
			Listed {
				ino: parent,
				kind: FileType::Directory,
				name: OsString::from(".."),
			},
		];
		for entry in self.fs.list(&path).await? {
			if !plain(&entry.name) {
				continue;
			}
			listed.push(Listed {
				ino: self.number(&path.join(&entry.name)),
				kind: file_type(entry.kind),
				name: entry.name,
			});
		}
		Ok(listed)
	}
}

impl SpacedriveFs {
	fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
		self.runtime.spawn(task);
	}

	/// Answer once what `fh` wrote is on the node.
	fn durable(&self, fh: FileHandle, reply: ReplyEmpty) {
		let Some(OpenHandle::Write(path)) = self.inner.handle(fh.0) else {
			return reply.ok();
		};
		let inner = self.inner.clone();
		self.spawn(async move {
			match inner.fs.flush(&path).await {
				Ok(()) => reply.ok(),
				Err(err) => {
					debug!(%err, "fuse flush could not send a file");
					reply.error(errno(&err));
				}
			}
		});
	}

	fn remove(&self, parent: INodeNo, name: &OsStr, kind: NodeKind, reply: ReplyEmpty) {
		let path = match self.inner.child(parent.0, name) {
			Ok(path) => path,
			Err(err) => return reply.error(refused("remove", &(parent.0, name), err)),
		};
		let inner = self.inner.clone();
		self.spawn(async move {
			let removed = async {
				match (kind, inner.fs.stat(&path).await?.kind) {
					(NodeKind::File, NodeKind::Directory) => return Err(MountError::IsADirectory),
					(NodeKind::Directory, NodeKind::File) => return Err(MountError::NotADirectory),
					_ => {}
				}
				inner.fs.remove(&path).await
			};
			match removed.await {
				Ok(()) => reply.ok(),
				Err(err) => reply.error(errno(&err)),
			}
		});
	}
}

impl Filesystem for SpacedriveFs {
	fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> std::io::Result<()> {
		if let Err(nearest) = config.set_max_write(MAX_WRITE) {
			debug!(
				nearest,
				"fuse kernel refused the write size; keeping its own"
			);
		}
		Ok(())
	}

	fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
		let Some(parent) = self.inner.path(parent.0) else {
			return reply.error(refused("lookup", &(parent.0, name), Errno::ENOENT));
		};
		let inner = self.inner.clone();
		let name = name.to_os_string();
		self.spawn(async move {
			match inner.lookup(parent, &name).await {
				Ok((node, ino)) => {
					reply.entry(&node.valid_for, &inner.attr(ino, &node), Generation(0))
				}
				Err(err) => reply.error(errno(&err)),
			}
		});
	}

	fn forget(&self, _req: &Request, ino: INodeNo, nlookup: u64) {
		if let Ok(mut inodes) = self.inner.inodes.lock() {
			inodes.forget(ino.0, nlookup);
		}
	}

	fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
		let Some(path) = self.inner.path(ino.0) else {
			return reply.error(refused("getattr", &ino.0, Errno::ENOENT));
		};
		let inner = self.inner.clone();
		self.spawn(async move {
			match inner.fs.stat(&path).await {
				Ok(node) => reply.attr(&node.valid_for, &inner.attr(ino.0, &node)),
				Err(err) => reply.error(errno(&err)),
			}
		});
	}

	fn open(
		&self,
		_req: &Request,
		ino: INodeNo,
		flags: OpenFlags,
		_kill_suid_gid: bool,
		reply: ReplyOpen,
	) {
		let writing = flags.acc_mode() != OpenAccMode::O_RDONLY;
		if writing && !self.inner.writable {
			return reply.error(refused("open", &ino.0, Errno::EROFS));
		}
		let Some(path) = self.inner.path(ino.0) else {
			return reply.error(refused("open", &ino.0, Errno::ENOENT));
		};
		let inner = self.inner.clone();
		self.spawn(async move {
			let opened = if writing {
				let truncate = flags.0 & libc::O_TRUNC != 0;
				inner
					.fs
					.open_write(&path, truncate)
					.await
					.map(|()| OpenHandle::Write(path))
			} else {
				inner
					.fs
					.open(&path)
					.await
					.map(|file| OpenHandle::Read(Arc::new(file)))
			};
			match opened {
				Ok(handle) => {
					let fh = inner.open_handle(handle);
					reply.opened(FileHandle(fh), FopenFlags::empty());
				}
				Err(err) => {
					debug!(%err, "fuse open refused");
					reply.error(errno(&err));
				}
			}
		});
	}

	fn read(
		&self,
		_req: &Request,
		ino: INodeNo,
		fh: FileHandle,
		offset: u64,
		size: u32,
		_flags: OpenFlags,
		_lock_owner: Option<LockOwner>,
		reply: ReplyData,
	) {
		let Some(handle) = self.inner.handle(fh.0) else {
			return reply.error(refused("read", &(ino.0, fh.0), Errno::EBADF));
		};
		let path = self.inner.path(ino.0);
		let inner = self.inner.clone();
		self.spawn(async move {
			let file = match handle {
				OpenHandle::Read(file) => Ok(file),
				OpenHandle::Write(path) => inner.fs.open(&path).await.map(Arc::new),
			};
			match async { file?.read(offset, size).await }.await {
				Ok(bytes) => {
					debug!(
						op = "read",
						ino = ino.0,
						fh = fh.0,
						path = ?path,
						offset,
						size,
						len = bytes.len(),
						result = "ok",
						"fuse request"
					);
					reply.data(&bytes)
				}
				Err(err) => {
					debug!(
						op = "read",
						ino = ino.0,
						fh = fh.0,
						path = ?path,
						offset,
						size,
						result = "error",
						%err,
						"fuse request"
					);
					reply.error(errno(&err));
				}
			}
		});
	}

	fn flush(
		&self,
		_req: &Request,
		_ino: INodeNo,
		fh: FileHandle,
		_lock_owner: LockOwner,
		reply: ReplyEmpty,
	) {
		self.durable(fh, reply);
	}

	fn fsync(
		&self,
		_req: &Request,
		_ino: INodeNo,
		fh: FileHandle,
		_datasync: bool,
		reply: ReplyEmpty,
	) {
		self.durable(fh, reply);
	}

	fn release(
		&self,
		_req: &Request,
		_ino: INodeNo,
		fh: FileHandle,
		_flags: OpenFlags,
		_lock_owner: Option<LockOwner>,
		_flush: bool,
		reply: ReplyEmpty,
	) {
		let handle = match self.inner.files.lock() {
			Ok(mut files) => files.remove(&fh.0),
			Err(_) => None,
		};
		let Some(OpenHandle::Write(path)) = handle else {
			return reply.ok();
		};
		let inner = self.inner.clone();
		self.spawn(async move {
			match inner.fs.release(&path).await {
				Ok(()) => reply.ok(),
				Err(err) => {
					debug!(%err, "fuse release could not send a file");
					reply.error(errno(&err));
				}
			}
		});
	}

	fn create(
		&self,
		_req: &Request,
		parent: INodeNo,
		name: &OsStr,
		mode: u32,
		umask: u32,
		_flags: i32,
		_kill_suid_gid: bool,
		_owner: Owner,
		reply: ReplyCreate,
	) {
		let path = match self.inner.child(parent.0, name) {
			Ok(path) => path,
			Err(err) => return reply.error(refused("create", &(parent.0, name), err)),
		};
		let inner = self.inner.clone();
		self.spawn(async move {
			let made = async {
				let node = inner.fs.create(&path).await?;
				inner.fs.open_write(&path, false).await?;
				Ok::<_, MountError>(inner.made_with_mode(&path, node, mode, umask).await)
			};
			match made.await {
				Ok(node) => {
					let ino = inner.remember(path.clone());
					let fh = inner.open_handle(OpenHandle::Write(path));
					reply.created(
						&node.valid_for,
						&inner.attr(ino, &node),
						Generation(0),
						FileHandle(fh),
						FopenFlags::empty(),
					);
				}
				Err(err) => reply.error(errno(&err)),
			}
		});
	}

	fn write(
		&self,
		_req: &Request,
		_ino: INodeNo,
		fh: FileHandle,
		offset: u64,
		data: &[u8],
		_write_flags: WriteFlags,
		_flags: OpenFlags,
		_lock_owner: Option<LockOwner>,
		reply: ReplyWrite,
	) {
		let Some(OpenHandle::Write(path)) = self.inner.handle(fh.0) else {
			return reply.error(refused("write", &fh.0, Errno::EBADF));
		};
		let inner = self.inner.clone();
		let data = data.to_vec();
		self.spawn(async move {
			match inner.fs.write(&path, offset, &data).await {
				Ok(_) => reply.written(data.len() as u32),
				Err(err) => reply.error(errno(&err)),
			}
		});
	}

	fn setattr(
		&self,
		_req: &Request,
		ino: INodeNo,
		mode: Option<u32>,
		_uid: Option<u32>,
		_gid: Option<u32>,
		size: Option<u64>,
		_atime: Option<TimeOrNow>,
		_mtime: Option<TimeOrNow>,
		_ctime: Option<SystemTime>,
		_fh: Option<FileHandle>,
		_crtime: Option<SystemTime>,
		_chgtime: Option<SystemTime>,
		_bkuptime: Option<SystemTime>,
		_flags: Option<fuser::BsdFileFlags>,
		_kill_suid_gid: bool,
		reply: ReplyAttr,
	) {
		let Some(path) = self.inner.path(ino.0) else {
			return reply.error(refused("setattr", &ino.0, Errno::ENOENT));
		};
		if size.is_some() && !self.inner.writable {
			return reply.error(refused("setattr", &ino.0, Errno::EROFS));
		}
		let inner = self.inner.clone();
		// The size and the permission bits are the node's to change. Owners
		// and times are answered with what the node has, which keeps tools
		// that set them after a copy working.
		let mode = mode.filter(|_| inner.writable);
		self.spawn(async move {
			if let Some(mode) = mode {
				if let Err(err) = inner.fs.set_mode(&path, mode).await {
					return reply.error(errno(&err));
				}
			}
			let node = match size {
				Some(size) => inner.fs.truncate(&path, size).await,
				None => inner.fs.stat(&path).await,
			};
			match node {
				Ok(node) => reply.attr(&node.valid_for, &inner.attr(ino.0, &node)),
				Err(err) => reply.error(errno(&err)),
			}
		});
	}

	fn mkdir(
		&self,
		_req: &Request,
		parent: INodeNo,
		name: &OsStr,
		mode: u32,
		umask: u32,
		_owner: Owner,
		reply: ReplyEntry,
	) {
		let path = match self.inner.child(parent.0, name) {
			Ok(path) => path,
			Err(err) => return reply.error(refused("mkdir", &(parent.0, name), err)),
		};
		let inner = self.inner.clone();
		self.spawn(async move {
			match inner.fs.make_dir(&path).await {
				Ok(node) => {
					let node = inner.made_with_mode(&path, node, mode, umask).await;
					let ino = inner.remember(path);
					reply.entry(&node.valid_for, &inner.attr(ino, &node), Generation(0))
				}
				Err(err) => reply.error(errno(&err)),
			}
		});
	}

	fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
		self.remove(parent, name, NodeKind::File, reply);
	}

	fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
		self.remove(parent, name, NodeKind::Directory, reply);
	}

	fn rename(
		&self,
		_req: &Request,
		parent: INodeNo,
		name: &OsStr,
		newparent: INodeNo,
		newname: &OsStr,
		flags: RenameFlags,
		_owner: Option<Owner>,
		reply: ReplyEmpty,
	) {
		// Exchanging two names has no node call to land on.
		let noreplace = flags == RenameFlags::RENAME_NOREPLACE;
		if !flags.is_empty() && !noreplace {
			return reply.error(refused(
				"rename",
				&(parent.0, name, newparent.0, newname),
				Errno::EINVAL,
			));
		}
		let (from, to) = match (
			self.inner.child(parent.0, name),
			self.inner.child(newparent.0, newname),
		) {
			(Ok(from), Ok(to)) => (from, to),
			(Err(err), _) | (_, Err(err)) => {
				return reply.error(refused(
					"rename",
					&(parent.0, name, newparent.0, newname),
					err,
				))
			}
		};
		let inner = self.inner.clone();
		self.spawn(async move {
			let renamed = if noreplace {
				inner.fs.rename_noreplace(&from, &to).await
			} else {
				inner.fs.rename(&from, &to).await
			};
			match renamed {
				Ok(()) => {
					inner.moved(&from, &to);
					reply.ok();
				}
				Err(err) => reply.error(errno(&err)),
			}
		});
	}

	fn mknod(
		&self,
		_req: &Request,
		parent: INodeNo,
		name: &OsStr,
		mode: u32,
		umask: u32,
		_rdev: u32,
		_owner: Owner,
		reply: ReplyEntry,
	) {
		// A FIFO, socket or device would exist on this machine alone, with
		// nothing on the node to land on; mknod(2) answers EPERM for a type
		// the filesystem cannot hold.
		if mode & libc::S_IFMT != libc::S_IFREG {
			return reply.error(refused("mknod", &(parent.0, name), Errno::EPERM));
		}
		let path = match self.inner.child(parent.0, name) {
			Ok(path) => path,
			Err(err) => return reply.error(refused("mknod", &(parent.0, name), err)),
		};
		let inner = self.inner.clone();
		self.spawn(async move {
			match inner.fs.create(&path).await {
				Ok(node) => {
					let node = inner.made_with_mode(&path, node, mode, umask).await;
					let ino = inner.remember(path);
					reply.entry(&node.valid_for, &inner.attr(ino, &node), Generation(0))
				}
				Err(err) => reply.error(errno(&err)),
			}
		});
	}

	fn fallocate(
		&self,
		_req: &Request,
		_ino: INodeNo,
		fh: FileHandle,
		offset: u64,
		length: u64,
		mode: i32,
		reply: ReplyEmpty,
	) {
		let Some(OpenHandle::Write(path)) = self.inner.handle(fh.0) else {
			return reply.error(refused("fallocate", &fh.0, Errno::EBADF));
		};
		// Staged bytes have no blocks to reserve, so plain allocation only
		// has to make the size cover the range. Punching holes, zeroing and
		// shifting ranges are refused, and callers fall back to writes.
		let keep_size = mode == libc::FALLOC_FL_KEEP_SIZE;
		if mode != 0 && !keep_size {
			return reply.error(refused("fallocate", &fh.0, Errno::EOPNOTSUPP));
		}
		let Some(end) = offset.checked_add(length) else {
			return reply.error(refused("fallocate", &fh.0, Errno::EFBIG));
		};
		if keep_size {
			return reply.ok();
		}
		let inner = self.inner.clone();
		self.spawn(async move {
			let grown = async {
				if inner.fs.stat(&path).await?.size < end {
					inner.fs.truncate(&path, end).await?;
				}
				Ok::<_, MountError>(())
			};
			match grown.await {
				Ok(()) => reply.ok(),
				Err(err) => reply.error(errno(&err)),
			}
		});
	}

	fn copy_file_range(
		&self,
		_req: &Request,
		_ino_in: INodeNo,
		_fh_in: FileHandle,
		_offset_in: u64,
		_ino_out: INodeNo,
		_fh_out: FileHandle,
		_offset_out: u64,
		_len: u64,
		_flags: CopyFileRangeFlags,
		reply: ReplyWrite,
	) {
		// Copies go through read and write, so every byte reaches the node
		// through the same staging as any other write. ENOSYS tells the
		// kernel to stop asking and copy that way itself.
		reply.error(refused("copy_file_range", &(), Errno::ENOSYS));
	}

	fn fsyncdir(
		&self,
		_req: &Request,
		_ino: INodeNo,
		_fh: FileHandle,
		_datasync: bool,
		reply: ReplyEmpty,
	) {
		// Directory changes land on the node before their call returns.
		reply.ok();
	}

	fn opendir(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
		let Some(path) = self.inner.path(ino.0) else {
			return reply.error(refused("opendir", &ino.0, Errno::ENOENT));
		};
		let inner = self.inner.clone();
		self.spawn(async move {
			match inner.list(ino.0, path).await {
				Ok(listed) => {
					let fh = inner.next_fh();
					if let Ok(mut dirs) = inner.dirs.lock() {
						dirs.insert(fh, Arc::new(listed));
					}
					reply.opened(FileHandle(fh), FopenFlags::empty());
				}
				Err(err) => {
					debug!(%err, "fuse listing refused");
					reply.error(errno(&err));
				}
			}
		});
	}

	fn readdir(
		&self,
		_req: &Request,
		_ino: INodeNo,
		fh: FileHandle,
		offset: u64,
		mut reply: ReplyDirectory,
	) {
		let listed = self
			.inner
			.dirs
			.lock()
			.ok()
			.and_then(|dirs| dirs.get(&fh.0).cloned());
		let Some(listed) = listed else {
			return reply.error(refused("readdir", &fh.0, Errno::EBADF));
		};
		for (index, entry) in listed.iter().enumerate().skip(offset as usize) {
			if reply.add(
				INodeNo(entry.ino),
				index as u64 + 1,
				entry.kind,
				&entry.name,
			) {
				break;
			}
		}
		reply.ok();
	}

	fn releasedir(
		&self,
		_req: &Request,
		_ino: INodeNo,
		fh: FileHandle,
		_flags: OpenFlags,
		reply: ReplyEmpty,
	) {
		if let Ok(mut dirs) = self.inner.dirs.lock() {
			dirs.remove(&fh.0);
		}
		reply.ok();
	}

	fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
		reply.statfs(0, 0, 0, 0, 0, BLOCK_SIZE, 255, BLOCK_SIZE);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_path_keeps_its_number_until_forgotten() {
		let mut inodes = Inodes::new();
		let listed = inodes.number(Path::new("data/a.txt"));
		let first = inodes.remember(PathBuf::from("data/a.txt"));
		assert_eq!(listed, first, "a listing reports the number a lookup gives");
		assert_eq!(inodes.known(Path::new("data/a.txt")), Some(first));
		assert_eq!(inodes.remember(PathBuf::from("data/a.txt")), first);
		assert_ne!(inodes.remember(PathBuf::from("data/b.txt")), first);

		inodes.forget(first, 1);
		assert!(inodes.get(first).is_some(), "one lookup is still held");
		inodes.forget(first, 1);
		assert!(inodes.get(first).is_none());
		assert_eq!(inodes.known(Path::new("data/a.txt")), None);

		inodes.forget(ROOT, 10);
		assert!(inodes.get(ROOT).is_some(), "the root is never forgotten");
		assert_eq!(inodes.number(Path::new("")), ROOT);
	}

	#[derive(Clone, Default)]
	struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

	impl std::io::Write for Capture {
		fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
			self.0.lock().unwrap().extend_from_slice(buf);
			Ok(buf.len())
		}
		fn flush(&mut self) -> std::io::Result<()> {
			Ok(())
		}
	}

	impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
		type Writer = Capture;
		fn make_writer(&'a self) -> Capture {
			self.clone()
		}
	}

	#[test]
	fn a_request_the_frontend_refuses_is_logged_with_its_target_and_errno() {
		let capture = Capture::default();
		let subscriber = tracing_subscriber::fmt()
			.with_max_level(tracing::Level::DEBUG)
			.with_ansi(false)
			.with_writer(capture.clone())
			.finish();
		tracing::subscriber::with_default(subscriber, || {
			assert_eq!(refused("read", &(7u64, 42u64), Errno::EBADF), Errno::EBADF);
			assert_eq!(
				refused("create", &(1u64, OsStr::new("new.txt")), Errno::EROFS),
				Errno::EROFS
			);
		});
		let out = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
		assert!(
			out.contains("op=\"read\"") && out.contains("42") && out.contains("refused"),
			"{out}"
		);
		assert!(
			out.contains("op=\"create\"")
				&& out.contains("new.txt")
				&& out.contains(&format!("{:?}", Errno::EROFS)),
			"{out}"
		);
	}
}
