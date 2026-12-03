//! # Root repair
//!
//! A root head the device list rules refuse stops every writer: an upload
//! will not build on it and a revoke will not count it as a citation. On a
//! plain bucket the usual cause is a removed device that still holds write
//! credentials and lands a root above the position its removal was based
//! on, for example between the removal and the root that cites it.
//!
//! The invalid head is never deleted. The repair commits a new root on top
//! of it that names it in `supersedes` and as `prior_root_hash`, takes the
//! next version number, and gives the last valid root below it as
//! `parent_version`. Its tree is the last valid root's tree with the changes
//! of every skipped root whose author the current device list still holds
//! applied again in order. Roots by anyone else, such as the removed device,
//! are left out, and their content stays reachable through the superseded
//! head until retention passes it. The repair cites the current device list
//! version, so it also cites a removal that made the head invalid.
//!
//! A removal pins the root it was based on by hash. When the removed device
//! swapped that root for its own at the same version, the pinned root is on
//! none of the head's prior links, so the repair skips the swapped root and
//! everything above it and builds on the pinned root by its hash. Readers
//! find the repair's parent the same way.
//!
//! A head below a removal's pinned root was rolled back, and building on it
//! would drop the pinned root from the history, so the repair refuses it.
//!
//! Running it again on a repaired head commits nothing, and a repair that
//! lost the head race reads the head again before it retries.

use std::collections::BTreeMap;

use sd_backup_format::entropy::OsEntropy;
use sd_backup_format::ids::{DeviceId, ObjectName, Version};
use sd_backup_format::keys::Keyring;
use sd_backup_format::model::{DirEntry, RootKind, RootRecord};
use sd_backup_format::object::name_of;

use super::chain::{
	pinned_above, pinned_root, replaces_removal_basis, root_accepted, root_signed_by, Chain,
	ForkState, Pin,
};
use super::registry::{Devices, COMMIT_ATTEMPTS};
use super::{DeviceError, Result};
use crate::commit::{commit_root_leased, find_root_version, open_root_at, prior_position};
use crate::drive::{now, HEAD_SEARCH_CAP};
use crate::keys::DeviceKeys;
use crate::lease::Lease;
use crate::store::{CommitContext, CommitOutcome, Head, StoreError};
use crate::upload::tree::{Nodes, Tree};

/// How many stored roots below an invalid head the repair reads before it
/// gives up looking for a valid one.
pub const REPAIR_WALK_CAP: usize = 1024;

/// A repair root this device committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootRepair {
	pub name: ObjectName,
	pub version: Version,
	/// The invalid head the repair supersedes.
	pub superseded: ObjectName,
	/// The last valid root, whose tree the repair builds on.
	pub parent: ObjectName,
	pub parent_version: Version,
	/// Skipped roots whose changes the repair kept, oldest first.
	pub rebased: Vec<(Version, DeviceId)>,
	/// Skipped roots whose changes the repair left out, oldest first. Their
	/// content stays reachable through `superseded` until retention passes it.
	pub excluded: Vec<(Version, DeviceId)>,
}

impl Devices {
	/// Supersedes the root head when the device list rules refuse it.
	///
	/// `None` means the head is accepted, or the drive has no root yet.
	/// Refuses while the device list is forked, when this device is not
	/// listed, with [`DeviceError::HeadBelowRemovalBasis`] when the head
	/// is below the root a verified removal pinned, and with
	/// [`DeviceError::RootNeedsRepair`] when no valid root can be found below
	/// the head on its own prior links or as a pinned root.
	pub async fn repair_root(&self) -> Result<Option<RootRepair>> {
		let keyring = self.keyring().await?;
		let keys = self.device_keys().await?;
		self.repair_root_with(&keyring, &keys).await
	}

	pub(super) async fn repair_root_with(
		&self,
		keyring: &Keyring,
		keys: &DeviceKeys,
	) -> Result<Option<RootRepair>> {
		let lease = self.write_lease().await?;
		let result = self.repair_root_under(keyring, keys, lease.as_ref()).await;
		if let Some(lease) = lease {
			lease.release().await;
		}
		result
	}

