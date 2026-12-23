//! Tags.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Op;

/// Mirrors `sd_core::domain::Tag`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
	pub id: Uuid,
	/// The full ancestor chain, `Work/Clients/Acme`.
	#[serde(default)]
	pub path: String,
	/// The leaf segment, for display.
	pub name: String,
	pub color: Option<String>,
	#[serde(default)]
	pub icon: Option<String>,
}

/// Mirrors `sd_core::ops::tags::SearchTagsInput`.
#[derive(Debug, Clone, Serialize)]
pub struct SearchTagsInput {
	pub query: String,
	pub limit: Option<u32>,
}

impl Op for SearchTagsInput {
	const METHOD: &'static str = "query:tags.search";
}

/// Mirrors `sd_core::ops::tags::SearchTagsOutput`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchTagsOutput {
	pub tags: Vec<Tag>,
}

/// Mirrors `sd_core::ops::tags::TagTargets`, for the one form this app
/// sends: files by the uuid the volume index gave them.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "ids")]
pub enum TagTargets {
	File(Vec<Uuid>),
}

/// Mirrors `sd_core::ops::tags::ApplyTagsInput`.
#[derive(Debug, Clone, Serialize)]
pub struct ApplyTagsInput {
	pub targets: TagTargets,
	pub tag_ids: Vec<Uuid>,
}

impl Op for ApplyTagsInput {
	const METHOD: &'static str = "action:tags.apply.input";
}

/// Mirrors `sd_core::ops::tags::UnapplyTagsInput`.
#[derive(Debug, Clone, Serialize)]
pub struct UnapplyTagsInput {
	pub targets: TagTargets,
	pub tag_ids: Vec<Uuid>,
}

impl Op for UnapplyTagsInput {
	const METHOD: &'static str = "action:tags.unapply.input";
}

/// Mirrors `sd_core::ops::tags::ApplyTagsOutput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyTagsOutput {
	pub targets_tagged: u32,
	pub targets_pending: u32,
	pub warnings: Vec<String>,
}

/// Mirrors `sd_core::ops::tags::UnapplyTagsOutput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnapplyTagsOutput {
	pub targets_untagged: u32,
	pub targets_pending: u32,
	pub warnings: Vec<String>,
}

/// Mirrors `sd_core::ops::tags::CreateTagInput`. Answers
/// [`CreateTagOutput`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTagInput {
	/// The full path, `Work/Clients/Acme`; one segment is a root tag.
	pub path: String,
	pub color: Option<String>,
	pub icon: Option<String>,
}

impl Op for CreateTagInput {
	const METHOD: &'static str = "action:tags.create.input";
}

/// Mirrors `sd_core::ops::tags::CreateTagOutput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTagOutput {
	pub tag: Tag,
	/// False when a tag at that path already existed.
	pub created: bool,
}
