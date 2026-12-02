//! # Account, sign-in and sign-out
//!
//! An [`Account`] is one person's Spacedrive Cloud identity on this machine:
//! the account's device key pair, a registry device in each org it signed
//! in to, and a refresh token per org. Access tokens live in memory only.
//!
//! Sign-in is the device authorization grant ([`SignIn`]). Because the
//! server cannot yet bind a new sign-in to an existing registry record, a
//! fresh sign-in is always a new registry device with fresh keys. What
//! happens to the old record's keys runs in four phases across every org at
//! once, because the key pair is per account and shared by every org:
//!
//! 1. decide, for each org with an old record, whether any drive it holds
//!    keys for is at risk (fail-safe test, [`crate::risk`]); an org whose
//!    old record this sign-in cannot revoke counts as at risk;
//! 2. copy the old keys and the at-risk drives' keyrings to `cloud_retired_`
//!    names, and read every copy back;
//! 3. only then revoke the old records of the other orgs and delete the old
//!    `cloud_device_` and `cloud_drive_` entries;
//! 4. last, store the new device's keys.
//!
//! A run that stops partway starts again at phase 1 and never deletes before
//! every copy is confirmed.
//!
//! Signing out only drops tokens. Removing the device revokes every record
//! this account holds and deletes all of its entries, after the at-risk
//! test and the user's typed confirmation for each drive at risk.
//!
//! A report that the current record in one org was revoked turns that
//! record into an old one, as sign-in would. A revoked token cannot fetch a
//! fresh device list, so every drive of that org counts as at risk and its
//! keyring moves to \`cloud_retired_\` names under the revoked record. The
//! account key pair is shared by every org, so it is deleted only when no
//! live record in another org still uses it. Drives in other orgs are never
//! touched: a revoke in one org must not cost keys held for another.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use ed25519_dalek::{Signer, SigningKey};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;
use tracing::{info, warn};
use zeroize::Zeroizing;

use sd_backup::devices::{chain::Verdict, Devices};
use sd_backup::keys::DeviceKeys;
use sd_backup_format::{
	b64,
	ids::{DeviceId, DriveId, Incarnation},
	keys::Keyring,
	model::{DeviceList, RecoveryBlob},
};

use crate::http::{CloudConfig, Http, Request, Response};
use crate::keyring::{
	decode_ring, decode_signing, decode_wrapping, generate_device_keys, signing_public,
	wrapping_public,
};
use crate::proof::{self, Purpose};
use crate::risk::{assess, AtRiskDrive, DriveState, RiskInputs, RiskReason};
use crate::secrets::{names, AccountIndex, DriveEntry, Index, Retired, SecretStore};
use crate::store::{store_for, ReadOnlyKeys};
use crate::wire;
use crate::{CloudError, Result};

/// Seconds before expiry at which an access token is refreshed.
const REFRESH_EARLY: u64 = 30;

/// The user's answers before a step that may delete the last copy of a
/// drive's keys.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Confirmation {
	/// The user confirmed the action as a whole.
	pub confirmed: bool,
	/// For each at-risk drive (format drive id), the name the user typed.
	pub typed: BTreeMap<String, String>,
}

impl Confirmation {
	pub fn covers(&self, drive: &AtRiskDrive) -> bool {
		self.typed.get(&drive.drive_id) == Some(&drive.name)
	}
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OrgStatus {
	pub org: String,
	pub device_id: String,
	pub signed_in: bool,
	pub device_removed: bool,
	pub registered: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccountStatus {
	pub account_id: String,
	pub orgs: Vec<OrgStatus>,
	pub drives: Vec<String>,
	pub retired_records: Vec<String>,
	/// Orgs where the server revoked this device's record.
	pub removed_from: Vec<String>,
}

/// What a pass over retired records did.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ClearReport {
	/// Drives whose retired entries were deleted.
	pub cleared: Vec<String>,
	/// Old records this pass revoked.
	pub revoked: Vec<String>,
	/// Drives whose keys may now exist only on this machine, because the
	/// server revoked the record that held them.
	pub only_here: Vec<AtRiskDrive>,
}

#[derive(Default)]
struct State {
	access: BTreeMap<String, (String, u64)>,
	/// Refresh tokens not yet stored, during the sign-in phases.
	pending_refresh: BTreeMap<String, String>,
	removed: BTreeSet<String>,
}

pub struct Account {
	http: Arc<Http>,
	secrets: Arc<dyn SecretStore>,
	id: String,
	keys: DeviceKeys,
	state: Mutex<State>,
	refresh_lock: AsyncMutex<()>,
}

impl std::fmt::Debug for Account {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "Account({})", self.id)
	}
}

/// A drive's keys as this machine holds them.
pub struct HeldDrive {
	pub own: DeviceId,
	pub incarnation: Incarnation,
	pub ring: Keyring,
}

impl Account {
	/// Accounts on this machine that hold a refresh token in some org.
	pub async fn signed_in(secrets: &dyn SecretStore) -> Result<Vec<String>> {
		Ok(Index::load(secrets)
			.await?
			.accounts
			.into_iter()
			.filter(|(_, a)| !a.sessions.is_empty())
			.map(|(id, _)| id)
			.collect())
	}

	/// Opens an account this machine signed in to before.
	pub async fn open(
		http: Arc<Http>,
		secrets: Arc<dyn SecretStore>,
		account_id: &str,
	) -> Result<Arc<Account>> {
		let sign = secrets
			.get(&names::device_sign(account_id))
			.await?
			.ok_or(CloudError::NotSignedIn)?;
		let wrap = secrets
			.get(&names::device_wrap(account_id))
			.await?
			.ok_or(CloudError::NotSignedIn)?;
		let keys = DeviceKeys {
			signing: decode_signing(&sign)?,
			wrapping: decode_wrapping(&wrap)?,
		};
		let index = Index::load(secrets.as_ref()).await?;
		let removed = index
			.accounts
			.get(account_id)
			.map(|a| a.device_removed.clone())
			.unwrap_or_default();
		Ok(Arc::new(Account {
			http,
			secrets,
			id: account_id.to_string(),
			keys,
			state: Mutex::new(State {
				removed,
				..State::default()
			}),
			refresh_lock: AsyncMutex::new(()),
		}))
	}