	/// The repair itself, run under `lease`. Its root reuses the last valid
	/// root's tree and objects of the skipped roots, none of which the head
	/// it commits on reaches for certain, so each is checked after the
	/// fence.
	pub(super) async fn repair_root_under(
		&self,
		keyring: &Keyring,
		keys: &DeviceKeys,
		lease: Option<&Lease>,
	) -> Result<Option<RootRepair>> {
		for _ in 0..COMMIT_ATTEMPTS {
			let Some(head) = self.store.read_head(Head::Root).await? else {
				return Ok(None);
			};
			let head_name = name_of(&head.bytes);
			let record = find_root_version(
				keyring,
				self.drive,
				self.incarnation,
				&head_name,
				&head.bytes,
				self.root_hint(),
				HEAD_SEARCH_CAP,
			)
			.map_err(|_| DeviceError::NoRootBasis)?;
			self.note_root(head_name, record.clone());
			let view = self.refresh_with(keyring).await?;
			if view.forked() {
				return Err(DeviceError::Forked);
			}
			let cur = view.current().ok_or(DeviceError::NoVerifiedVersion)?;
			let list = view.held.list(&cur).expect("held").clone();
			if list.device(&self.device) != Some(&Self::own_entry(keys, &self.device)) {
				return Err(DeviceError::NotListed);
			}
			let walked = self.walk_down(keyring, head_name, &record).await?;
			let view = self.refresh_with(keyring).await?;
			if view.forked() {
				return Err(DeviceError::Forked);
			}
			if view.current() != Some(cur) {
				continue;
			}
			let chain = self.chain(&view.held);
			if let Some(basis) = pinned_above(&chain, record.version) {
				return Err(DeviceError::HeadBelowRemovalBasis {
					head: record.version.0,
					basis: basis.0,
				});
			}
			if valid(&chain, &view.fork, &head_name) {
				return Ok(None);
			}
			// A root at a pinned position under another hash is the swapped
			// basis: the repair builds on the pinned root instead. Removals
			// that pin different roots leave nothing safe to build on.
			let mut found = None;
			for (i, (n, r)) in walked.iter().enumerate() {
				match pinned_root(&chain, r.version) {
					Pin::Conflict => break,
					Pin::Root(p) if p != *n => {
						found = Some((i, Some(p)));
						break;
					}
					_ if valid(&chain, &view.fork, n) => {
						found = Some((i, None));
						break;
					}
					_ => {}
				}
			}
			drop(chain);
			let Some((at, pinned)) = found else {
				return Err(DeviceError::RootNeedsRepair);
			};
			let (skip, parent, base) = match pinned {
				None => (at, walked[at].0, walked[at].1.clone()),
				Some(p) => {
					let version = walked[at].1.version;
					let bytes = self.store.get_object(&p, None).await?;
					let rec =
						open_root_at(keyring, self.drive, self.incarnation, &p, &bytes, version)
							.map_err(|_| DeviceError::RootNeedsRepair)?;
					self.note_root(p, rec.clone());
					(at + 1, p, rec)
				}
			};
			let view = self.refresh_with(keyring).await?;
			let chain = self.chain(&view.held);
			if !valid(&chain, &view.fork, &parent) {
				return Err(DeviceError::RootNeedsRepair);
			}
			// A root a removal pinned at or above the parent must be the parent
			// or one the repair skips. One off this chain holds honest content
			// the repair could not keep, so it stops instead.
			let off_chain = view.held.lists().any(|(n, l)| {
				chain.is_valid(n)
					&& l.list.root_basis.as_ref().is_some_and(|b| {
						b.version >= base.version
							&& b.hash != parent && !walked[..skip].iter().any(|(w, _)| *w == b.hash)
					})
			});
			drop(chain);
			if off_chain {
				return Err(DeviceError::RootNeedsRepair);
			}
			tracing::warn!(
				superseded = record.version.0,
				parent = base.version.0,
				"the root head is refused under the device list; superseding it"
			);

			let (epoch, _) = keyring
				.current()
				.ok_or(DeviceError::Backup(crate::BackupError::NoKeyring))?;
			let nodes = Nodes {
				store: self.store.as_ref(),
				keyring,
				drive: self.drive,
			};
			let mut tree = Tree::new(base.root);
			let mut rebased = Vec::new();
			let mut excluded = Vec::new();
			let mut replayed = BTreeMap::new();
			// Oldest first, so a later change lands over an earlier one.
			for i in (0..skip).rev() {
				let (_, skipped) = &walked[i];
				let below = if i + 1 == skip {
					&base
				} else {
					&walked[i + 1].1
				};
				let author = skipped.author_device_id.clone();
				let listed = list
					.device(&author)
					.is_some_and(|e| root_signed_by(skipped, &e.signing_public_key));
				// The swapped root replaced the pinned one rather than changing
				// it, so none of its content is the author's change to keep.
				let swapped = pinned.is_some() && i == at;
				if listed && !swapped {
					reapply(&mut tree, &nodes, below.root, skipped.root, &mut replayed).await?;
					rebased.push((skipped.version, author));
				} else {
					excluded.push((skipped.version, author));
				}
			}
			let root_dir = if rebased.is_empty() {
				base.root
			} else {
				tree.write(&nodes, epoch).await?.0
			};
			// A collector deletes parents before children, so a present
			// directory or manifest stands for everything below it. A replayed
			// manifest a later skipped root replaced is not in the repair.
			let mut reused = vec![base.root];
			for (path, manifest) in &replayed {
				let kept = match tree.get(&nodes, path).await? {
					Some(DirEntry::File { file_manifest, .. }) => file_manifest == *manifest,
					Some(DirEntry::Tombstone {
						last_file_manifest, ..
					}) => last_file_manifest == *manifest,
					_ => false,
				};
				if kept {
					reused.push(*manifest);
				}
			}
			let present = self.store.have_objects(&reused).await?;
			let missing = present.iter().filter(|p| !**p).count();
			if missing > 0 {
				return Err(DeviceError::ReusedObjectsMissing(missing));
			}

			let repair = RootRecord {
				format: sd_backup_format::SPEC_VERSION,
				kind: RootKind,
				drive_id: self.drive,
				incarnation: self.incarnation,
				version: Self::next(record.version)?,
				parent_version: Some(base.version),
				prior_root_hash: Some(head_name),
				created_at: now(),
				author_device_id: self.device.clone(),
				key_epoch: epoch,
				authority_epoch: base.authority_epoch,
				authority_holder: base.authority_holder.clone(),
				device_list_version: list.version,
				device_list_hash: cur,
				min_client_version: base.min_client_version.clone(),
				root: root_dir,
				supersedes: Some(head_name),
				signature: None,
			};
			let committed = commit_root_leased(
				self.store.as_ref(),
				keyring,
				&keys.signing,
				repair,
				Some(head.tag),
				CommitContext {
					expected_epoch: record.authority_epoch,
					..CommitContext::default()
				},
				&mut OsEntropy,
				lease,
			)
			.await;
			let (committed, repair, sealed) = match committed {
				Err(crate::BackupError::LeaseLapsed) => {
					if let Some(lease) = lease {
						lease.refence_if_lapsed().await?;
					}
					continue;
				}
				other => other?,
			};
			if let CommitOutcome::Committed { .. } = committed {
				tracing::info!(
					root = repair.version.0,
					superseded = record.version.0,
					parent = base.version.0,
					kept = rebased.len(),
					left_out = excluded.len(),
					"committed a repair root"
				);
				self.note_root(sealed.name, repair.clone());
				return Ok(Some(RootRepair {
					name: sealed.name,
					version: repair.version,
					superseded: head_name,
					parent,
					parent_version: base.version,
					rebased,
					excluded,
				}));
			}
		}
		Err(DeviceError::RetriesExhausted(COMMIT_ATTEMPTS))
	}

