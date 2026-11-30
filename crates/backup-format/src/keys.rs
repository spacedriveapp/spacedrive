//! Drive keys, file keys, the keyring and their derived subkeys.
//!
//! Drive and file keys are never used directly. Every use goes through a
//! BLAKE3 `derive_key` subkey with its own context string, so a key used to
//! wrap file keys can never decrypt an index object.

use std::collections::BTreeMap;

use zeroize::Zeroizing;

use crate::{domain, ids::Epoch, FormatError};

/// A 256-bit secret that zeroizes on drop and never prints.
#[derive(Clone)]
pub struct SecretKey(Zeroizing<[u8; 32]>);

impl SecretKey {
	pub fn from_bytes(bytes: [u8; 32]) -> Self {
		Self(Zeroizing::new(bytes))
	}

	pub fn expose(&self) -> &[u8; 32] {
		&self.0
	}

	fn derive(&self, context: &str) -> SecretKey {
		SecretKey::from_bytes(blake3::derive_key(context, self.expose()))
	}
}

impl std::fmt::Debug for SecretKey {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("SecretKey(..)")
	}
}

impl PartialEq for SecretKey {
	fn eq(&self, other: &Self) -> bool {
		ct_eq(self.expose(), other.expose())
	}
}

impl Eq for SecretKey {}

/// The drive key of one epoch.
pub type DriveKey = SecretKey;
/// The random key of one file.
pub type FileKey = SecretKey;

/// Subkeys of a drive key.
pub struct DriveSubkeys {
	pub index: SecretKey,
	pub file_key_wrap: SecretKey,
	pub name: SecretKey,
}

/// Subkeys of a file key.
pub struct FileSubkeys {
	pub chunk: SecretKey,
	pub nonce: SecretKey,
	pub manifest: SecretKey,
}

pub fn derive(drive_key: &DriveKey) -> DriveSubkeys {
	DriveSubkeys {
		index: drive_key.derive(domain::KDF_INDEX),
		file_key_wrap: drive_key.derive(domain::KDF_FILE_KEY_WRAP),
		name: drive_key.derive(domain::KDF_DRIVE_NAME),
	}
}

pub fn derive_file(file_key: &FileKey) -> FileSubkeys {
	FileSubkeys {
		chunk: file_key.derive(domain::KDF_CHUNK),
		nonce: file_key.derive(domain::KDF_CHUNK_NONCE),
		manifest: file_key.derive(domain::KDF_FILE_MANIFEST),
	}
}

/// Every drive key epoch of one (drive, incarnation). New writes use the
/// highest epoch; reads need whichever epoch an object names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keyring {
	epochs: BTreeMap<Epoch, DriveKey>,
}

impl Keyring {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn insert(&mut self, epoch: Epoch, key: DriveKey) {
		self.epochs.insert(epoch, key);
	}

	pub fn get(&self, epoch: Epoch) -> Result<&DriveKey, FormatError> {
		self.epochs
			.get(&epoch)
			.ok_or(FormatError::MissingEpoch(epoch.0))
	}

	pub fn current(&self) -> Option<(Epoch, &DriveKey)> {
		self.epochs.iter().next_back().map(|(e, k)| (*e, k))
	}

	pub fn epochs(&self) -> impl Iterator<Item = (Epoch, &DriveKey)> {
		self.epochs.iter().map(|(e, k)| (*e, k))
	}

	pub fn is_empty(&self) -> bool {
		self.epochs.is_empty()
	}
}

/// A public test key from a seed label. Never use one for a real drive.
pub fn test_key(label: &str) -> SecretKey {
	let mut hasher = blake3::Hasher::new();
	hasher.update(domain::TEST_VECTOR_PREFIX.as_bytes());
	hasher.update(label.as_bytes());
	SecretKey::from_bytes(*hasher.finalize().as_bytes())
}

/// Constant-time comparison for secrets and authenticators.
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
	if a.len() != b.len() {
		return false;
	}
	a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn subkeys_differ_per_context() {
		let sub = derive(&test_key("drive key"));
		assert_ne!(sub.index, sub.file_key_wrap);
		assert_ne!(sub.index, sub.name);
		let fsub = derive_file(&test_key("file key"));
		assert_ne!(fsub.chunk, fsub.nonce);
		assert_ne!(fsub.chunk, fsub.manifest);
	}

	#[test]
	fn keyring_current_is_highest_epoch() {
		let mut ring = Keyring::new();
		ring.insert(Epoch(2), test_key("two"));
		ring.insert(Epoch(1), test_key("one"));
		assert_eq!(ring.current().unwrap().0, Epoch(2));
		assert_eq!(ring.get(Epoch(3)), Err(FormatError::MissingEpoch(3)));
	}
}
