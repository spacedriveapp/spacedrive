//! Object names and the encrypted containers for index objects, file
//! manifests, chunk-list segments and the drive name.
//!
//! Index objects (root records, directory nodes, device lists) are
//! `0x01 || u32be(epoch) || nonce || XChaCha20-Poly1305(zstd(json))` under
//! `K_index` of that epoch. File manifests add a key slot that wraps the file
//! key under `K_filekey`, so copying a file to another drive rewraps 48 bytes
//! and keeps the body. Nonces here are random: these objects never need to
//! deduplicate.
//!
//! The zstd level and the decompression cap are open in the spec. Writers
//! here compress at [`ZSTD_LEVEL`]; readers take the cap as an argument and
//! [`DEFAULT_DECOMPRESSION_CAP`] is the provisional default.

use std::io::Read;

use chacha20poly1305::{
	aead::{Aead, KeyInit, Payload},
	XChaCha20Poly1305, XNonce,
};

use crate::{
	b64,
	canonical::Canonical,
	domain,
	entropy::{random, Entropy},
	ids::{DriveId, Epoch, Incarnation, ObjectName, Version},
	keys::{derive, derive_file, DriveSubkeys, FileKey, FileSubkeys, Keyring, SecretKey},
	FormatError,
};

const FORMAT_BYTE: u8 = 0x01;
/// Provisional zstd level for index plaintexts.
pub const ZSTD_LEVEL: i32 = 3;
/// Provisional cap on the decompressed size of one index object.
pub const DEFAULT_DECOMPRESSION_CAP: usize = 64 * 1024 * 1024;

/// An encrypted object and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedObject {
	pub name: ObjectName,
	pub bytes: Vec<u8>,
}

/// BLAKE3 of the ciphertext.
pub fn name_of(bytes: &[u8]) -> ObjectName {
	ObjectName::from_bytes(*blake3::hash(bytes).as_bytes())
}

/// Checks an object against its name. Needs no key.
pub fn check_name(name: &ObjectName, bytes: &[u8]) -> Result<(), FormatError> {
	if blake3::hash(bytes) == blake3::Hash::from_bytes(*name.as_bytes()) {
		Ok(())
	} else {
		Err(FormatError::NameMismatch)
	}
}

/// What an index object is bound to. A reader builds it from the object's
/// expected position, never from the decrypted body, so an object replayed
/// at another version or incarnation fails to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexAad {
	Root {
		drive: DriveId,
		incarnation: Incarnation,
		version: Version,
	},
	Directory {
		drive: DriveId,
	},
	/// `version` is the parent's version + 1 (1 for version 1), which equals
	/// the signed version except for repairs and recoveries.
	DeviceList {
		drive: DriveId,
		incarnation: Incarnation,
		version: Version,
	},
}

impl IndexAad {
	pub fn encode(&self) -> Vec<u8> {
		let (prefix, drive, position) = match self {
			IndexAad::Root {
				drive,
				incarnation,
				version,
			} => (domain::AAD_ROOT, drive, Some((incarnation, version))),
			IndexAad::Directory { drive } => (domain::AAD_DIRECTORY, drive, None),
			IndexAad::DeviceList {
				drive,
				incarnation,
				version,
			} => (domain::AAD_DEVICE_LIST, drive, Some((incarnation, version))),
		};
		let mut out = Vec::with_capacity(prefix.len() + 24);
		out.extend_from_slice(prefix);
		out.extend_from_slice(drive.as_bytes());
		if let Some((incarnation, version)) = position {
			out.extend_from_slice(&incarnation.0.to_be_bytes());
			out.extend_from_slice(&version.0.to_be_bytes());
		}
		out
	}
}

fn aead_seal(key: &SecretKey, nonce: &[u8; 24], msg: &[u8], aad: &[u8]) -> Vec<u8> {
	XChaCha20Poly1305::new(key.expose().into())
		.encrypt(XNonce::from_slice(nonce), Payload { msg, aad })
		.expect("XChaCha20-Poly1305 encryption of an in-memory buffer")
}

