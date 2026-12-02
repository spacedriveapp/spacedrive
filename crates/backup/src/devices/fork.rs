//! # Chain repair and fork recovery
//!
//! Two kinds of version may skip a number, and both commit on the head as
//! it stands, whatever that head is.
//!
//! A chain repair replaces a head this device judges a chain fault, or has
//! no verdict on once everything it names was fetched. It builds on the last
//! verified version `V` and names the head in `repairs`. When the head is a
//! faulty child of `V` signed by a key `V` lists, the repair removes that
//! device; otherwise it removes nobody. A repair is refused while the list is
//! forked, because then the only allowed commit is a recovery.
//!
//! A recovery resolves a fork. The writer takes the tip pairs in a fixed
//! order and signs the first pair whose common ancestor and both tips list
//! this device with the same entry. A writer eligible for no pair signs
//! nothing. The membership is derived by the chain rules, so a revocation on
//! either branch, or inside an earlier recovery, stays in force.

use sd_backup_format::ids::{ObjectName, Version};
use sd_backup_format::model::RootBasis;

use super::chain::RepairTarget;
use super::registry::Devices;
use super::supersede::RootRepair;
use super::{DeviceError, Result};
use crate::keys::DeviceKeys;
use sd_backup_format::keys::Keyring;

/// What [`Devices::repair`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepairOutcome {
	/// The head is valid; nothing to repair.
	HeadValid,
	Committed {
		name: ObjectName,
		version: Version,
		/// The device the faulty head was attributed to and that the repair
		/// removed, if any.
		removed: Option<sd_backup_format::ids::DeviceId>,
	},
	/// The device list head is valid, and the root head was not: a repair
	/// root now supersedes it.
	RootSuperseded(RootRepair),
}

impl Devices {
	/// Repairs past a head this device has no valid verdict on: the device
	/// list head first, and once that is valid, the root head.
	///
	/// A repair that removes the attributed device needs a root basis; it is
	/// read from the root head when `basis` is `None`. Call it until it
	/// answers [`RepairOutcome::HeadValid`]: a device list repair can leave
	/// the root head for the next call.
	pub async fn repair(&self, basis: Option<RootBasis>) -> Result<RepairOutcome> {
		let keyring = self.keyring().await?;
		let keys = self.device_keys().await?;
		match self.repair_with(&keyring, &keys, basis).await? {
			RepairOutcome::HeadValid => Ok(self
				.repair_root_with(&keyring, &keys)
				.await?
				.map_or(RepairOutcome::HeadValid, RepairOutcome::RootSuperseded)),
			other => Ok(other),
		}
	}

	pub(super) async fn repair_with(
		&self,
		keyring: &Keyring,
		keys: &DeviceKeys,
		basis: Option<RootBasis>,
	) -> Result<RepairOutcome> {
		for _ in 0..super::registry::COMMIT_ATTEMPTS {
			let view = self.refresh_with(keyring).await?;
			let Some((head, _)) = view.head else {
				return Err(DeviceError::NoDeviceList);
			};
			if view.forked() {
				return Err(DeviceError::Forked);
			}
			if view.head_verdict == super::chain::Verdict::Valid {
				return Ok(RepairOutcome::HeadValid);
			}
			let vh = view.current().ok_or(DeviceError::NoVerifiedVersion)?;
			let v = view.held.list(&vh).expect("current is held").clone();
			if v.device(&self.device) != Some(&Self::own_entry(keys, &self.device)) {
				return Err(DeviceError::NotListed);
			}
			let chain = self.chain(&view.held);
			let child = match chain.repair_category(&vh, &head) {
				RepairTarget::Pending => return Err(DeviceError::HeadPending),
				RepairTarget::ValidChild => return Ok(RepairOutcome::HeadValid),
				RepairTarget::FaultyChild => true,
				RepairTarget::NotAChild => false,
			};
			let attributed = if child {
				chain.attributed(&v, &head)
			} else {
				None
			};
			drop(chain);
			if attributed.as_ref() == Some(&self.device) {
				return Err(DeviceError::SelfRemoval);
			}
			let position = if child {
				Self::next(v.version)?
			} else {
				v.version
			};
			let number = Self::next(v.version.max(position))?;
			let devices = v
				.devices
				.iter()
				.filter(|e| Some(&e.device_id) != attributed.as_ref())
				.cloned()
				.collect();
			let mut list = self.draft((&vh, &v), number, devices);
			list.repairs = Some(head);
			if attributed.is_some() {
				self.refuse_hosted_removal()?;
				list.root_basis = Some(match &basis {
					Some(b) => b.clone(),
					None => self.root_basis(keyring).await?,
				});
			}
			// A head set without its named copy would leave every other reader
			// unable to fetch the target, and so without a verdict on the
			// repair. The name is the hash, so storing the copy is safe.
			if let Some(bytes) = self.raw(&head) {
				self.store.put_object(&head, bytes).await?;
			}
			let opened_under = Self::next(v.version)?;
			if let Some(name) = self
				.commit(keyring, &keys.signing, list, opened_under, &view)
				.await?
			{
				return Ok(RepairOutcome::Committed {
					name,
					version: number,
					removed: attributed,
				});
			}
		}
		Err(DeviceError::RetriesExhausted(
			super::registry::COMMIT_ATTEMPTS,
		))
	}