	/// Holds the stored roots below the root head `head` that a removal
	/// could have made invalid, so a verdict on the head covers its chain
	/// as well as its own author.
	///
	/// A root on a refused root is refused too, but a reader that holds
	/// only the head cannot see that: a still-listed device may have built
	/// on the removed device's root before it fetched the removal. Only a
	/// removal refuses a root that was once accepted, so without one there
	/// is nothing to walk, and the walk stops at the newest removal's basis
	/// or at a root an earlier walk already reached.
	pub async fn hold_head_chain(
		&self,
		keyring: &Keyring,
		head: ObjectName,
		record: &RootRecord,
	) -> Result<()> {
		self.walk(keyring, head, record, true).await.map(|_| ())
	}

	/// The stored roots from the head down its prior links, head first,
	/// each held as a citation so the chain rules can judge it. A root on an
	/// invalid one is invalid too, so the head's verdict is only as good as
	/// this walk. It stops at a root a verified removal pinned as its basis,
	/// at a root no higher than the newest removal's basis, at the first
	/// root, or at the cap.
	pub(super) async fn walk_down(
		&self,
		keyring: &Keyring,
		head: ObjectName,
		record: &RootRecord,
	) -> Result<Vec<(ObjectName, RootRecord)>> {
		self.walk(keyring, head, record, false).await
	}