	pub fn id(&self) -> &str {
		&self.id
	}

	pub fn http(&self) -> &Arc<Http> {
		&self.http
	}

	pub fn secrets(&self) -> &Arc<dyn SecretStore> {
		&self.secrets
	}

	pub fn device_keys(&self) -> DeviceKeys {
		self.keys.clone()
	}

	pub fn signing_key(&self) -> SigningKey {
		self.keys.signing.clone()
	}

	pub fn signing_public_key(&self) -> [u8; 32] {
		signing_public(&self.keys)
	}

	pub fn wrapping_public_key(&self) -> [u8; 32] {
		wrapping_public(&self.keys)
	}

	/// This account's device fingerprint, for the user to compare when
	/// another device approves this one.
	pub fn fingerprint(&self) -> crate::fingerprint::CloudFingerprint {
		crate::fingerprint::CloudFingerprint::of(
			&self.signing_public_key(),
			&self.wrapping_public_key(),
		)
	}

	pub async fn index(&self) -> Result<AccountIndex> {
		Ok(Index::load(self.secrets.as_ref())
			.await?
			.accounts
			.get(&self.id)
			.cloned()
			.unwrap_or_default())
	}

	pub(crate) async fn update_index<R>(
		&self,
		f: impl FnOnce(&mut AccountIndex) -> R,
	) -> Result<R> {
		let _guard = crate::secrets::INDEX_LOCK.lock().await;
		let mut index = Index::load(self.secrets.as_ref()).await?;
		let r = f(index.accounts.entry(self.id.clone()).or_default());
		index.save(self.secrets.as_ref()).await?;
		Ok(r)
	}

	pub async fn status(&self) -> Result<AccountStatus> {
		let idx = self.index().await?;
		Ok(AccountStatus {
			account_id: self.id.clone(),
			orgs: idx
				.orgs
				.iter()
				.map(|(org, dev)| OrgStatus {
					org: org.clone(),
					device_id: dev.clone(),
					signed_in: idx.sessions.contains(org),
					device_removed: idx.device_removed.contains(org),
					registered: idx.registered.contains(org),
				})
				.collect(),
			drives: idx.drives.keys().cloned().collect(),
			retired_records: idx.retired.keys().cloned().collect(),
			removed_from: idx.device_removed.iter().cloned().collect(),
		})
	}

	/// The registry device this account uses in `org`.
	pub async fn device_in(&self, org: &str) -> Result<String> {
		self.index()
			.await?
			.orgs
			.get(org)
			.cloned()
			.ok_or_else(|| CloudError::NoSession(org.to_string()))
	}

	fn is_removed(&self, org: &str) -> bool {
		self.state
			.lock()
			.expect("account state")
			.removed
			.contains(org)
	}

	/// The current record in `org` was revoked. The org's record becomes an
	/// old record whose drives are all at risk: their keyrings are copied to
	/// retired names and read back before the current entries go. The
	/// account key pair stays while a live record in another org uses it.
	/// Failures here delete nothing that is not already copied; the org stays
	/// marked so every later call fails fast.
	async fn mark_device_removed(&self, org: &str) {
		{
			let mut st = self.state.lock().expect("account state");
			st.removed.insert(org.to_string());
			st.access.remove(org);
		}
		warn!(org, "this device was removed from the organization");
		if let Err(e) = self.retire_revoked(org).await {
			warn!(error = %e, "kept the removed record's entries in place");
		}
	}

	async fn retire_revoked(&self, org: &str) -> Result<()> {
		let idx = self.index().await?;
		let Some(revoked) = idx.orgs.get(org).cloned() else {
			return Ok(());
		};
		let drives: Vec<(String, DriveEntry)> = idx
			.drives
			.iter()
			.filter(|(_, e)| e.org == org)
			.map(|(d, e)| (d.clone(), e.clone()))
			.collect();
		let mut kept = BTreeMap::new();
		for (drive, entry) in &drives {
			let fid = self.secrets.get(&names::format_id(&self.id, drive)).await?;
			let ring = self.secrets.get(&names::keyring(&self.id, drive)).await?;
			let (Some(fid), Some(ring)) = (fid, ring) else {
				continue;
			};
			self.copy_confirmed(&names::retired_format_id(&self.id, &revoked, drive), &fid)
				.await?;
			self.copy_confirmed(&names::retired_keyring(&self.id, &revoked, drive), &ring)
				.await?;
			kept.insert(drive.clone(), entry.clone());
		}
		let (o, r) = (org.to_string(), revoked.clone());
		self.update_index(move |a| {
			let entry = a.retired.entry(r).or_insert_with(|| Retired {
				org: o,
				..Retired::default()
			});
			entry.revoked = true;
			entry.drives.extend(kept);
		})
		.await?;
		let others = idx.orgs.keys().any(|o| o != org);
		let r = revoked.clone();
		self.update_index(move |a| {
			if let Some(e) = a.retired.get_mut(&r) {
				e.current_keys = others;
			}
		})
		.await?;

		self.secrets
			.delete(&names::device_id(&self.id, org))
			.await?;
		for (drive, _) in &drives {
			self.secrets
				.delete(&names::format_id(&self.id, drive))
				.await?;
			self.secrets
				.delete(&names::keyring(&self.id, drive))
				.await?;
		}
		let mut map = self.refresh_map().await?;
		if map.remove(org).is_some() {
			let bytes = Zeroizing::new(serde_json::to_vec(&map).expect("map serializes"));
			self.secrets.set(&names::refresh(&self.id), &bytes).await?;
		}
		let others_live = self
			.update_index(|a| {
				a.drives.retain(|_, e| e.org != org);
				a.orgs.remove(org);
				a.sessions.remove(org);
				a.registered.remove(org);
				a.device_removed.insert(org.to_string());
				!a.orgs.is_empty()
			})
			.await?;
		if !others_live {
			self.secrets.delete(&names::device_sign(&self.id)).await?;
			self.secrets.delete(&names::device_wrap(&self.id)).await?;
			self.secrets.delete(&names::refresh(&self.id)).await?;
		}
		Ok(())
	}

