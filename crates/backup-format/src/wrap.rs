//! Drive keys wrapped to one device with HPKE, and signed by the wrapper.
//!
//! Suite: base mode, DHKEM(X25519, HKDF-SHA256), HKDF-SHA256,
//! ChaCha20-Poly1305. The HPKE `info` binds the blob to one drive,
//! incarnation, epoch and recipient. The wrapper's Ed25519 signature covers
//! the same binding plus the recipient's wrapping key and the blob, so a
//! backend cannot substitute a key it wrapped itself.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hpke::{
	aead::ChaCha20Poly1305, kdf::HkdfSha256, kem::X25519HkdfSha256, Deserializable, Kem, OpModeR,
	OpModeS, Serializable,
};
use x25519_dalek::StaticSecret;
use zeroize::Zeroizing;

use crate::{
	domain,
	entropy::{Entropy, Rng},
	ids::{DeviceId, DriveId, Epoch, Incarnation},
	keys::DriveKey,
	model::WrappedKey,
	FormatError,
};

/// `enc` (32 bytes) then the sealed key (32 bytes plus a 16-byte tag).
pub const WRAPPED_KEY_LEN: usize = 80;

/// What one wrapped key is bound to.
#[derive(Clone, Copy, Debug)]
pub struct WrapBinding<'a> {
	pub drive: &'a DriveId,
	pub incarnation: Incarnation,
	pub epoch: Epoch,
	pub recipient: &'a DeviceId,
}

impl WrapBinding<'_> {
	fn tail(&self) -> Vec<u8> {
		let mut out = Vec::with_capacity(24 + self.recipient.as_str().len());
		out.extend_from_slice(self.drive.as_bytes());
		out.extend_from_slice(&self.incarnation.0.to_be_bytes());
		out.extend_from_slice(&self.epoch.0.to_be_bytes());
		out.extend_from_slice(self.recipient.as_str().as_bytes());
		out
	}

	/// The HPKE `info` string.
	pub fn info(&self) -> Vec<u8> {
		[domain::HPKE_INFO_DRIVE_KEY, &self.tail()].concat()
	}

	/// The message the wrapping device signs.
	pub fn signed_message(&self, recipient_wrapping_key: &[u8; 32], wrapped_key: &[u8]) -> Vec<u8> {
		[
			domain::SIGNED_WRAP,
			&self.tail(),
			recipient_wrapping_key,
			wrapped_key,
		]
		.concat()
	}
}

/// The X25519 public key for a wrapping secret.
pub fn wrapping_public_key(secret: &StaticSecret) -> [u8; 32] {
	x25519_dalek::PublicKey::from(secret).to_bytes()
}

pub fn wrap_drive_key(
	binding: WrapBinding<'_>,
	key: &DriveKey,
	recipient_wrapping_key: &[u8; 32],
	wrapper: &DeviceId,
	wrapper_signing_key: &SigningKey,
	entropy: &mut dyn Entropy,
) -> Result<WrappedKey, FormatError> {
	let pk = <X25519HkdfSha256 as Kem>::PublicKey::from_bytes(recipient_wrapping_key)
		.map_err(|_| FormatError::InvalidKey)?;
	let (enc, ct) = hpke::single_shot_seal::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256, _>(
		&OpModeS::Base,
		&pk,
		&binding.info(),
		key.expose(),
		&[],
		&mut Rng(entropy),
	)
	.map_err(|_| FormatError::InvalidKey)?;
	let mut wrapped_key = enc.to_bytes().to_vec();
	wrapped_key.extend_from_slice(&ct);
	debug_assert_eq!(wrapped_key.len(), WRAPPED_KEY_LEN);
	let signature = wrapper_signing_key
		.sign(&binding.signed_message(recipient_wrapping_key, &wrapped_key))
		.to_bytes()
		.to_vec();
	Ok(WrappedKey {
		device_id: binding.recipient.clone(),
		incarnation: binding.incarnation,
		epoch: binding.epoch,
		wrapped_key,
		wrapped_by_device_id: wrapper.clone(),
		signature,
	})
}

