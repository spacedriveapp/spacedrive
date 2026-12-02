//! # Spacedrive Cloud ops
//!
//! `backup.cloud.*` puts the daemon's Cloud client from `sd-backup-cloud`
//! behind registered ops, so the UI and CLI never talk to the server
//! themselves. Every server call leaves from the daemon: the server refuses
//! state-changing requests that carry a webview's `Origin` header.
//!
//! - `backup.cloud.status` lists the accounts on this device.
//! - `backup.cloud.sign_in.start` and `.sign_in.poll` run the device grant.
//! - `backup.cloud.sign_out` and `.remove_device` end a session or remove
//!   this device; both ask for typed confirmation of drives at risk.
//! - `backup.cloud.drives.*` lists, creates, deletes and detaches drives.
//! - `backup.cloud.keys.*` asks for a drive's keys, lists and answers key
//!   requests, and collects approved keys.
//! - `backup.cloud.credentials.mint` mints a scoped credential after the
//!   user approves it, and `.credentials.list` shows live ones with the end
//!   of their approval. The server cannot tell an approved mint from an
//!   automatic one, so this action is the only code in the daemon that
//!   mints, and nothing schedules it.
//!
//! The surface is off unless `backup.cloud_enabled` is set, a server origin
//! is configured in `backup.cloud_origin` (there is no default), and a
//! secret store is installed with [`set_secret_store`]. No store that keeps
//! cloud keys on a real device is installed yet, because key custody is an
//! open decision; tests install an in-memory one.

use std::{
	collections::{BTreeMap, HashMap},
	sync::{Arc, LazyLock, RwLock},
	time::Duration,
};

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::Mutex;
use uuid::Uuid;

use sd_backup_cloud::{
	account::{Account, Confirmation, SignIn},
	broker::{
		CloudBroker, CredentialError, CredentialRequest, StorageCredentialBroker, UserApproval,
	},
	http::{CloudConfig, Http},
	risk::AtRiskDrive,
	secrets::SecretStore,
	wire::Access,
	CloudError,
};
use sd_backup_format::{
	b64,
	ids::{DeviceId, DriveId},
};

use crate::{
	context::CoreContext,
	infra::{
		action::{error::ActionError, CoreAction},
		query::{CoreQuery, QueryError, QueryResult},
	},
};

static SECRETS: LazyLock<RwLock<Option<Arc<dyn SecretStore>>>> =
	LazyLock::new(|| RwLock::new(None));
static SIGN_IN: LazyLock<Mutex<Option<SignIn>>> = LazyLock::new(|| Mutex::new(None));
static ACCOUNTS: LazyLock<Mutex<HashMap<String, Arc<Account>>>> =
	LazyLock::new(|| Mutex::new(HashMap::new()));
/// One broker per account, so renewals find what this daemon minted.
static BROKERS: LazyLock<Mutex<HashMap<String, Arc<CloudBroker>>>> =
	LazyLock::new(|| Mutex::new(HashMap::new()));
static HTTP: LazyLock<Mutex<Option<(String, Arc<Http>)>>> = LazyLock::new(|| Mutex::new(None));

/// Installs where cloud tokens and keys are kept.
pub fn set_secret_store(store: Option<Arc<dyn SecretStore>>) {
	*SECRETS.write().expect("secret store lock") = store;
}

fn secrets() -> Result<Arc<dyn SecretStore>, String> {
	SECRETS
		.read()
		.expect("secret store lock")
		.clone()
		.ok_or_else(|| "no secret store is installed for Spacedrive Cloud".to_string())
}

async fn config(context: &CoreContext) -> Result<crate::config::app_config::BackupConfig, String> {
	let data_dir = context.data_dir.clone();
	tokio::task::spawn_blocking(move || {
		crate::config::AppConfig::load_from(&data_dir)
			.map(|c| c.backup)
			.map_err(|e| e.to_string())
	})
	.await
	.map_err(|e| e.to_string())?
}

