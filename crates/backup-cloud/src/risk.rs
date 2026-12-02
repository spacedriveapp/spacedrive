//! # The at-risk test
//!
//! A drive is at risk for a device when no other live device is listed on
//! it and no usable recovery blob exists, so deleting this device's keys or
//! revoking its record could leave nobody able to open the drive.
//!
//! Only the fail-safe form exists here, and every path in this crate that
//! deletes keys or revokes a registry record calls it and nothing else. A
//! wrong "at risk" costs one extra warning; a wrong "not at risk" can delete
//! the last copy of a drive's keys. So every input the server or the network
//! supplies can only add risk: a device list that does not fetch or verify,
//! a registry that does not answer, a recovery read that fails, a drive the
//! server reports deleted, and a new incarnation this device has not
//! accepted all leave the drive at risk.
//!
//! [`assess`] is the pure decision. The account gathers its inputs fresh
//! from the server just before each deleting or revoking step.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use sd_backup_format::ids::{DeviceId, Epoch, Incarnation};
use sd_backup_format::model::{DeviceList, RecoveryBlob};

/// Why a drive is at risk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskReason {
	/// The device list head did not fetch or did not verify.
	ListUnverified,
	/// The list names no other live device and no recovery blob covers the
	/// keys this device holds.
	SoleHolder,
	/// The server reports the drive deleted. Deleting its keys needs the
	/// user to confirm the drive by name.
	DriveDeleted,
	/// The server reports an incarnation this device has not accepted.
	NewIncarnation,
	/// The server could not be asked.
	Unreachable,
}

/// A drive the user has to confirm by typing its name before an action
/// that deletes keys or revokes a record goes ahead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtRiskDrive {
	pub org: String,
	/// The format drive id.
	pub drive_id: String,
	pub name: String,
	pub reason: RiskReason,
}

/// What the server reports about the drive right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveState {
	Live(Incarnation),
	Deleted,
	Unknown,
}

/// The inputs of one test, gathered fresh.
pub struct RiskInputs<'a> {
	/// The incarnation this device holds keys for.
	pub incarnation: Incarnation,
	pub state: DriveState,
	/// The latest device list this device fetched and verified just now, or
	/// `None` if that failed.
	pub list: Option<&'a DeviceList>,
	/// The format id of the device under test.
	pub own: &'a DeviceId,
	/// This account's other format ids in the drive, under retired records.
	/// They never count as another device.
	pub retired: &'a BTreeSet<DeviceId>,
	/// The current registry device's format id in the drive, if it is not
	/// the device under test, and whether it is attached. A listed but
	/// unattached current device does not count.
	pub current: Option<(&'a DeviceId, bool)>,
	/// Signing keys of non-revoked registry devices in the org, or `None`
	/// if the registry did not answer.
	pub live_keys: Option<&'a BTreeSet<[u8; 32]>>,
	/// The stored recovery blob, `None` if absent or if the read failed.
	pub blob: Option<&'a RecoveryBlob>,
	/// The newest epoch this device holds.
	pub newest_epoch: Epoch,
}

/// `None` when the drive is safe to drop this device from, else why not.
pub fn assess(i: &RiskInputs<'_>) -> Option<RiskReason> {
	match i.state {
		DriveState::Deleted => return Some(RiskReason::DriveDeleted),
		DriveState::Unknown => return Some(RiskReason::Unreachable),
		DriveState::Live(inc) if inc != i.incarnation => return Some(RiskReason::NewIncarnation),
		DriveState::Live(_) => {}
	}
	let Some(list) = i.list else {
		return Some(RiskReason::ListUnverified);
	};
	let blob_covers = i.blob.is_some_and(|b| {
		b.incarnation == i.incarnation && b.epochs.iter().any(|e| *e >= i.newest_epoch)
	});
	if blob_covers {
		return None;
	}
	let Some(live) = i.live_keys else {
		return Some(RiskReason::Unreachable);
	};
	let other_live = list.devices.iter().any(|e| {
		if &e.device_id == i.own || i.retired.contains(&e.device_id) {
			return false;
		}
		if let Some((current, attached)) = i.current {
			if &e.device_id == current && !attached {
				return false;
			}
		}
		live.contains(&e.signing_public_key)
	});
	(!other_live).then_some(RiskReason::SoleHolder)
}

#[cfg(test)]
mod tests {
	use super::*;
	use sd_backup_format::ids::{DriveId, Version};
	use sd_backup_format::model::{DeviceEntry, DeviceListKind};

	fn id(s: &str) -> DeviceId {
		DeviceId::new(s).unwrap()
	}

