//! # Bindings
//!
//! `core::ops::bindings` lets a registered client, such as an agent harness,
//! declare the folders it works in as one binding, then inspect, watch and
//! release it. A binding is the unit a client holds authority through, and
//! the client's idempotency key names it, so a harness can declare the same
//! key again after a crash and get the same binding back.
//!
//! Each entry of a binding names a folder and its policy, and is backed by a
//! space. A folder inside an existing space reuses that space and changes
//! none of its settings. Any other folder gets a new space kept out of the
//! library's own views, in a hidden source when no source covers it yet.
//! Hidden is never secret: the owner lists every hidden space with
//! `include_hidden` and sees every binding on the Connected apps page.
//!
//! A `read_write` entry is a write claim on its path. Only one binding may
//! hold a claim on a path, its ancestors or its descendants, and claims are
//! checked and taken under one lock. Consent comes first: every entry must
//! sit under a root the owner approved for the client
//! ([`crate::ops::clients::gate::check`]).
//!
//! Changes inside an entry reach the binding through the space event log and
//! are renumbered per binding, so one cursor covers every entry.
//! `docs/core/design/agent-bindings.md` has the model.
//!
//! ## Example
//! ```rust,no_run
//! use sd_core::ops::bindings::{BindingDeclareInput, EntrySpec};
//! use sd_core::ops::clients::RootMode;
//!
//! let input = BindingDeclareInput {
//! 	client: None,
//! 	key: "task-42".to_string(),
//! 	actor: Some("agent:planner".to_string()),
//! 	entries: vec![EntrySpec::new("/work/repo", RootMode::ReadWrite)],
//! 	unknown: Default::default(),
//! };
//! # let _ = input;
//! ```

pub mod claims;
pub mod declare;
pub mod events;
pub mod list;
pub mod paths;
pub mod protocol;
pub mod release;
pub mod reuse;
pub mod snapshot;
pub mod status;
pub mod store;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use specta::Type;
use uuid::Uuid;

pub use declare::{BindingDeclareAction, BindingDeclareInput, BindingDeclareOutput};
pub use events::{BindingEventsInput, BindingEventsOutput, BindingEventsQuery};
pub use list::{
	BindingListAllInput, BindingListAllQuery, BindingListInput, BindingListOutput, BindingListQuery,
};
pub use release::{BindingReleaseAction, BindingReleaseInput, BindingReleaseOutput};
pub use status::{BindingStatusInput, BindingStatusOutput, BindingStatusQuery};

use crate::ops::clients::{ClientIdentity, ConsentError, RootMode};

/// The prefix of every binding handle.
pub const HANDLE_PREFIX: &str = "bnd_";
/// The prefix of every entry id.
pub const ENTRY_PREFIX: &str = "ent_";
/// Longest idempotency key.
pub const MAX_KEY_LEN: usize = 128;
/// Longest entry `ref`.
pub const MAX_REF_LEN: usize = 64;
/// Longest actor label.
pub const MAX_ACTOR_LEN: usize = 256;
/// Most entries one binding may hold.
pub const MAX_ENTRIES: usize = 64;
/// Most live bindings one client may hold.
pub const MAX_BINDINGS: usize = 64;
/// Most events a binding keeps; older ones are pruned first.
pub const MAX_EVENTS: i64 = 10_000;
/// Longest a binding keeps an event. A space with a shorter retention
/// shortens it, so a binding never holds a path longer than its space does.
pub const EVENT_RETENTION_DAYS: i64 = 30;
/// Longest an events call waits for the first event.
pub const MAX_WAIT_MS: u64 = 60_000;
/// Events per page when the caller does not say.
pub const DEFAULT_EVENT_LIMIT: u32 = 100;
/// Largest events page.
pub const MAX_EVENT_LIMIT: u32 = 1_000;

/// The state of an entry that stands.
pub(crate) const ACTIVE: &str = "active";
/// The state of an entry a later declare dropped or a release ended.
pub(crate) const REMOVED: &str = "removed";

/// Where a binding's files are backed up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Backup {
	/// Watched and versioned on this device only.
	#[default]
	Local,
	/// Spacedrive Cloud. Refused until Cloud backup exists.
	Cloud,
}

impl Backup {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Local => "local",
			Self::Cloud => "cloud",
		}
	}

	pub fn parse(value: &str) -> Self {
		match value {
			"cloud" => Self::Cloud,
			_ => Self::Local,
		}
	}
}

/// Whether Spacedrive reads git state inside an entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum GitPolicy {
	#[default]
	Auto,
	Off,
}

impl GitPolicy {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Auto => "auto",
			Self::Off => "off",
		}
	}

	pub fn parse(value: &str) -> Self {
		match value {
			"off" => Self::Off,
			_ => Self::Auto,
		}
	}
}

