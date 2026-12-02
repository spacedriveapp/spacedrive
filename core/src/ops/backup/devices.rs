//! `backup.devices.*`: the device list of a space's drive.
//!
//! - `backup.devices.list` shows the devices the drive lists, whether the
//!   list is forked, and the attach requests waiting.
//! - `backup.devices.join` points this device at an existing drive and posts
//!   an attach request. `backup.devices.finish_attach` collects the keys once
//!   a listed device approved it.
//! - `backup.devices.approve`, `backup.devices.revoke` and
//!   `backup.devices.rotate` change who can read and write the drive.
//! - `backup.devices.repair` commits past a faulty device list head, or
//!   resolves a fork when the list is forked, and then supersedes a root
//!   head the device list refuses.
//!
//! Keys come from the process-wide provider in [`drives`], which holds test
//! keys only until key custody is decided.

use std::{
	collections::HashMap,
	sync::{Arc, LazyLock, Mutex},
};

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::{Mutex as OpMutex, OwnedMutexGuard};
use tracing::warn;
use uuid::Uuid;

use sd_backup::devices::{
	fork::RepairOutcome, AttachInbox, BucketAttachInbox, ChainMembership, DeviceError, Devices,
	Fingerprint, RootRepair, Sightings,
};
use sd_backup::upload::source::default_excludes;
use sd_backup_format::ids::{DeviceId, Incarnation};

use super::{
	bucket::VolumeBucket,
	drives::{self, DriveConfig},
};
use crate::{
	context::CoreContext,
	infra::{
		action::{error::ActionError, LibraryAction},
		query::{LibraryQuery, QueryError, QueryResult},
	},
	library::Library,
	ops::{
		grants::bucket::{backend, BucketUrl},
		spaces::store,
	},
};

struct Open {
	devices: OwnedMutexGuard<Devices>,
	incarnation: Incarnation,
	inbox: BucketAttachInbox<VolumeBucket>,
}

async fn inbox_for(
	context: &CoreContext,
	config: &DriveConfig,
) -> Result<BucketAttachInbox<VolumeBucket>, String> {
	let url = BucketUrl::parse(std::path::Path::new(&config.target))
		.ok_or_else(|| format!("{} is not a bucket URL", config.target))?;
	let volume = backend(&context.volume_manager, &url)
		.await
		.map_err(|e| e.to_string())?;
	Ok(BucketAttachInbox::new(
		VolumeBucket::new(volume),
		&url.key,
		Incarnation(config.incarnation),
	))
}

/// Which drive a retained [`Devices`] reads, as this device is configured
/// for it. A changed target, device id or incarnation is a different drive.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct DriveKey {
	library: Uuid,
	space: Uuid,
	target: String,
	device: String,
	incarnation: u32,
}

/// One `Devices` per drive for the life of the daemon. The verified chain
/// and head sightings live in it, so a fresh one per request would forget
/// the version it last verified (and could not repair past a garbage head)
/// and would never notice a fork whose other branch it had already seen.
/// Each operation holds the drive's lock until it finishes, because a
/// refresh replaces the retained state when it completes and two at once
/// would drop whichever sightings the other made.
static RETAINED: LazyLock<Mutex<HashMap<DriveKey, Arc<OpMutex<Devices>>>>> =
	LazyLock::new(|| Mutex::new(HashMap::new()));

fn retained(key: DriveKey, make: impl FnOnce() -> Devices) -> Arc<OpMutex<Devices>> {
	RETAINED
		.lock()
		.unwrap_or_else(|e| e.into_inner())
		.entry(key)
		.or_insert_with(|| Arc::new(OpMutex::new(make())))
		.clone()
}

async fn open(library: &Library, context: &CoreContext, space_id: Uuid) -> Result<Open, String> {
	drives::refuse_unless_enabled(context).await?;
	let open = drives::open(library, context, space_id).await?;
	let inbox = inbox_for(context, &open.config).await?;
	let key = DriveKey {
		library: library.id(),
		space: space_id,
		target: open.config.target.clone(),
		device: open.config.device_id.clone(),
		incarnation: open.config.incarnation,
	};
	Ok(Open {
		devices: retained(key, || Devices::for_drive(&open.drive))
			.lock_owned()
			.await,
		incarnation: Incarnation(open.config.incarnation),
		inbox,
	})
}

