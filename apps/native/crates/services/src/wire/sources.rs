//! Sources.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Op;

/// Mirrors `sd_core::ops::sources::list::ListSourcesInput`. Answers
/// `Vec<SourceInfo>`.
#[derive(Debug, Clone, Serialize)]
pub struct ListSourcesInput {
	pub data_type: Option<String>,
	pub include_hidden: bool,
}

impl Op for ListSourcesInput {
	const METHOD: &'static str = "query:sources.list";
}

/// Mirrors `sd_core::ops::sources::list::SourceInfo`.
#[derive(Debug, Clone, Deserialize)]
pub struct SourceInfo {
	pub id: Uuid,
	pub name: String,
	pub root: Option<String>,
}
