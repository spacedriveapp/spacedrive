use thiserror::Error;

/// Every way a format operation can refuse its input.
///
/// Messages never carry key material, plaintext or content hashes, so an
/// error can be logged as is.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum FormatError {
	#[error("object bytes do not hash to the expected name")]
	NameMismatch,
	#[error("object is {0} bytes, above the {1} byte limit")]
	TooLarge(usize, usize),
	#[error("object is truncated or has a bad header")]
	Malformed,
	#[error("unsupported object format version {0}")]
	UnsupportedVersion(u8),
	#[error("authenticated decryption failed")]
	Decrypt,
	#[error("synthetic nonce does not match the plaintext")]
	NonceMismatch,
	#[error("keyring holds no key for epoch {0}")]
	MissingEpoch(u32),
	#[error("decompressed size exceeds the {0} byte cap")]
	DecompressionCap(usize),
	#[error("compression failed: {0}")]
	Compression(String),
	#[error("invalid JSON: {0}")]
	Json(String),
	#[error("JSON is not representable canonically: {0}")]
	NotCanonical(String),
	#[error("record field is invalid: {0}")]
	InvalidRecord(String),
	#[error("invalid drive id")]
	InvalidDriveId,
	#[error("invalid device id")]
	InvalidDeviceId,
	#[error("invalid object name")]
	InvalidName,
	#[error("invalid base64url")]
	InvalidBase64,
	#[error("invalid timestamp")]
	InvalidTimestamp,
	#[error("record is not signed")]
	Unsigned,
	#[error("signature does not verify")]
	BadSignature,
	#[error("invalid public key")]
	InvalidKey,
	#[error("wrapped key does not match the expected {0}")]
	WrapMismatch(&'static str),
	#[error("invalid recovery phrase")]
	InvalidPhrase,
}