/// The HTTP client for the configured origin, or why there is none.
async fn http(context: &CoreContext) -> Result<Arc<Http>, String> {
	let config = config(context).await?;
	if !config.cloud_enabled {
		return Err("Spacedrive Cloud is off; set backup.cloud_enabled".into());
	}
	let origin = config
		.cloud_origin
		.ok_or("no Spacedrive Cloud origin is configured in backup.cloud_origin")?;
	let mut slot = HTTP.lock().await;
	if let Some((o, http)) = &*slot {
		if *o == origin {
			return Ok(http.clone());
		}
	}
	let url = origin
		.parse()
		.map_err(|_| format!("invalid cloud origin {origin}"))?;
	let http = Arc::new(Http::new(CloudConfig::new(
		url,
		sd_backup::drive::CLIENT_VERSION,
	)));
	*slot = Some((origin, http.clone()));
	ACCOUNTS.lock().await.clear();
	Ok(http)
}

async fn account(context: &CoreContext, id: &str) -> Result<Arc<Account>, ActionError> {
	let http = http(context).await.map_err(ActionError::InvalidInput)?;
	let secrets = secrets().map_err(ActionError::InvalidInput)?;
	let mut cache = ACCOUNTS.lock().await;
	if let Some(a) = cache.get(id) {
		return Ok(a.clone());
	}
	let a = Account::open(http, secrets, id).await.map_err(act)?;
	cache.insert(id.to_string(), a.clone());
	Ok(a)
}

fn act(e: CloudError) -> ActionError {
	if e.is_unreachable() {
		ActionError::Internal(e.to_string())
	} else {
		ActionError::InvalidInput(e.to_string())
	}
}

fn query_err(e: ActionError) -> QueryError {
	QueryError::Internal(e.to_string())
}

/// A drive that needs its name typed before the action goes ahead.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudAtRiskDrive {
	pub org_id: String,
	pub drive_id: String,
	pub name: String,
	pub reason: String,
}

impl From<AtRiskDrive> for CloudAtRiskDrive {
	fn from(d: AtRiskDrive) -> Self {
		CloudAtRiskDrive {
			org_id: d.org,
			drive_id: d.drive_id,
			name: d.name,
			reason: serde_json::to_value(d.reason)
				.ok()
				.and_then(|v| v.as_str().map(str::to_string))
				.unwrap_or_default(),
		}
	}
}

/// The answer of an action that may need typed confirmation first.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudGatedOutput {
	pub done: bool,
	/// Drives whose names must be typed before running the action again.
	pub needs_confirmation: Vec<CloudAtRiskDrive>,
	/// The server could not be reached to revoke; run again with
	/// `finish_offline` after a second confirmation.
	pub unreachable: bool,
}

