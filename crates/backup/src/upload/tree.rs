//! The drive's directory tree as one run edits it.
//!
//! A run loads only the directory nodes on the paths it changes. Everything
//! else stays a name and is shared with the base root unchanged, so a write
//! costs one directory node per level from the changed file to the root.
//! Nodes are sealed children first when the run commits.

use std::collections::BTreeMap;

use bytes::Bytes;

use sd_backup_format::{
	canonical::{canonicalize, parse},
	entropy::OsEntropy,
	ids::{DriveId, Epoch, ObjectName, Timestamp},
	keys::{derive, Keyring},
	model::{paginate, DirEntry, DirectoryNode, PAGE_ENTRIES},
	object::{open_index, seal_index, IndexAad, DEFAULT_DECOMPRESSION_CAP},
};

use crate::{
	error::{BackupError, Result},
	store::BackupStore,
};

enum Slot {
	Leaf(DirEntry),
	Dir(Box<Dir>),
}

/// One directory: either still only a name, or loaded and maybe edited.
struct Dir {
	stored: Option<ObjectName>,
	entries: Option<BTreeMap<String, Slot>>,
	dirty: bool,
}

impl Dir {
	fn stored(name: ObjectName) -> Self {
		Self {
			stored: Some(name),
			entries: None,
			dirty: false,
		}
	}

	fn empty() -> Self {
		Self {
			stored: None,
			entries: Some(BTreeMap::new()),
			dirty: true,
		}
	}
}

/// Reads and writes directory nodes of one drive.
pub struct Nodes<'a> {
	pub store: &'a dyn BackupStore,
	pub keyring: &'a Keyring,
	pub drive: DriveId,
}

impl Nodes<'_> {
	/// Fetches a directory node and returns its entries, following pages.
	pub async fn read(&self, name: &ObjectName) -> Result<Vec<DirEntry>> {
		let node = self.read_one(name).await?;
		match (node.entries, node.pages) {
			(Some(entries), _) => Ok(entries),
			(None, Some(pages)) => {
				let mut all = Vec::new();
				for page in pages {
					let page = self.read_one(&page).await?;
					all.extend(page.entries.ok_or_else(|| {
						BackupError::BadHead("a directory page holds pages".into())
					})?);
				}
				Ok(all)
			}
			_ => Err(BackupError::BadHead("directory node".into())),
		}
	}

	async fn read_one(&self, name: &ObjectName) -> Result<DirectoryNode> {
		let bytes = self.store.get_object(name, None).await?;
		let json = open_index(
			self.keyring,
			name,
			&bytes,
			IndexAad::Directory { drive: self.drive },
			DEFAULT_DECOMPRESSION_CAP,
		)?;
		let node: DirectoryNode = parse(&json)?;
		node.validate()?;
		Ok(node)
	}

	async fn seal_put(
		&self,
		epoch: Epoch,
		node: &DirectoryNode,
		out: &mut Vec<ObjectName>,
	) -> Result<ObjectName> {
		let key = self.keyring.get(epoch)?;
		let sealed = seal_index(
			&derive(key),
			epoch,
			IndexAad::Directory { drive: self.drive },
			&canonicalize(node)?,
			&mut OsEntropy,
		);
		self.store
			.put_object(&sealed.name, Bytes::from(sealed.bytes))
			.await?;
		out.push(sealed.name);
		Ok(sealed.name)
	}

	/// Seals one directory's entries, split into pages when there are more
	/// than one node holds.
	async fn write_entries(
		&self,
		epoch: Epoch,
		entries: Vec<DirEntry>,
		out: &mut Vec<ObjectName>,
	) -> Result<ObjectName> {
		if entries.len() <= PAGE_ENTRIES {
			let mut entries = entries;
			entries.sort_by(|a, b| a.name().as_bytes().cmp(b.name().as_bytes()));
			return self
				.seal_put(epoch, &DirectoryNode::with_entries(entries), out)
				.await;
		}
		let mut pages = Vec::new();
		for page in paginate(entries) {
			pages.push(
				self.seal_put(epoch, &DirectoryNode::with_entries(page), out)
					.await?,
			);
		}
		self.seal_put(epoch, &DirectoryNode::with_pages(pages), out)
			.await
	}
}

/// The tree of one root, edited in memory.
pub struct Tree {
	root: Dir,
}

fn split(path: &str) -> Vec<&str> {
	path.split('/').filter(|p| !p.is_empty()).collect()
}

impl Tree {
	pub fn new(root: ObjectName) -> Self {
		Self {
			root: Dir::stored(root),
		}
	}

