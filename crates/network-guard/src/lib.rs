//! Whether Spacedrive may start networking, and which services it may use.
//!
//! In a shipped build it always may, and uses them all. A test process is on
//! the same network as the person running it, so builds with the `enforce`
//! feature start no networking unless the test asks for it, and never publish
//! to or query a public service: a test that asks must bring its own relay.
//!
//! Only dev-dependencies may enable the feature. The binaries of a package
//! built by a test command carry the guard until the next plain build, and so
//! does a build with `--all-features`, which nothing shipped may use.

#[cfg(not(feature = "enforce"))]
mod open {
	/// Whether networking may start.
	#[inline]
	pub fn permits_networking() -> bool {
		true
	}

	/// Whether the public relays, pkarr and DNS discovery may be used.
	#[inline]
	pub fn permits_public_services() -> bool {
		true
	}
}

#[cfg(not(feature = "enforce"))]
pub use open::{permits_networking, permits_public_services};

#[cfg(feature = "enforce")]
pub use guarded::{permits_networking, permits_public_services, ALLOW_ENV};

#[cfg(feature = "enforce")]
mod guarded {
	/// A test that needs networking sets this. It is an environment variable
	/// so that the processes the test spawns inherit it.
	pub const ALLOW_ENV: &str = "SD_TEST_NETWORK";

	/// Whether networking may start.
	pub fn permits_networking() -> bool {
		std::env::var_os(ALLOW_ENV).is_some()
	}

	/// Whether the public relays, pkarr and DNS discovery may be used.
	pub fn permits_public_services() -> bool {
		false
	}
}
