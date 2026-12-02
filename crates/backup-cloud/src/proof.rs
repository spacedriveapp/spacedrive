//! Device proofs: the device's Ed25519 signature over a canonical JSON
//! claim set bound to one request.
//!
//! Proof v1 signs the RFC 8785 form of a flat object with a fixed domain,
//! the audience (API origin plus the exact path), a purpose, the issue time
//! and a single-use id. Purposes that change drive state also bind the
//! method and the SHA-256 of the body, so a proof cannot be replayed onto a
//! different request.
//!
//! Proofs for sign-in and refresh travel in one header as two base64url
//! parts joined by a dot. Body-bound proofs travel in two headers, the exact
//! canonical claim bytes and the signature, so the server verifies the bytes
//! it received rather than a form it rebuilt.
//!
//! The signed byte strings for key registration live here too. Every
//! variable-length id in them carries a big-endian u16 length prefix, so no
//! two different id pairs can produce the same bytes.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use sd_backup_format::{
	b64,
	canonical::canonicalize,
	entropy::{random, OsEntropy},
};

/// The single header of sign-in and refresh proofs.
pub const PROOF_HEADER: &str = "spacedrive-device-proof";
/// The canonical claim bytes of a body-bound proof.
pub const PROOF_CLAIMS_HEADER: &str = "x-device-proof";
/// The signature over [`PROOF_CLAIMS_HEADER`]'s bytes.
pub const PROOF_SIGNATURE_HEADER: &str = "x-device-proof-signature";
pub const REGISTER_DOMAIN: &[u8] = b"spacedrive-cloud register v1";
pub const PEER_NODE_DOMAIN: &[u8] = b"spacedrive-cloud peer-node v1";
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
	/// Binds a new sign-in to this device's existing registry record.
	Rebind,
}

