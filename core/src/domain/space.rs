//! # Spaces
//!
//! A space is a folder that people and agents work in, plus its policy. Any
//! folder in a source can be a space, and a workspace space is one Spacedrive
//! created empty, usually for an agent. Creating a space on an existing folder
//! changes nothing on disk. `docs/core/design/spaces.md` has the model.
//!
//! The sidebar's saved arrangements were called spaces before this and are now
//! [`crate::domain::Layout`].

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

/// How a space came to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SpaceKind {
	/// An existing folder.
	Folder,
	/// A folder Spacedrive created empty.
	Workspace,
}

impl SpaceKind {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Folder => "folder",
			Self::Workspace => "workspace",
		}
	}

	/// A kind written by a newer version reads as a folder, which is what
	/// every space is underneath.
	pub fn parse(kind: &str) -> Self {
		match kind {
			"workspace" => Self::Workspace,
			_ => Self::Folder,
		}
	}
}

/// Who asked for a space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum SpaceOrigin {
	/// A person, through the app or the CLI.
	User,
	/// A registered client, for one of its bindings.
	Client { client: Uuid, binding: Uuid },
}

impl SpaceOrigin {
	/// The store's spelling: `user` or `client:<client>:<binding>`.
	pub fn to_store(self) -> String {
		match self {
			Self::User => "user".to_string(),
			Self::Client { client, binding } => format!("client:{client}:{binding}"),
		}
	}

	/// An origin this build cannot read is a person's, which is what every
	/// space was before clients could declare one.
	pub fn parse(origin: &str) -> Self {
		let mut parts = origin.split(':');
		match (parts.next(), parts.next(), parts.next(), parts.next()) {
			(Some("client"), Some(client), Some(binding), None) => {
				match (Uuid::parse_str(client), Uuid::parse_str(binding)) {
					(Ok(client), Ok(binding)) => Self::Client { client, binding },
					_ => Self::User,
				}
			}
			_ => Self::User,
		}
	}
}

/// Whether the library's own views show a space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SpaceVisibility {
	Visible,
	/// Left out of the space list and the sidebar. The owner still sees it
	/// with `include_hidden` and on the Connected apps page.
	Hidden,
}

impl SpaceVisibility {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Visible => "visible",
			Self::Hidden => "hidden",
		}
	}

	/// Anything but `hidden` is visible, so a value from a newer build never
	/// hides a space from its owner.
	pub fn parse(visibility: &str) -> Self {
		match visibility {
			"hidden" => Self::Hidden,
			_ => Self::Visible,
		}
	}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct Space {
	pub id: Uuid,
	pub name: String,
	pub kind: SpaceKind,
	/// The source whose store holds the space.
	pub source_id: Uuid,
	/// The folder, `/`-separated and relative to the source root. Empty is the
	/// whole source.
	pub root: String,
	/// Where the folder is on this device, when the source is located here.
	pub path: Option<PathBuf>,
	/// Whether file contents inside the space are hashed and read.
	pub content_indexing: bool,
	/// Whether every change inside the space keeps its bytes as a version.
	pub versioning: bool,
	/// Patterns an agent may not write inside the space, on top of the
	/// built-in list. `/`-anchored patterns start at the space root; others
	/// match at any depth.
	pub protected: Vec<String>,
	/// How many times authority over the space has passed between nodes. A
	/// write naming another epoch is refused.
	pub authority_epoch: u64,
	/// How many days the space keeps its changes and versions.
	pub retention_days: u32,
	pub origin: SpaceOrigin,
	pub visibility: SpaceVisibility,
	/// Names of the registered clients whose live bindings stand on the
	/// space. Filled by `spaces.list`; empty elsewhere.
	#[serde(default)]
	pub used_by: Vec<String>,
	pub created_at: DateTime<Utc>,
}

impl Space {
	pub fn from_row(row: sd_store::SpaceRow, source_id: Uuid, source_root: Option<&Path>) -> Self {
		let path = source_root.map(|root| {
			if row.root.is_empty() {
				root.to_path_buf()
			} else {
				root.join(&row.root)
			}
		});
		Self {
			id: row.uuid,
			name: row.name,
			kind: SpaceKind::parse(&row.kind),
			source_id,
			root: row.root,
			path,
			content_indexing: row.content_indexing,
			versioning: row.versioning,
			protected: serde_json::from_str(&row.protected).unwrap_or_default(),
			authority_epoch: u64::try_from(row.authority_epoch).unwrap_or_default(),
			retention_days: u32::try_from(row.retention_days).unwrap_or_default(),
			origin: SpaceOrigin::parse(&row.origin),
			visibility: SpaceVisibility::parse(&row.visibility),
			used_by: Vec::new(),
			created_at: DateTime::parse_from_rfc3339(&row.created_at)
				.map(|at| at.with_timezone(&Utc))
				.unwrap_or_default(),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn an_origin_reads_back_as_it_was_written() {
		let client = SpaceOrigin::Client {
			client: Uuid::from_u128(1),
			binding: Uuid::from_u128(2),
		};
		assert_eq!(SpaceOrigin::parse(&client.to_store()), client);
		assert_eq!(SpaceOrigin::parse("user"), SpaceOrigin::User);
		assert_eq!(SpaceOrigin::parse("client:nonsense"), SpaceOrigin::User);
	}

	#[test]
	fn only_hidden_hides() {
		assert_eq!(SpaceVisibility::parse("hidden"), SpaceVisibility::Hidden);
		assert_eq!(SpaceVisibility::parse("visible"), SpaceVisibility::Visible);
		assert_eq!(SpaceVisibility::parse("secret"), SpaceVisibility::Visible);
	}
}