/// One folder a declare asks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct EntrySpec {
	/// A stable name for the entry inside its binding. An entry keeps its
	/// id across declares by this name, or by its path when it has none, so
	/// a worktree that moves keeps its entry by sending the same name.
	#[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
	pub entry_ref: Option<String>,
	/// An absolute path to an existing folder.
	pub path: PathBuf,
	pub mode: RootMode,
	#[serde(default)]
	pub backup: Backup,
	/// Hand the binding to another device. Needs Cloud backup, so it is
	/// refused until that exists.
	#[serde(default)]
	pub handoff: bool,
	#[serde(default)]
	pub git: GitPolicy,
	/// Globs for files the entry does not keep. Stored and echoed; capture
	/// and mounts apply them.
	#[serde(default)]
	pub scratch: Vec<String>,
	/// Globs for files that travel with the entry even when ignored. Stored
	/// and echoed; capture and mounts apply them.
	#[serde(default)]
	pub carry: Vec<String>,
	/// Fields this daemon does not know. Ignored, and named back in
	/// `ignored_fields`, so a newer client still gets an answer.
	#[serde(flatten, default)]
	#[specta(skip)]
	pub unknown: serde_json::Map<String, Value>,
}

impl EntrySpec {
	/// An entry with every policy at its default.
	pub fn new(path: impl Into<PathBuf>, mode: RootMode) -> Self {
		Self {
			entry_ref: None,
			path: path.into(),
			mode,
			backup: Backup::Local,
			handoff: false,
			git: GitPolicy::Auto,
			scratch: Vec::new(),
			carry: Vec::new(),
			unknown: serde_json::Map::new(),
		}
	}
}

/// Whether an entry's folder can be used right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BindingEntryState {
	Active,
	/// Its source is known but not attached on this device.
	Pending,
	/// The folder is gone.
	Unavailable,
}

/// One entry of a binding as a client sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct EntryInfo {
	/// `ent_` and a uuid.
	pub id: String,
	#[serde(rename = "ref")]
	pub entry_ref: Option<String>,
	/// The canonical path the entry was declared at.
	pub path: String,
	pub state: BindingEntryState,
	pub mode: RootMode,
	pub backup: Backup,
	pub handoff: bool,
	pub git: GitPolicy,
	pub scratch: Vec<String>,
	pub carry: Vec<String>,
	/// The space behind the entry, for diagnostics.
	pub space_id: Uuid,
	/// Whether the entry sits in a space that existed before it.
	pub reused_space: bool,
}

/// Whether a binding still holds its entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BindingState {
	Active,
	Released,
}

impl BindingState {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Active => "active",
			Self::Released => "released",
		}
	}

	pub fn parse(value: &str) -> Self {
		match value {
			"released" => Self::Released,
			_ => Self::Active,
		}
	}
}

/// The handle of the binding `id`.
pub fn handle(id: Uuid) -> String {
	format!("{HANDLE_PREFIX}{}", id.simple())
}

/// The binding a handle names, or None when it is not one.
pub fn parse_handle(handle: &str) -> Option<Uuid> {
	Uuid::try_parse(handle.strip_prefix(HANDLE_PREFIX)?).ok()
}

/// The id a client sees for the entry `id`.
pub fn entry_id(id: Uuid) -> String {
	format!("{ENTRY_PREFIX}{}", id.simple())
}

/// Why a binding op was refused.
///
/// Each refusal reads `<code>: <message>`, and one that carries data ends
/// with ` data=` and a JSON object, so a client matches on the code and
/// reads the data without parsing prose. A message never holds a host path
/// the caller did not send, nor another client's handle or paths.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum BindingError {
	#[error("{}", render("invalid", message, &json!({ "field": field })))]
	Invalid { field: String, message: String },
	#[error("{}", render("path_not_found", &format!("{path} does not exist"), &json!({ "path": path })))]
	PathNotFound { path: String },
	#[error("{}", render("path_claimed", &format!("{holder} holds a write claim on this path or one around it"), &json!({ "holder": holder })))]
	PathClaimed { holder: String },
	#[error("{}", render("cloud_required", "Cloud backup is not available on this device yet", &json!({ "fields": fields })))]
	CloudRequired { fields: Vec<String> },
	#[error("{}", render("consent_required", "the owner must approve this request", &json!({ "prompt_id": prompt_id })))]
	ConsentRequired { prompt_id: Uuid },
	/// A consent refusal other than a prompt: denied, too many prompts, or
	/// a revoked client. The message already starts with its code.
	#[error("{message}")]
	Consent { code: &'static str, message: String },
	#[error("binding_not_found: no such binding for this client")]
	NotFound,
	#[error("client_required: present a client credential to use bindings")]
	ClientRequired,
	#[error("{}", crate::ops::clients::unavailable())]
	Unavailable,
	#[error("{}", render("limited", message, &json!({ "limit": limit })))]
	Limited { limit: String, message: String },
	#[error("internal: {0}")]
	Internal(String),
}