fn aead_open(
	key: &SecretKey,
	nonce: &[u8],
	msg: &[u8],
	aad: &[u8],
) -> Result<Vec<u8>, FormatError> {
	XChaCha20Poly1305::new(key.expose().into())
		.decrypt(XNonce::from_slice(nonce), Payload { msg, aad })
		.map_err(|_| FormatError::Decrypt)
}

fn compress(json: &Canonical) -> Vec<u8> {
	zstd::bulk::compress(json.as_bytes(), ZSTD_LEVEL)
		.expect("zstd compression of an in-memory buffer")
}

/// Inflates at most `cap` bytes, failing as soon as the output would exceed
/// it, so a small hostile object never allocates its claimed size.
pub fn decompress_capped(bytes: &[u8], cap: usize) -> Result<Vec<u8>, FormatError> {
	let decoder = zstd::stream::read::Decoder::new(bytes)
		.map_err(|e| FormatError::Compression(e.to_string()))?;
	let mut out = Vec::new();
	decoder
		.take(cap as u64 + 1)
		.read_to_end(&mut out)
		.map_err(|e| FormatError::Compression(e.to_string()))?;
	if out.len() > cap {
		return Err(FormatError::DecompressionCap(cap));
	}
	Ok(out)
}

fn read_header(bytes: &[u8], min_len: usize) -> Result<Epoch, FormatError> {
	if bytes.len() < min_len {
		return Err(FormatError::Malformed);
	}
	if bytes[0] != FORMAT_BYTE {
		return Err(FormatError::UnsupportedVersion(bytes[0]));
	}
	Ok(Epoch(u32::from_be_bytes(
		bytes[1..5].try_into().expect("4 bytes"),
	)))
}

/// The epoch an index object or file manifest was written under.
pub fn object_epoch(bytes: &[u8]) -> Result<Epoch, FormatError> {
	read_header(bytes, 5)
}

/// Seals a root record, directory node or device list.
pub fn seal_index(
	sub: &DriveSubkeys,
	epoch: Epoch,
	aad: IndexAad,
	json: &Canonical,
	entropy: &mut dyn Entropy,
) -> SealedObject {
	let nonce: [u8; 24] = random(entropy);
	let ct = aead_seal(&sub.index, &nonce, &compress(json), &aad.encode());
	let mut bytes = Vec::with_capacity(29 + ct.len());
	bytes.push(FORMAT_BYTE);
	bytes.extend_from_slice(&epoch.0.to_be_bytes());
	bytes.extend_from_slice(&nonce);
	bytes.extend_from_slice(&ct);
	SealedObject {
		name: name_of(&bytes),
		bytes,
	}
}

/// Checks the name, decrypts under the epoch the header names, and inflates
/// within `cap`. Returns the plaintext JSON.
pub fn open_index(
	keyring: &Keyring,
	name: &ObjectName,
	bytes: &[u8],
	aad: IndexAad,
	cap: usize,
) -> Result<Vec<u8>, FormatError> {
	check_name(name, bytes)?;
	let epoch = read_header(bytes, 29 + 16)?;
	let sub = derive(keyring.get(epoch)?);
	let compressed = aead_open(&sub.index, &bytes[5..29], &bytes[29..], &aad.encode())?;
	decompress_capped(&compressed, cap)
}

fn key_slot_aad(drive: &DriveId, epoch: Epoch) -> Vec<u8> {
	let mut aad = domain::AAD_FILE_KEY.to_vec();
	aad.extend_from_slice(drive.as_bytes());
	aad.extend_from_slice(&epoch.0.to_be_bytes());
	aad
}

const KEY_SLOT_END: usize = 77;
const BODY_START: usize = 101;

fn key_slot(
	sub: &DriveSubkeys,
	epoch: Epoch,
	drive: &DriveId,
	file_key: &FileKey,
	entropy: &mut dyn Entropy,
) -> Vec<u8> {
	let nonce: [u8; 24] = random(entropy);
	let wrapped = aead_seal(
		&sub.file_key_wrap,
		&nonce,
		file_key.expose(),
		&key_slot_aad(drive, epoch),
	);
	let mut out = Vec::with_capacity(KEY_SLOT_END);
	out.push(FORMAT_BYTE);
	out.extend_from_slice(&epoch.0.to_be_bytes());
	out.extend_from_slice(&nonce);
	out.extend_from_slice(&wrapped);
	out
}