/// Installs the device list chain as the verifier every backup read and
/// restore checks root authors against. All readers share one set of
/// sightings for the daemon's lifetime, so a removal one read saw still
/// bounds roots after the store serves an older device list head.
pub fn install_device_list_verifier() {
	static SIGHTINGS: LazyLock<Arc<Sightings>> = LazyLock::new(Arc::default);
	super::restore::set_device_list_verifier(Arc::new(|store, keys, checkpoint| {
		Arc::new(
			ChainMembership::with_sightings(store, keys, SIGHTINGS.clone())
				.with_checkpoint(checkpoint),
		)
	}));
}

/// Brings this device's keyring up to every epoch the drive published for
/// it, checked against the device list this daemon verified. Run it before
/// a backup reads or writes, so a rotation reaches this device before it
/// writes again under the old key. Returns how many epochs it added.
pub async fn sync_keys(
	library: &Library,
	context: &CoreContext,
	space_id: Uuid,
) -> Result<usize, String> {
	let open = open(library, context, space_id).await?;
	open.devices.refresh().await.map_err(|e| e.to_string())?;
	open.devices.import_keys().await.map_err(|e| e.to_string())
}

async fn library(
	context: &CoreContext,
	session: &crate::infra::api::SessionContext,
) -> QueryResult<Arc<Library>> {
	let id = session
		.current_library_id
		.ok_or_else(|| QueryError::Internal("No library selected".to_string()))?;
	context
		.libraries()
		.await
		.get_library(id)
		.await
		.ok_or(QueryError::LibraryNotFound(id))
}

fn device_id(text: &str) -> Result<DeviceId, ActionError> {
	DeviceId::new(text).map_err(|e| ActionError::InvalidInput(e.to_string()))
}