	async fn refresh_map(&self) -> Result<BTreeMap<String, String>> {
		match self.secrets.get(&names::refresh(&self.id)).await? {
			Some(bytes) => serde_json::from_slice(&bytes)
				.map_err(|_| CloudError::Decode("refresh token map".into())),
			None => Ok(BTreeMap::new()),
		}
	}

	async fn store_refresh(&self, org: &str, token: &str) -> Result<()> {
		let mut map = self.refresh_map().await?;
		map.insert(org.to_string(), token.to_string());
		let bytes = Zeroizing::new(serde_json::to_vec(&map).expect("map serializes"));
		self.secrets.set(&names::refresh(&self.id), &bytes).await?;
		Ok(())
	}

	async fn access_token(&self, org: &str) -> Result<String> {
		let now = self.http.clock().now();
		if let Some((token, exp)) = self.state.lock().expect("account state").access.get(org) {
			if now + REFRESH_EARLY < *exp {
				return Ok(token.clone());
			}
		}
		self.refresh(org).await
	}

	/// Rotates the refresh token for `org`. The new refresh token is stored
	/// durably before the new access token is used, so a crash in between
	/// costs at most a new sign-in, never a spent token reused.
	pub async fn refresh(&self, org: &str) -> Result<String> {
		let _guard = self.refresh_lock.lock().await;
		let now = self.http.clock().now();
		if let Some((token, exp)) = self.state.lock().expect("account state").access.get(org) {
			if now + REFRESH_EARLY < *exp {
				return Ok(token.clone());
			}
		}
		let pending = self
			.state
			.lock()
			.expect("account state")
			.pending_refresh
			.get(org)
			.cloned();
		let token = match pending.clone() {
			Some(t) => t,
			None => self
				.refresh_map()
				.await?
				.get(org)
				.cloned()
				.ok_or_else(|| CloudError::NoSession(org.to_string()))?,
		};
		let path = format!("/v1/orgs/{org}/devices/refresh");
		let resp = self
			.http
			.send(
				Request::new(Method::POST, path)
					.json(&wire::RefreshRequest {
						refresh_token: token,
					})
					.proof(&self.keys.signing, Purpose::Refresh),
			)
			.await;
		let resp: wire::RefreshResponse = match resp.and_then(|r| r.parse()) {
			Ok(r) => r,
			Err(CloudError::DeviceRevoked) => {
				self.mark_device_removed(org).await;
				return Err(CloudError::DeviceRevoked);
			}
			Err(e) if e.code() == Some("invalid_grant") => return Err(CloudError::Unauthorized),
			Err(e) => return Err(e),
		};
		if pending.is_some() {
			self.state
				.lock()
				.expect("account state")
				.pending_refresh
				.insert(org.to_string(), resp.refresh_token.clone());
		} else {
			self.store_refresh(org, &resp.refresh_token).await?;
		}
		self.state.lock().expect("account state").access.insert(
			org.to_string(),
			(resp.access_token.clone(), now + resp.expires_in),
		);
		Ok(resp.access_token)
	}

	/// Sends an authenticated request in `org`, refreshing the access token
	/// once on a 401.
	pub async fn call(&self, org: &str, req: Request<'_>) -> Result<Response> {
		if self.is_removed(org) {
			return Err(CloudError::DeviceRevoked);
		}
		let token = self.access_token(org).await?;
		let mut result = self.http.send(req.clone().bearer(&token)).await;
		if matches!(result, Err(CloudError::Unauthorized)) {
			self.state.lock().expect("account state").access.remove(org);
			let token = self.refresh(org).await?;
			result = self.http.send(req.bearer(&token)).await;
		}
		if matches!(result, Err(CloudError::DeviceRevoked)) {
			self.mark_device_removed(org).await;
		}
		result
	}

	pub async fn me(&self, org: &str) -> Result<wire::Me> {
		self.call(org, Request::new(Method::GET, "/v1/me"))
			.await?
			.parse()
	}

	/// The org's registry. With `include_revoked`, revoked records come back
	/// with `revoked_at` set.
	pub async fn registry(
		&self,
		org: &str,
		include_revoked: bool,
	) -> Result<Vec<wire::DeviceResource>> {
		let path = if include_revoked {
			format!("/v1/orgs/{org}/devices?include_revoked=true")
		} else {
			format!("/v1/orgs/{org}/devices")
		};
		Ok(self
			.call(org, Request::new(Method::GET, path))
			.await?
			.parse::<wire::DeviceRegistry>()?
			.devices)
	}

	/// Revokes one registry record. A record that is already gone counts as
	/// revoked.
	async fn revoke_record(&self, org: &str, device: &str) -> Result<()> {
		let path = format!("/v1/orgs/{org}/devices/{device}");
		match self.call(org, Request::new(Method::DELETE, path)).await {
			Ok(_) => Ok(()),
			Err(e) if e.status() == Some(404) => Ok(()),
			Err(e) => Err(e),
		}
	}