fn render(code: &str, message: &str, data: &Value) -> String {
	format!("{code}: {message} data={data}")
}

impl BindingError {
	pub fn invalid(field: impl Into<String>, message: impl Into<String>) -> Self {
		Self::Invalid {
			field: field.into(),
			message: message.into(),
		}
	}

	/// The stable code a client matches on.
	pub fn code(&self) -> &'static str {
		match self {
			Self::Invalid { .. } => "invalid",
			Self::PathNotFound { .. } => "path_not_found",
			Self::PathClaimed { .. } => "path_claimed",
			Self::CloudRequired { .. } => "cloud_required",
			Self::ConsentRequired { .. } => "consent_required",
			Self::Consent { code, .. } => code,
			Self::NotFound => "binding_not_found",
			Self::ClientRequired => "client_required",
			Self::Unavailable => "unavailable",
			Self::Limited { .. } => "limited",
			Self::Internal(_) => "internal",
		}
	}
}

impl From<ConsentError> for BindingError {
	fn from(error: ConsentError) -> Self {
		match error {
			ConsentError::Required { prompt_id } => Self::ConsentRequired { prompt_id },
			ConsentError::InvalidRoot { path, reason } => Self::Invalid {
				field: "path".to_string(),
				message: format!("{path}: {reason}"),
			},
			ConsentError::Internal(message) => Self::Internal(message),
			other => {
				let code = match &other {
					ConsentError::Denied { .. } => "consent_denied",
					ConsentError::TooManyPrompts => "consent_busy",
					_ => "client_revoked",
				};
				Self::Consent {
					code,
					message: other.to_string(),
				}
			}
		}
	}
}

impl From<sea_orm::DbErr> for BindingError {
	fn from(error: sea_orm::DbErr) -> Self {
		Self::Internal(error.to_string())
	}
}

impl From<BindingError> for crate::infra::action::error::ActionError {
	fn from(error: BindingError) -> Self {
		match error {
			BindingError::Internal(message) => Self::Internal(message),
			other => Self::InvalidInput(other.to_string()),
		}
	}
}

impl From<BindingError> for crate::infra::query::QueryError {
	fn from(error: BindingError) -> Self {
		match error {
			BindingError::Internal(message) => Self::Internal(message),
			other => Self::InvalidInput(other.to_string()),
		}
	}
}

/// The client a binding op acts for, once the feature is on.
pub(crate) async fn caller(
	context: &crate::context::CoreContext,
	client: Option<ClientIdentity>,
) -> Result<ClientIdentity, BindingError> {
	if !crate::ops::clients::enabled(context).await {
		return Err(BindingError::Unavailable);
	}
	client.ok_or(BindingError::ClientRequired)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn unknown_fields_survive_a_client_reserializing_the_request() {
		let request = serde_json::json!({
			"key": "k",
			"entries": [{ "path": "/work", "mode": "read", "live": true }],
			"priority": 3,
		});
		let input: declare::BindingDeclareInput = serde_json::from_value(request).unwrap();
		let sent = serde_json::to_value(&input).unwrap();
		assert_eq!(sent["priority"], 3);
		assert_eq!(sent["entries"][0]["live"], true);
	}

	#[test]
	fn a_handle_reads_back_and_nothing_else_does() {
		let id = Uuid::now_v7();
		assert_eq!(parse_handle(&handle(id)), Some(id));
		assert_eq!(parse_handle(&entry_id(id)), None);
		assert_eq!(parse_handle("bnd_nothex"), None);
	}

	#[test]
	fn a_refusal_starts_with_its_code_and_ends_with_its_data() {
		let refusal = BindingError::PathClaimed {
			holder: "harness".to_string(),
		}
		.to_string();
		assert!(refusal.starts_with("path_claimed: "), "{refusal}");
		assert!(
			refusal.ends_with(r#"data={"holder":"harness"}"#),
			"{refusal}"
		);
		assert_eq!(
			BindingError::from(ConsentError::Revoked).code(),
			"client_revoked"
		);
	}
}

/// Names of request fields this daemon did not recognise, so a client can tell
/// an ignored option from an applied one without a newer client breaking.
pub(crate) fn ignored_fields(unknown: &serde_json::Map<String, Value>) -> Vec<String> {
	unknown.keys().cloned().collect()
}
