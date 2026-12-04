//! Where a daemon keeps its data, and how it names a path.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The daemon's data directory when no instance is named: `~/.spacedrive`.
/// Mirrors `sd_core::config::default_data_dir` on desktop, without creating
/// the directory, which only the daemon should do.
pub fn default_data_dir() -> Option<PathBuf> {
	dirs::home_dir().map(|home| home.join(".spacedrive"))
}

/// The data directory a daemon instance owns. Mirrors
/// `sd_core::infra::daemon::addr::instance_data_dir`.
pub fn instance_data_dir(base: PathBuf, instance: Option<&str>) -> PathBuf {
	match instance {
		Some(name) => base.join("instances").join(name),
		None => base,
	}
}

/// A path in the library. Mirrors `sd_core::domain::SdPath`. Only physical
/// paths are taken apart here; the other variants keep their fields as the
/// daemon sent them, so a path read from the daemon goes back to it intact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SdPath {
	Physical {
		device_slug: String,
		path: PathBuf,
	},
	Cloud {
		service: String,
		identifier: String,
		path: String,
	},
	Content {
		content_id: Uuid,
	},
	Sidecar {
		content_id: Uuid,
		kind: serde_json::Value,
		variant: String,
		format: String,
	},
}

impl fmt::Display for SdPath {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Physical { device_slug, path } => {
				write!(f, "local://{}/{}", device_slug, path.display())
			}
			Self::Cloud {
				service,
				identifier,
				path,
			} => write!(f, "{service}://{identifier}/{path}"),
			Self::Content { content_id } => write!(f, "content://{content_id}"),
			Self::Sidecar {
				content_id,
				variant,
				format,
				..
			} => write!(f, "sidecar://{content_id}/{variant}.{format}"),
		}
	}
}