	/// Adds the wrapping key to this device's record. Safe to call again.
	pub async fn ensure_registered(&self, org: &str) -> Result<()> {
		let idx = self.index().await?;
		if idx.registered.contains(org) {
			return Ok(());
		}
		let device = idx
			.orgs
			.get(org)
			.cloned()
			.ok_or_else(|| CloudError::NoSession(org.to_string()))?;
		let wrap = self.wrapping_public_key();
		let msg = proof::register_message(org, &self.id, &wrap)
			.ok_or_else(|| CloudError::Refused("an id is too long to sign".into()))?;
		let body = wire::RegisterKeys {
			wrapping_public_key: b64::encode(&wrap),
			proof: b64::encode(&self.keys.signing.sign(&msg).to_bytes()),
			peer_node_id: None,
			peer_node_proof: None,
		};
		let path = format!("/v1/orgs/{org}/devices/{device}/keys");
		match self
			.call(
				org,
				Request::new(Method::PUT, path)
					.json(&body)
					.proof(&self.keys.signing, Purpose::RegisterKeys),
			)
			.await
		{
			Ok(_) => {}
			Err(e) if e.code() == Some("conflict") => {}
			Err(e) => return Err(e),
		}
		self.update_index(|a| {
			a.registered.insert(org.to_string());
		})
		.await
	}

	/// The keys this account holds for `drive` under its current record.
	pub(crate) async fn held(&self, drive: &str) -> Result<Option<HeldDrive>> {
		self.held_under(
			&names::format_id(&self.id, drive),
			&names::keyring(&self.id, drive),
		)
		.await
	}

	async fn held_under(&self, fid_name: &str, ring_name: &str) -> Result<Option<HeldDrive>> {
		let (Some(fid), Some(ring)) = (
			self.secrets.get(fid_name).await?,
			self.secrets.get(ring_name).await?,
		) else {
			return Ok(None);
		};
		let own = DeviceId::new(String::from_utf8_lossy(&fid).to_string())?;
		let (incarnation, ring) = decode_ring(&ring)?;
		Ok(Some(HeldDrive {
			own,
			incarnation,
			ring,
		}))
	}

	/// The fail-safe at-risk test for one drive and one held key set. Every
	/// input is fetched now, and every failure counts as risk.
	pub(crate) async fn assess_drive(
		self: &Arc<Self>,
		drive_id: &str,
		entry: &DriveEntry,
		held: &HeldDrive,
		current: Option<(DeviceId, bool)>,
	) -> Option<RiskReason> {
		let org = entry.org.as_str();
		let Ok(drive) = DriveId::parse(drive_id) else {
			return Some(RiskReason::ListUnverified);
		};
		let Ok(idx) = self.index().await else {
			return Some(RiskReason::Unreachable);
		};
		let mut retired = BTreeSet::new();
		for (old, r) in &idx.retired {
			if r.drives.contains_key(drive_id) {
				let name = names::retired_format_id(&self.id, old, drive_id);
				match self.secrets.get(&name).await {
					Ok(Some(fid)) => {
						if let Ok(id) = DeviceId::new(String::from_utf8_lossy(&fid).to_string()) {
							if id != held.own {
								retired.insert(id);
							}
						}
					}
					_ => return Some(RiskReason::Unreachable),
				}
			}
		}
		let state = match self
			.call(
				org,
				Request::new(
					Method::GET,
					format!("/v1/orgs/{org}/drives/{}", entry.resource_id),
				),
			)
			.await
			.and_then(|r| r.parse::<wire::DriveResource>())
		{
			Ok(d) => DriveState::Live(Incarnation(d.incarnation.unwrap_or(0))),
			Err(e) if matches!(e.code(), Some("drive_not_found") | Some("not_found")) => {
				DriveState::Deleted
			}
			Err(_) => DriveState::Unknown,
		};
		let list = self.verified_list(org, entry, drive, held).await;
		let live: Option<BTreeSet<[u8; 32]>> = self.registry(org, true).await.ok().map(|devices| {
			devices
				.into_iter()
				.filter(|d| d.revoked_at.is_none())
				.filter_map(|d| b64::decode_array::<32>(&d.signing_public_key).ok())
				.collect()
		});
		let blob: Option<RecoveryBlob> = self
			.call(
				org,
				Request::new(
					Method::GET,
					format!("/v1/orgs/{org}/drives/{}/recovery", entry.resource_id),
				),
			)
			.await
			.and_then(|r| r.parse())
			.ok();
		let Some(newest) = held.ring.current().map(|(e, _)| e) else {
			return Some(RiskReason::ListUnverified);
		};
		assess(&RiskInputs {
			incarnation: held.incarnation,
			state,
			list: list.as_ref(),
			own: &held.own,
			retired: &retired,
			current: current.as_ref().map(|(d, a)| (d, *a)),
			live_keys: live.as_ref(),
			blob: blob.as_ref(),
			newest_epoch: newest,
		})
	}

	/// Fetches the device-list head and verifies it under `held`'s keyring.
	/// `None` on any failure, a fork, or a head with no valid verdict.
	async fn verified_list(
		self: &Arc<Self>,
		org: &str,
		entry: &DriveEntry,
		drive: DriveId,
		held: &HeldDrive,
	) -> Option<DeviceList> {
		let store = store_for(self, org, &entry.resource_id, None);
		let keys = Arc::new(ReadOnlyKeys {
			drive,
			incarnation: held.incarnation,
			ring: held.ring.clone(),
		});
		let devices = Devices::new(store, keys, drive, held.incarnation, held.own.clone());
		let view = devices.refresh().await.ok()?;
		let (head, _) = view.head.as_ref()?;
		if view.head_verdict != Verdict::Valid || view.forked() || view.current() != Some(*head) {
			return None;
		}
		view.current_list().cloned()
	}

