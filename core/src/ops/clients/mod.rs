//! # Registered clients and consent to roots
//!
//! `core::ops::clients` lets a program that drives the daemon, such as an
//! agent harness, register once and present its own credential on every
//! connection. The daemon's secret proves a caller runs as this user; the
//! credential says which program it is, so the owner can see it, approve the
//! folders it may use one root at a time, and revoke it.
//!
//! A credential is `sdc_` and 64 hex characters, shown once at registration.
//! Only its SHA-256 is stored, in the `client` table of the library it was
//! registered in. A connection that presents one runs as that client:
//! [`gate::admit`] lets it call only the client ops and a few reads, and a
//! connection without one cannot call the client ops at all.
//!
//! Consent is per client and exact root. [`gate::check`] is the one function
//! an op calls before it touches a folder for a client: a root the owner has
//! not approved opens a prompt, raised to the app as
//! [`crate::infra::event::Event::ClientConsentRequested`], and the call fails
//! until the owner approves it. Nothing turns prompting off.
//!
//! The whole surface is behind `agent_bindings.enabled`, off by default.
//!
//! ## Example
//! ```rust,no_run
//! use sd_core::ops::clients::{gate::{self, RootRequest}, RootMode};
//! # async fn example(
//! # 	context: &sd_core::context::CoreContext,
//! # 	library: &sd_core::library::Library,
//! # 	client: &sd_core::ops::clients::ClientIdentity,
//! # ) -> Result<(), sd_core::ops::clients::ConsentError> {
//! let roots = [RootRequest { path: "/work/repo".into(), mode: RootMode::ReadWrite, cloud: false }];
//! gate::check(context, library, client, &roots).await?;
//! # Ok(())
//! # }
//! ```

pub mod decide;
pub mod gate;
pub mod list;
pub mod prompts;
pub mod register;
pub mod revoke;
pub mod roots;
pub mod store;
pub mod whoami;

use std::{path::Path, time::Duration};

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::context::CoreContext;

/// The prefix every client credential carries.
pub const CREDENTIAL_PREFIX: &str = "sdc_";
/// How long a consent prompt waits for the owner.
pub const PROMPT_LIFETIME: Duration = Duration::from_secs(10 * 60);
/// Most prompts one client may have waiting at once.
pub const MAX_OPEN_PROMPTS: usize = 5;
/// How long after a denial the same root is refused without a new prompt.
pub const DENIAL_BACKOFF: Duration = Duration::from_secs(60);
/// Longest client name.
pub const MAX_NAME_LEN: usize = 64;

/// The client a connection authenticated as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ClientIdentity {
	pub id: Uuid,
	pub name: String,
	/// The library the client is registered in.
	pub library_id: Uuid,
}

impl ClientIdentity {
	/// Run `future` with `client` as the one [`ClientIdentity::current`]
	/// reports.
	///
	/// Library actions are handed no session, so an action that acts for a
	/// client, such as `bindings.declare`, reads it from the task instead.
	pub async fn scope<F: std::future::Future>(client: Option<Self>, future: F) -> F::Output {
		CURRENT_CLIENT.scope(client, future).await
	}

	/// The client the request this task serves authenticated as. None
	/// outside a request and for a connection without a credential.
	pub fn current() -> Option<Self> {
		CURRENT_CLIENT.try_with(Clone::clone).ok().flatten()
	}
}

tokio::task_local! {
	static CURRENT_CLIENT: Option<ClientIdentity>;
}

/// The most a root lets a client do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum RootMode {
	Read,
	ReadWrite,
}

impl RootMode {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Read => "read",
			Self::ReadWrite => "read_write",
		}
	}

	pub fn parse(value: &str) -> Option<Self> {
		match value {
			"read" => Some(Self::Read),
			"read_write" => Some(Self::ReadWrite),
			_ => None,
		}
	}

	/// Whether an approval at `self` covers a request for `wanted`.
	pub fn covers(self, wanted: RootMode) -> bool {
		self == Self::ReadWrite || wanted == Self::Read
	}
}