/// Seals a file manifest: a key slot holding the file key, then the body
/// under `F_manifest`.
pub fn seal_file_manifest(
	sub: &DriveSubkeys,
	epoch: Epoch,
	drive: &DriveId,
	file_key: &FileKey,
	body: &Canonical,
	entropy: &mut dyn Entropy,
) -> SealedObject {
	let mut bytes = key_slot(sub, epoch, drive, file_key, entropy);
	let nonce: [u8; 24] = random(entropy);
	let fsub = derive_file(file_key);
	let ct = aead_seal(
		&fsub.manifest,
		&nonce,
		&compress(body),
		domain::AAD_FILE_MANIFEST,
	);
	bytes.extend_from_slice(&nonce);
	bytes.extend_from_slice(&ct);
	SealedObject {
		name: name_of(&bytes),
		bytes,
	}
}

/// Unwraps the file key from the key slot, then opens the body.
pub fn open_file_manifest(
	keyring: &Keyring,
	drive: &DriveId,
	name: &ObjectName,
	bytes: &[u8],
	cap: usize,
) -> Result<(FileKey, Vec<u8>), FormatError> {
	check_name(name, bytes)?;
	let file_key = unwrap_key_slot(keyring, drive, bytes)?;
	let body = open_file_manifest_body(&file_key, bytes, cap)?;
	Ok((file_key, body))
}

fn unwrap_key_slot(
	keyring: &Keyring,
	drive: &DriveId,
	bytes: &[u8],
) -> Result<FileKey, FormatError> {
	let epoch = read_header(bytes, BODY_START + 16)?;
	let sub = derive(keyring.get(epoch)?);
	let raw = zeroize::Zeroizing::new(aead_open(
		&sub.file_key_wrap,
		&bytes[5..29],
		&bytes[29..KEY_SLOT_END],
		&key_slot_aad(drive, epoch),
	)?);
	let key: [u8; 32] = raw
		.as_slice()
		.try_into()
		.map_err(|_| FormatError::Malformed)?;
	Ok(FileKey::from_bytes(key))
}

/// Opens a manifest body with a file key obtained elsewhere (a share),
/// ignoring the key slot.
pub fn open_file_manifest_body(
	file_key: &FileKey,
	bytes: &[u8],
	cap: usize,
) -> Result<Vec<u8>, FormatError> {
	read_header(bytes, BODY_START + 16)?;
	let fsub = derive_file(file_key);
	let compressed = aead_open(
		&fsub.manifest,
		&bytes[KEY_SLOT_END..BODY_START],
		&bytes[BODY_START..],
		domain::AAD_FILE_MANIFEST,
	)?;
	decompress_capped(&compressed, cap)
}

/// Copies a file manifest to another drive (or epoch): a new key slot under
/// the target keyring's current epoch and the same body bytes, so every
/// chunk name stays valid.
pub fn rewrap_file_manifest(
	old: &[u8],
	from: &Keyring,
	from_drive: &DriveId,
	to: &Keyring,
	to_drive: &DriveId,
	entropy: &mut dyn Entropy,
) -> Result<SealedObject, FormatError> {
	let file_key = unwrap_key_slot(from, from_drive, old)?;
	let (epoch, drive_key) = to.current().ok_or(FormatError::MissingEpoch(0))?;
	let mut bytes = key_slot(&derive(drive_key), epoch, to_drive, &file_key, entropy);
	bytes.extend_from_slice(&old[KEY_SLOT_END..]);
	Ok(SealedObject {
		name: name_of(&bytes),
		bytes,
	})
}

/// Seals one chunk-list segment of a large file under `F_manifest`.
pub fn seal_chunk_list(
	fsub: &FileSubkeys,
	json: &Canonical,
	entropy: &mut dyn Entropy,
) -> SealedObject {
	let nonce: [u8; 24] = random(entropy);
	let ct = aead_seal(
		&fsub.manifest,
		&nonce,
		&compress(json),
		domain::AAD_CHUNK_LIST,
	);
	let mut bytes = Vec::with_capacity(25 + ct.len());
	bytes.push(FORMAT_BYTE);
	bytes.extend_from_slice(&nonce);
	bytes.extend_from_slice(&ct);
	SealedObject {
		name: name_of(&bytes),
		bytes,
	}
}