	/// Every drive the current record holds keys for that is at risk.
	async fn at_risk_attached(self: &Arc<Self>) -> Result<Vec<AtRiskDrive>> {
		let idx = self.index().await?;
		let mut out = Vec::new();
		for (drive, entry) in &idx.drives {
			let Some(held) = self.held(drive).await? else {
				continue;
			};
			if let Some(reason) = self.assess_drive(drive, entry, &held, None).await {
				out.push(AtRiskDrive {
					org: entry.org.clone(),
					drive_id: drive.clone(),
					name: entry.name.clone(),
					reason,
				});
			}
		}
		Ok(out)
	}

	/// Every drive kept under a retired record that is still at risk.
	async fn at_risk_retired(self: &Arc<Self>) -> Result<Vec<AtRiskDrive>> {
		let idx = self.index().await?;
		let mut out = Vec::new();
		for (old, r) in &idx.retired {
			for (drive, entry) in &r.drives {
				let held = self
					.held_under(
						&names::retired_format_id(&self.id, old, drive),
						&names::retired_keyring(&self.id, old, drive),
					)
					.await?;
				let Some(held) = held else { continue };
				let current = self.current_in(&idx, drive).await;
				if let Some(reason) = self.assess_drive(drive, entry, &held, current).await {
					if !out.iter().any(|d: &AtRiskDrive| &d.drive_id == drive) {
						out.push(AtRiskDrive {
							org: entry.org.clone(),
							drive_id: drive.clone(),
							name: entry.name.clone(),
							reason,
						});
					}
				}
			}
		}
		Ok(out)
	}

	/// The current record's format id in `drive` and whether it is
	/// attached, meaning its keyring was fetched from its own wraps and
	/// verified.
	async fn current_in(&self, idx: &AccountIndex, drive: &str) -> Option<(DeviceId, bool)> {
		let fid = self
			.secrets
			.get(&names::format_id(&self.id, drive))
			.await
			.ok()??;
		let id = DeviceId::new(String::from_utf8_lossy(&fid).to_string()).ok()?;
		Some((id, idx.drives.contains_key(drive)))
	}

	/// Ends this account's session on this machine. Keys and keyrings stay.
	/// Drives at risk need the user to type their names first, because
	/// until the server can bind a new sign-in to this record, this device
	/// cannot approve anyone again.
	pub async fn sign_out(self: &Arc<Self>, confirm: &Confirmation) -> Result<Vec<AtRiskDrive>> {
		let risky = self.at_risk_attached().await?;
		let missing: Vec<AtRiskDrive> = risky
			.iter()
			.filter(|d| !confirm.covers(d))
			.cloned()
			.collect();
		if !missing.is_empty() {
			return Err(CloudError::ConfirmationRequired(missing));
		}
		self.secrets.delete(&names::refresh(&self.id)).await?;
		self.secrets.delete(&names::access(&self.id)).await?;
		self.state.lock().expect("account state").access.clear();
		self.update_index(|a| a.sessions.clear()).await?;
		info!(account = %self.id, "signed out of Spacedrive Cloud");
		Ok(risky)
	}

	/// Revokes this device everywhere and deletes every entry this account
	/// has on this machine.
	///
	/// Each drive at risk needs its name typed, and the action as a whole
	/// needs `confirm.confirmed`. Retired records are revoked before their
	/// entries go, and before this device's own records, whose revoke ends
	/// the tokens the other revokes need. If the server cannot be reached
	/// the call fails with [`CloudError::RevokeUnreachable`] unless
	/// `finish_offline` says the user confirmed a second time.
	pub async fn remove_device(
		self: &Arc<Self>,
		confirm: &Confirmation,
		finish_offline: bool,
	) -> Result<()> {
		let mut risky = self.at_risk_attached().await?;
		for d in self.at_risk_retired().await? {
			if !risky.iter().any(|r| r.drive_id == d.drive_id) {
				risky.push(d);
			}
		}
		let missing: Vec<AtRiskDrive> = risky.into_iter().filter(|d| !confirm.covers(d)).collect();
		if !missing.is_empty() {
			return Err(CloudError::ConfirmationRequired(missing));
		}
		if !confirm.confirmed {
			return Err(CloudError::Refused(
				"confirm removing this device first".into(),
			));
		}
		let idx = self.index().await?;
		let mut unreachable = false;
		for (old, r) in &idx.retired {
			if r.revoked {
				continue;
			}
			if let Err(e) = self.revoke_record(&r.org, old).await {
				warn!(error = %e, "could not revoke a retired record");
				unreachable = true;
			}
		}
		for (org, device) in &idx.orgs {
			match self.revoke_record(org, device).await {
				Ok(()) | Err(CloudError::DeviceRevoked) => {}
				Err(e) => {
					warn!(error = %e, "could not revoke this device");
					unreachable = true;
				}
			}
		}
		if unreachable && !finish_offline {
			return Err(CloudError::RevokeUnreachable);
		}
		let mut doomed = vec![
			names::refresh(&self.id),
			names::access(&self.id),
			names::device_sign(&self.id),
			names::device_wrap(&self.id),
		];
		for org in idx.orgs.keys() {
			doomed.push(names::device_id(&self.id, org));
		}
		for drive in idx
			.drives
			.keys()
			.chain(idx.detached.iter())
			.chain(idx.pending.keys())
		{
			doomed.push(names::format_id(&self.id, drive));
			doomed.push(names::keyring(&self.id, drive));
		}
		for (old, r) in &idx.retired {
			doomed.push(names::retired_sign(&self.id, old));
			doomed.push(names::retired_wrap(&self.id, old));
			for drive in r.drives.keys() {
				doomed.push(names::retired_format_id(&self.id, old, drive));
				doomed.push(names::retired_keyring(&self.id, old, drive));
			}
		}
		for name in doomed {
			self.secrets.delete(&name).await?;
		}
		{
			let _guard = crate::secrets::INDEX_LOCK.lock().await;
			let mut index = Index::load(self.secrets.as_ref()).await?;
			index.accounts.remove(&self.id);
			index.save(self.secrets.as_ref()).await?;
		}
		*self.state.lock().expect("account state") = State::default();
		info!(account = %self.id, "removed this device from Spacedrive Cloud");
		Ok(())
	}

