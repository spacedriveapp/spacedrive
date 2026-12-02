//! # Who may sign a device list version
//!
//! Whether an admin key or a recovery key may also sign device list versions
//! is an open owner decision tied to key custody. [`SigningPolicy`] keeps that
//! choice out of the chain rules, so a later custody model swaps the policy
//! and leaves every other rule alone. Until the owner decides, the only policy
//! is [`ListedDevicesOnly`]: a version is signed by a member listed in the
//! version it follows.

use sd_backup_format::ids::DeviceId;
use sd_backup_format::model::DeviceList;

/// The kind of version being signed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceListChange {
	/// An ordinary next version: adds or removes devices.
	Ordinary,
	/// A chain repair over a faulty or unreadable head.
	Repair,
	/// A recovery that resolves a fork. `previous` is the common ancestor.
	Recovery,
}

pub trait SigningPolicy: Send + Sync {
	/// Whether `author` may sign a version of kind `change` that follows
	/// `previous`. Signature checks are the chain's; this decides standing.
	fn may_sign_device_list(
		&self,
		previous: &DeviceList,
		author: &DeviceId,
		change: DeviceListChange,
	) -> bool;
}

/// Only a member listed in the previous version may sign. A lessee never
/// signs device list versions.
#[derive(Clone, Copy, Debug, Default)]
pub struct ListedDevicesOnly;

impl SigningPolicy for ListedDevicesOnly {
	fn may_sign_device_list(
		&self,
		previous: &DeviceList,
		author: &DeviceId,
		_change: DeviceListChange,
	) -> bool {
		previous.device(author).is_some_and(|e| e.role.is_none())
	}
}
