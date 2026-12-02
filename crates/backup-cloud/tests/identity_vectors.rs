//! Fixed device identity vectors from the Spacedrive Cloud team, the values
//! the Cloud API serves and checks. The client and the mock must both match
//! them byte for byte: registration and peer-node signed bytes and
//! signatures, the device fingerprint, and a request-bound proof with its
//! canonical claim bytes, signature and header values.

use ed25519_dalek::{Signer, SigningKey};
use serde_json::Value;

use sd_backup_cloud::{
	fingerprint::CloudFingerprint,
	mock::{verify_peer_node, verify_register, verify_request_proof, ProofRequest},
	proof::{self, Claims, Purpose, PROOF_CLAIMS_HEADER, PROOF_HEADER, PROOF_SIGNATURE_HEADER},
};
use sd_backup_format::{b64, canonical::canonicalize};

fn vectors() -> Value {
	serde_json::from_str(include_str!("fixtures/device-identity-v1.json")).unwrap()
}

fn hex(s: &str) -> Vec<u8> {
	(0..s.len())
		.step_by(2)
		.map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
		.collect()
}

fn to_hex(b: &[u8]) -> String {
	b.iter().map(|b| format!("{b:02x}")).collect()
}

fn s<'a>(v: &'a Value, path: &[&str]) -> &'a str {
	path.iter().fold(v, |v, k| &v[*k]).as_str().unwrap()
}

struct Identity {
	org: String,
	user: String,
	node: String,
	key: SigningKey,
	signing: [u8; 32],
	wrapping: [u8; 32],
}

fn identity(v: &Value) -> Identity {
	let seed: [u8; 32] = hex(s(v, &["inputs", "signing_seed_hex"]))
		.try_into()
		.unwrap();
	let key = SigningKey::from_bytes(&seed);
	let signing = key.verifying_key().to_bytes();
	assert_eq!(
		to_hex(&signing),
		s(v, &["inputs", "signing_public_key_hex"])
	);
	assert_eq!(
		b64::encode(&signing),
		s(v, &["inputs", "signing_public_key_base64url"])
	);
	let wrapping: [u8; 32] = hex(s(v, &["inputs", "wrapping_public_key_hex"]))
		.try_into()
		.unwrap();
	assert_eq!(
		b64::decode_array::<32>(s(v, &["inputs", "wrapping_public_key_base64url"])).unwrap(),
		wrapping
	);
	Identity {
		org: s(v, &["inputs", "org_id"]).into(),
		user: s(v, &["inputs", "user_id"]).into(),
		node: s(v, &["inputs", "peer_node_id"]).into(),
		key,
		signing,
		wrapping,
	}
}

#[test]
fn registration_bytes_and_signature_match() {
	let v = vectors();
	let id = identity(&v);
	let msg = proof::register_message(&id.org, &id.user, &id.wrapping).unwrap();
	assert_eq!(
		to_hex(&msg),
		s(&v, &["register_signature", "signed_bytes_hex"])
	);
	let sig = id.key.sign(&msg).to_bytes();
	assert!(verify_register(
		&id.org,
		&id.user,
		&id.wrapping,
		&id.signing,
		&sig
	));
	assert!(!verify_register(
		&id.org,
		&id.org,
		&id.wrapping,
		&id.signing,
		&sig
	));
}

#[test]
fn peer_node_bytes_and_signature_match() {
	let v = vectors();
	let id = identity(&v);
	let msg = proof::peer_node_message(&id.org, &id.signing, &id.node).unwrap();
	assert_eq!(
		to_hex(&msg),
		s(&v, &["peer_node_signature", "signed_bytes_hex"])
	);
	let sig = id.key.sign(&msg).to_bytes();
	assert!(verify_peer_node(&id.org, &id.signing, &id.node, &sig));
	assert!(!verify_peer_node(&id.org, &id.signing, "node_other", &sig));
}

#[test]
fn fingerprint_matches() {
	let v = vectors();
	let id = identity(&v);
	assert_eq!(
		CloudFingerprint::of(&id.signing, &id.wrapping).to_string(),
		s(&v, &["fingerprint", "value"])
	);
}

#[test]
fn request_bound_proof_matches() {
	let v = vectors();
	let id = identity(&v);
	let p = &v["request_bound_proof"];
	let req = &p["example_request"];
	let body = s(req, &["body"]).as_bytes();
	let obj = &p["object"];
	assert_eq!(proof::body_hash(body), s(obj, &["body_sha256"]));

	let claims: Claims = serde_json::from_value(obj.clone()).unwrap();
	assert_eq!(claims.purpose, Purpose::RegisterKeys);
	let jcs = canonicalize(&claims).unwrap().into_bytes();
	assert_eq!(to_hex(&jcs), s(p, &["jcs_hex"]));

	let headers = proof::sign_claims(&id.key, &claims);
	let sig_hex = s(p, &["signature_hex"]);
	let sig_b64 = s(p, &["signature_base64url"]);
	assert_eq!(to_hex(&b64::decode(sig_b64).unwrap()), sig_hex);
	assert_eq!(
		headers,
		vec![
			(PROOF_CLAIMS_HEADER, b64::encode(&jcs)),
			(PROOF_SIGNATURE_HEADER, sig_b64.to_string()),
		]
	);
	assert!(headers.iter().all(|(_, h)| !h.contains('=')));

	let aud = s(obj, &["aud"]);
	let path = s(req, &["path"]);
	let origin = aud.strip_suffix(path).unwrap();
	let check = |headers: Vec<(&'static str, String)>, purpose| {
		let lookup = move |n: &str| {
			headers
				.iter()
				.find(|(k, _)| *k == n)
				.map(|(_, v)| v.clone())
		};
		verify_request_proof(
			&ProofRequest {
				origin,
				method: s(req, &["method"]),
				path,
				body,
				now: claims.iat,
			},
			&lookup,
			&id.signing,
			purpose,
		)
	};
	assert_eq!(
		check(headers.clone(), Purpose::RegisterKeys),
		Some(claims.clone())
	);
	assert!(check(headers.clone(), Purpose::Rebind).is_none());
	let padded = vec![
		headers[0].clone(),
		(PROOF_SIGNATURE_HEADER, format!("{sig_b64}==")),
	];
	assert!(check(padded, Purpose::RegisterKeys).is_none());
	let single = vec![(PROOF_HEADER, format!("{}.{}", headers[0].1, headers[1].1))];
	assert!(check(single, Purpose::RegisterKeys).is_none());
}

#[test]
fn a_rebind_proof_uses_the_same_claims_and_headers() {
	let v = vectors();
	let id = identity(&v);
	let obj = &v["request_bound_proof"]["object"];
	let mut claims: Claims = serde_json::from_value(obj.clone()).unwrap();
	claims.purpose = Purpose::Rebind;
	let jcs = canonicalize(&claims).unwrap().into_bytes();
	let want = s(obj, &["purpose"]);
	assert_eq!(
		String::from_utf8(jcs).unwrap(),
		String::from_utf8(hex(s(&v, &["request_bound_proof", "jcs_hex"])))
			.unwrap()
			.replace(&format!("\"{want}\""), "\"rebind\"")
	);
	let headers = proof::sign_claims(&id.key, &claims);
	assert_eq!(
		headers.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
		[PROOF_CLAIMS_HEADER, PROOF_SIGNATURE_HEADER]
	);
}