fn gated(result: Result<(), CloudError>) -> Result<CloudGatedOutput, ActionError> {
	match result {
		Ok(()) => Ok(CloudGatedOutput {
			done: true,
			needs_confirmation: Vec::new(),
			unreachable: false,
		}),
		Err(CloudError::ConfirmationRequired(drives)) => Ok(CloudGatedOutput {
			done: false,
			needs_confirmation: drives.into_iter().map(Into::into).collect(),
			unreachable: false,
		}),
		Err(CloudError::RevokeUnreachable) => Ok(CloudGatedOutput {
			done: false,
			needs_confirmation: Vec::new(),
			unreachable: true,
		}),
		Err(e) => Err(act(e)),
	}
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudOrgStatus {
	pub org_id: String,
	pub device_id: String,
	pub signed_in: bool,
	/// The server reported this device's record revoked in the org.
	pub device_removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudAccountStatus {
	pub account_id: String,
	pub fingerprint: String,
	pub orgs: Vec<CloudOrgStatus>,
	pub drives: Vec<String>,
	pub retired_records: u32,
	/// Orgs where the server revoked this device's record.
	pub removed_from: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudStatusInput {}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudStatusOutput {
	pub available: bool,
	pub unavailable_reason: Option<String>,
	pub accounts: Vec<CloudAccountStatus>,
}

pub struct CloudStatusQuery;

impl CoreQuery for CloudStatusQuery {
	type Input = CloudStatusInput;
	type Output = CloudStatusOutput;

	fn from_input(_input: Self::Input) -> QueryResult<Self> {
		Ok(Self)
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		_session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let ready = match (http(&context).await, secrets()) {
			(Ok(_), Ok(s)) => Ok(s),
			(Err(e), _) | (_, Err(e)) => Err(e),
		};
		let secrets = match ready {
			Ok(s) => s,
			Err(reason) => {
				return Ok(CloudStatusOutput {
					available: false,
					unavailable_reason: Some(reason),
					accounts: Vec::new(),
				})
			}
		};
		let ids = Account::signed_in(secrets.as_ref())
			.await
			.map_err(|e| QueryError::Internal(e.to_string()))?;
		let mut accounts = Vec::new();
		for id in ids {
			let a = account(&context, &id).await.map_err(query_err)?;
			let s = a
				.status()
				.await
				.map_err(|e| QueryError::Internal(e.to_string()))?;
			accounts.push(CloudAccountStatus {
				account_id: s.account_id,
				fingerprint: a.fingerprint().to_string(),
				orgs: s
					.orgs
					.into_iter()
					.map(|o| CloudOrgStatus {
						org_id: o.org,
						device_id: o.device_id,
						signed_in: o.signed_in,
						device_removed: o.device_removed,
					})
					.collect(),
				drives: s.drives,
				retired_records: s.retired_records.len() as u32,
				removed_from: s.removed_from,
			});
		}
		Ok(CloudStatusOutput {
			available: true,
			unavailable_reason: None,
			accounts,
		})
	}
}

crate::register_core_query!(CloudStatusQuery, "backup.cloud.status");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudSignInStartInput {
	pub device_name: String,
	pub platform: String,
	/// Register this account's existing keys in one more org instead of
	/// signing in fresh.
	pub add_to_account: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudSignInStartOutput {
	pub user_code: String,
	pub verification_uri: String,
	pub expires_at: u64,
	/// What the approval page should show for this device.
	pub fingerprint: String,
}

pub struct CloudSignInStartAction(CloudSignInStartInput);

impl CoreAction for CloudSignInStartAction {
	type Input = CloudSignInStartInput;
	type Output = CloudSignInStartOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self(input))
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let http = http(&context).await.map_err(ActionError::InvalidInput)?;
		let secrets = secrets().map_err(ActionError::InvalidInput)?;
		let i = self.0;
		let grant = match &i.add_to_account {
			Some(id) => {
				account(&context, id)
					.await?
					.start_add_org(&i.device_name, &i.platform)
					.await
			}
			None => Account::start_sign_in_with(http, secrets, &i.device_name, &i.platform).await,
		}
		.map_err(act)?;
		let out = CloudSignInStartOutput {
			user_code: grant.user_code().to_string(),
			verification_uri: grant.verification_uri().to_string(),
			expires_at: grant.expires_at(),
			fingerprint: grant.fingerprint().to_string(),
		};
		*SIGN_IN.lock().await = Some(grant);
		Ok(out)
	}

	fn action_kind(&self) -> &'static str {
		"backup.cloud.sign_in.start"
	}
}

crate::register_core_action!(CloudSignInStartAction, "backup.cloud.sign_in.start");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudSignInPollInput {}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudSignInPollOutput {
	/// `None` while the user has not answered in the browser yet.
	pub account_id: Option<String>,
}

pub struct CloudSignInPollAction;

impl CoreAction for CloudSignInPollAction {
	type Input = CloudSignInPollInput;
	type Output = CloudSignInPollOutput;

	fn from_input(_input: Self::Input) -> Result<Self, String> {
		Ok(Self)
	}

	async fn execute(self, _context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let mut slot = SIGN_IN.lock().await;
		let grant = slot
			.as_mut()
			.ok_or_else(|| ActionError::InvalidInput("no sign-in in progress".into()))?;
		match grant.poll().await {
			Ok(None) => Ok(CloudSignInPollOutput { account_id: None }),
			Ok(Some(a)) => {
				*slot = None;
				let id = a.id().to_string();
				ACCOUNTS.lock().await.insert(id.clone(), a);
				Ok(CloudSignInPollOutput {
					account_id: Some(id),
				})
			}
			Err(e) => {
				*slot = None;
				Err(act(e))
			}
		}
	}

	fn action_kind(&self) -> &'static str {
		"backup.cloud.sign_in.poll"
	}
}

crate::register_core_action!(CloudSignInPollAction, "backup.cloud.sign_in.poll");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudSignOutInput {
	pub account_id: String,
	/// Typed drive names, by format drive id, for drives at risk.
	#[serde(default)]
	pub typed: BTreeMap<String, String>,
}

