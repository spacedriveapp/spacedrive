//! RFC 8785 canonical JSON.
//!
//! Every plaintext record is canonicalized before it is signed, compressed
//! or encrypted. RFC 8785 writes numbers as IEEE doubles, so this module
//! refuses floats and integers beyond 2^53 - 1 instead of letting them round:
//! a size that changed on its way through canonicalization would break the
//! byte equality the format depends on.

use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

use crate::FormatError;

/// The largest integer an IEEE double holds exactly.
pub const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// Canonical JSON bytes. Only [`canonicalize`] and [`Canonical::from_json`]
/// construct one, so holding a `Canonical` means the bytes are canonical.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Canonical(Vec<u8>);

impl Canonical {
	pub fn as_bytes(&self) -> &[u8] {
		&self.0
	}

	pub fn into_bytes(self) -> Vec<u8> {
		self.0
	}

	/// Canonicalizes arbitrary JSON text.
	pub fn from_json(bytes: &[u8]) -> Result<Self, FormatError> {
		let value: Value =
			serde_json::from_slice(bytes).map_err(|e| FormatError::Json(e.to_string()))?;
		canonicalize_value(&value)
	}

	/// Parses the bytes into a record type.
	pub fn parse<T: DeserializeOwned>(&self) -> Result<T, FormatError> {
		parse(&self.0)
	}
}

pub fn canonicalize<T: Serialize>(value: &T) -> Result<Canonical, FormatError> {
	let value = serde_json::to_value(value).map_err(|e| FormatError::Json(e.to_string()))?;
	canonicalize_value(&value)
}

pub fn canonicalize_value(value: &Value) -> Result<Canonical, FormatError> {
	check_numbers(value)?;
	serde_json_canonicalizer::to_vec(value)
		.map(Canonical)
		.map_err(|e| FormatError::NotCanonical(e.to_string()))
}

/// Parses plaintext JSON into a record type.
pub fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, FormatError> {
	serde_json::from_slice(bytes).map_err(|e| FormatError::Json(e.to_string()))
}

fn check_numbers(value: &Value) -> Result<(), FormatError> {
	match value {
		Value::Number(n) => {
			let safe = n.as_u64().is_some_and(|v| v <= MAX_SAFE_INTEGER)
				|| n.as_i64()
					.is_some_and(|v| v.unsigned_abs() <= MAX_SAFE_INTEGER);
			if safe {
				Ok(())
			} else {
				Err(FormatError::NotCanonical(format!(
					"number {n} is not a safe integer"
				)))
			}
		}
		Value::Array(items) => items.iter().try_for_each(check_numbers),
		Value::Object(map) => map.values().try_for_each(check_numbers),
		_ => Ok(()),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn sorts_keys_and_strips_whitespace() {
		let c = Canonical::from_json(br#"{ "b": 1, "a": [true, null, "x\u000a"] }"#).unwrap();
		assert_eq!(c.as_bytes(), br#"{"a":[true,null,"x\n"],"b":1}"#);
	}

	#[test]
	fn sorts_keys_by_utf16_code_units() {
		// U+1F600 is a surrogate pair in UTF-16, so it sorts before U+E000 there and after it in UTF-8.
		let c = Canonical::from_json("{\"\u{E000}\":2,\"\u{1F600}\":1}".as_bytes()).unwrap();
		assert_eq!(c.as_bytes(), "{\"\u{1F600}\":1,\"\u{E000}\":2}".as_bytes());
	}

	#[test]
	fn refuses_numbers_a_double_cannot_hold() {
		assert!(Canonical::from_json(b"[9007199254740991]").is_ok());
		assert!(Canonical::from_json(b"[9007199254740992]").is_err());
		assert!(Canonical::from_json(b"[1.5]").is_err());
	}
}
