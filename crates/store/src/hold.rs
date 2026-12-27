//! # Identity holds
//!
//! A record a sweep or a lost event would have deleted, kept aside because
//! another record looks like the same file seen through a newer build. See
//! [`crate::file::HoldPlan`] for when one is made and
//! [`crate::record::IDENTITY_SCHEMA`] for the tables.
//!
//! Nothing here deletes or rekeys a row of `identity_hold`, `identity_alias`
//! or `tag_assertion`. A hold ends in a terminal state, `merged` or
//! `discarded`, and that state alone decides whether a repeated call is a
//! no-op. Coverage is limited to files whose inode the platform reports: a
//! record with no inode can never be held, so this is not universal identity
//! protection.

/// A clause excluding retired uuids from an orphan scan over `column`:
/// records held or discarded, and uuids a merge retired. Empty for a store
/// below schema 9, which has no hold tables.
pub(crate) fn not_retired(schema_version: i64, column: &str) -> String {
	if schema_version < 9 {
		return String::new();
	}
	format!(
		" AND {column} NOT IN (SELECT record_uuid FROM identity_hold WHERE state IN ('held', 'discarded'))\
		 AND {column} NOT IN (SELECT old_uuid FROM identity_alias)"
	)
}
