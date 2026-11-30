//! Signatures over root records and device list versions.
//!
//! The signed message is the canonical JSON of the record without its
//! `signature` member. Ed25519 is deterministic, so a vector's signature is
//! reproducible from its key and record.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

use crate::{
	b64,
	canonical::{canonicalize, Canonical},
	model::{DeviceList, RootRecord},
	FormatError,
};

/// The bytes a root record's signature covers.
pub fn root_message(record: &RootRecord) -> Result<Canonical, FormatError> {
	let mut unsigned = record.clone();
	unsigned.signature = None;
	canonicalize(&unsigned)
}

/// The bytes a device list version's signature covers.
pub fn device_list_message(list: &DeviceList) -> Result<Canonical, FormatError> {
	let mut unsigned = list.clone();
	unsigned.signature = None;
	canonicalize(&unsigned)
}

pub fn sign_root(key: &SigningKey, record: &mut RootRecord) -> Result<(), FormatError> {
	let message = root_message(record)?;
	record.signature = Some(b64::encode(&key.sign(message.as_bytes()).to_bytes()));
	Ok(())
}

pub fn verify_root(record: &RootRecord, key: &VerifyingKey) -> Result<(), FormatError> {
	verify(record.signature.as_deref(), root_message(record)?, key)
}

pub fn sign_device_list(key: &SigningKey, list: &mut DeviceList) -> Result<(), FormatError> {
	let message = device_list_message(list)?;
	list.signature = Some(b64::encode(&key.sign(message.as_bytes()).to_bytes()));
	Ok(())
}

pub fn verify_device_list(list: &DeviceList, key: &VerifyingKey) -> Result<(), FormatError> {
	verify(list.signature.as_deref(), device_list_message(list)?, key)
}

/// Parses a 32-byte Ed25519 public key as carried in a device entry.
pub fn verifying_key(bytes: &[u8; 32]) -> Result<VerifyingKey, FormatError> {
	VerifyingKey::from_bytes(bytes).map_err(|_| FormatError::InvalidKey)
}

fn verify(
	signature: Option<&str>,
	message: Canonical,
	key: &VerifyingKey,
) -> Result<(), FormatError> {
	let signature = signature.ok_or(FormatError::Unsigned)?;
	let bytes: [u8; 64] = b64::decode_array(signature)?;
	key.verify_strict(message.as_bytes(), &Signature::from_bytes(&bytes))
		.map_err(|_| FormatError::BadSignature)
}