pub fn open_chunk_list(
	fsub: &FileSubkeys,
	name: &ObjectName,
	bytes: &[u8],
	cap: usize,
) -> Result<Vec<u8>, FormatError> {
	check_name(name, bytes)?;
	if bytes.len() < 25 + 16 {
		return Err(FormatError::Malformed);
	}
	if bytes[0] != FORMAT_BYTE {
		return Err(FormatError::UnsupportedVersion(bytes[0]));
	}
	let compressed = aead_open(
		&fsub.manifest,
		&bytes[1..25],
		&bytes[25..],
		domain::AAD_CHUNK_LIST,
	)?;
	decompress_capped(&compressed, cap)
}

fn drive_name_aad(drive: &DriveId) -> Vec<u8> {
	let mut aad = domain::AAD_DRIVE_NAME.to_vec();
	aad.extend_from_slice(drive.as_bytes());
	aad
}

/// Encrypts a drive's display name to its base64url form.
pub fn seal_drive_name(
	sub: &DriveSubkeys,
	epoch: Epoch,
	drive: &DriveId,
	name: &str,
	entropy: &mut dyn Entropy,
) -> String {
	let nonce: [u8; 24] = random(entropy);
	let ct = aead_seal(&sub.name, &nonce, name.as_bytes(), &drive_name_aad(drive));
	let mut bytes = vec![FORMAT_BYTE];
	bytes.extend_from_slice(&epoch.0.to_be_bytes());
	bytes.extend_from_slice(&nonce);
	bytes.extend_from_slice(&ct);
	b64::encode(&bytes)
}