	/// [`Self::walk_down`]. A walk `for_verdict` only needs the chain held,
	/// so it also stops at a root an earlier complete walk reached, and
	/// does not walk at all while no removal exists.
	async fn walk(
		&self,
		keyring: &Keyring,
		head: ObjectName,
		record: &RootRecord,
		for_verdict: bool,
	) -> Result<Vec<(ObjectName, RootRecord)>> {
		let view = self.refresh_with(keyring).await?;
		let chain = self.chain(&view.held);
		let pins: BTreeMap<ObjectName, Version> = view
			.held
			.lists()
			.filter(|(n, _)| chain.is_valid(n))
			.filter_map(|(_, l)| l.list.root_basis.as_ref().map(|b| (b.hash, b.version)))
			.collect();
		drop(chain);
		let mut out = vec![(head, record.clone())];
		if for_verdict && pins.is_empty() {
			return Ok(out);
		}
		// Roots at or below the newest removal's basis were verified by the
		// device that signed it, so the walk need not go deeper.
		let floor = pins.values().max().copied().unwrap_or(Version(0));
		let mut complete = false;
		while out.len() < REPAIR_WALK_CAP {
			let (name, at) = out.last().expect("not empty");
			if pins.contains_key(name)
				|| at.version <= floor
				|| (for_verdict && self.is_linked(name))
			{
				complete = true;
				break;
			}
			let Some((prior, version)) = prior_position(at) else {
				complete = true;
				break;
			};
			if version >= at.version {
				break;
			}
			let bytes = match self.store.get_object(&prior, None).await {
				Ok(bytes) => bytes,
				Err(StoreError::NotFound) => break,
				Err(e) => return Err(e.into()),
			};
			let Ok(next) = open_root_at(
				keyring,
				self.drive,
				self.incarnation,
				&prior,
				&bytes,
				version,
			) else {
				break;
			};
			self.note_root(prior, next.clone());
			out.push((prior, next));
		}
		if complete {
			self.mark_linked(out.iter().map(|(n, _)| *n));
		}
		Ok(out)
	}
}

/// Whether the device list rules accept `name` as a root to build on.
fn valid(chain: &Chain, fork: &ForkState, name: &ObjectName) -> bool {
	let Some(record) = chain.held().roots.get(name) else {
		return false;
	};
	root_accepted(chain, fork, name) == Some(true) && !replaces_removal_basis(chain, name, record)
}

/// Applies onto `tree` what changed between the trees `before` and `after`,
/// directories included. Paths that went away or changed between a
/// directory and a leaf are removed first, so a leaf replaced by a
/// directory cannot take the new directory's contents with it. Then new
/// directories are made and new or changed leaves, tombstones included, are
/// set.
async fn reapply(
	tree: &mut Tree,
	nodes: &Nodes<'_>,
	before: ObjectName,
	after: ObjectName,
	replayed: &mut BTreeMap<String, ObjectName>,
) -> Result<()> {
	if before == after {
		return Ok(());
	}
	let old = listing(nodes, before).await?;
	let new = listing(nodes, after).await?;
	let at = now();
	for (path, was) in &old {
		let gone = matches!(
			(was, new.get(path)),
			(_, None) | (Node::Dir, Some(Node::Leaf(_))) | (Node::Leaf(_), Some(Node::Dir))
		);
		if gone {
			tree.delete(nodes, path, &at).await?;
		}
	}
	for (path, node) in &new {
		match node {
			Node::Dir => {
				if old.get(path) != Some(&Node::Dir) {
					tree.mkdir(nodes, path).await?;
				}
			}
			Node::Leaf(entry) => {
				if old.get(path) != Some(node) {
					match entry {
						DirEntry::File { file_manifest, .. } => {
							replayed.insert(path.clone(), *file_manifest);
						}
						DirEntry::Tombstone {
							last_file_manifest, ..
						} => {
							replayed.insert(path.clone(), *last_file_manifest);
						}
						_ => {
							replayed.remove(path);
						}
					}
					tree.set(nodes, path, entry.clone()).await?;
				}
			}
		}
	}
	Ok(())
}

#[derive(PartialEq)]
enum Node {
	Dir,
	Leaf(DirEntry),
}

/// Every path below the directory `root`, parents before children.
async fn listing(nodes: &Nodes<'_>, root: ObjectName) -> Result<BTreeMap<String, Node>> {
	let mut out = BTreeMap::new();
	let mut stack = vec![(root, String::new())];
	while let Some((dir, prefix)) = stack.pop() {
		for entry in nodes.read(&dir).await? {
			let path = if prefix.is_empty() {
				entry.name().to_owned()
			} else {
				format!("{prefix}/{}", entry.name())
			};
			match entry {
				DirEntry::Directory { directory, .. } => {
					out.insert(path.clone(), Node::Dir);
					stack.push((directory, path));
				}
				leaf => {
					out.insert(path, Node::Leaf(leaf));
				}
			}
		}
	}
	Ok(out)
}