	/// Clears what retired records keep, as far as the fail-safe test
	/// allows, judged against this account's current record.
	///
	/// A retired record the server reports revoked loses its signing and
	/// wrapping keys at once, since no sign-in can bind to it again; its
	/// keyrings stay, marked revoked, while their drives are at risk. A
	/// drive no longer at risk loses its entries under every retired record.
	/// A retired record left with no drives is revoked, then its keys go.
	pub async fn clear_retired(self: &Arc<Self>) -> Result<ClearReport> {
		let mut report = ClearReport::default();
		let idx = self.index().await?;
		let mut revoked_now: BTreeSet<String> = BTreeSet::new();
		let orgs: BTreeSet<&String> = idx.retired.values().map(|r| &r.org).collect();
		for org in orgs {
			let Ok(registry) = self.registry(org, true).await else {
				continue;
			};
			for (old, r) in idx.retired.iter().filter(|(_, r)| &r.org == org) {
				let gone = registry
					.iter()
					.any(|d| &d.id == old && d.revoked_at.is_some());
				if gone && !r.revoked {
					revoked_now.insert(old.clone());
				}
			}
		}
		for old in &revoked_now {
			self.secrets
				.delete(&names::retired_sign(&self.id, old))
				.await?;
			self.secrets
				.delete(&names::retired_wrap(&self.id, old))
				.await?;
			let r = self
				.update_index(|a| {
					a.retired.get_mut(old).map(|r| {
						r.revoked = true;
						r.clone()
					})
				})
				.await?;
			if let Some(r) = r {
				for (drive, entry) in r.drives {
					report.only_here.push(AtRiskDrive {
						org: entry.org.clone(),
						drive_id: drive,
						name: entry.name,
						reason: RiskReason::SoleHolder,
					});
				}
			}
		}

		let idx = self.index().await?;
		let mut clear: BTreeSet<String> = BTreeSet::new();
		for (old, r) in &idx.retired {
			for (drive, entry) in &r.drives {
				if clear.contains(drive) {
					continue;
				}
				let held = self
					.held_under(
						&names::retired_format_id(&self.id, old, drive),
						&names::retired_keyring(&self.id, old, drive),
					)
					.await?;
				let Some(held) = held else {
					clear.insert(drive.clone());
					continue;
				};
				let current = self.current_in(&idx, drive).await;
				if self
					.assess_drive(drive, entry, &held, current)
					.await
					.is_none()
				{
					clear.insert(drive.clone());
				}
			}
		}
		for drive in &clear {
			for (old, r) in &idx.retired {
				if r.drives.contains_key(drive) {
					self.secrets
						.delete(&names::retired_format_id(&self.id, old, drive))
						.await?;
					self.secrets
						.delete(&names::retired_keyring(&self.id, old, drive))
						.await?;
				}
			}
			report.cleared.push(drive.clone());
		}
		report.only_here.retain(|d| !clear.contains(&d.drive_id));
		let emptied = self
			.update_index(|a| {
				for r in a.retired.values_mut() {
					r.drives.retain(|d, _| !clear.contains(d));
				}
				a.retired
					.iter()
					.filter(|(_, r)| r.drives.is_empty())
					.map(|(old, r)| (old.clone(), r.clone()))
					.collect::<Vec<_>>()
			})
			.await?;
		for (old, r) in emptied {
			if !r.revoked {
				if let Err(e) = self.revoke_record(&r.org, &old).await {
					warn!(error = %e, "retired record stays until it can be revoked");
					continue;
				}
				report.revoked.push(old.clone());
			}
			self.secrets
				.delete(&names::retired_sign(&self.id, &old))
				.await?;
			self.secrets
				.delete(&names::retired_wrap(&self.id, &old))
				.await?;
			self.update_index(|a| {
				a.retired.remove(&old);
			})
			.await?;
		}
		Ok(report)
	}

