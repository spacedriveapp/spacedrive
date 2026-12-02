//! Deterministic devices, drive keys and sealed device list versions for
//! tests. Every key here is derived from a label and is a test key only.

use ed25519_dalek::SigningKey;
use x25519_dalek::StaticSecret;

use sd_backup_format::canonical::canonicalize;
use sd_backup_format::entropy::Entropy;
use sd_backup_format::ids::{DeviceId, DriveId, Epoch, Incarnation, Timestamp, Version};
use sd_backup_format::keys::{derive, test_key, Keyring};
use sd_backup_format::model::{DeviceEntry, DeviceList, DeviceListKind};
use sd_backup_format::object::{seal_index, IndexAad, SealedObject};
use sd_backup_format::sign::sign_device_list;
use sd_backup_format::wrap::wrapping_public_key;

fn derived(label: &str, purpose: &str) -> [u8; 32] {
	let mut h = blake3::Hasher::new();
	h.update(b"sd-backup test device key\0");
	h.update(purpose.as_bytes());
	h.update(b"\0");
	h.update(label.as_bytes());
	*h.finalize().as_bytes()
}

/// A device with signing and wrapping keys derived from its id.
pub struct TestDevice {
	pub id: DeviceId,
	pub signing: SigningKey,
	pub wrapping: StaticSecret,
}

impl TestDevice {
	pub fn new(id: &str) -> Self {
		TestDevice {
			id: DeviceId::new(id).expect("test device id"),
			signing: SigningKey::from_bytes(&derived(id, "signing")),
			wrapping: StaticSecret::from(derived(id, "wrapping")),
		}
	}

	pub fn entry(&self) -> DeviceEntry {
		DeviceEntry {
			device_id: self.id.clone(),
			signing_public_key: self.signing.verifying_key().to_bytes(),
			wrapping_public_key: wrapping_public_key(&self.wrapping),
			role: None,
			expires_at: None,
		}
	}
}

/// A test drive: its id, incarnation 1 and a one-epoch keyring.
pub struct TestDrive {
	pub drive: DriveId,
	pub incarnation: Incarnation,
	pub keyring: Keyring,
}

impl TestDrive {
	pub fn new(label: &str) -> Self {
		let mut keyring = Keyring::new();
		keyring.insert(Epoch(1), test_key(label));
		TestDrive {
			drive: DriveId::parse("01890a5d-ac96-7b4e-8000-000000000001").expect("v7 id"),
			incarnation: Incarnation(1),
			keyring,
		}
	}

	/// An unsigned version with the fields every version carries.
	pub fn unsigned(
		&self,
		version: u32,
		parent: Option<sd_backup_format::ids::ObjectName>,
		author: &DeviceId,
		mut devices: Vec<DeviceEntry>,
		stamp: u64,
	) -> DeviceList {
		devices.sort_by(|a, b| a.device_id.cmp(&b.device_id));
		DeviceList {
			format: sd_backup_format::SPEC_VERSION,
			kind: DeviceListKind,
			drive_id: self.drive,
			incarnation: self.incarnation,
			version: Version(version),
			parent_hash: parent,
			created_at: timestamp(stamp),
			author_device_id: author.clone(),
			devices,
			recovers: None,
			repairs: None,
			root_basis: None,
			signature: None,
		}
	}

	/// Signs `list` with `key` and seals it under `opened_under`.
	pub fn seal(
		&self,
		mut list: DeviceList,
		key: &SigningKey,
		opened_under: Version,
		entropy: &mut dyn Entropy,
	) -> (DeviceList, SealedObject) {
		sign_device_list(key, &mut list).expect("sign");
		let sealed = self.seal_signed(&list, opened_under, entropy);
		(list, sealed)
	}

	/// Seals an already signed list under `opened_under`.
	pub fn seal_signed(
		&self,
		list: &DeviceList,
		opened_under: Version,
		entropy: &mut dyn Entropy,
	) -> SealedObject {
		let (epoch, key) = self.keyring.current().expect("keyring has an epoch");
		seal_index(
			&derive(key),
			epoch,
			IndexAad::DeviceList {
				drive: self.drive,
				incarnation: self.incarnation,
				version: opened_under,
			},
			&canonicalize(list).expect("canonical"),
			entropy,
		)
	}
}

/// A valid format timestamp `stamp` milliseconds after a fixed instant.
pub fn timestamp(stamp: u64) -> Timestamp {
	let ms = stamp % 1000;
	let s = (stamp / 1000) % 60;
	let m = (stamp / 60_000) % 60;
	let h = (stamp / 3_600_000) % 24;
	let d = 1 + (stamp / 86_400_000) % 28;
	Timestamp::parse(&format!("2026-12-{d:02}T{h:02}:{m:02}:{s:02}.{ms:03}Z")).expect("timestamp")
}
