//! Chunking strategy and chunk encryption.
//!
//! Files at or below 64 MiB are cut by FastCDC so in-place edits deduplicate.
//! Larger files use fixed 8 MiB chunks so a reader can seek by arithmetic.
//! A chunk's nonce is synthetic (keyed by the file key over the plaintext),
//! so an unchanged chunk keeps its object bytes and its name across versions
//! of the same file.
//!
//! The FastCDC variant is still open in the spec. This crate pins the
//! `fastcdc` crate's 2020 algorithm at normalization level 1 with its
//! default gear table (seed 0); the chunking vectors record cut points so a
//! second implementation can check the choice.

use std::io::{self, Read};

use chacha20poly1305::{
	aead::{Aead, KeyInit, Payload},
	XChaCha20Poly1305, XNonce,
};
use fastcdc::v2020::{Normalization, StreamCDC};
use serde::{Deserialize, Serialize};

use crate::{
	domain,
	keys::{ct_eq, FileSubkeys},
	object::{check_name, name_of, SealedObject},
	FormatError,
};

pub const KIB: u32 = 1024;
pub const MIB: u32 = 1024 * KIB;

pub const CDC_MIN: u32 = 256 * KIB;
pub const CDC_AVG: u32 = MIB;
pub const CDC_MAX: u32 = 4 * MIB;
pub const FIXED_SIZE: u32 = 8 * MIB;
/// Files of this size or smaller use content-defined chunking.
pub const CDC_THRESHOLD: u64 = 64 * MIB as u64;
/// The largest chunk object a reader accepts.
pub const MAX_CHUNK_OBJECT: usize = 16 * MIB as usize;
/// Header byte, nonce and tag around a chunk's plaintext.
pub const CHUNK_OVERHEAD: usize = 1 + 24 + 16;
/// The smallest fixed chunk size a reader accepts.
pub const MIN_FIXED_SIZE: u32 = 64 * KIB;

const FORMAT_BYTE: u8 = 0x01;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Chunking {
	Cdc { min: u32, avg: u32, max: u32 },
	Fixed { size: u32 },
}

impl Chunking {
	/// Whether a reader can follow this recorded strategy.
	pub fn validate(&self) -> Result<(), FormatError> {
		let ok = match *self {
			Chunking::Cdc { min, avg, max } => min > 0 && min <= avg && avg <= max,
			Chunking::Fixed { size } => {
				size >= MIN_FIXED_SIZE && size as usize <= MAX_CHUNK_OBJECT - CHUNK_OVERHEAD
			}
		};
		if ok {
			Ok(())
		} else {
			Err(FormatError::InvalidRecord("chunking".into()))
		}
	}
}

/// The strategy a writer uses for a file version of `size` bytes.
pub fn plan_chunking(size: u64) -> Chunking {
	if size <= CDC_THRESHOLD {
		Chunking::Cdc {
			min: CDC_MIN,
			avg: CDC_AVG,
			max: CDC_MAX,
		}
	} else {
		Chunking::Fixed { size: FIXED_SIZE }
	}
}

/// Cuts a file into plaintext chunks. An empty input yields no chunks.
pub fn cut<'a, R: Read + 'a>(
	reader: R,
	chunking: &Chunking,
) -> Box<dyn Iterator<Item = io::Result<Vec<u8>>> + 'a> {
	match *chunking {
		Chunking::Cdc { min, avg, max } => Box::new(
			StreamCDC::with_level_and_seed(reader, min, avg, max, Normalization::Level1, 0).map(
				|chunk| {
					chunk
						.map(|c| c.data)
						.map_err(|e| io::Error::other(e.to_string()))
				},
			),
		),
		Chunking::Fixed { size } => Box::new(FixedCutter {
			reader,
			size: size as usize,
			done: false,
		}),
	}
}

struct FixedCutter<R> {
	reader: R,
	size: usize,
	done: bool,
}

impl<R: Read> Iterator for FixedCutter<R> {
	type Item = io::Result<Vec<u8>>;

	fn next(&mut self) -> Option<Self::Item> {
		if self.done {
			return None;
		}
		if self.size == 0 {
			self.done = true;
			return Some(Err(io::Error::new(
				io::ErrorKind::InvalidInput,
				"fixed chunk size is zero",
			)));
		}
		let mut buf = Vec::with_capacity(self.size);
		match (&mut self.reader)
			.take(self.size as u64)
			.read_to_end(&mut buf)
		{
			Ok(n) if n < self.size => {
				self.done = true;
				(n > 0).then_some(Ok(buf))
			}
			Ok(_) => Some(Ok(buf)),
			Err(e) => {
				self.done = true;
				Some(Err(e))
			}
		}
	}
}