/// The owner's answer for one root of a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
	Approved,
	Denied,
}

/// One root a prompt asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PromptRoot {
	/// Canonical absolute path.
	pub path: String,
	pub mode: RootMode,
	/// Whether the request asked for Cloud backup of the root.
	pub cloud: bool,
	/// None until the owner decides.
	pub verdict: Option<Verdict>,
}

/// Where a prompt stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PromptState {
	/// At least one root is undecided.
	Pending,
	/// Every root was approved.
	Approved,
	/// Every root is decided and at least one was denied.
	Denied,
	/// The owner did not decide in time.
	Expired,
}

impl PromptState {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Pending => "pending",
			Self::Approved => "approved",
			Self::Denied => "denied",
			Self::Expired => "expired",
		}
	}

	pub fn parse(value: &str) -> Option<Self> {
		match value {
			"pending" => Some(Self::Pending),
			"approved" => Some(Self::Approved),
			"denied" => Some(Self::Denied),
			"expired" => Some(Self::Expired),
			_ => None,
		}
	}
}

/// A consent prompt as the app and the client see it.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct Prompt {
	pub id: Uuid,
	pub client_id: Uuid,
	pub client_name: String,
	pub state: PromptState,
	pub roots: Vec<PromptRoot>,
	pub created_at: chrono::DateTime<chrono::Utc>,
	pub expires_at: chrono::DateTime<chrono::Utc>,
}

/// An approved root.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ClientRootInfo {
	pub path: String,
	pub max_mode: RootMode,
	pub allow_cloud: bool,
	/// `install` or `prompt`.
	pub source: String,
	pub granted_at: chrono::DateTime<chrono::Utc>,
}

/// A registered client as the app lists it.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ClientInfo {
	pub id: Uuid,
	pub name: String,
	pub harness: Option<String>,
	/// `cli` or `app`.
	pub registered_via: String,
	pub created_at: chrono::DateTime<chrono::Utc>,
	pub last_seen_at: Option<chrono::DateTime<chrono::Utc>>,
	pub revoked_at: Option<chrono::DateTime<chrono::Utc>>,
	/// Live approved roots.
	pub roots: Vec<ClientRootInfo>,
}

/// Why [`gate::check`] did not let a request through.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConsentError {
	/// The owner has to approve a root first. Retry once the prompt is
	/// approved, or poll it with `clients.prompts.get`.
	#[error("consent_required: the owner must approve this request (prompt {prompt_id})")]
	Required { prompt_id: Uuid },
	/// The owner denied this root moments ago.
	#[error("consent_denied: the owner denied {path}; it will not be asked again for a minute")]
	Denied { path: String },
	/// The client has too many prompts waiting.
	#[error("consent_busy: {MAX_OPEN_PROMPTS} prompts are already waiting for the owner")]
	TooManyPrompts,
	/// The client was revoked.
	#[error("client_revoked: this client was revoked")]
	Revoked,
	#[error("invalid root {path}: {reason}")]
	InvalidRoot { path: String, reason: String },
	#[error("internal error: {0}")]
	Internal(String),
}

impl From<sea_orm::DbErr> for ConsentError {
	fn from(error: sea_orm::DbErr) -> Self {
		Self::Internal(error.to_string())
	}
}

/// Whether registered clients are turned on in this daemon's config.
pub async fn enabled(context: &CoreContext) -> bool {
	let data_dir = context.data_dir.clone();
	tokio::task::spawn_blocking(move || crate::config::AppConfig::load_from(&data_dir))
		.await
		.ok()
		.and_then(Result::ok)
		.is_some_and(|config| config.agent_bindings.enabled)
}

/// The refusal for every client op while the feature is off.
pub(crate) fn unavailable() -> String {
	"unavailable: registered clients are off; turn on agent_bindings.enabled".to_string()
}