pub fn open_drive_name(
	keyring: &Keyring,
	drive: &DriveId,
	encoded: &str,
) -> Result<String, FormatError> {
	let bytes = b64::decode(encoded)?;
	let epoch = read_header(&bytes, 29 + 16)?;
	let sub = derive(keyring.get(epoch)?);
	let plain = aead_open(
		&sub.name,
		&bytes[5..29],
		&bytes[29..],
		&drive_name_aad(drive),
	)?;
	String::from_utf8(plain).map_err(|_| FormatError::Malformed)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{entropy::SeededEntropy, keys::test_key};

	fn drive() -> DriveId {
		DriveId::parse("01938a5e-7c3b-7d4e-8f12-3456789abcde").unwrap()
	}

	fn ring(epochs: &[u32]) -> Keyring {
		let mut ring = Keyring::new();
		for &e in epochs {
			ring.insert(Epoch(e), test_key(&format!("drive key epoch {e}")));
		}
		ring
	}

	fn json() -> Canonical {
		Canonical::from_json(br#"{"format":1,"kind":"root"}"#).unwrap()
	}

	fn root_aad(incarnation: u32, version: u32) -> IndexAad {
		IndexAad::Root {
			drive: drive(),
			incarnation: Incarnation(incarnation),
			version: Version(version),
		}
	}

	#[test]
	fn aad_bytes_match_the_spec_encoding() {
		let hex = |aad: IndexAad| crate::ids::hex(&aad.encode());
		assert_eq!(
			hex(root_aad(1, 42)),
			"7370616365647269766520726f6f7420763101938a5e7c3b7d4e8f123456789abcde000000010000002a"
		);
		let list = |version| IndexAad::DeviceList {
			drive: drive(),
			incarnation: Incarnation(1),
			version: Version(version),
		};
		assert_eq!(
			hex(list(5)),
			"73706163656472697665206465766963652d6c69737420763101938a5e7c3b7d4e8f123456789abcde0000000100000005"
		);
		assert_eq!(
			hex(list(6)),
			"73706163656472697665206465766963652d6c69737420763101938a5e7c3b7d4e8f123456789abcde0000000100000006"
		);
	}

	#[test]
	fn index_round_trip() {
		let ring = ring(&[1]);
		let sealed = seal_index(
			&derive(ring.get(Epoch(1)).unwrap()),
			Epoch(1),
			root_aad(1, 3),
			&json(),
			&mut SeededEntropy::new("index"),
		);
		let opened = open_index(&ring, &sealed.name, &sealed.bytes, root_aad(1, 3), 1024).unwrap();
		assert_eq!(opened, json().as_bytes());
	}

	#[test]
	fn index_replayed_at_another_position_fails() {
		let ring = ring(&[1]);
		let sealed = seal_index(
			&derive(ring.get(Epoch(1)).unwrap()),
			Epoch(1),
			root_aad(1, 3),
			&json(),
			&mut SeededEntropy::new("replay"),
		);
		for aad in [root_aad(1, 4), root_aad(2, 3)] {
			assert_eq!(
				open_index(&ring, &sealed.name, &sealed.bytes, aad, 1024),
				Err(FormatError::Decrypt)
			);
		}
	}

	#[test]
	fn epoch_rotation_at_format_level() {
		let both = ring(&[1, 2]);
		let sealed = seal_index(
			&derive(both.get(Epoch(1)).unwrap()),
			Epoch(1),
			root_aad(1, 1),
			&json(),
			&mut SeededEntropy::new("rotation"),
		);
		assert!(open_index(&both, &sealed.name, &sealed.bytes, root_aad(1, 1), 1024).is_ok());
		let mut only_two = Keyring::new();
		only_two.insert(Epoch(2), both.get(Epoch(2)).unwrap().clone());
		assert_eq!(
			open_index(&only_two, &sealed.name, &sealed.bytes, root_aad(1, 1), 1024),
			Err(FormatError::MissingEpoch(1))
		);
	}

	#[test]
	fn decompression_cap_stops_a_bomb() {
		let big =
			Canonical::from_json(format!("[\"{}\"]", "a".repeat(1 << 20)).as_bytes()).unwrap();
		let ring = ring(&[1]);
		let sealed = seal_index(
			&derive(ring.get(Epoch(1)).unwrap()),
			Epoch(1),
			root_aad(1, 1),
			&big,
			&mut SeededEntropy::new("bomb"),
		);
		assert!(sealed.bytes.len() < 4096);
		assert_eq!(
			open_index(
				&ring,
				&sealed.name,
				&sealed.bytes,
				root_aad(1, 1),
				64 * 1024
			),
			Err(FormatError::DecompressionCap(64 * 1024))
		);
	}

	#[test]
	fn file_manifest_rewrap_keeps_body() {
		let from = ring(&[1]);
		let mut to = Keyring::new();
		to.insert(Epoch(1), test_key("other drive"));
		let other_drive = DriveId::parse("01938a5e-7c3b-7d4e-8f12-000000000001").unwrap();
		let file_key = test_key("file");
		let mut entropy = SeededEntropy::new("manifest");
		let sealed = seal_file_manifest(
			&derive(from.get(Epoch(1)).unwrap()),
			Epoch(1),
			&drive(),
			&file_key,
			&json(),
			&mut entropy,
		);
		let (key, body) =
			open_file_manifest(&from, &drive(), &sealed.name, &sealed.bytes, 1024).unwrap();
		assert_eq!(key, file_key);
		assert_eq!(body, json().as_bytes());

		let copy = rewrap_file_manifest(
			&sealed.bytes,
			&from,
			&drive(),
			&to,
			&other_drive,
			&mut entropy,
		)
		.unwrap();
		assert_eq!(copy.bytes[KEY_SLOT_END..], sealed.bytes[KEY_SLOT_END..]);
		assert_ne!(copy.bytes[..KEY_SLOT_END], sealed.bytes[..KEY_SLOT_END]);
		let (key, _) =
			open_file_manifest(&to, &other_drive, &copy.name, &copy.bytes, 1024).unwrap();
		assert_eq!(key, file_key);
		assert_eq!(
			open_file_manifest(&to, &drive(), &copy.name, &copy.bytes, 1024).unwrap_err(),
			FormatError::Decrypt
		);
	}

	#[test]
	fn drive_name_round_trip() {
		let ring = ring(&[1]);
		let encoded = seal_drive_name(
			&derive(ring.get(Epoch(1)).unwrap()),
			Epoch(1),
			&drive(),
			"Footage",
			&mut SeededEntropy::new("name"),
		);
		assert_eq!(
			open_drive_name(&ring, &drive(), &encoded).unwrap(),
			"Footage"
		);
	}
}
