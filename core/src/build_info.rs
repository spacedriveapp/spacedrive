//! # Build stamp
//!
//! The commit and build time of the running binary, as `core.status` and the
//! backup manifest report them. The binary sets it once at startup, before the
//! core starts:
//!
//! ```rust,ignore
//! sd_core::build_info::set(sd_core::build_info!());
//! ```
//!
//! The library never reads these values at compile time. They change on every
//! build, so a library that embedded them would never match a compiler cache and
//! sd-core would recompile on every commit, even one that leaves core untouched.
//! A binary whose build script calls `sd_build_stamp::emit()` supplies them
//! instead. An embedder that never sets them, such as a test or an example,
//! reports "unknown".

use std::sync::OnceLock;

/// The values one build stamps into its binary.
#[derive(Debug, Clone, Copy)]
pub struct BuildInfo {
	/// When the binary was built, RFC 3339 in UTC.
	pub built_at: &'static str,
	/// The short commit the binary was built from.
	pub git_sha: &'static str,
}

const UNKNOWN: BuildInfo = BuildInfo {
	built_at: "unknown",
	git_sha: "unknown",
};

static BUILD_INFO: OnceLock<BuildInfo> = OnceLock::new();

/// Records the running binary's stamp. Only the first call takes effect.
pub fn set(info: BuildInfo) {
	let _ = BUILD_INFO.set(info);
}

/// The running binary's stamp, or "unknown" for both values when none was set.
pub fn get() -> &'static BuildInfo {
	BUILD_INFO.get().unwrap_or(&UNKNOWN)
}

/// Builds a [`BuildInfo`] from the calling crate's compile-time environment,
/// which its build script fills with `sd_build_stamp::emit()`.
#[macro_export]
macro_rules! build_info {
	() => {
		$crate::build_info::BuildInfo {
			built_at: env!("BUILD_TIMESTAMP"),
			git_sha: env!("VERGEN_GIT_SHA"),
		}
	};
}
