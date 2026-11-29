//! Session context and authentication types
//!
//! This module defines the rich session context that gets passed to all operations,
//! replacing the simple library_id parameter with comprehensive session information.

use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use uuid::Uuid;

/// Rich session context passed to all operations
/// This replaces the simple library_id parameter with comprehensive session info
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SessionContext {
	/// Authentication information for this session
	pub auth: AuthenticationInfo,

	/// Currently selected library (if any)
	pub current_library_id: Option<Uuid>,

	/// User preferences and permissions for this session
	pub permissions: PermissionSet,

	/// Request metadata for audit trails and tracking
	pub request_metadata: RequestMetadata,

	/// Device context for this session
	pub device_context: DeviceContext,

	/// Who sent the request: a process on this device or a paired device.
	#[serde(default)]
	pub caller: Caller,

	/// The registered client the connection presented a credential for.
	/// None for the app and the CLI acting as the user, and for peers.
	#[serde(default)]
	pub client: Option<crate::ops::clients::ClientIdentity>,
}

/// Where a request came from.
///
/// Every connection to the daemon socket has proved it runs as this
/// device's user, so it is `Local`. A request served over remote ops comes
/// from a paired device and carries that device's id, which the peer policy
/// and the grant audit read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Caller {
	#[default]
	Local,
	Peer(Uuid),
}

impl Caller {
	/// The paired device behind a request, if it came over remote ops.
	pub fn peer(self) -> Option<Uuid> {
		match self {
			Self::Local => None,
			Self::Peer(device_id) => Some(device_id),
		}
	}

	/// Run `future` with `self` as the caller [`Caller::current`] reports.
	///
	/// Library actions are handed no session, so code they reach, such as
	/// the grant audit, reads the caller from the task instead.
	pub async fn scope<F: std::future::Future>(self, future: F) -> F::Output {
		CURRENT_CALLER.scope(self, future).await
	}

	/// The caller of the request this task is serving. Outside any request,
	/// such as a job or a service, it is `Local`.
	pub fn current() -> Self {
		CURRENT_CALLER
			.try_with(|caller| *caller)
			.unwrap_or_default()
	}
}

tokio::task_local! {
	static CURRENT_CALLER: Caller;
}

/// Authentication information for the current session
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct AuthenticationInfo {
	/// User ID if user is authenticated (future feature)
	pub user_id: Option<Uuid>,

	/// Device making the request
	pub device_id: Uuid,

	/// Current authentication level
	pub authentication_level: AuthLevel,

	/// When this session was created
	pub session_created_at: chrono::DateTime<chrono::Utc>,

	/// Session expiry (for future user sessions)
	pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Authentication levels in order of privilege
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Type)]
pub enum AuthLevel {
	/// No authentication - limited access
	None,

	/// Device-level authentication - normal operations
	Device,

	/// User-level authentication - personal operations (future)
	User(Uuid),

	/// Admin-level authentication - system operations (future)
	Admin(Uuid),
}

// PermissionSet is defined in permissions.rs to avoid duplication
pub use super::permissions::PermissionSet;

// LibraryPermissions is also defined in permissions.rs
pub use super::permissions::LibraryPermissions;

/// Request metadata for audit trails and tracking
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RequestMetadata {
	/// Unique ID for this request
	pub request_id: Uuid,

	/// When the request was made
	pub timestamp: chrono::DateTime<chrono::Utc>,

	/// Source of the request (CLI, Swift, etc.)
	pub source: RequestSource,

	/// IP address if applicable (for network requests)
	pub client_ip: Option<String>,

	/// User agent if applicable
	pub user_agent: Option<String>,
}

/// Source of an API request
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub enum RequestSource {
	/// CLI application
	Cli,

	/// Swift desktop application
	Swift,

	/// Internal system operation
	Internal,

	/// Unknown/other source
	Other(String),
}

/// Device context for the session
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DeviceContext {
	/// Device identifier
	pub device_id: Uuid,

	/// Device name
	pub device_name: String,

	/// Operating system
	pub os: String,

	/// Hardware model
	pub hardware_model: String,

	/// Device capabilities
	pub capabilities: DeviceCapabilities,
}

/// Device capabilities that affect operation availability
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DeviceCapabilities {
	/// Can execute long-running jobs
	pub supports_background_jobs: bool,

	/// Can access network features
	pub supports_networking: bool,

	/// Can access file system operations
	pub supports_file_operations: bool,

	/// Available storage space
	pub available_storage: Option<u64>,
}

impl SessionContext {
	/// Create a basic device session (current default)
	pub fn device_session(device_id: Uuid, device_name: String) -> Self {
		Self {
			auth: AuthenticationInfo {
				user_id: None,
				device_id,
				authentication_level: AuthLevel::Device,
				session_created_at: chrono::Utc::now(),
				expires_at: None,
			},
			current_library_id: None,
			permissions: PermissionSet::device_default(),
			request_metadata: RequestMetadata {
				request_id: Uuid::new_v4(),
				timestamp: chrono::Utc::now(),
				source: RequestSource::Internal,
				client_ip: None,
				user_agent: None,
			},
			device_context: DeviceContext {
				device_id,
				device_name,
				os: std::env::consts::OS.to_string(),
				hardware_model: "Unknown".to_string(),
				capabilities: DeviceCapabilities {
					supports_background_jobs: true,
					supports_networking: true,
					supports_file_operations: true,
					available_storage: None,
				},
			},
			caller: Caller::Local,
			client: None,
		}
	}

	/// A session for a request from `caller`. A paired device's request is
	/// attributed to that device, not to this one.
	pub fn for_caller(local_device_id: Uuid, caller: Caller) -> Self {
		match caller {
			Caller::Local => Self::device_session(local_device_id, "Core Device".to_string()),
			Caller::Peer(device_id) => Self {
				caller,
				..Self::device_session(device_id, "Paired Device".to_string())
			},
		}
	}

	/// Mark this session as acting for a registered client.
	pub fn with_client(mut self, client: Option<crate::ops::clients::ClientIdentity>) -> Self {
		self.client = client;
		self
	}

	/// Set the current library for this session
	pub fn with_library(mut self, library_id: Uuid) -> Self {
		self.current_library_id = Some(library_id);
		self
	}

	/// Check if session has the required authentication level
	pub fn has_auth_level(&self, required: AuthLevel) -> bool {
		self.auth.authentication_level >= required
	}
}

// PermissionSet impl methods are in permissions.rs