pub struct CloudSignOutAction(CloudSignOutInput);

impl CoreAction for CloudSignOutAction {
	type Input = CloudSignOutInput;
	type Output = CloudGatedOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self(input))
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let a = account(&context, &self.0.account_id).await?;
		let confirm = Confirmation {
			confirmed: true,
			typed: self.0.typed,
		};
		let out = gated(a.sign_out(&confirm).await.map(|_| ()))?;
		if out.done {
			ACCOUNTS.lock().await.remove(&self.0.account_id);
		}
		Ok(out)
	}

	fn action_kind(&self) -> &'static str {
		"backup.cloud.sign_out"
	}
}

crate::register_core_action!(CloudSignOutAction, "backup.cloud.sign_out");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudRemoveDeviceInput {
	pub account_id: String,
	pub confirmed: bool,
	#[serde(default)]
	pub typed: BTreeMap<String, String>,
	/// The user confirmed a second time to finish locally while the server
	/// cannot be reached.
	#[serde(default)]
	pub finish_offline: bool,
}

pub struct CloudRemoveDeviceAction(CloudRemoveDeviceInput);

impl CoreAction for CloudRemoveDeviceAction {
	type Input = CloudRemoveDeviceInput;
	type Output = CloudGatedOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self(input))
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let i = self.0;
		let a = account(&context, &i.account_id).await?;
		let confirm = Confirmation {
			confirmed: i.confirmed,
			typed: i.typed,
		};
		let out = gated(a.remove_device(&confirm, i.finish_offline).await)?;
		if out.done {
			ACCOUNTS.lock().await.remove(&i.account_id);
		}
		Ok(out)
	}

	fn action_kind(&self) -> &'static str {
		"backup.cloud.remove_device"
	}
}

crate::register_core_action!(CloudRemoveDeviceAction, "backup.cloud.remove_device");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudDrive {
	pub resource_id: String,
	pub drive_id: Option<String>,
	pub incarnation: Option<u32>,
	/// Sealed on the server; this device shows the name it keeps locally.
	pub name: Option<String>,
	pub attached: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudDrivesListInput {
	pub account_id: String,
	pub org_id: String,
}

pub struct CloudDrivesListQuery(CloudDrivesListInput);

impl CoreQuery for CloudDrivesListQuery {
	type Input = CloudDrivesListInput;
	type Output = Vec<CloudDrive>;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self(input))
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		_session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let a = account(&context, &self.0.account_id)
			.await
			.map_err(query_err)?;
		let local = a
			.index()
			.await
			.map_err(|e| QueryError::Internal(e.to_string()))?;
		let drives = a
			.list_drives(&self.0.org_id)
			.await
			.map_err(|e| QueryError::Internal(e.to_string()))?;
		Ok(drives
			.into_iter()
			.map(|d| CloudDrive {
				name: d
					.drive_id
					.as_ref()
					.and_then(|id| local.drives.get(id))
					.map(|e| e.name.clone()),
				resource_id: d.id,
				drive_id: d.drive_id,
				incarnation: d.incarnation,
				attached: d.attached.unwrap_or(false),
			})
			.collect())
	}
}

crate::register_core_query!(CloudDrivesListQuery, "backup.cloud.drives.list");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudDriveCreateInput {
	pub account_id: String,
	pub org_id: String,
	/// The space the drive backs; the drive id equals the space id.
	pub space_id: Uuid,
	pub name: String,
}

pub struct CloudDriveCreateAction(CloudDriveCreateInput);

impl CoreAction for CloudDriveCreateAction {
	type Input = CloudDriveCreateInput;
	type Output = CloudDrive;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if input.name.is_empty() || input.name.len() > 100 {
			return Err("a drive name is 1 to 100 bytes".into());
		}
		Ok(Self(input))
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let i = self.0;
		let drive = DriveId::parse(&i.space_id.to_string())
			.map_err(|e| ActionError::InvalidInput(e.to_string()))?;
		let a = account(&context, &i.account_id).await?;
		let d = a
			.create_drive(&i.org_id, drive, &i.name)
			.await
			.map_err(act)?;
		Ok(CloudDrive {
			resource_id: d.id,
			drive_id: d.drive_id,
			incarnation: d.incarnation,
			name: Some(i.name),
			attached: true,
		})
	}

	fn action_kind(&self) -> &'static str {
		"backup.cloud.drives.create"
	}
}