fn internal(e: DeviceError) -> ActionError {
	match e {
		DeviceError::FingerprintMismatch
		| DeviceError::UnknownDevice(_)
		| DeviceError::Removed(_)
		| DeviceError::KeysDiffer(_)
		| DeviceError::SelfRemoval
		| DeviceError::HostedWraps
		| DeviceError::HostedRevocation
		| DeviceError::NotKept(_)
		| DeviceError::NotForked => ActionError::InvalidInput(e.to_string()),
		other => ActionError::Internal(other.to_string()),
	}
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SpaceDevicesInput {
	pub space_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ListedDevice {
	pub device_id: String,
	pub fingerprint: String,
	pub lessee: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct AttachRequestInfo {
	pub device_id: String,
	pub name: String,
	pub platform: String,
	/// Compare with the fingerprint the new device shows before approving.
	pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupDevicesOutput {
	/// Drive key epochs this call added to the local keyring.
	pub imported_epochs: u32,
	/// The version this device reads under, `None` while forked or before
	/// anything verified.
	pub version: Option<u32>,
	pub forked: bool,
	/// Whether the head is a valid version. A head that is not needs a
	/// repair, which the next change makes on its own.
	pub head_valid: bool,
	pub devices: Vec<ListedDevice>,
	pub pending: Vec<AttachRequestInfo>,
	/// This device's fingerprint, for a new device to confirm.
	pub own_fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupDevicesQuery {
	input: SpaceDevicesInput,
}

impl LibraryQuery for BackupDevicesQuery {
	type Input = SpaceDevicesInput;
	type Output = BackupDevicesOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let library = library(&context, &session).await?;
		let open = open(&library, &context, self.input.space_id)
			.await
			.map_err(QueryError::Internal)?;
		let err = |e: DeviceError| QueryError::Internal(e.to_string());
		let view = open.devices.refresh().await.map_err(err)?;
		// A device that never runs a change still needs rotated epochs, and
		// listing is where an idle device looks at the drive.
		let imported_epochs = match open.devices.import_keys().await {
			Ok(n) => n as u32,
			Err(e) => {
				warn!(space = %self.input.space_id, error = %e, "could not import published key epochs");
				0
			}
		};
		let drive = *open.devices.drive();
		let incarnation = open.incarnation;
		let current = view.current_list();
		let devices = current
			.map(|l| {
				l.devices
					.iter()
					.map(|e| ListedDevice {
						device_id: e.device_id.to_string(),
						fingerprint: Fingerprint::of(e, &drive, incarnation).to_string(),
						lessee: e.role.is_some(),
					})
					.collect()
			})
			.unwrap_or_default();
		let pending = open
			.devices
			.pending_attach_requests(&open.inbox)
			.await
			.map_err(err)?
			.into_iter()
			.filter(|r| current.is_none_or(|l| l.device(&r.device_id) != Some(&r.entry())))
			.map(|r| AttachRequestInfo {
				fingerprint: open.devices.fingerprint(&r).to_string(),
				device_id: r.device_id.to_string(),
				name: r.name,
				platform: r.platform,
			})
			.collect();
		Ok(BackupDevicesOutput {
			imported_epochs,
			version: current.map(|l| l.version.0),
			forked: view.forked(),
			head_valid: view.head_verdict == sd_backup::devices::chain::Verdict::Valid,
			devices,
			pending,
			own_fingerprint: open
				.devices
				.own_fingerprint()
				.await
				.map_err(err)?
				.to_string(),
		})
	}
}

crate::register_library_query!(BackupDevicesQuery, "backup.devices.list");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupJoinInput {
	pub space_id: Uuid,
	/// The bucket URL of the drive to join, as `backup.create` took it.
	pub target: String,
	/// A name the approving device shows.
	pub name: String,
	pub platform: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupJoinOutput {
	pub device_id: String,
	/// Show this so the person approving can compare it.
	pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupJoinAction {
	input: BackupJoinInput,
}

impl LibraryAction for BackupJoinAction {
	type Input = BackupJoinInput;
	type Output = BackupJoinOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if input.target.trim().is_empty() {
			return Err("a target bucket URL is required".into());
		}
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		drives::refuse_unless_enabled(&context)
			.await
			.map_err(ActionError::InvalidInput)?;
		let space = store::find(&library, &context, self.input.space_id)
			.await
			.map_err(ActionError::InvalidInput)?;
		let config = match drives::load_config(&context, &space)
			.await
			.map_err(ActionError::Internal)?
		{
			Some(existing) if existing.target != self.input.target => {
				return Err(ActionError::InvalidInput(format!(
					"space already backs up to {}",
					existing.target
				)))
			}
			Some(existing) => existing,
			None => DriveConfig {
				space_id: space.id,
				target: self.input.target.clone(),
				device_id: drives::this_device(&context).map_err(ActionError::Internal)?,
				incarnation: 1,
				excludes: default_excludes(),
				gc: Default::default(),
			},
		};
		let store = drives::store_for(&context, &config.target)
			.await
			.map_err(ActionError::InvalidInput)?;
		let chain = drives::chain_store(&context, &space).map_err(ActionError::Internal)?;
		let drive = drives::drive_for(store, &config, chain).map_err(ActionError::InvalidInput)?;
		let inbox = inbox_for(&context, &config)
			.await
			.map_err(ActionError::InvalidInput)?;
		let devices = Devices::for_drive(&drive);
		let request = devices
			.publish_attach_request(&inbox, &self.input.name, &self.input.platform)
			.await
			.map_err(internal)?;
		drives::save_config(&context, &space, &config)
			.await
			.map_err(ActionError::Internal)?;
		Ok(BackupJoinOutput {
			device_id: request.device_id.to_string(),
			fingerprint: devices.fingerprint(&request).to_string(),
		})
	}

	fn action_kind(&self) -> &'static str {
		"backup.devices.join"
	}
}

crate::register_library_action!(BackupJoinAction, "backup.devices.join");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupFinishAttachInput {
	pub space_id: Uuid,
	/// The fingerprint the approving device shows for itself.
	pub approver_fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupFinishAttachOutput {
	pub epochs: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupFinishAttachAction {
	input: BackupFinishAttachInput,
}

impl LibraryAction for BackupFinishAttachAction {
	type Input = BackupFinishAttachInput;
	type Output = BackupFinishAttachOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let approver: Fingerprint = self
			.input
			.approver_fingerprint
			.parse()
			.map_err(|_| ActionError::InvalidInput("not a fingerprint".into()))?;
		let open = open(&library, &context, self.input.space_id)
			.await
			.map_err(ActionError::InvalidInput)?;
		let epochs = open
			.devices
			.finish_attach(&approver)
			.await
			.map_err(internal)?;
		open.inbox
			.remove(open.devices.device())
			.await
			.map_err(internal)?;
		Ok(BackupFinishAttachOutput {
			epochs: epochs as u32,
		})
	}

	fn action_kind(&self) -> &'static str {
		"backup.devices.finish_attach"
	}
}

crate::register_library_action!(BackupFinishAttachAction, "backup.devices.finish_attach");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupApproveInput {
	pub space_id: Uuid,
	pub device_id: String,
	/// The fingerprint the new device shows, as the person confirmed it.
	pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DeviceListVersionOutput {
	pub version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupApproveAction {
	input: BackupApproveInput,
}

impl LibraryAction for BackupApproveAction {
	type Input = BackupApproveInput;
	type Output = DeviceListVersionOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let confirmed: Fingerprint = self
			.input
			.fingerprint
			.parse()
			.map_err(|_| ActionError::InvalidInput("not a fingerprint".into()))?;
		let id = device_id(&self.input.device_id)?;
		let open = open(&library, &context, self.input.space_id)
			.await
			.map_err(ActionError::InvalidInput)?;
		let request = open
			.devices
			.pending_attach_requests(&open.inbox)
			.await
			.map_err(internal)?
			.into_iter()
			.find(|r| r.device_id == id)
			.ok_or_else(|| ActionError::InvalidInput(format!("no attach request from {id}")))?;
		let version = open
			.devices
			.approve(&request, &confirmed)
			.await
			.map_err(internal)?;
		Ok(DeviceListVersionOutput { version: version.0 })
	}

	fn action_kind(&self) -> &'static str {
		"backup.devices.approve"
	}
}

crate::register_library_action!(BackupApproveAction, "backup.devices.approve");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupRevokeInput {
	pub space_id: Uuid,
	pub device_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupRevokeOutput {
	pub version: u32,
	/// Revocation on a bucket is complete only once its write credentials
	/// are rotated.
	pub rotate_bucket_credentials: bool,
	/// Rotate the drive key so new objects are out of the device's reach.
	pub rotate_drive_key: bool,
	/// The repair root the revoke committed over a root the removal refuses.
	pub root_repair: Option<BackupRootRepair>,
}

/// A repair root that supersedes a refused root head.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupRootRepair {
	pub version: u32,
	/// The last valid root, whose files the repair keeps.
	pub parent_version: u32,
	/// Devices whose changes above that root were left out. Their content
	/// stays in the superseded root until retention removes it.
	pub left_out: Vec<String>,
}

impl From<RootRepair> for BackupRootRepair {
	fn from(r: RootRepair) -> Self {
		let mut left_out: Vec<String> =
			r.excluded.into_iter().map(|(_, d)| d.to_string()).collect();
		left_out.sort();
		left_out.dedup();
		Self {
			version: r.version.0,
			parent_version: r.parent_version.0,
			left_out,
		}
	}
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRevokeAction {
	input: BackupRevokeInput,
}

impl LibraryAction for BackupRevokeAction {
	type Input = BackupRevokeInput;
	type Output = BackupRevokeOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let id = device_id(&self.input.device_id)?;
		let open = open(&library, &context, self.input.space_id)
			.await
			.map_err(ActionError::InvalidInput)?;
		let out = open
			.devices
			.revoke_device(&id, None)
			.await
			.map_err(internal)?;
		Ok(BackupRevokeOutput {
			version: out.version.0,
			rotate_bucket_credentials: out.rotate_bucket_credentials,
			rotate_drive_key: out.rotate_drive_key,
			root_repair: out.repaired_root.map(Into::into),
		})
	}

	fn action_kind(&self) -> &'static str {
		"backup.devices.revoke"
	}
}

crate::register_library_action!(BackupRevokeAction, "backup.devices.revoke");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupRotateInput {
	pub space_id: Uuid,
	/// Devices that keep access, besides this one. Every listed device must
	/// be named; revoke a device to cut it off.
	pub keep: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupRotateOutput {
	pub epoch: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRotateAction {
	input: BackupRotateInput,
}

impl LibraryAction for BackupRotateAction {
	type Input = BackupRotateInput;
	type Output = BackupRotateOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let keep = self
			.input
			.keep
			.iter()
			.map(|k| device_id(k))
			.collect::<Result<Vec<_>, _>>()?;
		let open = open(&library, &context, self.input.space_id)
			.await
			.map_err(ActionError::InvalidInput)?;
		let epoch = open.devices.rotate(&keep).await.map_err(internal)?;
		Ok(BackupRotateOutput { epoch: epoch.0 })
	}

	fn action_kind(&self) -> &'static str {
		"backup.devices.rotate"
	}
}

crate::register_library_action!(BackupRotateAction, "backup.devices.rotate");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupRepairOutput {
	/// The version committed, or `None` when the head was already valid.
	pub version: Option<u32>,
	/// Whether the commit was a fork recovery.
	pub recovered_fork: bool,
	/// The device a faulty head was attributed to and removed.
	pub removed: Option<String>,
	/// The repair root committed over a root head the device list refuses.
	pub root_repair: Option<BackupRootRepair>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupRepairInput {
	pub space_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRepairAction {
	input: BackupRepairInput,
}

impl LibraryAction for BackupRepairAction {
	type Input = BackupRepairInput;
	type Output = BackupRepairOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let open = open(&library, &context, self.input.space_id)
			.await
			.map_err(ActionError::InvalidInput)?;
		let mut out = BackupRepairOutput {
			version: None,
			recovered_fork: false,
			removed: None,
			root_repair: None,
		};
		// A device list repair leaves the root head for the next call.
		for _ in 0..2 {
			match open.devices.repair(None).await {
				Ok(RepairOutcome::HeadValid) => break,
				Ok(RepairOutcome::Committed {
					version, removed, ..
				}) => {
					out.version = Some(version.0);
					out.removed = removed.map(|d| d.to_string());
				}
				Ok(RepairOutcome::RootSuperseded(repair)) => {
					out.root_repair = Some(repair.into());
					break;
				}
				Err(DeviceError::Forked) => {
					let (_, version) = open
						.devices
						.resolve_fork(None, None)
						.await
						.map_err(internal)?;
					out.version = Some(version.0);
					out.recovered_fork = true;
					break;
				}
				Err(e) => return Err(internal(e)),
			}
		}
		Ok(out)
	}

	fn action_kind(&self) -> &'static str {
		"backup.devices.repair"
	}
}

crate::register_library_action!(BackupRepairAction, "backup.devices.repair");

#[cfg(test)]
mod tests {
	use sd_backup::{
		keys::MemKeyProvider,
		store::{bucket::BucketStore, memory::MemBucket, BackupStore},
	};
	use sd_backup_format::ids::DriveId;

	use super::*;

	fn key(target: &str) -> DriveKey {
		DriveKey {
			library: Uuid::nil(),
			space: Uuid::from_u128(7),
			target: target.into(),
			device: "a".into(),
			incarnation: 1,
		}
	}

	fn fresh() -> Devices {
		let store: Arc<dyn BackupStore> =
			Arc::new(BucketStore::new(Arc::new(MemBucket::new()), "t"));
		Devices::new(
			store,
			Arc::new(MemKeyProvider::new()),
			DriveId::from_bytes(*Uuid::now_v7().as_bytes()).unwrap(),
			Incarnation(1),
			DeviceId::new("a").unwrap(),
		)
	}

	#[test]
	fn a_drive_keeps_one_devices_across_requests() {
		let first = retained(key("s3://b/one"), fresh);
		let again = retained(key("s3://b/one"), || panic!("rebuilt a retained drive"));
		assert!(Arc::ptr_eq(&first, &again));
		let moved = retained(key("s3://b/two"), fresh);
		assert!(!Arc::ptr_eq(&first, &moved));
	}

	#[tokio::test]
	async fn operations_on_one_drive_run_one_at_a_time() {
		let held = retained(key("s3://b/serial"), fresh).lock_owned().await;
		let other = retained(key("s3://b/serial"), fresh);
		assert!(other.try_lock().is_err());
		let elsewhere = retained(key("s3://b/other"), fresh);
		assert!(elsewhere.try_lock().is_ok());
		drop(held);
		assert!(other.try_lock().is_ok());
	}

	#[test]
	fn device_errors_map_to_input_or_internal() {
		assert!(matches!(
			internal(DeviceError::FingerprintMismatch),
			ActionError::InvalidInput(_)
		));
		assert!(matches!(
			internal(DeviceError::NotForked),
			ActionError::InvalidInput(_)
		));
		assert!(matches!(device_id(""), Err(ActionError::InvalidInput(_))));
	}
}
