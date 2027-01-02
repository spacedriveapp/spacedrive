//! Core status query (modular)

use super::output::*;
use crate::service::network::protocol::peer_paths::Shown;
use crate::{
	context::CoreContext,
	infra::query::{CoreQuery, QueryError, QueryResult},
	service::Service,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use specta::Type;

use std::{path::PathBuf, sync::Arc};

use crate::ops::libraries::list::output::LibraryInfo;
use crate::ops::network::status::output::NetworkStatus;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CoreStatusQuery;

impl CoreQuery for CoreStatusQuery {
	type Input = ();
	type Output = CoreStatus;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self)
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		// Get basic library information
		let library_manager = context.libraries().await;
		let libs = library_manager.list().await;

		let active_library = context
			.libraries()
			.await
			.list()
			.await
			.into_iter()
			.find(|lib| match session.current_library_id {
				Some(id) => lib.id() == id,
				None => false,
			});

		// Get device information
		let device_config = context
			.device_manager
			.config()
			.map_err(|e| QueryError::Internal(e.to_string()))?;
		let device_info = DeviceInfo {
			id: device_config.id,
			name: device_config.name,
			slug: device_config.slug,
			os: device_config.os,
			hardware_model: device_config.hardware_model,
			created_at: device_config.created_at,
		};

		// Collect detailed library information
		let shown = Shown::for_caller(&context, session.caller).await;
		let mut libraries = Vec::new();
		for lib in &libs {
			// Get library path (not async)
			let library_path = lib.path().to_path_buf();

			// Get library statistics from config
			let config = lib.config().await;
			let mut statistics = config.statistics;
			if let Some(shown) = &shown {
				shown.statistics(&context, lib.id(), &mut statistics).await;
			}
			let stats = Some(statistics);

			libraries.push(LibraryInfo {
				id: lib.id(),
				name: lib.name().await,
				path: library_path,
				stats,
			});
		}

		// Get service status from the services in context
		// Note: We need to access the services through the Core instance
		// For now, we'll provide basic status information
		let services = ServiceStatus {
			location_watcher: ServiceState {
				running: true, // TODO: Get actual status from service
				details: Some("Monitoring file system changes".to_string()),
			},
			networking: ServiceState {
				running: context.get_networking().await.is_some(),
				details: if context.get_networking().await.is_some() {
					Some("P2P networking enabled".to_string())
				} else {
					Some("P2P networking disabled".to_string())
				},
			},
			volume_monitor: ServiceState {
				running: true, // TODO: Get actual status
				details: Some("Monitoring volume changes".to_string()),
			},
			file_sharing: ServiceState {
				running: true, // TODO: Get actual status
				details: Some("File sharing service active".to_string()),
			},
		};

		// Paired and connected counts come from the network trust registry,
		// the same source `network.status` reads, so the two commands agree.
		let network_status = if let Some(networking) = context.get_networking().await {
			let relay_url = networking.get_relay_url().await;
			let addresses = match networking.get_node_addr() {
				Ok(Some(addr)) => addr.ip_addrs().map(|a| a.to_string()).collect(),
				_ => Vec::new(),
			};
			let paired_devices = networking
				.device_registry()
				.read()
				.await
				.get_paired_devices()
				.len();
			let connected_devices = networking.get_connected_devices().await.len();
			NetworkStatus {
				running: true,
				node_id: Some(networking.node_id().to_string()),
				addresses,
				paired_devices,
				connected_devices,
				version: env!("CARGO_PKG_VERSION").to_string(),
				relay_url,
			}
		} else {
			NetworkStatus {
				running: false,
				node_id: None,
				addresses: Vec::new(),
				paired_devices: 0,
				connected_devices: 0,
				version: env!("CARGO_PKG_VERSION").to_string(),
				relay_url: None,
			}
		};

		// Get current library name from the active library
		let current_library = if let Some(active_lib) = &active_library {
			Some(active_lib.name().await)
		} else {
			None
		};

		// System information
		let system = SystemInfo {
			uptime: None, // TODO: Calculate uptime from service start time
			data_directory: context.data_dir.display().to_string(),
			instance_name: std::env::var("SPACEDRIVE_INSTANCE").ok(),
			current_library,
		};

		Ok(CoreStatus {
			version: env!("CARGO_PKG_VERSION").to_string(),
			built_at: crate::build_info::get().built_at.to_string(),
			library_count: libs.len(),
			device_info,
			libraries,
			services,
			network: network_status,
			system,
			replication: crate::service::mounts::replication::status(),
		})
	}
}

crate::register_core_query!(CoreStatusQuery, "core.status", unit_input);