	fn entry(s: &str, key: u8) -> DeviceEntry {
		DeviceEntry {
			device_id: id(s),
			signing_public_key: [key; 32],
			wrapping_public_key: [key; 32],
			role: None,
			expires_at: None,
		}
	}

	fn list(devices: Vec<DeviceEntry>) -> DeviceList {
		DeviceList {
			format: 1,
			kind: DeviceListKind,
			drive_id: DriveId::parse("01890a5d-ac96-774b-bcce-b302099a8057").unwrap(),
			incarnation: Incarnation(1),
			version: Version(1),
			parent_hash: None,
			created_at: sd_backup_format::ids::Timestamp::parse("2026-12-01T00:00:00.000Z")
				.unwrap(),
			author_device_id: id("a"),
			devices,
			recovers: None,
			repairs: None,
			root_basis: None,
			signature: None,
		}
	}

	struct Case {
		list: Option<DeviceList>,
		live: Option<BTreeSet<[u8; 32]>>,
		blob: Option<RecoveryBlob>,
		state: DriveState,
		retired: BTreeSet<DeviceId>,
		current: Option<(DeviceId, bool)>,
	}

	impl Case {
		fn new() -> Self {
			Case {
				list: Some(list(vec![entry("a", 1), entry("b", 2)])),
				live: Some([[1; 32], [2; 32]].into()),
				blob: None,
				state: DriveState::Live(Incarnation(1)),
				retired: BTreeSet::new(),
				current: None,
			}
		}

		fn run(&self) -> Option<RiskReason> {
			let own = id("a");
			assess(&RiskInputs {
				incarnation: Incarnation(1),
				state: self.state,
				list: self.list.as_ref(),
				own: &own,
				retired: &self.retired,
				current: self.current.as_ref().map(|(d, a)| (d, *a)),
				live_keys: self.live.as_ref(),
				blob: self.blob.as_ref(),
				newest_epoch: Epoch(2),
			})
		}
	}

	fn blob(incarnation: u32, epochs: &[u32]) -> RecoveryBlob {
		RecoveryBlob {
			recovery_key_id: "k".into(),
			incarnation: Incarnation(incarnation),
			epochs: epochs.iter().map(|e| Epoch(*e)).collect(),
			blob: vec![0; 40],
		}
	}

	#[test]
	fn another_live_device_makes_it_safe() {
		assert_eq!(Case::new().run(), None);
	}

	#[test]
	fn every_failure_adds_risk() {
		let mut c = Case::new();
		c.list = None;
		assert_eq!(c.run(), Some(RiskReason::ListUnverified));
		let mut c = Case::new();
		c.live = None;
		assert_eq!(c.run(), Some(RiskReason::Unreachable));
		let mut c = Case::new();
		c.state = DriveState::Unknown;
		assert_eq!(c.run(), Some(RiskReason::Unreachable));
		let mut c = Case::new();
		c.state = DriveState::Deleted;
		assert_eq!(c.run(), Some(RiskReason::DriveDeleted));
		let mut c = Case::new();
		c.state = DriveState::Live(Incarnation(2));
		assert_eq!(c.run(), Some(RiskReason::NewIncarnation));
	}

	#[test]
	fn revoked_unknown_and_retired_ids_do_not_count() {
		let mut c = Case::new();
		c.live = Some([[1; 32]].into());
		assert_eq!(c.run(), Some(RiskReason::SoleHolder));
		let mut c = Case::new();
		c.retired = [id("b")].into();
		assert_eq!(c.run(), Some(RiskReason::SoleHolder));
		let mut c = Case::new();
		c.list = Some(list(vec![entry("a", 1), entry("b", 9)]));
		assert_eq!(c.run(), Some(RiskReason::SoleHolder));
	}

	#[test]
	fn current_device_counts_only_once_attached() {
		let mut c = Case::new();
		c.current = Some((id("b"), false));
		assert_eq!(c.run(), Some(RiskReason::SoleHolder));
		c.current = Some((id("b"), true));
		assert_eq!(c.run(), None);
	}

	#[test]
	fn blob_counts_only_for_this_incarnation_and_newest_epoch() {
		let mut c = Case::new();
		c.live = Some(BTreeSet::new());
		c.blob = Some(blob(1, &[1, 2]));
		assert_eq!(c.run(), None);
		c.blob = Some(blob(1, &[1]));
		assert_eq!(c.run(), Some(RiskReason::SoleHolder));
		c.blob = Some(blob(2, &[1, 2]));
		assert_eq!(c.run(), Some(RiskReason::SoleHolder));
	}
}
