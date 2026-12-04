//! Thumbnails and the hot tier's tiles.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Op, SdPath};

/// Edge in physical pixels of the square slot every hot-tier tile is baked
/// into. Mirrors `sd_core::service::thumbs::TILE`.
pub const TILE: u32 = 384;

/// Mirrors `sd_core::ops::thumbs::request::ThumbRequestInput`.
#[derive(Debug, Clone, Serialize)]
pub struct ThumbRequestInput {
	pub paths: Vec<SdPath>,
}

impl Op for ThumbRequestInput {
	const METHOD: &'static str = "action:thumbs.request.input";
}

/// Mirrors `sd_core::ops::thumbs::request::ThumbRequestOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct ThumbRequestOutput {
	pub sources: Vec<ThumbSource>,
	pub tiles: Vec<Option<TileIdentity>>,
}

/// Mirrors `sd_core::ops::thumbs::request::ThumbSource`.
#[derive(Debug, Clone, Deserialize)]
pub struct ThumbSource {
	pub id: Uuid,
	pub cache_path: PathBuf,
}

/// Mirrors `sd_core::service::thumbs::TileIdentity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct TileIdentity {
	pub source_id: Uuid,
	pub uuid: Uuid,
	#[serde(deserialize_with = "u64_string")]
	pub version: u64,
}

/// Mirrors `sd_core::service::thumbs::Thumbnail`, the bake completion.
#[derive(Debug, Clone, Deserialize)]
pub struct Thumbnail {
	pub id: Uuid,
	pub ok: bool,
}

impl Thumbnail {
	/// The resource type bake completions are announced under.
	pub const RESOURCE_TYPE: &'static str = "thumbnail";
}

/// A u64 the daemon sends as a string, since a JSON number loses precision
/// in a browser past 2^53. A bare number is read too. Mirrors
/// `sd_core::infra::wire::u64_string`.
fn u64_string<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
	#[derive(Deserialize)]
	#[serde(untagged)]
	enum Text {
		Text(String),
		Number(u64),
	}

	match Text::deserialize(deserializer)? {
		Text::Text(text) => text.parse().map_err(serde::de::Error::custom),
		Text::Number(value) => Ok(value),
	}
}
