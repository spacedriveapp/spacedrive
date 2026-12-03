//! # Revocation
//!
//! A device is revoked by a new device list version without it, signed by a
//! listed device and carrying the root position the revoker verified as
//! `root_basis`. Readers then reject the removed device's roots above that
//! position.
//!
//! The revoker then commits a root citing the removal straight away. Until
//! one does, a reader that never fetched the removal finds it only through
//! the device list head, which the removed device can still overwrite on a
//! plain bucket with a sibling version that lists it. Once a root cites the
//! removal, that sibling and the removal are both cited, so such a reader
//! sees a fork and refuses instead of following the sibling. The two commits
//! are separate on a bucket, so a revoke that stopped between them is run
//! again: it finds the committed removal and only commits the citing root.
//! When the removed device landed a root in that gap, the root head is one
//! the removal refuses. The rerun then commits a repair root over it
//! ([`super::supersede`]), which cites the removal in the same commit. A
//! root head below the root the removal pinned was rolled back, so the rerun
//! refuses it rather than cite on top and drop the pinned root.
//!
//! On a plain bucket the removed device's key can still sign a sibling of
//! any version that listed it until it loses write access, so revocation is
//! complete only after the bucket write credentials are rotated, and new
//! writes are out of its reach only after a drive key rotation. The outcome
//! says both. On a hosted backend the device's registration and tokens must
//! be revoked before the removal commits; that is the hosted provider's job,
//! so a hosted removal is refused here.

use sd_backup_format::entropy::OsEntropy;
use sd_backup_format::ids::{DeviceId, ObjectName, Version};
use sd_backup_format::keys::Keyring;
use sd_backup_format::model::{RootBasis, RootKind, RootRecord};
use sd_backup_format::object::name_of;