/// Refuse an owner op when the feature is off or the request came from a
/// paired device. Remote ops already refuses every `clients.*` op from a
/// peer; this holds even if that list changes.
pub(crate) async fn owner_only(
	context: &CoreContext,
	action: &str,
) -> Result<(), crate::infra::action::error::ActionError> {
	use crate::infra::action::error::ActionError;
	if let Some(peer) = crate::infra::api::Caller::current().peer() {
		return Err(ActionError::PermissionDenied {
			action: action.to_string(),
			reason: format!("device {peer} cannot manage clients here"),
		});
	}
	if !enabled(context).await {
		return Err(ActionError::InvalidInput(unavailable()));
	}
	Ok(())
}

/// A fresh credential and the hash to store for it.
pub(crate) fn mint_credential() -> (String, String) {
	crate::ops::grants::token::mint_with(CREDENTIAL_PREFIX)
}

/// The stored hash of `credential`, or None when it cannot be one.
pub(crate) fn hash_credential(credential: &str) -> Option<String> {
	crate::ops::grants::token::hash_with(CREDENTIAL_PREFIX, credential)
}

/// Canonicalize a root a client or the owner named. It must exist, since
/// consent is to a real folder and a symlink is approved as what it points at.
pub(crate) async fn canonical_root(path: &Path) -> Result<String, ConsentError> {
	let invalid = |reason: String| ConsentError::InvalidRoot {
		path: path.display().to_string(),
		reason,
	};
	if !path.is_absolute() {
		return Err(invalid("not an absolute path".to_string()));
	}
	let canonical = tokio::fs::canonicalize(path)
		.await
		.map_err(|e| invalid(e.to_string()))?;
	canonical
		.to_str()
		.map(str::to_string)
		.ok_or_else(|| invalid("not valid UTF-8".to_string()))
}

/// Whether `path` is `root` or beneath it, by whole components.
///
/// Both sides normalize through `volume::spelling::index_spelling` so macOS
/// firmlink spellings (for instance `/Users/...` and `/System/Volumes/Data/Users/...`)
/// match under whichever spelling was approved or requested.
pub(crate) fn within(path: &str, root: &str) -> bool {
	let path = crate::volume::spelling::index_spelling(Path::new(path));
	let root = crate::volume::spelling::index_spelling(Path::new(root));
	path.starts_with(root.as_ref())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn read_write_covers_read_and_not_the_reverse() {
		assert!(RootMode::ReadWrite.covers(RootMode::Read));
		assert!(RootMode::ReadWrite.covers(RootMode::ReadWrite));
		assert!(RootMode::Read.covers(RootMode::Read));
		assert!(!RootMode::Read.covers(RootMode::ReadWrite));
	}

	#[test]
	fn a_root_covers_whole_components_only() {
		assert!(within("/a", "/a"));
		assert!(within("/a/b/c", "/a"));
		assert!(!within("/ab", "/a"));
		assert!(!within("/", "/a"));
	}

	#[cfg(target_os = "macos")]
	#[test]
	fn firmlinked_mac_spellings_match_within() {
		assert!(within(
			"/System/Volumes/Data/Users/alice/Documents/repo",
			"/Users/alice/Documents",
		));
		assert!(within(
			"/Users/alice/Documents/repo",
			"/System/Volumes/Data/Users/alice",
		));
		assert!(!within(
			"/System/Volumes/Data/Users/alice2/Documents",
			"/Users/alice",
		));
	}

	#[test]
	fn credentials_hash_only_in_their_own_shape() {
		let (credential, stored) = mint_credential();
		assert!(credential.starts_with(CREDENTIAL_PREFIX));
		assert_eq!(
			hash_credential(&credential).as_deref(),
			Some(stored.as_str())
		);
		assert!(hash_credential(&credential.replacen("sdc_", "sdg_", 1)).is_none());
		assert!(hash_credential("sdc_short").is_none());
	}
}
