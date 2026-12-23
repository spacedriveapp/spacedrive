//! Tags.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Op;

/// Mirrors `sd_core::domain::Tag`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
	pub id: Uuid,
	pub name: String,
	pub color: Option<String>,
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
#[derive(Debug, Clone, Deserialize)]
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

/// Mirrors `sd_core::ops::tags::SetFavoriteInput`.
#[derive(Debug, Clone, Serialize)]
pub struct SetFavoriteInput {
	pub entry_ids: Vec<Uuid>,
	pub favorite: bool,
}

impl Op for SetFavoriteInput {
	const METHOD: &'static str = "action:tags.favorite.set.input";
}

/// Mirrors `sd_core::ops::tags::SetFavoriteOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct SetFavoriteOutput {
	pub favorite: bool,
	pub entries_updated: u32,
	pub entries_pending: u32,
	pub warnings: Vec<String>,
}

/// Mirrors `sd_core::ops::tags::FavoriteStateInput`.
#[derive(Debug, Clone, Serialize)]
pub struct FavoriteStateInput {
	pub entry_ids: Vec<Uuid>,
}

impl Op for FavoriteStateInput {
	const METHOD: &'static str = "query:tags.favorite.state";
}

/// Mirrors `sd_core::ops::tags::FavoriteState`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FavoriteState {
	pub entry_id: Uuid,
	pub found: bool,
	pub favorite: bool,
}

/// Mirrors `sd_core::ops::tags::FavoriteStateOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct FavoriteStateOutput {
	pub entries: Vec<FavoriteState>,
}