/// The synthetic nonce of a chunk: the first 24 bytes of a keyed hash of its
/// plaintext under `F_nonce`.
pub fn chunk_nonce(sub: &FileSubkeys, plaintext: &[u8]) -> [u8; 24] {
	let hash = blake3::keyed_hash(sub.nonce.expose(), plaintext);
	hash.as_bytes()[..24].try_into().expect("24 of 32 bytes")
}

/// Encrypts one plaintext chunk: `0x01 || nonce || ciphertext || tag`.
pub fn seal_chunk(sub: &FileSubkeys, plaintext: &[u8]) -> SealedObject {
	let nonce = chunk_nonce(sub, plaintext);
	let cipher = XChaCha20Poly1305::new(sub.chunk.expose().into());
	let ct = cipher
		.encrypt(
			XNonce::from_slice(&nonce),
			Payload {
				msg: plaintext,
				aad: domain::AAD_CHUNK,
			},
		)
		.expect("XChaCha20-Poly1305 encryption of an in-memory buffer");
	let mut bytes = Vec::with_capacity(CHUNK_OVERHEAD + plaintext.len());
	bytes.push(FORMAT_BYTE);
	bytes.extend_from_slice(&nonce);
	bytes.extend_from_slice(&ct);
	SealedObject {
		name: name_of(&bytes),
		bytes,
	}
}