	/// Phases 1 to 4 of a fresh sign-in, see the module docs. `self` holds
	/// the new keys in memory and the new token for `org` in pending state.
	async fn adopt(self: &Arc<Self>, org: &str, device: &str) -> Result<()> {
		let idx = self.index().await?;
		let old_sign = self.secrets.get(&names::device_sign(&self.id)).await?;
		let old_wrap = self.secrets.get(&names::device_wrap(&self.id)).await?;

		struct Decision {
			org: String,
			old: String,
			kept: bool,
			at_risk: Vec<String>,
		}
		let mut decisions = Vec::new();
		for (o, old) in &idx.orgs {
			if old == device {
				continue;
			}
			let can_revoke = o == org;
			let mut at_risk = Vec::new();
			for (drive, entry) in idx.drives.iter().filter(|(_, e)| &e.org == o) {
				let Some(held) = self.held(drive).await? else {
					continue;
				};
				let risky =
					!can_revoke || self.assess_drive(drive, entry, &held, None).await.is_some();
				if risky {
					at_risk.push(drive.clone());
				}
			}
			decisions.push(Decision {
				org: o.clone(),
				old: old.clone(),
				kept: !can_revoke || !at_risk.is_empty(),
				at_risk,
			});
		}

		for d in decisions.iter().filter(|d| d.kept) {
			if let (Some(sign), Some(wrap)) = (&old_sign, &old_wrap) {
				self.copy_confirmed(&names::retired_sign(&self.id, &d.old), sign)
					.await?;
				self.copy_confirmed(&names::retired_wrap(&self.id, &d.old), wrap)
					.await?;
			}
			let mut kept = BTreeMap::new();
			for drive in &d.at_risk {
				let fid = self.secrets.get(&names::format_id(&self.id, drive)).await?;
				let ring = self.secrets.get(&names::keyring(&self.id, drive)).await?;
				let (Some(fid), Some(ring)) = (fid, ring) else {
					continue;
				};
				self.copy_confirmed(&names::retired_format_id(&self.id, &d.old, drive), &fid)
					.await?;
				self.copy_confirmed(&names::retired_keyring(&self.id, &d.old, drive), &ring)
					.await?;
				kept.insert(drive.clone(), idx.drives[drive].clone());
			}
			let (org, old) = (d.org.clone(), d.old.clone());
			self.update_index(move |a| {
				let r = a.retired.entry(old).or_insert_with(|| Retired {
					org,
					..Retired::default()
				});
				r.drives.extend(kept);
			})
			.await?;
		}

		for d in decisions.iter().filter(|d| !d.kept) {
			self.revoke_record(&d.org, &d.old).await?;
		}
		for d in &decisions {
			self.secrets
				.delete(&names::device_id(&self.id, &d.org))
				.await?;
			for (drive, _) in idx.drives.iter().filter(|(_, e)| e.org == d.org) {
				self.secrets
					.delete(&names::format_id(&self.id, drive))
					.await?;
				self.secrets
					.delete(&names::keyring(&self.id, drive))
					.await?;
			}
		}
		let gone: BTreeSet<String> = decisions.iter().map(|d| d.org.clone()).collect();
		self.update_index(|a| {
			a.drives.retain(|_, e| !gone.contains(&e.org));
			a.orgs.retain(|o, _| !gone.contains(o));
			a.sessions.retain(|o| !gone.contains(o));
			a.registered.retain(|o| !gone.contains(o));
			a.device_removed.retain(|o| !gone.contains(o));
		})
		.await?;
		self.secrets.delete(&names::device_sign(&self.id)).await?;
		self.secrets.delete(&names::device_wrap(&self.id)).await?;

		self.secrets
			.set(
				&names::device_sign(&self.id),
				&Zeroizing::new(self.keys.signing.to_bytes().to_vec()),
			)
			.await?;
		self.secrets
			.set(
				&names::device_wrap(&self.id),
				&Zeroizing::new(self.keys.wrapping.to_bytes().to_vec()),
			)
			.await?;
		self.secrets
			.set(&names::device_id(&self.id, org), device.as_bytes())
			.await?;
		let token = self
			.state
			.lock()
			.expect("account state")
			.pending_refresh
			.remove(org)
			.ok_or_else(|| CloudError::NoSession(org.to_string()))?;
		let map = BTreeMap::from([(org.to_string(), token)]);
		self.secrets
			.set(
				&names::refresh(&self.id),
				&Zeroizing::new(serde_json::to_vec(&map).expect("map serializes")),
			)
			.await?;
		self.update_index(|a| {
			a.orgs.insert(org.to_string(), device.to_string());
			a.sessions = BTreeSet::from([org.to_string()]);
			a.device_removed.remove(org);
			for r in a.retired.values_mut() {
				r.current_keys = false;
			}
		})
		.await?;
		self.state.lock().expect("account state").removed.clear();
		Ok(())
	}

	/// Writes a copy and reads it back before anything may be deleted.
	async fn copy_confirmed(&self, name: &str, value: &[u8]) -> Result<()> {
		self.secrets.set(name, value).await?;
		match self.secrets.get(name).await? {
			Some(back) if back.as_slice() == value => Ok(()),
			_ => Err(CloudError::Refused(format!(
				"the copy of {name} did not read back; nothing was deleted"
			))),
		}
	}

	/// Starts a fresh device grant for a new account session.
	pub async fn start_sign_in(
		config: CloudConfig,
		secrets: Arc<dyn SecretStore>,
		name: &str,
		platform: &str,
	) -> Result<SignIn> {
		Self::start_sign_in_with(Arc::new(Http::new(config)), secrets, name, platform).await
	}

	pub async fn start_sign_in_with(
		http: Arc<Http>,
		secrets: Arc<dyn SecretStore>,
		name: &str,
		platform: &str,
	) -> Result<SignIn> {
		SignIn::start(
			http,
			secrets,
			generate_device_keys(),
			None,
			None,
			name,
			platform,
		)
		.await
	}

	/// Starts a device grant that binds a new session in `org` to this
	/// device's existing record there, so its keys, format ids and drive
	/// attachments carry over with no approval. The server accepts it only
	/// for a non-revoked record, with a proof by that record's key.
	pub async fn start_rebind(
		self: &Arc<Self>,
		org: &str,
		name: &str,
		platform: &str,
	) -> Result<SignIn> {
		if self.is_removed(org) {
			return Err(CloudError::DeviceRevoked);
		}
		let device = self.device_in(org).await?;
		SignIn::start(
			self.http.clone(),
			self.secrets.clone(),
			self.keys.clone(),
			Some(self.clone()),
			Some(device),
			name,
			platform,
		)
		.await
	}

	/// Starts a device grant that registers this account's existing keys in
	/// one more org.
	pub async fn start_add_org(self: &Arc<Self>, name: &str, platform: &str) -> Result<SignIn> {
		SignIn::start(
			self.http.clone(),
			self.secrets.clone(),
			self.keys.clone(),
			Some(self.clone()),
			None,
			name,
			platform,
		)
		.await
	}
}

