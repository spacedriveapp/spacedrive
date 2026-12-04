//! Libraries.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Op;

/// Mirrors `sd_core::ops::libraries::list::ListLibrariesInput`. Answers
/// `Vec<LibraryInfo>`.
#[derive(Debug, Clone, Serialize)]
pub struct ListLibrariesInput {
	pub include_stats: bool,
}

impl Op for ListLibrariesInput {
	const METHOD: &'static str = "query:libraries.list";
}

/// Mirrors `sd_core::ops::libraries::list::LibraryInfo`.
#[derive(Debug, Clone, Deserialize)]
pub struct LibraryInfo {
	pub id: Uuid,
	pub name: String,
}
