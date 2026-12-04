//! # sd-build-stamp
//!
//! The short commit and the time of the current build. A binary hands them to
//! the core at startup:
//!
//! ```rust,ignore
//! sd_core::build_info::set(sd_core::build_info::BuildInfo {
//!     built_at: sd_build_stamp::BUILT_AT,
//!     git_sha: sd_build_stamp::GIT_SHA,
//! });
//! ```
//!
//! The stamp lives in its own crate so the git watches that redo it on every
//! commit stay out of other build scripts. sd-core itself must not depend on
//! it: a library that embeds a value that changes on every build never matches
//! a compiler cache. vergen falls back to a placeholder sha when git is
//! unavailable, as in a source tarball.

/// When this crate was built, RFC 3339 in UTC.
pub const BUILT_AT: &str = env!("BUILD_TIMESTAMP");

/// The short commit this crate was built from.
pub const GIT_SHA: &str = env!("VERGEN_GIT_SHA");