/// Verifies the wrapper's signature, checks the record names what the
/// recipient expects, then unwraps.
///
/// `wrapper_key` must come from the device list of the same incarnation,
/// never from the backend.
pub fn unwrap_drive_key(
	wrapped: &WrappedKey,
	binding: WrapBinding<'_>,
	recipient_secret: &StaticSecret,
	wrapper_key: &VerifyingKey,
) -> Result<DriveKey, FormatError> {
	if &wrapped.device_id != binding.recipient {
		return Err(FormatError::WrapMismatch("recipient"));
	}
	if wrapped.incarnation != binding.incarnation {
		return Err(FormatError::WrapMismatch("incarnation"));
	}
	if wrapped.epoch != binding.epoch {
		return Err(FormatError::WrapMismatch("epoch"));
	}
	if wrapped.wrapped_key.len() != WRAPPED_KEY_LEN {
		return Err(FormatError::Malformed);
	}
	let own_public = wrapping_public_key(recipient_secret);
	let signature: [u8; 64] = wrapped
		.signature
		.as_slice()
		.try_into()
		.map_err(|_| FormatError::BadSignature)?;
	wrapper_key
		.verify_strict(
			&binding.signed_message(&own_public, &wrapped.wrapped_key),
			&Signature::from_bytes(&signature),
		)
		.map_err(|_| FormatError::BadSignature)?;

	let secret_bytes = Zeroizing::new(recipient_secret.to_bytes());
	let sk = <X25519HkdfSha256 as Kem>::PrivateKey::from_bytes(secret_bytes.as_slice())
		.map_err(|_| FormatError::InvalidKey)?;
	let enc = <X25519HkdfSha256 as Kem>::EncappedKey::from_bytes(&wrapped.wrapped_key[..32])
		.map_err(|_| FormatError::Malformed)?;
	let plain = Zeroizing::new(
		hpke::single_shot_open::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256>(
			&OpModeR::Base,
			&sk,
			&enc,
			&binding.info(),
			&wrapped.wrapped_key[32..],
			&[],
		)
		.map_err(|_| FormatError::Decrypt)?,
	);
	let key: [u8; 32] = plain
		.as_slice()
		.try_into()
		.map_err(|_| FormatError::Malformed)?;
	Ok(DriveKey::from_bytes(key))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{entropy::SeededEntropy, keys::test_key};

	struct Fixture {
		drive: DriveId,
		recipient: DeviceId,
		wrapper: DeviceId,
		signer: SigningKey,
		secret: StaticSecret,
	}

	fn fixture() -> Fixture {
		Fixture {
			drive: DriveId::parse("01938a5e-7c3b-7d4e-8f12-3456789abcde").unwrap(),
			recipient: DeviceId::new("phone").unwrap(),
			wrapper: DeviceId::new("laptop").unwrap(),
			signer: SigningKey::from_bytes(test_key("laptop signing").expose()),
			secret: StaticSecret::from(*test_key("phone wrapping").expose()),
		}
	}

	fn binding(f: &Fixture, incarnation: u32, epoch: u32) -> WrapBinding<'_> {
		WrapBinding {
			drive: &f.drive,
			incarnation: Incarnation(incarnation),
			epoch: Epoch(epoch),
			recipient: &f.recipient,
		}
	}

	fn wrap(f: &Fixture, incarnation: u32, epoch: u32) -> WrappedKey {
		wrap_drive_key(
			binding(f, incarnation, epoch),
			&test_key("drive key"),
			&wrapping_public_key(&f.secret),
			&f.wrapper,
			&f.signer,
			&mut SeededEntropy::new("wrap"),
		)
		.unwrap()
	}

	#[test]
	fn round_trip() {
		let f = fixture();
		let w = wrap(&f, 1, 1);
		assert_eq!(w.wrapped_key.len(), WRAPPED_KEY_LEN);
		let key =
			unwrap_drive_key(&w, binding(&f, 1, 1), &f.secret, &f.signer.verifying_key()).unwrap();
		assert_eq!(key, test_key("drive key"));
	}

	#[test]
	fn incarnation_is_bound() {
		let f = fixture();
		let mut w = wrap(&f, 1, 1);
		assert_eq!(
			unwrap_drive_key(&w, binding(&f, 2, 1), &f.secret, &f.signer.verifying_key()),
			Err(FormatError::WrapMismatch("incarnation"))
		);
		w.incarnation = Incarnation(2);
		assert_eq!(
			unwrap_drive_key(&w, binding(&f, 2, 1), &f.secret, &f.signer.verifying_key()),
			Err(FormatError::BadSignature)
		);
	}

	#[test]
	fn signature_from_another_key_fails() {
		let f = fixture();
		let w = wrap(&f, 1, 1);
		let other = SigningKey::from_bytes(test_key("backend").expose());
		assert_eq!(
			unwrap_drive_key(&w, binding(&f, 1, 1), &f.secret, &other.verifying_key()),
			Err(FormatError::BadSignature)
		);
	}
}
