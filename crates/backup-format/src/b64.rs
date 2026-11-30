//! Base64url without padding, the only binary encoding inside JSON records.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

use crate::FormatError;

pub fn encode(bytes: &[u8]) -> String {
	URL_SAFE_NO_PAD.encode(bytes)
}

pub fn decode(text: &str) -> Result<Vec<u8>, FormatError> {
	URL_SAFE_NO_PAD
		.decode(text)
		.map_err(|_| FormatError::InvalidBase64)
}

/// Decodes exactly `N` bytes.
pub fn decode_array<const N: usize>(text: &str) -> Result<[u8; N], FormatError> {
	decode(text)?
		.try_into()
		.map_err(|_| FormatError::InvalidBase64)
}

/// Serde adapter for fixed-size byte arrays carried as base64url.
pub(crate) mod array {
	use serde::{de::Error, Deserialize, Deserializer, Serializer};

	pub fn serialize<S: Serializer, const N: usize>(v: &[u8; N], s: S) -> Result<S::Ok, S::Error> {
		s.serialize_str(&super::encode(v))
	}

	pub fn deserialize<'de, D: Deserializer<'de>, const N: usize>(
		d: D,
	) -> Result<[u8; N], D::Error> {
		let text = String::deserialize(d)?;
		super::decode_array(&text).map_err(D::Error::custom)
	}
}

/// Serde adapter for variable-length bytes carried as base64url.
pub(crate) mod vec {
	use serde::{de::Error, Deserialize, Deserializer, Serializer};

	pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
		s.serialize_str(&super::encode(v))
	}

	pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
		let text = String::deserialize(d)?;
		super::decode(&text).map_err(D::Error::custom)
	}
}