	async fn load<'d>(
		nodes: &Nodes<'_>,
		dir: &'d mut Dir,
	) -> Result<&'d mut BTreeMap<String, Slot>> {
		if dir.entries.is_none() {
			let name = dir
				.stored
				.ok_or_else(|| BackupError::State("unloaded directory without a name".into()))?;
			let entries = nodes
				.read(&name)
				.await?
				.into_iter()
				.map(|e| {
					let key = e.name().to_owned();
					let slot = match e {
						DirEntry::Directory { directory, .. } => {
							Slot::Dir(Box::new(Dir::stored(directory)))
						}
						other => Slot::Leaf(other),
					};
					(key, slot)
				})
				.collect();
			dir.entries = Some(entries);
		}
		Ok(dir.entries.as_mut().expect("loaded above"))
	}

	/// The directory at `parts`, loading on the way. With `create`, missing
	/// directories are made, and a file or tombstone in the way is replaced
	/// by a directory; without it, `None` when the path is not a directory.
	async fn dir_mut<'t>(
		&'t mut self,
		nodes: &Nodes<'_>,
		parts: &[&str],
		create: bool,
	) -> Result<Option<&'t mut Dir>> {
		let mut dir = &mut self.root;
		for part in parts {
			let entries = Self::load(nodes, dir).await?;
			let is_dir = matches!(entries.get(*part), Some(Slot::Dir(_)));
			if !is_dir {
				if !create {
					return Ok(None);
				}
				entries.insert((*part).to_owned(), Slot::Dir(Box::new(Dir::empty())));
				dir.dirty = true;
			}
			let Some(Slot::Dir(next)) = dir.entries.as_mut().expect("loaded above").get_mut(*part)
			else {
				unreachable!("a directory was just ensured");
			};
			dir = next;
		}
		Ok(Some(dir))
	}

	/// The entry at `path`. A directory comes back as a `Directory` entry
	/// with its stored name, or a zero name when it was made in this run.
	pub async fn get(&mut self, nodes: &Nodes<'_>, path: &str) -> Result<Option<DirEntry>> {
		let parts = split(path);
		let Some((last, parents)) = parts.split_last() else {
			return Ok(None);
		};
		let Some(dir) = self.dir_mut(nodes, parents, false).await? else {
			return Ok(None);
		};
		let entries = Self::load(nodes, dir).await?;
		Ok(entries.get(*last).map(|slot| match slot {
			Slot::Leaf(e) => e.clone(),
			Slot::Dir(d) => DirEntry::Directory {
				name: (*last).to_owned(),
				directory: d.stored.unwrap_or(ObjectName::from_bytes([0; 32])),
			},
		}))
	}

	/// Puts a leaf entry (file, symlink or tombstone) at `path`, making
	/// parent directories as needed. The entry's own name must be the
	/// path's last component.
	pub async fn set(&mut self, nodes: &Nodes<'_>, path: &str, entry: DirEntry) -> Result<()> {
		let parts = split(path);
		let Some((last, parents)) = parts.split_last() else {
			return Err(BackupError::Source("empty path".into()));
		};
		debug_assert_eq!(entry.name(), *last);
		let dir = self.dir_mut(nodes, parents, true).await?.expect("created");
		Self::load(nodes, dir)
			.await?
			.insert((*last).to_owned(), Slot::Leaf(entry));
		dir.dirty = true;
		Ok(())
	}

	/// Makes sure a directory exists at `path`.
	pub async fn mkdir(&mut self, nodes: &Nodes<'_>, path: &str) -> Result<()> {
		let parts = split(path);
		if parts.is_empty() {
			return Ok(());
		}
		self.dir_mut(nodes, &parts, true).await?;
		Ok(())
	}

	/// Deletes `path`. A file becomes a tombstone, a symlink goes away, and
	/// a directory has every file below it tombstoned. Returns the paths of
	/// files tombstoned.
	pub async fn delete(
		&mut self,
		nodes: &Nodes<'_>,
		path: &str,
		at: &Timestamp,
	) -> Result<Vec<String>> {
		let parts = split(path);
		let Some((last, parents)) = parts.split_last() else {
			return Ok(Vec::new());
		};
		let Some(dir) = self.dir_mut(nodes, parents, false).await? else {
			return Ok(Vec::new());
		};
		let entries = Self::load(nodes, dir).await?;
		let mut gone = Vec::new();
		match entries.get_mut(*last) {
			None | Some(Slot::Leaf(DirEntry::Tombstone { .. })) => return Ok(gone),
			Some(Slot::Leaf(DirEntry::Symlink { .. })) => {
				entries.remove(*last);
			}
			Some(Slot::Leaf(file)) => {
				*file = tombstone(file, at);
				gone.push(path.to_owned());
			}
			Some(Slot::Dir(sub)) => {
				Box::pin(Self::tombstone_all(
					nodes,
					sub,
					path.to_owned(),
					at,
					&mut gone,
				))
				.await?;
			}
		}
		dir.dirty = true;
		Ok(gone)
	}

	async fn tombstone_all(
		nodes: &Nodes<'_>,
		dir: &mut Dir,
		prefix: String,
		at: &Timestamp,
		gone: &mut Vec<String>,
	) -> Result<()> {
		let entries = Self::load(nodes, dir).await?;
		let mut changed = false;
		let mut keep = BTreeMap::new();
		for (name, slot) in std::mem::take(entries) {
			let child = format!("{prefix}/{name}");
			let slot = match slot {
				Slot::Leaf(file @ DirEntry::File { .. }) => {
					changed = true;
					gone.push(child);
					Slot::Leaf(tombstone(&file, at))
				}
				Slot::Leaf(DirEntry::Symlink { .. }) => {
					changed = true;
					continue;
				}
				Slot::Dir(mut sub) => {
					let before = gone.len();
					Box::pin(Self::tombstone_all(nodes, &mut sub, child, at, gone)).await?;
					changed |= gone.len() > before || sub.dirty;
					Slot::Dir(sub)
				}
				other => other,
			};
			keep.insert(name, slot);
		}
		*dir.entries.as_mut().expect("loaded") = keep;
		dir.dirty |= changed;
		Ok(())
	}

	/// Every file and symlink entry below `path`, with its path. An empty
	/// `path` is the root, and a path that is not a directory has none.
	pub async fn leaves(
		&mut self,
		nodes: &Nodes<'_>,
		path: &str,
	) -> Result<Vec<(String, DirEntry)>> {
		let mut out = Vec::new();
		if let Some(dir) = self.dir_mut(nodes, &split(path), false).await? {
			Box::pin(Self::collect(nodes, dir, path.to_owned(), &mut out)).await?;
		}
		Ok(out)
	}

	async fn collect(
		nodes: &Nodes<'_>,
		dir: &mut Dir,
		prefix: String,
		out: &mut Vec<(String, DirEntry)>,
	) -> Result<()> {
		let entries = Self::load(nodes, dir).await?;
		for (name, slot) in entries.iter_mut() {
			let path = if prefix.is_empty() {
				name.clone()
			} else {
				format!("{prefix}/{name}")
			};
			match slot {
				Slot::Leaf(e @ (DirEntry::File { .. } | DirEntry::Symlink { .. })) => {
					out.push((path, e.clone()))
				}
				Slot::Dir(sub) => Box::pin(Self::collect(nodes, sub, path, out)).await?,
				_ => {}
			}
		}
		Ok(())
	}

	/// Seals every edited directory, children first, and returns the root
	/// directory's name and every object written.
	pub async fn write(
		&mut self,
		nodes: &Nodes<'_>,
		epoch: Epoch,
	) -> Result<(ObjectName, Vec<ObjectName>)> {
		let mut out = Vec::new();
		let name = Box::pin(Self::write_dir(nodes, epoch, &mut self.root, &mut out)).await?;
		Ok((name, out))
	}

	async fn write_dir(
		nodes: &Nodes<'_>,
		epoch: Epoch,
		dir: &mut Dir,
		out: &mut Vec<ObjectName>,
	) -> Result<ObjectName> {
		if !needs_write(dir) {
			if let Some(name) = dir.stored {
				return Ok(name);
			}
		}
		let entries = dir
			.entries
			.as_mut()
			.ok_or_else(|| BackupError::State("edited directory was never loaded".into()))?;
		let mut list = Vec::with_capacity(entries.len());
		for (name, slot) in entries.iter_mut() {
			list.push(match slot {
				Slot::Leaf(e) => e.clone(),
				Slot::Dir(sub) => DirEntry::Directory {
					name: name.clone(),
					directory: Box::pin(Self::write_dir(nodes, epoch, sub, out)).await?,
				},
			});
		}
		let name = nodes.write_entries(epoch, list, out).await?;
		dir.stored = Some(name);
		dir.dirty = false;
		Ok(name)
	}
}

fn needs_write(dir: &Dir) -> bool {
	dir.dirty
		|| dir.stored.is_none()
		|| dir.entries.as_ref().is_some_and(|entries| {
			entries.values().any(|slot| match slot {
				Slot::Dir(sub) => needs_write(sub),
				Slot::Leaf(_) => false,
			})
		})
}

fn tombstone(file: &DirEntry, at: &Timestamp) -> DirEntry {
	match file {
		DirEntry::File {
			name,
			file_manifest,
			file_version_id,
			..
		} => DirEntry::Tombstone {
			name: name.clone(),
			deleted_at: at.clone(),
			last_file_version_id: *file_version_id,
			last_file_manifest: *file_manifest,
		},
		other => other.clone(),
	}
}
