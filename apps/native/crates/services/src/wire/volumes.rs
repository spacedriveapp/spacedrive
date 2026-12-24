//! Volumes.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Op;

/// Mirrors `sd_core::ops::volumes::list::VolumeListQueryInput`. Answers
/// [`VolumeListOutput`].
#[derive(Debug, Clone, Serialize)]
pub struct VolumeListQueryInput {
	pub filter: VolumeFilter,
}

impl Op for VolumeListQueryInput {
	const METHOD: &'static str = "query:volumes.list";
}

/// Mirrors `sd_core::ops::volumes::list::VolumeFilter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VolumeFilter {
	TrackedOnly,
	UntrackedOnly,
	All,
}

/// Mirrors `sd_core::ops::volumes::list::VolumeListOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct VolumeListOutput {
	pub volumes: Vec<Volume>,
}

/// Mirrors `sd_core::domain::volume::Volume`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Volume {
	pub id: Uuid,
	pub device_id: Uuid,
	pub name: String,
	pub is_tracked: bool,
	pub mount_point: PathBuf,
	#[serde(default = "VolumeType::unknown")]
	pub volume_type: VolumeType,
	pub mount_type: MountType,
	#[serde(default = "DiskType::unknown")]
	pub disk_type: DiskType,
	pub total_capacity: u64,
	pub available_space: u64,
	pub is_read_only: bool,
	#[serde(alias = "is_online")]
	pub is_mounted: bool,
	#[serde(default)]
	pub locked: bool,
}

impl Volume {
	/// The resource type volume rows are announced under.
	pub const RESOURCE_TYPE: &'static str = "volume";
}

/// Mirrors `sd_core::domain::volume::VolumeType`. The daemon leaves an
/// unknown type out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VolumeType {
	Primary,
	UserData,
	External,
	Secondary,
	System,
	Network,
	Cloud,
	Virtual,
	Unknown,
}

impl VolumeType {
	fn unknown() -> Self {
		VolumeType::Unknown
	}
}

/// Mirrors `sd_core::domain::volume::MountType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MountType {
	System,
	External,
	Network,
	User,
}

/// Mirrors `sd_core::domain::volume::DiskType`. The daemon leaves an
/// unknown type out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::upper_case_acronyms)]
pub enum DiskType {
	SSD,
	HDD,
	Network,
	Virtual,
	Unknown,
}

impl DiskType {
	fn unknown() -> Self {
		DiskType::Unknown
	}
}
