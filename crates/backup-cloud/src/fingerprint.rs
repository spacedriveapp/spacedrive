//! The fingerprint a person compares across two screens before approving a
//! device.
//!
//! It is the Cloud API's definition: the first 20 bytes of BLAKE3 over a
//! fixed prefix, the signing public key and the wrapping public key, shown
//! as eight groups of four base32 characters. It names a registry device,
//! not a drive. The bucket path in `sd-backup` keeps its own per-drive
//! fingerprint; a hosted approval never uses that one.

use std::{fmt, str::FromStr};

use crate::CloudError;

const PREFIX: &[u8] = b"spacedrive-cloud device v1";
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct CloudFingerprint(pub [u8; 20]);

impl CloudFingerprint {
	pub fn of(signing_public_key: &[u8; 32], wrapping_public_key: &[u8; 32]) -> Self {
		let mut h = blake3::Hasher::new();
		h.update(PREFIX);
		h.update(signing_public_key);
		h.update(wrapping_public_key);
		let mut out = [0u8; 20];
		out.copy_from_slice(&h.finalize().as_bytes()[..20]);
		CloudFingerprint(out)
	}

	/// Compares in constant time.
	pub fn matches(&self, other: &CloudFingerprint) -> bool {
		self.0
			.iter()
			.zip(other.0.iter())
			.fold(0u8, |acc, (a, b)| acc | (a ^ b))
			== 0
	}
}

impl fmt::Display for CloudFingerprint {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		// 160 bits is exactly 32 base32 characters, so no padding.
		let mut chars = Vec::with_capacity(32);
		for block in self.0.chunks(5) {
			let mut acc = 0u64;
			for b in block {
				acc = (acc << 8) | u64::from(*b);
			}
			for i in (0..8).rev() {
				chars.push(ALPHABET[((acc >> (i * 5)) & 31) as usize]);
			}
		}
		for (i, group) in chars.chunks(4).enumerate() {
			if i > 0 {
				f.write_str("-")?;
			}
			f.write_str(std::str::from_utf8(group).expect("ascii"))?;
		}
		Ok(())
	}
}

impl fmt::Debug for CloudFingerprint {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "CloudFingerprint({self})")
	}
}

impl FromStr for CloudFingerprint {
	type Err = CloudError;

	/// Reads what [`Display`](fmt::Display) writes, ignoring dashes, spaces
	/// and case, so a person can type it from another screen.
	fn from_str(text: &str) -> Result<Self, CloudError> {
		let digits: Vec<u8> = text
			.bytes()
			.filter(|b| !matches!(b, b'-' | b' '))
			.map(|b| b.to_ascii_uppercase())
			.map(|b| {
				ALPHABET
					.iter()
					.position(|a| *a == b)
					.map(|p| p as u64)
					.ok_or(CloudError::FingerprintMismatch)
			})
			.collect::<Result<Vec<_>, _>>()?
			.into_iter()
			.map(|d| d as u8)
			.collect();
		if digits.len() != 32 {
			return Err(CloudError::FingerprintMismatch);
		}
		let mut out = [0u8; 20];
		for (i, block) in digits.chunks(8).enumerate() {
			let acc = block.iter().fold(0u64, |acc, d| (acc << 5) | u64::from(*d));
			for j in 0..5 {
				out[i * 5 + j] = (acc >> ((4 - j) * 8)) as u8;
			}
		}
		Ok(CloudFingerprint(out))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn round_trips_and_ignores_layout() {
		let fp = CloudFingerprint::of(&[1; 32], &[2; 32]);
		let shown = fp.to_string();
		assert_eq!(shown.len(), 8 * 4 + 7);
		let typed = shown.replace('-', " ").to_lowercase();
		assert!(fp.matches(&typed.parse().unwrap()));
	}

	#[test]
	fn binds_both_keys() {
		let a = CloudFingerprint::of(&[1; 32], &[2; 32]);
		assert!(!a.matches(&CloudFingerprint::of(&[1; 32], &[3; 32])));
		assert!(!a.matches(&CloudFingerprint::of(&[4; 32], &[2; 32])));
	}

	#[test]
	fn refuses_wrong_length() {
		assert!("ABCD-EFGH".parse::<CloudFingerprint>().is_err());
	}
}
