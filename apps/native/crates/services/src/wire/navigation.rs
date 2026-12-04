//! Navigation focus: which folder a window group shows.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{FileSearchInput, Op, SdPath};

/// The focus group a window joins when it names none. Mirrors
/// `sd_core::ops::navigation::focus::DEFAULT_GROUP`.
pub const DEFAULT_GROUP: &str = "default";

/// Mirrors `sd_core::ops::navigation::get::NavigationFocusInput`.
#[derive(Debug, Clone, Serialize)]
pub struct NavigationFocusInput {
	pub group: Option<String>,
}

impl Op for NavigationFocusInput {
	const METHOD: &'static str = "query:navigation.focus";
}

/// Mirrors `sd_core::ops::navigation::get::NavigationFocusOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct NavigationFocusOutput {
	pub focus: NavigationFocus,
}

/// Mirrors `sd_core::ops::navigation::set::SetNavigationFocusInput`. The
/// preview publishes a scene's folder this way, as an explorer window would.
#[derive(Debug, Clone, Serialize)]
pub struct SetNavigationFocusInput {
	pub group: Option<String>,
	pub path: Option<SdPath>,
	pub search: Option<FileSearchInput>,
	pub library_id: Option<Uuid>,
	pub origin: Option<String>,
}

impl Op for SetNavigationFocusInput {
	const METHOD: &'static str = "action:navigation.set_focus.input";
}

/// Mirrors `sd_core::ops::navigation::NavigationFocus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavigationFocus {
	pub group: String,
	pub path: Option<SdPath>,
	pub search: Option<FileSearchInput>,
	pub library_id: Option<Uuid>,
}

impl NavigationFocus {
	/// The resource type focus rows are announced under.
	pub const RESOURCE_TYPE: &'static str = "navigation_focus";
}