crate::register_core_action!(CloudDriveCreateAction, "backup.cloud.drives.create");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudDriveDeleteInput {
	pub account_id: String,
	pub drive_id: String,
	/// The drive's name as the user typed it.
	pub typed_name: String,
}

pub struct CloudDriveDeleteAction(CloudDriveDeleteInput);

impl CoreAction for CloudDriveDeleteAction {
	type Input = CloudDriveDeleteInput;
	type Output = CloudGatedOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self(input))
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let a = account(&context, &self.0.account_id).await?;
		gated(a.delete_drive(&self.0.drive_id, &self.0.typed_name).await)
	}

	fn action_kind(&self) -> &'static str {
		"backup.cloud.drives.delete"
	}
}

crate::register_core_action!(CloudDriveDeleteAction, "backup.cloud.drives.delete");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudDriveDetachInput {
	pub account_id: String,
	pub drive_id: String,
	#[serde(default)]
	pub typed_name: Option<String>,
}

pub struct CloudDriveDetachAction(CloudDriveDetachInput);

impl CoreAction for CloudDriveDetachAction {
	type Input = CloudDriveDetachInput;
	type Output = CloudGatedOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self(input))
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let i = self.0;
		let a = account(&context, &i.account_id).await?;
		let confirm = Confirmation {
			confirmed: true,
			typed: i
				.typed_name
				.map(|n| BTreeMap::from([(i.drive_id.clone(), n)]))
				.unwrap_or_default(),
		};
		gated(a.detach(&i.drive_id, &confirm).await)
	}

	fn action_kind(&self) -> &'static str {
		"backup.cloud.drives.detach"
	}
}

crate::register_core_action!(CloudDriveDetachAction, "backup.cloud.drives.detach");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudKeyRequestInput {
	pub account_id: String,
	pub org_id: String,
	pub resource_id: String,
	pub drive_id: String,
	pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudKeyRequest {
	pub request_id: String,
	pub device_id: String,
	pub format_device_id: String,
	pub status: String,
	pub device_name: Option<String>,
	pub platform: Option<String>,
	/// The fingerprint the user compares with the requesting device's
	/// screen. `None` until that device has registered its wrapping key.
	pub fingerprint: Option<String>,
}

pub struct CloudKeyRequestAction(CloudKeyRequestInput);

impl CoreAction for CloudKeyRequestAction {
	type Input = CloudKeyRequestInput;
	type Output = CloudKeyRequest;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self(input))
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let i = self.0;
		let a = account(&context, &i.account_id).await?;
		let r = a
			.request_keys(&i.org_id, &i.resource_id, &i.drive_id, &i.name)
			.await
			.map_err(act)?;
		Ok(CloudKeyRequest {
			request_id: r.id,
			device_id: r.device_id,
			format_device_id: r.format_device_id,
			status: r.status,
			device_name: None,
			platform: None,
			fingerprint: Some(a.fingerprint().to_string()),
		})
	}

	fn action_kind(&self) -> &'static str {
		"backup.cloud.keys.request"
	}
}

crate::register_core_action!(CloudKeyRequestAction, "backup.cloud.keys.request");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudKeyRequestsInput {
	pub account_id: String,
	pub drive_id: String,
}

pub struct CloudKeyRequestsQuery(CloudKeyRequestsInput);

impl CoreQuery for CloudKeyRequestsQuery {
	type Input = CloudKeyRequestsInput;
	type Output = Vec<CloudKeyRequest>;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self(input))
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		_session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let a = account(&context, &self.0.account_id)
			.await
			.map_err(query_err)?;
		let pending = a
			.pending_key_requests(&self.0.drive_id)
			.await
			.map_err(|e| QueryError::Internal(e.to_string()))?;
		Ok(pending
			.into_iter()
			.map(|p| CloudKeyRequest {
				request_id: p.request.id,
				device_id: p.request.device_id,
				format_device_id: p.request.format_device_id,
				status: p.request.status,
				device_name: p.device_name,
				platform: p.platform,
				fingerprint: p.fingerprint,
			})
			.collect())
	}
}