	/// Signs one recovery of the first tip pair this device is eligible
	/// for. `prefer` names the tip to keep as parent when it is in that
	/// pair; otherwise the lower-named tip is the parent. Call it until the
	/// list is no longer forked: several tips can take several recoveries.
	///
	/// A recovery that removes a device signs `basis`, or the root head when
	/// `basis` is `None`.
	pub async fn resolve_fork(
		&self,
		prefer: Option<ObjectName>,
		basis: Option<RootBasis>,
	) -> Result<(ObjectName, Version)> {
		let keyring = self.keyring().await?;
		let keys = self.device_keys().await?;
		let me = Self::own_entry(&keys, &self.device);
		for _ in 0..super::registry::COMMIT_ATTEMPTS {
			let view = self.refresh_with(&keyring).await?;
			if !view.forked() {
				return Err(DeviceError::NotForked);
			}
			let chain = self.chain(&view.held);
			let h = &view.held;
			let eligible = |a: &ObjectName, b: &ObjectName| {
				h.nearest_common_ancestor(a, b).is_some_and(|c| {
					[c, *a, *b]
						.iter()
						.all(|x| h.list(x).and_then(|l| l.device(&self.device)) == Some(&me))
				})
			};
			let Some((a, b)) = view
				.fork
				.pairs(&chain)
				.into_iter()
				.find(|(a, b)| eligible(a, b))
			else {
				return Err(DeviceError::NotEligible);
			};
			let t = match prefer {
				Some(p) if p == a || p == b => p,
				_ => a.min(b),
			};
			let shape = chain.shape(&a, &b, &t).ok_or(DeviceError::NotEligible)?;
			drop(chain);
			if !shape.devices.contains(&me) {
				return Err(DeviceError::SelfRemoval);
			}
			let (va, vb, vt) = (
				h.list(&a).expect("tip held"),
				h.list(&b).expect("tip held"),
				h.list(&t).expect("tip held").clone(),
			);
			let number = Self::next(va.version.max(vb.version))?;
			let removes = vt.devices.iter().any(|e| !shape.devices.contains(e));
			let mut list = self.draft((&t, &vt), number, shape.devices.clone());
			list.recovers = Some(vec![a.min(b), a.max(b)]);
			if removes {
				self.refuse_hosted_removal()?;
				list.root_basis = Some(match &basis {
					Some(b) => b.clone(),
					None => self.root_basis(&keyring).await?,
				});
			}
			let opened_under = Self::next(vt.version)?;
			if let Some(name) = self
				.commit(&keyring, &keys.signing, list, opened_under, &view)
				.await?
			{
				return Ok((name, number));
			}
		}
		Err(DeviceError::RetriesExhausted(
			super::registry::COMMIT_ATTEMPTS,
		))
	}
}
