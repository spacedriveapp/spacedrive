//! Source listing query implementation

use super::output::SourceInfo;
use crate::service::network::protocol::peer_paths::Shown;
use crate::{
	context::CoreContext,
	domain::volume::VolumeType,
	infra::query::{LibraryQuery, QueryError, QueryResult},
	ops::sources::registry,
};
use sea_orm::EntityTrait;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ListSourcesInput {
	/// Filter by data type
	pub data_type: Option<String>,
	/// Also the sources registered clients tracked out of the library's
	/// views.
	#[serde(default)]
	pub include_hidden: bool,
}

/// Query to list all sources in the active library
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ListSourcesQuery {
	pub input: ListSourcesInput,
}

impl ListSourcesQuery {
	pub fn all() -> Self {
		Self {
			input: ListSourcesInput {
				data_type: None,
				include_hidden: false,
			},
		}
	}
}

impl LibraryQuery for ListSourcesQuery {
	type Input = ListSourcesInput;
	type Output = Vec<SourceInfo>;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		// Get the active library from session
		let library_id = session
			.current_library_id
			.ok_or_else(|| QueryError::Internal("No library in session".to_string()))?;
		let library = context
			.libraries()
			.await
			.get_library(library_id)
			.await
			.ok_or_else(|| QueryError::Internal("Library not found".to_string()))?;

		// Get or initialize the source manager
		if library.source_manager().is_none() {
			library
				.init_source_manager()
				.await
				.map_err(|e| QueryError::Internal(format!("Failed to init source manager: {e}")))?;
		}

		let source_manager = library
			.source_manager()
			.ok_or_else(|| QueryError::Internal("Source manager not available".to_string()))?;

		// One table, whatever fills a source. `data_type` is what forks them,
		// matching `_schema.data_type_id` in the source's own store.
		let volumes = crate::infra::db::entities::volume::Entity::find()
			.all(library.db().conn())
			.await
			.map_err(|e| QueryError::Internal(format!("Failed to list volumes: {e}")))?;
		let attached_mounts: std::collections::HashMap<uuid::Uuid, std::path::PathBuf> = volumes
			.iter()
			.filter(|volume| volume.is_online)
			.filter_map(|volume| {
				Some((
					volume.uuid,
					std::path::PathBuf::from(volume.mount_point.as_ref()?),
				))
			})
			.collect();
		// Recorded with the volume, so a drive that is unplugged still says
		// what kind of drive it is.
		let volume_types: std::collections::HashMap<uuid::Uuid, VolumeType> = volumes
			.iter()
			.filter_map(|volume| {
				Some((
					volume.uuid,
					VolumeType::from_string(volume.volume_type.as_deref()?),
				))
			})
			.collect();

		let live_sources: std::collections::HashMap<uuid::Uuid, _> = context
			.volume_index()
			.sources_of(library.id())
			.into_iter()
			.map(|source| (source.id, source))
			.collect();

		let rows = registry::all(library.db().conn())
			.await
			.map_err(|e| QueryError::Internal(format!("Failed to list sources: {e}")))?;

		let shown = Shown::for_caller(&context, session.caller).await;
		let mut sources: Vec<SourceInfo> = Vec::new();
		let hidden = |row: &crate::infra::db::entities::source::Model| {
			crate::ops::indexing::SourceConfig::from_json(&row.config).hidden
		};
		for row in rows.into_iter().filter(|row| {
			self.input
				.data_type
				.as_ref()
				.is_none_or(|filter| &row.data_type == filter)
				&& (self.input.include_hidden || !hidden(row))
		}) {
			let mount = row
				.volume_uuid
				.and_then(|uuid| attached_mounts.get(&uuid).cloned());
			let mut info = SourceInfo::from_row(row, mount.as_deref());
			info.volume_type = info
				.volume_uuid
				.and_then(|uuid| volume_types.get(&uuid).copied());
			// The volume index knows whether the drive is mounted, which
			// the row's flag and the root's existence cannot tell apart
			// from a mount point left behind as an empty directory.
			if let Some(live) = live_sources.get(&info.id) {
				info.attached = live.attached;
				info.volume_state = live.volume_state;
				info.store_path = live
					.directory
					.as_ref()
					.map(|dir| dir.to_string_lossy().into_owned());
				info.offline_copy =
					crate::service::mounts::offline::info(context.volume_index(), info.id).await;
				info.awaiting_permission = context
					.volume_index()
					.awaiting_access_under(&live.root)
					.into_iter()
					.map(|dir| dir.to_string_lossy().into_owned())
					.collect();
			}
			if let Some(shown) = &shown {
				let root = live_sources.get(&info.id).map(|live| live.root.clone());
				match shown.source(&context, info, root).await {
					Some(open) => info = open,
					None => continue,
				}
			}
			sources.push(info);
		}

		// Paired devices' sources, already replicated by the peer-mount
		// plane. They live in memory rather than the library database, so
		// they are appended here instead of joined above.
		if self
			.input
			.data_type
			.as_ref()
			.is_none_or(|filter| filter == "filesystem")
		{
			for share in crate::service::mounts::peer::remote_shares().await {
				sources.push(SourceInfo::from_remote_share(&share));
			}

			// Replicas known from persisted manifests whose arenas did not
			// load stay visible as unavailable: the owner's counts are still
			// true, and vanishing from the list would read as deletion.
			for (device_id, device_label, entry) in
				crate::service::mounts::peer::known_unloaded().await
			{
				sources.push(SourceInfo::from_replica_manifest(
					device_id,
					&device_label,
					&entry,
				));
			}

			// A first copy still in flight has no share and no manifest
			// entry; its row is the transfer.
			for transfer in crate::service::mounts::replication::transfers() {
				if !sources.iter().any(|source| source.id == transfer.source_id) {
					sources.push(SourceInfo::from_transfer(&transfer));
				}
			}
		}

		// Replicas come after the local rows, and only their names are known.
		if shown.is_some() {
			sources.retain(|source| {
				source.device_id.is_none()
					|| !source
						.root
						.as_deref()
						.is_some_and(|root| Shown::hides_elsewhere(root.as_ref()))
			});
		}

		Ok(sources)
	}
}

crate::register_library_query!(ListSourcesQuery, "sources.list");
