//! # sd-build-stamp
//!
//! A build-script helper. A binary's `build.rs` calls [`emit`], which sets
//! `BUILD_TIMESTAMP` and `VERGEN_GIT_SHA` for that crate, and `main` hands them to
//! the core with `sd_core::build_info::set(sd_core::build_info!())`.
//!
//! The stamp lives in the binary instead of sd-core because both values change
//! on every build. A library that reads them at compile time never matches a
//! compiler cache, so sd-core would recompile on every commit even when core
//! itself is unchanged.
//!
//! ## Example
//! ```rust,no_run
//! // build.rs
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     sd_build_stamp::emit()
//! }
//! ```

use vergen::EmitBuilder;

/// Emits `VERGEN_GIT_SHA` (the short commit) and `BUILD_TIMESTAMP` (RFC 3339, UTC)
/// as compile-time environment for the crate whose build script calls it.
///
/// vergen falls back to a placeholder sha when git is unavailable, as in a source
/// tarball, so the build never fails for want of a repository.
pub fn emit() -> Result<(), Box<dyn std::error::Error>> {
	EmitBuilder::builder().git_sha(true).emit()?;
	println!(
		"cargo:rustc-env=BUILD_TIMESTAMP={}",
		chrono::Utc::now().to_rfc3339()
	);
	Ok(())
}