/// A device grant in progress. Show [`SignIn::user_code`] and
/// [`SignIn::verification_uri`], then [`SignIn::finish`].
pub struct SignIn {
	http: Arc<Http>,
	secrets: Arc<dyn SecretStore>,
	keys: DeviceKeys,
	existing: Option<Arc<Account>>,
	rebind: Option<String>,
	auth: wire::DeviceAuthorization,
	deadline: u64,
	interval: u64,
}

impl SignIn {
	async fn start(
		http: Arc<Http>,
		secrets: Arc<dyn SecretStore>,
		keys: DeviceKeys,
		existing: Option<Arc<Account>>,
		rebind: Option<String>,
		name: &str,
		platform: &str,
	) -> Result<SignIn> {
		let body = wire::DeviceAuthorizationRequest {
			name: name.to_string(),
			platform: platform.to_string(),
			client_version: http.config().client_version.clone(),
			public_key: b64::encode(&signing_public(&keys)),
			device_id: rebind.clone(),
		};
		let mut req = Request::new(Method::POST, "/v1/oauth/device_authorization").json(&body);
		if rebind.is_some() {
			req = req.proof(&keys.signing, Purpose::Rebind);
		}
		let auth: wire::DeviceAuthorization = http.json(req).await?;
		let now = http.clock().now();
		Ok(SignIn {
			deadline: now + auth.expires_in,
			interval: auth.interval.max(1),
			http,
			secrets,
			keys,
			existing,
			rebind,
			auth,
		})
	}

	pub fn user_code(&self) -> &str {
		&self.auth.user_code
	}

	pub fn verification_uri(&self) -> &str {
		&self.auth.verification_uri
	}

	/// Unix seconds after which the code is dead.
	pub fn expires_at(&self) -> u64 {
		self.deadline
	}

	/// This device's fingerprint, for the approval page.
	pub fn fingerprint(&self) -> crate::fingerprint::CloudFingerprint {
		crate::fingerprint::CloudFingerprint::of(
			&signing_public(&self.keys),
			&wrapping_public(&self.keys),
		)
	}

	/// Polls once. `None` while the user has not answered yet.
	pub async fn poll(&mut self) -> Result<Option<Arc<Account>>> {
		if self.http.clock().now() >= self.deadline {
			return Err(CloudError::GrantExpired);
		}
		let resp = self
			.http
			.send(
				Request::new(Method::POST, "/v1/oauth/token")
					.json(&wire::TokenRequest {
						grant_type: wire::DEVICE_CODE_GRANT.into(),
						device_code: self.auth.device_code.clone(),
					})
					.proof(&self.keys.signing, Purpose::GrantExchange),
			)
			.await;
		let token: wire::TokenResponse = match resp.and_then(|r| r.parse()) {
			Ok(t) => t,
			Err(e) => {
				return match e.code() {
					Some("authorization_pending") => Ok(None),
					Some("slow_down") => {
						self.interval += 5;
						Ok(None)
					}
					Some("access_denied") => Err(CloudError::GrantDenied),
					Some("expired_token") => Err(CloudError::GrantExpired),
					_ => Err(e),
				};
			}
		};
		self.complete(token).await.map(Some)
	}

	/// Polls at the server's interval until the user answers or the code
	/// expires.
	pub async fn finish(mut self) -> Result<Arc<Account>> {
		loop {
			if let Some(account) = self.poll().await? {
				return Ok(account);
			}
			self.http
				.clock()
				.sleep(std::time::Duration::from_secs(self.interval))
				.await;
		}
	}

	async fn complete(&mut self, token: wire::TokenResponse) -> Result<Arc<Account>> {
		let org = token.organization_id.clone();
		let me: wire::Me = self
			.http
			.json(Request::new(Method::GET, "/v1/me").bearer(&token.access_token))
			.await?;
		let now = self.http.clock().now();
		if let Some(account) = &self.existing {
			if me.user.id != account.id {
				return Err(CloudError::Refused(
					"the grant was approved by a different account".into(),
				));
			}
			if self.rebind.as_ref().is_some_and(|d| *d != token.device_id) {
				return Err(CloudError::Refused(
					"the server did not bind the sign-in to this device".into(),
				));
			}
			account.store_refresh(&org, &token.refresh_token).await?;
			account
				.secrets
				.set(
					&names::device_id(&account.id, &org),
					token.device_id.as_bytes(),
				)
				.await?;
			account.state.lock().expect("account state").access.insert(
				org.clone(),
				(token.access_token.clone(), now + token.expires_in),
			);
			account
				.update_index(|a| {
					a.orgs.insert(org.clone(), token.device_id.clone());
					a.sessions.insert(org.clone());
					a.device_removed.remove(&org);
				})
				.await?;
			account
				.state
				.lock()
				.expect("account state")
				.removed
				.remove(&org);
			if let Err(e) = account.ensure_registered(&org).await {
				warn!(error = %e, "could not register the wrapping key yet");
			}
			return Ok(account.clone());
		}
		let account = Arc::new(Account {
			http: self.http.clone(),
			secrets: self.secrets.clone(),
			id: me.user.id.clone(),
			keys: self.keys.clone(),
			state: Mutex::new(State {
				access: BTreeMap::from([(
					org.clone(),
					(token.access_token.clone(), now + token.expires_in),
				)]),
				pending_refresh: BTreeMap::from([(org.clone(), token.refresh_token.clone())]),
				removed: BTreeSet::new(),
			}),
			refresh_lock: AsyncMutex::new(()),
		});
		account.adopt(&org, &token.device_id).await?;
		if let Err(e) = account.ensure_registered(&org).await {
			warn!(error = %e, "could not register the wrapping key yet");
		}
		if let Err(e) = account.clear_retired().await {
			warn!(error = %e, "retired entries stay until the next pass");
		}
		info!(account = %account.id, org, "signed in to Spacedrive Cloud");
		Ok(account)
	}
}