impl Purpose {
	/// Purposes the server binds to the method and body as well.
	pub fn binds_body(self) -> bool {
		matches!(
			self,
			Purpose::HeadCommit | Purpose::RegisterKeys | Purpose::CredentialMint | Purpose::Rebind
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

/// Builds the proof headers for one request.
pub fn sign(
	key: &SigningKey,
	aud: &str,
	purpose: Purpose,
	method: &str,
	body: &[u8],
	now: u64,
) -> Vec<(&'static str, String)> {
	let jti: [u8; 16] = random(&mut OsEntropy);
	let claims = Claims {
		domain: PROOF_DOMAIN.into(),
		aud: aud.into(),
		purpose,
		iat: now,
		jti: b64::encode(&jti),
		method: purpose.binds_body().then(|| method.to_ascii_uppercase()),
		body_sha256: purpose.binds_body().then(|| body_hash(body)),
	};
	sign_claims(key, &claims)
}

/// Signs a finished claim set and returns its headers. The purpose picks
/// the header form.
pub fn sign_claims(key: &SigningKey, claims: &Claims) -> Vec<(&'static str, String)> {
	let bytes = canonicalize(claims)
		.expect("proof claims hold only strings and small integers")
		.into_bytes();
	let encoded = b64::encode(&bytes);
	let sig = b64::encode(&key.sign(&bytes).to_bytes());
	if claims.purpose.binds_body() {
		vec![
			(PROOF_CLAIMS_HEADER, encoded),
			(PROOF_SIGNATURE_HEADER, sig),
		]
	} else {
		vec![(PROOF_HEADER, format!("{encoded}.{sig}"))]
	}
}

/// Checks a single-header proof against a key and returns its claims. The
/// caller checks audience, purpose, time and single use.
pub fn verify(header: &str, key: &VerifyingKey) -> Option<Claims> {
	let (claims, sig) = header.split_once('.')?;
	verify_parts(claims, sig, key)
}

/// Checks a two-header proof against a key and returns its claims.
pub fn verify_parts(claims: &str, sig: &str, key: &VerifyingKey) -> Option<Claims> {
	let claims = b64::decode(claims).ok()?;
	let sig: [u8; 64] = b64::decode_array(sig).ok()?;
	key.verify(&claims, &Signature::from_bytes(&sig)).ok()?;
	let parsed: Claims = serde_json::from_slice(&claims).ok()?;
	// Only the canonical form is accepted, so one claim set has one encoding.
	(canonicalize(&parsed).ok()?.as_bytes() == claims.as_slice()).then_some(parsed)
}

fn push_id(out: &mut Vec<u8>, id: &str) -> Option<()> {
	out.extend_from_slice(&u16::try_from(id.len()).ok()?.to_be_bytes());
	out.extend_from_slice(id.as_bytes());
	Some(())
}

/// The bytes a device signs to bind its wrapping key to its signing key.
/// `None` when an id is longer than a u16 length prefix can carry.
pub fn register_message(org: &str, user: &str, wrapping_public_key: &[u8; 32]) -> Option<Vec<u8>> {
	let mut msg = REGISTER_DOMAIN.to_vec();
	push_id(&mut msg, org)?;
	push_id(&mut msg, user)?;
	msg.extend_from_slice(wrapping_public_key);
	Some(msg)
}

/// The bytes a device signs to bind its peer node id to its signing key.
pub fn peer_node_message(
	org: &str,
	signing_public_key: &[u8; 32],
	peer_node_id: &str,
) -> Option<Vec<u8>> {
	let mut msg = PEER_NODE_DOMAIN.to_vec();
	push_id(&mut msg, org)?;
	msg.extend_from_slice(signing_public_key);
	push_id(&mut msg, peer_node_id)?;
	Some(msg)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn key() -> SigningKey {
		SigningKey::from_bytes(&[7; 32])
	}

	#[test]
	fn register_bytes_prefix_each_id_with_its_length() {
		let msg = register_message("org_ab", "usr_xyz", &[9; 32]).unwrap();
		let mut want = b"spacedrive-cloud register v1".to_vec();
		want.extend_from_slice(&[0, 6]);
		want.extend_from_slice(b"org_ab");
		want.extend_from_slice(&[0, 7]);
		want.extend_from_slice(b"usr_xyz");
		want.extend_from_slice(&[9; 32]);
		assert_eq!(msg, want);
		// Moving a byte between the two ids changes the signed bytes.
		assert_ne!(
			msg,
			register_message("org_a", "busr_xyz", &[9; 32]).unwrap()
		);
	}

	#[test]
	fn peer_node_bytes_prefix_each_id_with_its_length() {
		let msg = peer_node_message("org_ab", &[3; 32], "node-1").unwrap();
		let mut want = b"spacedrive-cloud peer-node v1".to_vec();
		want.extend_from_slice(&[0, 6]);
		want.extend_from_slice(b"org_ab");
		want.extend_from_slice(&[3; 32]);
		want.extend_from_slice(&[0, 6]);
		want.extend_from_slice(b"node-1");
		assert_eq!(msg, want);
	}

	#[test]
	fn an_id_longer_than_the_prefix_allows_is_refused() {
		let long = "x".repeat(u16::MAX as usize + 1);
		assert!(register_message(&long, "usr", &[0; 32]).is_none());
		assert!(peer_node_message("org", &[0; 32], &long).is_none());
	}

	#[test]
	fn body_bound_proofs_use_two_headers() {
		let k = key();
		for purpose in [
			Purpose::HeadCommit,
			Purpose::RegisterKeys,
			Purpose::CredentialMint,
			Purpose::Rebind,
		] {
			let h = sign(&k, "https://api.test/v1/x", purpose, "put", b"{}", 100);
			let names: Vec<_> = h.iter().map(|(n, _)| *n).collect();
			assert_eq!(names, [PROOF_CLAIMS_HEADER, PROOF_SIGNATURE_HEADER]);
			let claims = verify_parts(&h[0].1, &h[1].1, &k.verifying_key()).unwrap();
			assert_eq!(claims.purpose, purpose);
			assert_eq!(claims.method.as_deref(), Some("PUT"));
			assert_eq!(
				claims.body_sha256.as_deref(),
				Some(body_hash(b"{}").as_str())
			);
			assert_eq!(
				b64::decode(&h[0].1).unwrap(),
				canonicalize(&claims).unwrap().into_bytes(),
				"the header carries the exact signed bytes"
			);
		}
		for purpose in [Purpose::GrantExchange, Purpose::Refresh] {
			let h = sign(&k, "https://api.test/v1/x", purpose, "POST", b"{}", 100);
			assert_eq!(h.len(), 1);
			assert_eq!(h[0].0, PROOF_HEADER);
			let claims = verify(&h[0].1, &k.verifying_key()).unwrap();
			assert!(claims.method.is_none() && claims.body_sha256.is_none());
		}
	}

	#[test]
	fn padded_base64url_is_rejected() {
		assert!(b64::decode("AAA").is_ok());
		assert!(b64::decode("AAA=").is_err());
		assert!(b64::decode("AA==").is_err());
		let k = key();
		let h = sign(
			&k,
			"https://api.test/v1/x",
			Purpose::HeadCommit,
			"POST",
			b"",
			100,
		);
		let vk = k.verifying_key();
		assert!(verify_parts(&h[0].1, &h[1].1, &vk).is_some());
		assert!(verify_parts(&h[0].1, &format!("{}==", h[1].1), &vk).is_none());
		let padded = format!("{}{}", h[0].1, "=".repeat((4 - h[0].1.len() % 4) % 4));
		if padded != h[0].1 {
			assert!(verify_parts(&padded, &h[1].1, &vk).is_none());
		}
	}
}