/// Checks the name, decrypts, and checks the synthetic nonce against the
/// plaintext. Any mismatch is corruption or tampering.
pub fn open_chunk(
	sub: &FileSubkeys,
	name: &crate::ids::ObjectName,
	bytes: &[u8],
) -> Result<Vec<u8>, FormatError> {
	if bytes.len() > MAX_CHUNK_OBJECT {
		return Err(FormatError::TooLarge(bytes.len(), MAX_CHUNK_OBJECT));
	}
	check_name(name, bytes)?;
	if bytes.len() < CHUNK_OVERHEAD {
		return Err(FormatError::Malformed);
	}
	if bytes[0] != FORMAT_BYTE {
		return Err(FormatError::UnsupportedVersion(bytes[0]));
	}
	let nonce = &bytes[1..25];
	let cipher = XChaCha20Poly1305::new(sub.chunk.expose().into());
	let plaintext = cipher
		.decrypt(
			XNonce::from_slice(nonce),
			Payload {
				msg: &bytes[25..],
				aad: domain::AAD_CHUNK,
			},
		)
		.map_err(|_| FormatError::Decrypt)?;
	if plaintext.is_empty() {
		return Err(FormatError::Malformed);
	}
	if !ct_eq(&chunk_nonce(sub, &plaintext), nonce) {
		return Err(FormatError::NonceMismatch);
	}
	Ok(plaintext)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::keys::{derive_file, test_key};

	fn sub() -> FileSubkeys {
		derive_file(&test_key("chunk tests"))
	}

	#[test]
	fn round_trip_and_overhead() {
		let sealed = seal_chunk(&sub(), b"abc");
		assert_eq!(sealed.bytes.len(), 3 + CHUNK_OVERHEAD);
		assert_eq!(
			open_chunk(&sub(), &sealed.name, &sealed.bytes).unwrap(),
			b"abc"
		);
	}

	#[test]
	fn same_plaintext_same_object() {
		assert_eq!(seal_chunk(&sub(), b"same"), seal_chunk(&sub(), b"same"));
	}

	#[test]
	fn rejects_wrong_name() {
		let sealed = seal_chunk(&sub(), b"abc");
		let other = seal_chunk(&sub(), b"abd");
		assert_eq!(
			open_chunk(&sub(), &other.name, &sealed.bytes),
			Err(FormatError::NameMismatch)
		);
	}

	#[test]
	fn rejects_flipped_ciphertext_bit() {
		let mut sealed = seal_chunk(&sub(), b"abc");
		sealed.bytes[26] ^= 1;
		let name = name_of(&sealed.bytes);
		assert_eq!(
			open_chunk(&sub(), &name, &sealed.bytes),
			Err(FormatError::Decrypt)
		);
	}

	#[test]
	fn rejects_wrong_synthetic_nonce() {
		// A writer that encrypts under a valid key with a nonce not derived
		// from the plaintext produces an object that authenticates but fails
		// the synthetic nonce check.
		let sub = sub();
		let nonce = [9u8; 24];
		let cipher = XChaCha20Poly1305::new(sub.chunk.expose().into());
		let ct = cipher
			.encrypt(
				XNonce::from_slice(&nonce),
				Payload {
					msg: b"abc".as_slice(),
					aad: domain::AAD_CHUNK,
				},
			)
			.unwrap();
		let mut bytes = vec![FORMAT_BYTE];
		bytes.extend_from_slice(&nonce);
		bytes.extend_from_slice(&ct);
		let name = name_of(&bytes);
		assert_eq!(
			open_chunk(&sub, &name, &bytes),
			Err(FormatError::NonceMismatch)
		);
	}

	#[test]
	fn rejects_wrong_aad() {
		let sub = sub();
		let plaintext = b"abc";
		let nonce = chunk_nonce(&sub, plaintext);
		let cipher = XChaCha20Poly1305::new(sub.chunk.expose().into());
		let ct = cipher
			.encrypt(
				XNonce::from_slice(&nonce),
				Payload {
					msg: plaintext.as_slice(),
					aad: b"spacedrive chunk v2",
				},
			)
			.unwrap();
		let mut bytes = vec![FORMAT_BYTE];
		bytes.extend_from_slice(&nonce);
		bytes.extend_from_slice(&ct);
		let name = name_of(&bytes);
		assert_eq!(open_chunk(&sub, &name, &bytes), Err(FormatError::Decrypt));
	}

	#[test]
	fn rejects_object_over_16_mib() {
		let bytes = vec![0u8; MAX_CHUNK_OBJECT + 1];
		let name = name_of(&bytes);
		assert_eq!(
			open_chunk(&sub(), &name, &bytes),
			Err(FormatError::TooLarge(
				MAX_CHUNK_OBJECT + 1,
				MAX_CHUNK_OBJECT
			))
		);
	}

	#[test]
	fn empty_file_has_no_chunks() {
		for chunking in [plan_chunking(0), Chunking::Fixed { size: FIXED_SIZE }] {
			assert_eq!(cut(io::empty(), &chunking).count(), 0);
		}
	}

	#[test]
	fn zero_fixed_size_fails_once() {
		let mut cuts = cut(&b"abc"[..], &Chunking::Fixed { size: 0 });
		assert!(cuts.next().unwrap().is_err());
		assert!(cuts.next().is_none());
	}

	#[test]
	fn threshold_switches_strategy() {
		assert!(matches!(plan_chunking(CDC_THRESHOLD), Chunking::Cdc { .. }));
		assert_eq!(
			plan_chunking(CDC_THRESHOLD + 1),
			Chunking::Fixed { size: FIXED_SIZE }
		);
	}

	#[test]
	fn threshold_files_chunk_with_their_strategy() {
		let data: Vec<u8> = (0..CDC_THRESHOLD + 1)
			.map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
			.collect();
		let exact = &data[..CDC_THRESHOLD as usize];
		let cdc: Vec<_> = cut(exact, &plan_chunking(exact.len() as u64))
			.map(Result::unwrap)
			.collect();
		assert!(cdc.iter().all(|c| c.len() <= CDC_MAX as usize));
		assert!(cdc[..cdc.len() - 1]
			.iter()
			.all(|c| c.len() >= CDC_MIN as usize));
		assert_eq!(cdc.concat(), exact);

		let fixed: Vec<_> = cut(data.as_slice(), &plan_chunking(data.len() as u64))
			.map(Result::unwrap)
			.collect();
		assert_eq!(fixed.len(), 9);
		assert!(fixed[..8].iter().all(|c| c.len() == FIXED_SIZE as usize));
		assert_eq!(fixed[8].len(), 1);
	}

	#[test]
	fn reader_accepts_only_sane_recorded_strategies() {
		assert!(Chunking::Fixed {
			size: MIN_FIXED_SIZE
		}
		.validate()
		.is_ok());
		assert!(Chunking::Fixed {
			size: MIN_FIXED_SIZE - 1
		}
		.validate()
		.is_err());
		assert!(Chunking::Fixed {
			size: (MAX_CHUNK_OBJECT - CHUNK_OVERHEAD + 1) as u32
		}
		.validate()
		.is_err());
		assert!(Chunking::Cdc {
			min: 1,
			avg: 2,
			max: 3
		}
		.validate()
		.is_ok());
	}
}