use super::chain::{pinned_above, pinned_root, replaces_removal_basis, root_accepted, Pin};
use super::registry::{Devices, ListView, COMMIT_ATTEMPTS};
use super::supersede::RootRepair;
use super::{DeviceError, Result};
use crate::commit::{commit_root_leased, find_root_version};
use crate::drive::{now, HEAD_SEARCH_CAP};
use crate::keys::DeviceKeys;
use crate::lease::Lease;
use crate::store::{CommitContext, CommitOutcome, Head, StoreKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevokeOutcome {
	pub name: ObjectName,
	pub version: Version,
	/// The store is a plain bucket: rotate its write credentials, or the
	/// removed device can still publish a sibling version.
	pub rotate_bucket_credentials: bool,
	/// Rotate the drive key so new objects are unreadable to the removed
	/// device. Its old wrapped keys stay in the store, since a copy may
	/// already exist.
	pub rotate_drive_key: bool,
	/// The repair root this revoke committed over a root head the removal
	/// refuses, such as one the removed device landed between the removal
	/// and its citing root.
	pub repaired_root: Option<RootRepair>,
}

impl Devices {
	pub(super) fn refuse_hosted_removal(&self) -> Result<()> {
		match self.store.info().kind {
			StoreKind::Bucket => Ok(()),
			StoreKind::Cloud => Err(DeviceError::HostedRevocation),
		}
	}

	/// Approve and rotate write wraps one at a time. A hosted store takes
	/// them only as one create-only batch, so a partial write there would
	/// list a device it cannot open, or leave a rotation half done.
	pub(super) fn refuse_hosted_wraps(&self) -> Result<()> {
		match self.store.info().kind {
			StoreKind::Bucket => Ok(()),
			StoreKind::Cloud => Err(DeviceError::HostedWraps),
		}
	}

	/// Removes `target` from the device list and commits a root citing the
	/// removal.
	///
	/// `basis` is the root position this device verified as highest. When
	/// it is `None` the root head is read and accepted first.
	///
	/// Running it again for a device that is already removed on the current
	/// line commits nothing new to the list. It only makes sure a root cites
	/// that removal, which finishes a revoke that stopped between its two
	/// commits.
	pub async fn revoke_device(
		&self,
		target: &DeviceId,
		basis: Option<RootBasis>,
	) -> Result<RevokeOutcome> {
		if target == &self.device {
			return Err(DeviceError::SelfRemoval);
		}
		self.refuse_hosted_removal()?;
		let keyring = self.keyring().await?;
		let keys = self.device_keys().await?;
		let mut basis = basis;
		for _ in 0..COMMIT_ATTEMPTS {
			let view = self.ordinary_base(&keyring, &keys).await?;
			let cur = view.current().expect("ordinary base has a current version");
			let parent = view.held.list(&cur).expect("held").clone();
			if parent.device(target).is_none() {
				let (name, version) = removal_on_line(&view, &cur, target)
					.ok_or_else(|| DeviceError::UnknownDevice(target.clone()))?;
				return self
					.cite_removal(&keyring, &keys, target, name, version)
					.await;
			}
			let basis = match &basis {
				Some(b) => b.clone(),
				None => {
					let b = self.root_basis(&keyring).await?;
					basis = Some(b.clone());
					b
				}
			};
			let chain = self.chain(&view.held);
			if let Some(pinned) = pinned_above(&chain, basis.version) {
				return Err(DeviceError::HeadBelowRemovalBasis {
					head: basis.version.0,
					basis: pinned.0,
				});
			}
			if !matches!(pinned_root(&chain, basis.version), Pin::Absent)
				&& pinned_root(&chain, basis.version) != Pin::Root(basis.hash)
			{
				return Err(DeviceError::NoRootBasis);
			}
			drop(chain);
			let number = Self::next(parent.version)?;
			let devices = parent
				.devices
				.iter()
				.filter(|e| &e.device_id != target)
				.cloned()
				.collect();
			let mut list = self.draft((&cur, &parent), number, devices);
			list.root_basis = Some(basis);
			if let Some(name) = self
				.commit(&keyring, &keys.signing, list, number, &view)
				.await?
			{
				tracing::info!(device = %target.as_str(), version = number.0, "revoked device");
				return self
					.cite_removal(&keyring, &keys, target, name, number)
					.await;
			}
		}
		Err(DeviceError::RetriesExhausted(COMMIT_ATTEMPTS))
	}

	/// Commits a root citing `removal`, or the current version above it, on
	/// top of the root head, unless the head already cites one of them.
	///
	/// The new root changes nothing but the citation: it keeps the head's
	/// tree, authority and minimum client version. A head that moved in the
	/// meantime is read again and built on, the same way an upload rebases.
	async fn cite_removal(
		&self,
		keyring: &Keyring,
		keys: &DeviceKeys,
		target: &DeviceId,
		removal: ObjectName,
		version: Version,
	) -> Result<RevokeOutcome> {
		let lease = self.write_lease().await?;
		let result = self
			.cite_removal_under(keyring, keys, target, removal, version, lease.as_ref())
			.await;
		if let Some(lease) = lease {
			lease.release().await;
		}
		result
	}

	/// The citation itself, run under `lease`. The citing root reuses the
	/// head's tree, which the head it commits on reaches.
	async fn cite_removal_under(
		&self,
		keyring: &Keyring,
		keys: &DeviceKeys,
		target: &DeviceId,
		removal: ObjectName,
		version: Version,
		lease: Option<&Lease>,
	) -> Result<RevokeOutcome> {
		let outcome = RevokeOutcome {
			name: removal,
			version,
			rotate_bucket_credentials: self.store.info().kind == StoreKind::Bucket,
			rotate_drive_key: true,
			repaired_root: None,
		};
		for _ in 0..COMMIT_ATTEMPTS {
			let head = self
				.store
				.read_head(Head::Root)
				.await?
				.ok_or(DeviceError::NoRootBasis)?;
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
			self.walk_down(keyring, head_name, &record).await?;
			let view = self.refresh_with(keyring).await?;
			if view.forked() {
				return Err(DeviceError::Forked);
			}
			let cur = view.current().ok_or(DeviceError::NoVerifiedVersion)?;
			let list = view.held.list(&cur).expect("held");
			if !view.held.line(&cur).contains(&removal) {
				return Err(DeviceError::RemovalNotCurrent);
			}
			if list.device(&self.device) != Some(&Self::own_entry(keys, &self.device)) {
				return Err(DeviceError::NotListed);
			}
			// The removed device can still write the root head on a bucket, so
			// only an accepted head counts as a citation or a base.
			let chain = self.chain(&view.held);
			if let Some(basis) = pinned_above(&chain, record.version) {
				return Err(DeviceError::HeadBelowRemovalBasis {
					head: record.version.0,
					basis: basis.0,
				});
			}
			if root_accepted(&chain, &view.fork, &head_name) != Some(true)
				|| replaces_removal_basis(&chain, &head_name, &record)
			{
				drop(chain);
				// The repair cites the current version, which is the removal or
				// a later one on its line, so it is the citation as well.
				let repair = self
					.repair_root_under(keyring, keys, lease)
					.await?
					.ok_or(DeviceError::RootNeedsRepair)?;
				tracing::info!(
					device = %target.as_str(),
					root = repair.version.0,
					"superseded a root the removal does not accept"
				);
				return Ok(RevokeOutcome {
					repaired_root: Some(repair),
					..outcome
				});
			}
			let cited = record.device_list_hash;
			if cited == removal || view.held.is_ancestor(&removal, &cited) {
				return Ok(outcome);
			}
			let (epoch, _) = keyring
				.current()
				.ok_or(DeviceError::Backup(crate::BackupError::NoKeyring))?;
			let citing = RootRecord {
				format: sd_backup_format::SPEC_VERSION,
				kind: RootKind,
				drive_id: self.drive,
				incarnation: self.incarnation,
				version: Self::next(record.version)?,
				parent_version: Some(record.version),
				prior_root_hash: Some(head_name),
				created_at: now(),
				author_device_id: self.device.clone(),
				key_epoch: epoch,
				authority_epoch: record.authority_epoch,
				authority_holder: record.authority_holder.clone(),
				device_list_version: list.version,
				device_list_hash: cur,
				min_client_version: record.min_client_version.clone(),
				root: record.root,
				supersedes: None,
				signature: None,
			};
			let committed = commit_root_leased(
				self.store.as_ref(),
				keyring,
				&keys.signing,
				citing,
				Some(head.tag),
				CommitContext {
					expected_epoch: record.authority_epoch,
					..CommitContext::default()
				},
				&mut OsEntropy,
				lease,
			)
			.await;
			let (committed, citing, sealed) = match committed {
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
					device = %target.as_str(),
					root = citing.version.0,
					list = citing.device_list_version.0,
					"committed a root citing the removal"
				);
				self.note_root(sealed.name, citing);
				return Ok(outcome);
			}
		}
		Err(DeviceError::RetriesExhausted(COMMIT_ATTEMPTS))
	}
}

/// The nearest version on `cur`'s line that dropped `target` from its
/// parent, with its number.
fn removal_on_line(
	view: &ListView,
	cur: &ObjectName,
	target: &DeviceId,
) -> Option<(ObjectName, Version)> {
	view.held.line(cur).into_iter().find_map(|y| {
		let list = view.held.list(&y)?;
		let parent = view.held.list(&list.parent_hash?)?;
		(parent.device(target).is_some() && list.device(target).is_none())
			.then_some((y, list.version))
	})
}
