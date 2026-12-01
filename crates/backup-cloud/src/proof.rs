//! Device proofs: the device's Ed25519 signature over a canonical JSON
//! claim set bound to one request.
//!
//! Proof v1 signs the RFC 8785 form of a flat object with a fixed domain,
//! the audience (API origin plus the exact path), a purpose, the issue time
//! and a single-use id. Purposes that change drive state also bind the
//! method and the SHA-256 of the body, so a proof cannot be replayed onto a
//! different request. The proof travels in one header; how the server reads
//! it is provisional and lives only here.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use sd_backup_format::{
	b64,
	canonical::canonicalize,
	entropy::{random, OsEntropy},
};

pub const PROOF_HEADER: &str = "spacedrive-device-proof";
pub const PROOF_DOMAIN: &str = "spacedrive-device-proof/v1";
/// Allowed clock skew between client and server, in seconds.
pub const PROOF_SKEW: u64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
	GrantExchange,
	Refresh,
	HeadCommit,
	RegisterKeys,
	CredentialMint,
}

impl Purpose {
	/// Purposes the server binds to the method and body as well.
	pub fn binds_body(self) -> bool {
		matches!(
			self,
			Purpose::HeadCommit | Purpose::RegisterKeys | Purpose::CredentialMint
		)
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claims {
	pub domain: String,
	pub aud: String,
	pub purpose: Purpose,
	pub iat: u64,
	pub jti: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub method: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub body_sha256: Option<String>,
}

pub fn body_hash(body: &[u8]) -> String {
	Sha256::digest(body)
		.iter()
		.map(|b| format!("{b:02x}"))
		.collect()
}

/// Builds the header value for one request.
pub fn sign(
	key: &SigningKey,
	aud: &str,
	purpose: Purpose,
	method: &str,
	body: &[u8],
	now: u64,
) -> String {
	let jti: [u8; 16] = random(&mut OsEntropy);
	let claims = Claims {
		domain: PROOF_DOMAIN.into(),
		aud: aud.into(),
		purpose,
		iat: now,
		jti: b64::encode(&jti),
		method: purpose.binds_body().then(|| method.to_string()),
		body_sha256: purpose.binds_body().then(|| body_hash(body)),
	};
	let bytes = canonicalize(&claims)
		.expect("proof claims hold only strings and small integers")
		.into_bytes();
	let sig = key.sign(&bytes);
	format!("{}.{}", b64::encode(&bytes), b64::encode(&sig.to_bytes()))
}

/// Checks a header value against a key and returns its claims. The caller
/// checks audience, purpose, time and single use.
pub fn verify(header: &str, key: &VerifyingKey) -> Option<Claims> {
	let (claims, sig) = header.split_once('.')?;
	let claims = b64::decode(claims).ok()?;
	let sig: [u8; 64] = b64::decode_array(sig).ok()?;
	key.verify(&claims, &Signature::from_bytes(&sig)).ok()?;
	let parsed: Claims = serde_json::from_slice(&claims).ok()?;
	// Only the canonical form is accepted, so one claim set has one encoding.
	(canonicalize(&parsed).ok()?.as_bytes() == claims.as_slice()).then_some(parsed)
}
