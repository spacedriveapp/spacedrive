//! Randomness for nonces, keys and ids.
//!
//! Every random value the format writes is drawn through [`Entropy`], so the
//! vector generator can swap the OS generator for a seeded one and produce
//! the same bytes on every run and platform.

use rand_core::{CryptoRng, RngCore};

use crate::domain;

pub trait Entropy {
	fn fill(&mut self, dest: &mut [u8]);
}

/// Draws `N` random bytes.
pub fn random<const N: usize>(entropy: &mut dyn Entropy) -> [u8; N] {
	let mut out = [0u8; N];
	entropy.fill(&mut out);
	out
}

/// The operating system's generator, for real writes.
#[derive(Default)]
pub struct OsEntropy;

impl Entropy for OsEntropy {
	fn fill(&mut self, dest: &mut [u8]) {
		rand_core::OsRng.fill_bytes(dest);
	}
}

/// A deterministic stream from a seed label, for tests and vectors only.
///
/// The stream is the BLAKE3 extendable output of the label under the test
/// vector prefix, so anyone can reproduce it without this crate.
pub struct SeededEntropy(blake3::OutputReader);

impl SeededEntropy {
	pub fn new(label: &str) -> Self {
		let mut hasher = blake3::Hasher::new();
		hasher.update(domain::TEST_VECTOR_PREFIX.as_bytes());
		hasher.update(label.as_bytes());
		hasher.update(b" entropy");
		Self(hasher.finalize_xof())
	}
}

impl Entropy for SeededEntropy {
	fn fill(&mut self, dest: &mut [u8]) {
		self.0.fill(dest);
	}
}

/// Adapts an [`Entropy`] to the `rand_core` traits HPKE asks for.
pub(crate) struct Rng<'a>(pub &'a mut dyn Entropy);

impl RngCore for Rng<'_> {
	fn next_u32(&mut self) -> u32 {
		let mut b = [0u8; 4];
		self.0.fill(&mut b);
		u32::from_le_bytes(b)
	}

	fn next_u64(&mut self) -> u64 {
		let mut b = [0u8; 8];
		self.0.fill(&mut b);
		u64::from_le_bytes(b)
	}

	fn fill_bytes(&mut self, dest: &mut [u8]) {
		self.0.fill(dest);
	}

	fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core::Error> {
		self.0.fill(dest);
		Ok(())
	}
}

// Only OS and seeded test streams implement Entropy, and the seeded one is
// confined to tests and vectors by its documentation.
impl CryptoRng for Rng<'_> {}
