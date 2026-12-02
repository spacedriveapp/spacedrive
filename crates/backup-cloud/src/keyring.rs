//! The stored forms of a drive keyring and of the account's device keys.

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use x25519_dalek::StaticSecret;
use zeroize::Zeroizing;

use sd_backup::keys::DeviceKeys;
use sd_backup_format::{
	b64,
	entropy::{random, OsEntropy},
	ids::{Epoch, Incarnation},
	keys::{DriveKey, Keyring},
	wrap::wrapping_public_key,
};

use crate::secrets::SecretError;

#[derive(Serialize, Deserialize)]
struct StoredRing {
	incarnation: u32,
	epochs: Vec<(u32, String)>,
}

/// One incarnation's keyring, every epoch.
pub fn encode_ring(incarnation: Incarnation, ring: &Keyring) -> Zeroizing<Vec<u8>> {
	let stored = StoredRing {
		incarnation: incarnation.0,
		epochs: ring
			.epochs()
			.map(|(e, k)| (e.0, b64::encode(k.expose())))
			.collect(),
	};
	Zeroizing::new(serde_json::to_vec(&stored).expect("keyring serializes"))
}

pub fn decode_ring(bytes: &[u8]) -> Result<(Incarnation, Keyring), SecretError> {
	let stored: StoredRing =
		serde_json::from_slice(bytes).map_err(|_| SecretError::Malformed("keyring"))?;
	let mut ring = Keyring::new();
	for (epoch, key) in stored.epochs {
		let key = Zeroizing::new(
			b64::decode_array::<32>(&key).map_err(|_| SecretError::Malformed("keyring"))?,
		);
		ring.insert(Epoch(epoch), DriveKey::from_bytes(*key));
	}
	Ok((Incarnation(stored.incarnation), ring))
}

/// Fresh device keys from the OS random source.
pub fn generate_device_keys() -> DeviceKeys {
	let sign = Zeroizing::new(random::<32>(&mut OsEntropy));
	let wrap = Zeroizing::new(random::<32>(&mut OsEntropy));
	DeviceKeys {
		signing: SigningKey::from_bytes(&sign),
		wrapping: StaticSecret::from(*wrap),
	}
}

pub fn signing_public(keys: &DeviceKeys) -> [u8; 32] {
	keys.signing.verifying_key().to_bytes()
}

pub fn wrapping_public(keys: &DeviceKeys) -> [u8; 32] {
	wrapping_public_key(&keys.wrapping)
}

pub fn decode_signing(bytes: &[u8]) -> Result<SigningKey, SecretError> {
	let key: [u8; 32] = bytes
		.try_into()
		.map_err(|_| SecretError::Malformed("signing key"))?;
	Ok(SigningKey::from_bytes(&key))
}

pub fn decode_wrapping(bytes: &[u8]) -> Result<StaticSecret, SecretError> {
	let key: [u8; 32] = bytes
		.try_into()
		.map_err(|_| SecretError::Malformed("wrapping key"))?;
	Ok(StaticSecret::from(key))
}
