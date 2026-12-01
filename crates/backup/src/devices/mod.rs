//! # Device list
//!
//! The signed chain that says which devices may sign roots for a drive.
//! [`chain`] holds the reader rules over objects a caller already fetched.
//! [`policy`] decides who may sign a version.

pub mod chain;
pub mod policy;

#[cfg(any(test, feature = "test-support"))]
pub mod testing;
