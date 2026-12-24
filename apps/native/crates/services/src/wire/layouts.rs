//! The sidebar: its layouts, and the system folders it lists.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{File, Op, SdPath};

/// The `paths.system_folders` query, whose input is empty. Answers
/// [`SystemFoldersOutput`].
#[derive(Debug, Clone, Copy, Serialize)]
pub struct SystemFoldersInput;

impl Op for SystemFoldersInput {
	const METHOD: &'static str = "query:paths.system_folders";
}

/// Mirrors `sd_core::ops::paths::SystemFoldersOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct SystemFoldersOutput {
	pub folders: Vec<SystemFolder>,
}

/// Mirrors `sd_core::ops::paths::SystemFolder`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemFolder {
	pub name: String,
	/// As the operating system names it, for display.
	pub path: PathBuf,
	/// The volume's spelling on this device, for navigation.
	pub sd_path: SdPath,
}

/// The `layouts.list` query, whose input is empty. Answers
/// [`LayoutsListOutput`].
#[derive(Debug, Clone, Copy, Serialize)]
pub struct LayoutsListQueryInput;

impl Op for LayoutsListQueryInput {
	const METHOD: &'static str = "query:layouts.list";
}

/// Mirrors `sd_core::ops::layouts::list::LayoutsListOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct LayoutsListOutput {
	pub layouts: Vec<Layout>,
}

/// Mirrors `sd_core::ops::layouts::get_sidebar::SidebarLayoutQueryInput`.
/// Answers [`SidebarLayout`].
#[derive(Debug, Clone, Serialize)]
pub struct SidebarLayoutQueryInput {
	pub layout_id: Uuid,
}

impl Op for SidebarLayoutQueryInput {
	const METHOD: &'static str = "query:layouts.get_sidebar";
}

/// Mirrors `sd_core::domain::Layout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
	pub id: Uuid,
	pub name: String,
	pub icon: String,
	pub color: String,
	pub order: i32,
}

/// Mirrors `sd_core::domain::SidebarLayout`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SidebarLayout {
	pub id: Uuid,
	pub layout: Layout,
	pub layout_items: Vec<LayoutItem>,
	pub groups: Vec<LayoutGroupWithItems>,
}

/// Mirrors `sd_core::domain::LayoutGroupWithItems`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutGroupWithItems {
	pub group: LayoutGroup,
	pub items: Vec<LayoutItem>,
}

/// Mirrors `sd_core::domain::LayoutGroup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutGroup {
	pub id: Uuid,
	pub name: String,
	pub group_type: GroupType,
	pub is_collapsed: bool,
	pub order: i32,
}

/// Mirrors `sd_core::domain::GroupType`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroupType {
	QuickAccess,
	Device { device_id: Uuid },
	Devices,
	Volumes,
	Tags,
	Sources,
	Cloud,
	Custom,
}

/// Mirrors `sd_core::domain::LayoutItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutItem {
	pub id: Uuid,
	pub group_id: Option<Uuid>,
	pub item_type: ItemType,
	pub order: i32,
	/// The file a path item points at, filled in by `layouts.get_sidebar`.
	#[serde(default)]
	pub resolved_file: Option<Box<File>>,
}

/// Mirrors `sd_core::domain::ItemType`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemType {
	Overview,
	Recents,
	Favorites,
	FileKinds,
	Volume { volume_id: Uuid },
	Tag { tag_id: Uuid },
	Path { sd_path: SdPath },
	Sources,
	Source { source_id: String },
	Redundancy,
	Collection { slug: String },
	Analyzer,
}