crate::register_core_query!(CloudKeyRequestsQuery, "backup.cloud.keys.pending");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudKeyAnswerInput {
	pub account_id: String,
	pub drive_id: String,
	pub request_id: String,
	/// The fingerprint the user typed from the requesting device's screen.
	/// Leave empty to deny.
	pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudKeyAnswerOutput {
	/// The device-list version that lists the new device, if approved.
	pub listed_in_version: Option<u32>,
}

pub struct CloudKeyAnswerAction(CloudKeyAnswerInput);

impl CoreAction for CloudKeyAnswerAction {
	type Input = CloudKeyAnswerInput;
	type Output = CloudKeyAnswerOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self(input))
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let i = self.0;
		let a = account(&context, &i.account_id).await?;
		match i.fingerprint {
			Some(fp) => {
				let v = a
					.approve_key_request(&i.drive_id, &i.request_id, &fp)
					.await
					.map_err(act)?;
				Ok(CloudKeyAnswerOutput {
					listed_in_version: Some(v.0),
				})
			}
			None => {
				a.deny_key_request(&i.drive_id, &i.request_id)
					.await
					.map_err(act)?;
				Ok(CloudKeyAnswerOutput {
					listed_in_version: None,
				})
			}
		}
	}

	fn action_kind(&self) -> &'static str {
		"backup.cloud.keys.answer"
	}
}

crate::register_core_action!(CloudKeyAnswerAction, "backup.cloud.keys.answer");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudKeyFinishInput {
	pub account_id: String,
	pub drive_id: String,
	/// The fingerprint the approving device shows for itself.
	pub approver_fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudKeyFinishOutput {
	pub epochs: u32,
}

pub struct CloudKeyFinishAction(CloudKeyFinishInput);

impl CoreAction for CloudKeyFinishAction {
	type Input = CloudKeyFinishInput;
	type Output = CloudKeyFinishOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self(input))
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let i = self.0;
		let a = account(&context, &i.account_id).await?;
		let n = a
			.finish_attach(&i.drive_id, &i.approver_fingerprint)
			.await
			.map_err(act)?;
		Ok(CloudKeyFinishOutput { epochs: n as u32 })
	}

	fn action_kind(&self) -> &'static str {
		"backup.cloud.keys.finish"
	}
}

crate::register_core_action!(CloudKeyFinishAction, "backup.cloud.keys.finish");

/// Rights a scoped credential grants, as shown in the approval prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CloudCredentialAccess {
	Read,
	ReadWrite,
	/// Reserved by the server and never minted here.
	Claim,
}

impl From<CloudCredentialAccess> for Access {
	fn from(a: CloudCredentialAccess) -> Self {
		match a {
			CloudCredentialAccess::Read => Access::Read,
			CloudCredentialAccess::ReadWrite => Access::ReadWrite,
			CloudCredentialAccess::Claim => Access::Claim,
		}
	}
}

/// What the user saw and approved in the approval prompt. The daemon mints
/// only from this action, so every credential traces back to one approval.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudCredentialMintInput {
	pub account_id: String,
	/// The drive, by its format drive id.
	pub drive_id: String,
	/// The client's name as the prompt showed it.
	pub audience_name: String,
	/// The client's format device id in the drive.
	pub audience_device_id: String,
	/// The client's Ed25519 public key, base64url.
	pub audience_key: String,
	pub access: CloudCredentialAccess,
	/// The drive's authority epoch the client holds.
	pub epoch: u64,
	/// The lifetime of one token, at most 900 seconds.
	pub ttl_seconds: u64,
	/// How long the user approved access for, 900 to 43200 seconds. Tokens
	/// renew within it and never past it.
	pub approval_seconds: u64,
}

#[derive(Clone, Serialize, Deserialize, Type)]
pub struct CloudCredential {
	pub credential_id: String,
	/// Shown once, for handing to the client.
	pub token: String,
	pub access: CloudCredentialAccess,
	/// Unix seconds. Can be sooner than the requested lifetime; this one
	/// counts.
	pub expires_at: u64,
	/// Unix seconds. After this the user has to approve again.
	pub approved_until: u64,
}

impl std::fmt::Debug for CloudCredential {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("CloudCredential")
			.field("credential_id", &self.credential_id)
			.field("access", &self.access)
			.field("expires_at", &self.expires_at)
			.field("approved_until", &self.approved_until)
			.finish_non_exhaustive()
	}
}

