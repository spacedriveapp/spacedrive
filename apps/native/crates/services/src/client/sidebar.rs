//! What the sidebar lists.

use async_trait::async_trait;
use uuid::Uuid;

use super::LiveClient;
use crate::wire::{
	Device, Layout, LayoutsListOutput, LayoutsListQueryInput, ListLibraryDevicesInput,
	ListSourcesInput, SidebarLayout, SidebarLayoutQueryInput, SourceInfo, SystemFolder,
	SystemFoldersInput, SystemFoldersOutput, TrackSourceInput, TrackSourceOutput, Volume,
	VolumeFilter, VolumeListOutput, VolumeListQueryInput,
};

#[async_trait]
pub trait SidebarClient: Send + Sync + 'static {
	/// Home, Desktop, Documents and the rest, `paths.system_folders`.
	async fn system_folders(&self, library: Uuid) -> anyhow::Result<Vec<SystemFolder>>;
	/// Every device, paired ones too, `devices.list`.
	async fn devices(&self, library: Uuid) -> anyhow::Result<Vec<Device>>;
	/// Tracked volumes and every user-visible mounted one, `volumes.list`.
	async fn volumes(&self, library: Uuid) -> anyhow::Result<Vec<Volume>>;
	/// Visible sources, `sources.list`.
	async fn sources(&self, library: Uuid) -> anyhow::Result<Vec<SourceInfo>>;
	/// `sources.track`: index a folder and list it under Locations.
	async fn track_source(
		&self,
		library: Uuid,
		input: TrackSourceInput,
	) -> anyhow::Result<TrackSourceOutput>;
	/// The library's sidebar layouts, `layouts.list`.
	async fn layouts(&self, library: Uuid) -> anyhow::Result<Vec<Layout>>;
	/// One layout with its groups and items, `layouts.get_sidebar`.
	async fn sidebar_layout(&self, library: Uuid, layout_id: Uuid)
		-> anyhow::Result<SidebarLayout>;
}

#[async_trait]
impl SidebarClient for LiveClient {
	async fn system_folders(&self, library: Uuid) -> anyhow::Result<Vec<SystemFolder>> {
		let output: SystemFoldersOutput = self.query(&SystemFoldersInput, Some(library)).await?;
		Ok(output.folders)
	}

	async fn devices(&self, library: Uuid) -> anyhow::Result<Vec<Device>> {
		self.query(&ListLibraryDevicesInput::sidebar(), Some(library))
			.await
	}

	async fn volumes(&self, library: Uuid) -> anyhow::Result<Vec<Volume>> {
		let output: VolumeListOutput = self
			.query(
				&VolumeListQueryInput {
					filter: VolumeFilter::All,
				},
				Some(library),
			)
			.await?;
		Ok(output.volumes)
	}

	async fn sources(&self, library: Uuid) -> anyhow::Result<Vec<SourceInfo>> {
		self.query(
			&ListSourcesInput {
				data_type: None,
				include_hidden: false,
			},
			Some(library),
		)
		.await
	}

	async fn track_source(
		&self,
		library: Uuid,
		input: TrackSourceInput,
	) -> anyhow::Result<TrackSourceOutput> {
		self.action(&input, Some(library)).await
	}

	async fn layouts(&self, library: Uuid) -> anyhow::Result<Vec<Layout>> {
		let output: LayoutsListOutput = self.query(&LayoutsListQueryInput, Some(library)).await?;
		Ok(output.layouts)
	}

	async fn sidebar_layout(
		&self,
		library: Uuid,
		layout_id: Uuid,
	) -> anyhow::Result<SidebarLayout> {
		self.query(&SidebarLayoutQueryInput { layout_id }, Some(library))
			.await
	}
}
