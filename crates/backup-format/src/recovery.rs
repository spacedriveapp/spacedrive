//! The recovery key, its phrase, its id and the recovery blob.
//!
//! The keyring serialization inside the blob is open in the spec. This crate
//! pins a provisional one: canonical JSON of
//! `{"format":1,"kind":"keyring","epochs":[{"epoch":n,"key":"<base64url>"}]}`
//! with epochs ascending.

use chacha20poly1305::{
	aead::{Aead, KeyInit, Payload},
	XChaCha20Poly1305, XNonce,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
	b64,
	canonical::{canonicalize, parse},
	domain,
	entropy::{random, Entropy},
	ids::{DriveId, Epoch, Incarnation},
	keys::{Keyring, SecretKey},
	model::RecoveryBlob,
	FormatError,
};

/// A 256-bit recovery key. Shown once as a phrase and never stored.
pub type RecoveryKey = SecretKey;

pub fn generate_recovery_key(entropy: &mut dyn Entropy) -> RecoveryKey {
	let bytes = Zeroizing::new(random::<32>(entropy));
	RecoveryKey::from_bytes(*bytes)
}

/// The 24-word BIP-39 English phrase for a recovery key, checksum included.
pub fn rk_to_phrase(rk: &RecoveryKey) -> Zeroizing<String> {
	let mnemonic =
		bip39::Mnemonic::from_entropy(rk.expose()).expect("32 bytes is a valid BIP-39 length");
	Zeroizing::new(mnemonic.to_string())
}

/// Parses a 24-word phrase back to its key, checking the BIP-39 checksum.
pub fn phrase_to_rk(phrase: &str) -> Result<RecoveryKey, FormatError> {
	let mnemonic = bip39::Mnemonic::parse_in(bip39::Language::English, phrase)
		.map_err(|_| FormatError::InvalidPhrase)?;
	if mnemonic.word_count() != 24 {
		return Err(FormatError::InvalidPhrase);
	}
	let (bytes, len) = mnemonic.to_entropy_array();
	let bytes = Zeroizing::new(bytes);
	let key: [u8; 32] = bytes[..len]
		.try_into()
		.map_err(|_| FormatError::InvalidPhrase)?;
	Ok(RecoveryKey::from_bytes(key))
}

/// The first 16 bytes of a plain hash of the prefix and the key, base64url.
pub fn recovery_key_id(rk: &RecoveryKey) -> String {
	let mut hasher = blake3::Hasher::new();
	hasher.update(domain::RECOVERY_ID);
	hasher.update(rk.expose());
	b64::encode(&hasher.finalize().as_bytes()[..16])
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyringJson {
	format: u32,
	kind: String,
	epochs: Vec<EpochKey>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EpochKey {
	epoch: Epoch,
	key: String,
}

fn blob_aad(drive: &DriveId, incarnation: Incarnation) -> Vec<u8> {
	[drive.as_bytes().as_slice(), &incarnation.0.to_be_bytes()].concat()
}

/// The provisional keyring serialization sealed inside a recovery blob.
pub fn serialize_keyring(ring: &Keyring) -> Result<Zeroizing<Vec<u8>>, FormatError> {
	let json = KeyringJson {
		format: crate::SPEC_VERSION,
		kind: "keyring".into(),
		epochs: ring
			.epochs()
			.map(|(epoch, key)| EpochKey {
				epoch,
				key: b64::encode(key.expose()),
			})
			.collect(),
	};
	let bytes = Zeroizing::new(canonicalize(&json)?.into_bytes());
	for e in json.epochs {
		drop(Zeroizing::new(e.key));
	}
	Ok(bytes)
}

pub fn seal_recovery(
	rk: &RecoveryKey,
	drive: &DriveId,
	incarnation: Incarnation,
	ring: &Keyring,
	entropy: &mut dyn Entropy,
) -> Result<RecoveryBlob, FormatError> {
	let wrap_key = blake3::derive_key(domain::KDF_RECOVERY_WRAP, rk.expose());
	let wrap_key = Zeroizing::new(wrap_key);
	let plaintext = serialize_keyring(ring)?;
	let nonce: [u8; 24] = random(entropy);
	let ct = XChaCha20Poly1305::new(wrap_key.as_slice().into())
		.encrypt(
			XNonce::from_slice(&nonce),
			Payload {
				msg: &plaintext,
				aad: &blob_aad(drive, incarnation),
			},
		)
		.expect("XChaCha20-Poly1305 encryption of an in-memory buffer");
	Ok(RecoveryBlob {
		recovery_key_id: recovery_key_id(rk),
		incarnation,
		epochs: ring.epochs().map(|(e, _)| e).collect(),
		blob: [nonce.as_slice(), &ct].concat(),
	})
}

pub fn open_recovery(
	rk: &RecoveryKey,
	drive: &DriveId,
	blob: &RecoveryBlob,
) -> Result<Keyring, FormatError> {
	if blob.recovery_key_id != recovery_key_id(rk) {
		return Err(FormatError::WrapMismatch("recovery key id"));
	}
	if blob.blob.len() < 24 + 16 {
		return Err(FormatError::Malformed);
	}
	let wrap_key = Zeroizing::new(blake3::derive_key(domain::KDF_RECOVERY_WRAP, rk.expose()));
	let plaintext = Zeroizing::new(
		XChaCha20Poly1305::new(wrap_key.as_slice().into())
			.decrypt(
				XNonce::from_slice(&blob.blob[..24]),
				Payload {
					msg: &blob.blob[24..],
					aad: &blob_aad(drive, blob.incarnation),
				},
			)
			.map_err(|_| FormatError::Decrypt)?,
	);
	let json: KeyringJson = parse(&plaintext)?;
	if json.kind != "keyring" || json.format != crate::SPEC_VERSION {
		return Err(FormatError::InvalidRecord("keyring".into()));
	}
	let mut ring = Keyring::new();
	for entry in json.epochs {
		let key = Zeroizing::new(b64::decode_array::<32>(&entry.key)?);
		ring.insert(entry.epoch, SecretKey::from_bytes(*key));
	}
	let listed: Vec<_> = ring.epochs().map(|(e, _)| e).collect();
	if listed != blob.epochs {
		return Err(FormatError::WrapMismatch("epochs"));
	}
	Ok(ring)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{entropy::SeededEntropy, keys::test_key};

	#[test]
	fn phrase_round_trip() {
		let rk = test_key("recovery key");
		let phrase = rk_to_phrase(&rk);
		assert_eq!(phrase.split(' ').count(), 24);
		assert_eq!(phrase_to_rk(&phrase).unwrap(), rk);
		let mut words: Vec<&str> = phrase.split(' ').collect();
		words.swap(0, 1);
		assert!(phrase_to_rk(&words.join(" ")).is_err() || words[0] == words[1]);
	}

	#[test]
	fn blob_is_bound_to_its_incarnation() {
		let drive = DriveId::parse("01938a5e-7c3b-7d4e-8f12-3456789abcde").unwrap();
		let mut ring = Keyring::new();
		ring.insert(Epoch(1), test_key("e1"));
		ring.insert(Epoch(2), test_key("e2"));
		let rk = test_key("recovery key");
		let mut blob = seal_recovery(
			&rk,
			&drive,
			Incarnation(1),
			&ring,
			&mut SeededEntropy::new("recovery"),
		)
		.unwrap();
		assert_eq!(open_recovery(&rk, &drive, &blob).unwrap(), ring);
		blob.incarnation = Incarnation(2);
		assert_eq!(open_recovery(&rk, &drive, &blob), Err(FormatError::Decrypt));
	}
}