fn credential_err(e: CredentialError) -> ActionError {
	match e {
		CredentialError::Cloud(e) => act(e),
		other => ActionError::InvalidInput(other.to_string()),
	}
}

async fn broker(context: &CoreContext, account_id: &str) -> Result<Arc<CloudBroker>, ActionError> {
	let a = account(context, account_id).await?;
	let mut brokers = BROKERS.lock().await;
	if let Some(b) = brokers.get(account_id) {
		if Arc::ptr_eq(b.account(), &a) {
			return Ok(b.clone());
		}
	}
	let b = Arc::new(CloudBroker::new(a));
	brokers.insert(account_id.to_string(), b.clone());
	Ok(b)
}

pub struct CloudCredentialMintAction(CloudCredentialMintInput);

impl CoreAction for CloudCredentialMintAction {
	type Input = CloudCredentialMintInput;
	type Output = CloudCredential;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if input.audience_name.is_empty() {
			return Err("the approval prompt names the client".into());
		}
		if input.access == CloudCredentialAccess::Claim {
			return Err("claim credentials are not available".into());
		}
		UserApproval::granted(Duration::from_secs(input.approval_seconds))
			.map_err(|e| e.to_string())?;
		Ok(Self(input))
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let i = self.0;
		let invalid = |e: String| ActionError::InvalidInput(e);
		let req = CredentialRequest {
			drive: DriveId::parse(&i.drive_id).map_err(|e| invalid(e.to_string()))?,
			audience: DeviceId::new(i.audience_device_id.clone())
				.map_err(|e| invalid(e.to_string()))?,
			audience_key: b64::decode_array::<32>(&i.audience_key)
				.map_err(|e| invalid(e.to_string()))?,
			access: i.access.into(),
			epoch: i.epoch,
			ttl: Duration::from_secs(i.ttl_seconds),
			approval: UserApproval::granted(Duration::from_secs(i.approval_seconds))
				.map_err(|e| invalid(e.to_string()))?,
		};
		let cred = broker(&context, &i.account_id)
			.await?
			.mint(req)
			.await
			.map_err(credential_err)?;
		tracing::info!(
			drive = %i.drive_id,
			audience = %i.audience_name,
			expires_at = cred.expires_at,
			approved_until = cred.approved_until,
			"minted a scoped credential the user approved"
		);
		Ok(CloudCredential {
			credential_id: cred.id.0.clone(),
			token: cred.token.to_string(),
			access: i.access,
			expires_at: cred.expires_at,
			approved_until: cred.approved_until,
		})
	}

	fn action_kind(&self) -> &'static str {
		"backup.cloud.credentials.mint"
	}
}

crate::register_core_action!(CloudCredentialMintAction, "backup.cloud.credentials.mint");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudCredentialsListInput {
	pub account_id: String,
	pub drive_id: String,
}

/// A live credential without its token.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CloudCredentialInfo {
	pub credential_id: String,
	pub audience_device_id: String,
	pub access: CloudCredentialAccess,
	pub expires_at: u64,
	pub approved_until: u64,
}

pub struct CloudCredentialsListQuery(CloudCredentialsListInput);

impl CoreQuery for CloudCredentialsListQuery {
	type Input = CloudCredentialsListInput;
	type Output = Vec<CloudCredentialInfo>;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self(input))
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		_session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let drive =
			DriveId::parse(&self.0.drive_id).map_err(|e| QueryError::Internal(e.to_string()))?;
		let list = broker(&context, &self.0.account_id)
			.await
			.map_err(query_err)?
			.list(drive)
			.await
			.map_err(|e| QueryError::Internal(e.to_string()))?;
		Ok(list
			.into_iter()
			.map(|c| CloudCredentialInfo {
				credential_id: c.id,
				audience_device_id: c.audience,
				access: match c.access {
					Access::Read => CloudCredentialAccess::Read,
					Access::ReadWrite => CloudCredentialAccess::ReadWrite,
					Access::Claim => CloudCredentialAccess::Claim,
				},
				expires_at: c.expires_at,
				approved_until: c.approved_until,
			})
			.collect())
	}
}

crate::register_core_query!(CloudCredentialsListQuery, "backup.cloud.credentials.list");
