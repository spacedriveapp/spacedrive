//! The Cloud provider against the in-process mock: sign-in, registration,
//! drives, key requests and approval, and every path that deletes keys or
//! revokes a record.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use reqwest::Method;
use sd_backup::store::{BackupStore, CommitContext, CommitOutcome, Head, StoreError};
use sd_backup_cloud::{
	account::{Account, Confirmation},
	broker::{
		ApprovalOutOfRange, CloudBroker, CredentialError, CredentialRequest, NoBroker,
		StorageCredentialBroker, UserApproval,
	},
	clock::{Clock, FakeClock},
	http::{CloudConfig, Http, Request},
	mock::{Fault, MappingKind, MockCloud},
	proof::{self, Purpose},
	recovery::{is_recovery_missing, RecoveryProofKey, RecoveryUpload},
	risk::RiskReason,
	secrets::{MemSecretStore, SecretStore},
	store::CloudStore,
	wire::{Access, RecoveryBlob},
	CloudError,
};
use sd_backup_format::{
	ids::{DriveId, Epoch, Incarnation},
	keys::{DriveKey, Keyring},
	object::name_of,
	recovery::RecoveryKey,
};

struct World {
	mock: MockCloud,
	clock: Arc<FakeClock>,
	http: Arc<Http>,
	user: String,
	org: String,
}

async fn world() -> World {
	let clock = Arc::new(FakeClock::new(1_800_000_000));
	let mock = MockCloud::start(clock.clone()).await;
	let user = mock.add_user("jane@example.com", "Jane");
	let org = mock.add_org("Jane's files");
	mock.add_member(&org, &user, "owner");
	let http = Arc::new(Http::with_clock(
		CloudConfig::new(mock.origin.clone(), "2.0.0"),
		clock.clone(),
	));
	World {
		mock,
		clock,
		http,
		user,
		org,
	}
}

async fn sign_in(w: &World, secrets: &Arc<MemSecretStore>, org: &str) -> Arc<Account> {
	let mut s = Account::start_sign_in_with(w.http.clone(), secrets.clone(), "Laptop", "linux")
		.await
		.unwrap();
	assert!(s.poll().await.unwrap().is_none(), "pending before approval");
	w.mock.approve_grant(s.user_code(), &w.user, org);
	w.clock.advance(5);
	s.finish().await.unwrap()
}

fn approval(secs: u64) -> UserApproval {
	UserApproval::granted(Duration::from_secs(secs)).unwrap()
}

fn drive_id(n: u8) -> DriveId {
	DriveId::parse(&format!("01938a5e-7c3b-7d4e-8f12-3456789abc{n:02x}")).unwrap()
}

fn typed(drive: &DriveId, name: &str) -> Confirmation {
	Confirmation {
		confirmed: true,
		typed: [(drive.to_string(), name.to_string())].into(),
	}
}

fn has(secrets: &MemSecretStore, prefix: &str) -> bool {
	secrets.names().iter().any(|n| n.starts_with(prefix))
}

/// Two machines of one user, the second attached to a drive the first made.
async fn two_devices(
	w: &World,
	drive: DriveId,
) -> (
	Arc<MemSecretStore>,
	Arc<Account>,
	Arc<MemSecretStore>,
	Arc<Account>,
) {
	let sa = Arc::new(MemSecretStore::default());
	let a = sign_in(w, &sa, &w.org).await;
	let res = a.create_drive(&w.org, drive, "Photos").await.unwrap();
	let sb = Arc::new(MemSecretStore::default());
	let b = sign_in(w, &sb, &w.org).await;
	let req = b
		.request_keys(&w.org, &res.id, &drive.to_string(), "Photos")
		.await
		.unwrap();
	let pending = a.pending_key_requests(&drive.to_string()).await.unwrap();
	let shown = pending[0].fingerprint.clone().unwrap();
	assert_eq!(shown, b.fingerprint().to_string());
	a.approve_key_request(&drive.to_string(), &req.id, &shown)
		.await
		.unwrap();
	b.finish_attach(&drive.to_string(), &a.fingerprint().to_string())
		.await
		.unwrap();
	(sa, a, sb, b)
}

#[tokio::test]
async fn sign_in_registers_the_device_and_stores_per_account_secrets() {
	let w = world().await;
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	assert_eq!(a.id(), w.user);
	let dev = a.device_in(&w.org).await.unwrap();
	let row = w.mock.device(&dev).unwrap();
	assert_eq!(row.signing_public_key, a.signing_public_key());
	assert_eq!(row.wrapping_public_key, Some(a.wrapping_public_key()));
	for name in [
		format!("cloud_account_{}_refresh", w.user),
		format!("cloud_device_{}_sign", w.user),
		format!("cloud_device_{}_wrap", w.user),
		format!("cloud_device_{}_{}_id", w.user, w.org),
	] {
		assert!(secrets.names().contains(&name), "missing {name}");
	}
	assert!(!has(&secrets, "cloud_retired_"));
	let reopened = Account::open(w.http.clone(), secrets.clone(), &w.user)
		.await
		.unwrap();
	assert_eq!(reopened.signing_public_key(), a.signing_public_key());
	assert!(w
		.mock
		.requests()
		.iter()
		.all(|r| r.headers.iter().all(|(k, _)| k != "origin")));
}

#[tokio::test]
async fn grant_polling_handles_slow_down_denial_and_expiry() {
	let w = world().await;
	let secrets = Arc::new(MemSecretStore::default());
	let mut s = Account::start_sign_in_with(w.http.clone(), secrets.clone(), "Laptop", "linux")
		.await
		.unwrap();
	assert!(s.poll().await.unwrap().is_none());
	assert!(
		s.poll().await.unwrap().is_none(),
		"slow_down answers as still pending"
	);
	w.clock.advance(700);
	assert!(matches!(s.poll().await, Err(CloudError::GrantExpired)));

	let mut s = Account::start_sign_in_with(w.http.clone(), secrets.clone(), "Laptop", "linux")
		.await
		.unwrap();
	w.mock.deny_grant(s.user_code());
	assert!(matches!(s.poll().await, Err(CloudError::GrantDenied)));
}

#[tokio::test]
async fn refresh_rotates_and_stores_the_token_before_use() {
	let w = world().await;
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	let name = format!("cloud_account_{}_refresh", w.user);
	let before = secrets_value(&secrets, &name).await;
	w.clock.advance(400);
	a.list_drives(&w.org).await.unwrap();
	let after = secrets_value(&secrets, &name).await;
	assert_ne!(before, after);
	let refreshes = w
		.mock
		.requests()
		.iter()
		.filter(|r| r.path.ends_with("/devices/refresh"))
		.count();
	assert_eq!(refreshes, 1);
}

async fn secrets_value(s: &MemSecretStore, name: &str) -> Vec<u8> {
	use sd_backup_cloud::secrets::SecretStore;
	s.get(name).await.unwrap().unwrap().to_vec()
}

#[tokio::test]
async fn approval_checks_the_fingerprint_and_lists_the_new_device() {
	let w = world().await;
	let drive = drive_id(1);
	let sa = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &sa, &w.org).await;
	let res = a.create_drive(&w.org, drive, "Photos").await.unwrap();
	let sb = Arc::new(MemSecretStore::default());
	let b = sign_in(&w, &sb, &w.org).await;
	let req = b
		.request_keys(&w.org, &res.id, &drive.to_string(), "Photos")
		.await
		.unwrap();
	let wrong = a.fingerprint().to_string();
	assert!(matches!(
		a.approve_key_request(&drive.to_string(), &req.id, &wrong)
			.await,
		Err(CloudError::FingerprintMismatch)
	));
	assert!(w
		.mock
		.drive(&drive.to_string())
		.unwrap()
		.wraps
		.keys()
		.all(|(f, _)| f != &req.format_device_id));
	let v = a
		.approve_key_request(&drive.to_string(), &req.id, &b.fingerprint().to_string())
		.await
		.unwrap();
	assert_eq!(v.0, 2);
	let again = a
		.approve_key_request(&drive.to_string(), &req.id, &b.fingerprint().to_string())
		.await
		.unwrap();
	assert_eq!(
		again.0, 2,
		"a rerun after approval lists without a second version"
	);
	assert!(matches!(
		b.finish_attach(&drive.to_string(), &b.fingerprint().to_string())
			.await,
		Err(CloudError::FingerprintMismatch) | Err(CloudError::Device(_))
	));
	assert_eq!(
		b.finish_attach(&drive.to_string(), &a.fingerprint().to_string())
			.await
			.unwrap(),
		1
	);
	let row = w.mock.drive(&drive.to_string()).unwrap();
	assert_eq!(
		row.mappings[&req.format_device_id].kind,
		MappingKind::Attach
	);
	assert!(b
		.index()
		.await
		.unwrap()
		.drives
		.contains_key(&drive.to_string()));
	assert!(matches!(
		b.request_keys(&w.org, &res.id, &drive.to_string(), "Photos")
			.await,
		Err(CloudError::Refused(_))
	));
}

#[tokio::test]
async fn sign_out_needs_typed_confirmation_only_for_drives_at_risk() {
	let w = world().await;
	let drive = drive_id(2);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Taxes").await.unwrap();
	match a.sign_out(&Confirmation::default()).await {
		Err(CloudError::ConfirmationRequired(d)) => {
			assert_eq!(d.len(), 1);
			assert_eq!(d[0].reason, RiskReason::SoleHolder);
		}
		other => panic!("{other:?}"),
	}
	a.sign_out(&typed(&drive, "Taxes")).await.unwrap();
	assert!(!has(&secrets, "cloud_account_"));
	assert!(has(&secrets, "cloud_drive_"), "keys stay after sign-out");

	let w = world().await;
	let (_, a, _, _) = two_devices(&w, drive_id(3)).await;
	a.sign_out(&Confirmation::default()).await.unwrap();
}

#[tokio::test]
async fn a_recovery_blob_covering_the_newest_epoch_clears_risk() {
	let w = world().await;
	let drive = drive_id(4);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Docs").await.unwrap();
	w.mock.set_recovery(&drive.to_string(), blob(1, &[1]));
	a.sign_out(&Confirmation::default()).await.unwrap();
}

fn blob(incarnation: u32, epochs: &[u32]) -> RecoveryBlob {
	RecoveryBlob {
		recovery_key_id: "rk".into(),
		incarnation: Incarnation(incarnation),
		epochs: epochs.iter().map(|e| Epoch(*e)).collect(),
		blob: vec![0; 64],
	}
}

#[tokio::test]
async fn signing_back_in_keeps_an_at_risk_drive_and_leaves_its_record() {
	let w = world().await;
	let drive = drive_id(5);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Taxes").await.unwrap();
	let old = a.device_in(&w.org).await.unwrap();
	a.sign_out(&typed(&drive, "Taxes")).await.unwrap();

	let a2 = sign_in(&w, &secrets, &w.org).await;
	assert_ne!(a2.device_in(&w.org).await.unwrap(), old);
	assert!(
		!w.mock.device(&old).unwrap().revoked,
		"an at-risk record is never revoked"
	);
	let u = &w.user;
	let d = drive.to_string();
	for name in [
		format!("cloud_retired_{u}_{old}_sign"),
		format!("cloud_retired_{u}_{old}_wrap"),
		format!("cloud_retired_{u}_{old}_{d}_format_id"),
		format!("cloud_retired_{u}_{old}_{d}_keyring"),
	] {
		assert!(secrets.names().contains(&name), "missing {name}");
	}
	assert!(!secrets
		.names()
		.contains(&format!("cloud_drive_{u}_{d}_keyring")));

	// The drive becomes recoverable another way, so the next pass clears the
	// retired entries and only then revokes the old record.
	w.mock.set_recovery(&d, blob(1, &[1]));
	let report = a2.clear_retired().await.unwrap();
	assert_eq!(report.cleared, vec![d.clone()]);
	assert_eq!(report.revoked, vec![old.clone()]);
	assert!(w.mock.device(&old).unwrap().revoked);
	assert!(!has(&secrets, "cloud_retired_"));
}

#[tokio::test]
async fn signing_back_in_revokes_the_old_record_when_no_drive_is_at_risk() {
	let w = world().await;
	let drive = drive_id(6);
	let (sa, a, _sb, _b) = two_devices(&w, drive).await;
	let old = a.device_in(&w.org).await.unwrap();
	a.sign_out(&Confirmation::default()).await.unwrap();
	let a2 = sign_in(&w, &sa, &w.org).await;
	assert!(w.mock.device(&old).unwrap().revoked);
	assert!(!has(&sa, "cloud_retired_"));
	assert!(!has(&sa, "cloud_drive_"));
	assert!(a2.index().await.unwrap().drives.is_empty());
}

#[tokio::test]
async fn an_org_this_sign_in_cannot_revoke_in_is_kept() {
	let w = world().await;
	let work = w.mock.add_org("Work");
	w.mock.add_member(&work, &w.user, "member");
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	let mut add = a.start_add_org("Laptop", "linux").await.unwrap();
	w.mock.approve_grant(add.user_code(), &w.user, &work);
	w.clock.advance(5);
	add.poll().await.unwrap().unwrap();
	let old_work = a.device_in(&work).await.unwrap();
	a.sign_out(&Confirmation::default()).await.unwrap();

	sign_in(&w, &secrets, &w.org).await;
	assert!(!w.mock.device(&old_work).unwrap().revoked);
	assert!(secrets
		.names()
		.contains(&format!("cloud_retired_{}_{old_work}_sign", w.user)));
}

#[tokio::test]
async fn a_failed_copy_stops_sign_in_before_anything_is_deleted() {
	let w = world().await;
	let drive = drive_id(7);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Taxes").await.unwrap();
	a.sign_out(&typed(&drive, "Taxes")).await.unwrap();
	let ring = format!("cloud_drive_{}_{}_keyring", w.user, drive);

	secrets.fail_on_set(Some("cloud_retired_"));
	let mut s = Account::start_sign_in_with(w.http.clone(), secrets.clone(), "Laptop", "linux")
		.await
		.unwrap();
	w.mock.approve_grant(s.user_code(), &w.user, &w.org);
	assert!(s.poll().await.is_err());
	assert!(
		secrets.names().contains(&ring),
		"nothing deleted before every copy is confirmed"
	);

	secrets.fail_on_set(None);
	w.clock.advance(5);
	sign_in(&w, &secrets, &w.org).await;
	assert!(secrets
		.names()
		.iter()
		.any(|n| n.starts_with("cloud_retired_") && n.ends_with("_keyring")));
}

#[tokio::test]
async fn an_old_record_revoked_by_an_admin_keeps_its_keyring() {
	let w = world().await;
	let drive = drive_id(8);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Taxes").await.unwrap();
	let old = a.device_in(&w.org).await.unwrap();
	a.sign_out(&typed(&drive, "Taxes")).await.unwrap();
	let a2 = sign_in(&w, &secrets, &w.org).await;

	w.mock.revoke_device(&old);
	let report = a2.clear_retired().await.unwrap();
	assert_eq!(report.only_here.len(), 1);
	let u = &w.user;
	assert!(!secrets
		.names()
		.contains(&format!("cloud_retired_{u}_{old}_sign")));
	assert!(!secrets
		.names()
		.contains(&format!("cloud_retired_{u}_{old}_wrap")));
	assert!(secrets
		.names()
		.contains(&format!("cloud_retired_{u}_{old}_{drive}_keyring")));
	assert!(a2.index().await.unwrap().retired[&old].revoked);
}

/// A revoke in one org must not cost the keys this machine holds for drives
/// in another org.
#[tokio::test]
async fn a_revoke_in_one_org_keeps_drives_in_another() {
	let w = world().await;
	let work = w.mock.add_org("Work");
	w.mock.add_member(&work, &w.user, "member");
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	let mut add = a.start_add_org("Laptop", "linux").await.unwrap();
	w.mock.approve_grant(add.user_code(), &w.user, &work);
	w.clock.advance(5);
	add.poll().await.unwrap().unwrap();

	let personal = drive_id(20);
	let shared = drive_id(21);
	a.create_drive(&w.org, personal, "Personal").await.unwrap();
	a.create_drive(&work, shared, "Team").await.unwrap();
	let dev_w = a.device_in(&work).await.unwrap();
	let u = w.user.clone();
	let p_ring = format!("cloud_drive_{u}_{personal}_keyring");
	let p_ring_before = secrets_value(&secrets, &p_ring).await;
	let w_ring_before = secrets_value(&secrets, &format!("cloud_drive_{u}_{shared}_keyring")).await;

	w.mock.revoke_device(&dev_w);
	assert!(matches!(
		a.list_drives(&work).await,
		Err(CloudError::DeviceRevoked)
	));

	assert_eq!(secrets_value(&secrets, &p_ring).await, p_ring_before);
	assert!(a
		.index()
		.await
		.unwrap()
		.drives
		.contains_key(&personal.to_string()));
	assert!(
		secrets.names().contains(&format!("cloud_device_{u}_sign")),
		"the live record in P still uses the key pair"
	);
	assert!(secrets.names().contains(&format!("cloud_device_{u}_wrap")));
	assert!(!secrets
		.names()
		.contains(&format!("cloud_device_{u}_{work}_id")));
	assert!(!secrets
		.names()
		.contains(&format!("cloud_drive_{u}_{shared}_keyring")));
	assert_eq!(
		secrets_value(
			&secrets,
			&format!("cloud_retired_{u}_{dev_w}_{shared}_keyring")
		)
		.await,
		w_ring_before
	);
	assert!(secrets
		.names()
		.contains(&format!("cloud_retired_{u}_{dev_w}_{shared}_format_id")));
	assert!(!secrets
		.names()
		.contains(&format!("cloud_retired_{u}_{dev_w}_sign")));
	let idx = a.index().await.unwrap();
	assert!(idx.retired[&dev_w].revoked);
	assert_eq!(a.status().await.unwrap().removed_from, vec![work.clone()]);

	a.list_drives(&w.org).await.unwrap();
	assert!(a.sign_out(&typed(&personal, "Personal")).await.is_ok());
}

#[tokio::test]
async fn a_revoke_of_the_only_record_drops_the_key_pair_and_keeps_keyrings() {
	let w = world().await;
	let drive = drive_id(22);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Taxes").await.unwrap();
	let dev = a.device_in(&w.org).await.unwrap();
	let u = w.user.clone();
	let ring = secrets_value(&secrets, &format!("cloud_drive_{u}_{drive}_keyring")).await;

	w.mock.revoke_device(&dev);
	assert!(matches!(
		a.list_drives(&w.org).await,
		Err(CloudError::DeviceRevoked)
	));

	assert!(!secrets.names().contains(&format!("cloud_device_{u}_sign")));
	assert!(!secrets.names().contains(&format!("cloud_device_{u}_wrap")));
	assert!(!has(&secrets, "cloud_drive_"));
	assert!(!has(&secrets, "cloud_account_"));
	assert_eq!(
		secrets_value(
			&secrets,
			&format!("cloud_retired_{u}_{dev}_{drive}_keyring")
		)
		.await,
		ring
	);

	// Signing in again is a new device; the kept keyring survives it.
	let a2 = sign_in(&w, &secrets, &w.org).await;
	assert_ne!(a2.device_in(&w.org).await.unwrap(), dev);
	assert!(secrets
		.names()
		.contains(&format!("cloud_retired_{u}_{dev}_{drive}_keyring")));
	assert!(a2.status().await.unwrap().removed_from.is_empty());
}

#[tokio::test]
async fn remove_device_confirms_revokes_then_deletes_everything() {
	let w = world().await;
	let drive = drive_id(10);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Taxes").await.unwrap();
	assert!(matches!(
		a.remove_device(&Confirmation::default(), false).await,
		Err(CloudError::ConfirmationRequired(_))
	));
	let mut c = typed(&drive, "Taxes");
	c.confirmed = false;
	assert!(matches!(
		a.remove_device(&c, false).await,
		Err(CloudError::Refused(_))
	));

	w.mock.inject(
		"DELETE /v1/orgs",
		Fault {
			status: 503,
			code: "storage_unconfigured".into(),
			retry_after: None,
		},
		100,
	);
	assert!(matches!(
		a.remove_device(&typed(&drive, "Taxes"), false).await,
		Err(CloudError::RevokeUnreachable)
	));
	assert!(has(&secrets, "cloud_drive_"));
	w.mock.inject(
		"DELETE /v1/orgs",
		Fault {
			status: 503,
			code: "x".into(),
			retry_after: None,
		},
		0,
	);

	let fresh = world().await;
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&fresh, &secrets, &fresh.org).await;
	a.create_drive(&fresh.org, drive, "Taxes").await.unwrap();
	let dev = a.device_in(&fresh.org).await.unwrap();
	a.remove_device(&typed(&drive, "Taxes"), false)
		.await
		.unwrap();
	assert!(fresh.mock.device(&dev).unwrap().revoked);
	assert!(secrets.names().iter().all(|n| n == "cloud_index"));
}

#[tokio::test]
async fn detach_is_gated_and_final() {
	let w = world().await;
	let drive = drive_id(11);
	let (_sa, _a, _sb, b) = two_devices(&w, drive).await;
	b.detach(&drive.to_string(), &Confirmation::default())
		.await
		.unwrap();
	let res = w.mock.drive(&drive.to_string()).unwrap().id;
	assert!(matches!(
		b.request_keys(&w.org, &res, &drive.to_string(), "Photos")
			.await,
		Err(CloudError::Refused(_))
	));

	let w = world().await;
	let drive = drive_id(12);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Solo").await.unwrap();
	assert!(matches!(
		a.detach(&drive.to_string(), &Confirmation::default()).await,
		Err(CloudError::ConfirmationRequired(_))
	));
}

#[tokio::test]
async fn drive_create_follows_the_incarnation_and_hides_the_name() {
	let w = world().await;
	let drive = drive_id(13);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Secret plans").await.unwrap();
	assert!(matches!(
		a.delete_drive(&drive.to_string(), "wrong").await,
		Err(CloudError::ConfirmationRequired(_))
	));
	a.delete_drive(&drive.to_string(), "Secret plans")
		.await
		.unwrap();
	let res = a.create_drive(&w.org, drive, "Secret plans").await.unwrap();
	assert_eq!(res.incarnation, Some(2));
	let leaked = w
		.mock
		.requests()
		.iter()
		.any(|r| r.body.contains("Secret plans") || r.path.contains("Secret"));
	assert!(!leaked, "the drive name leaves the device only sealed");
	assert_eq!(w.mock.drive(&drive.to_string()).unwrap().incarnation, 2);
}

#[tokio::test]
async fn rate_limits_honor_retry_after() {
	let w = world().await;
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	w.mock.inject(
		"GET /v1/orgs",
		Fault {
			status: 429,
			code: "too_many_requests".into(),
			retry_after: Some(7),
		},
		1,
	);
	a.list_drives(&w.org).await.unwrap();
	assert!(w.clock.slept().contains(&Duration::from_secs(7)));
}

#[tokio::test]
async fn the_broker_caps_lifetime_and_renews_after_half_life() {
	let w = world().await;
	let drive = drive_id(14);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Work").await.unwrap();
	let broker = CloudBroker::new(a.clone());
	let req = |ttl| CredentialRequest {
		drive,
		audience: sd_backup_cloud::drives::new_format_id(),
		audience_key: a.signing_public_key(),
		access: Access::ReadWrite,
		epoch: 0,
		ttl: Duration::from_secs(ttl),
		approval: approval(3600),
	};
	assert!(matches!(
		broker.mint(req(901)).await,
		Err(CredentialError::TtlTooLong)
	));
	let mut stale = req(600);
	stale.epoch = 3;
	assert!(matches!(
		broker.mint(stale).await,
		Err(CredentialError::NotAuthorityHolder)
	));
	let cred = broker.mint(req(600)).await.unwrap();
	assert!(!format!("{cred:?}").contains(cred.token.as_str()));
	assert!(matches!(
		broker.renew(&cred.id).await,
		Err(CredentialError::TooEarly)
	));
	w.clock.advance(301);
	let renewed = broker.renew(&cred.id).await.unwrap();
	broker
		.revoke(drive, &sd_backup_cloud::drives::new_format_id())
		.await
		.unwrap();
	assert!(renewed.expires_at > cred.expires_at);
	assert!(matches!(
		NoBroker.mint(req(60)).await,
		Err(CredentialError::Unavailable)
	));
}

#[tokio::test]
async fn interrupted_creates_and_key_requests_resume() {
	let w = world().await;
	let drive = drive_id(30);
	let sa = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &sa, &w.org).await;
	w.mock.inject(
		"heads/device-list",
		Fault {
			status: 503,
			code: "unavailable".into(),
			retry_after: None,
		},
		6,
	);
	assert!(a.create_drive(&w.org, drive, "Photos").await.is_err());
	let res = a.create_drive(&w.org, drive, "Photos").await.unwrap();
	assert_eq!(res.incarnation, Some(1));

	let sb = Arc::new(MemSecretStore::default());
	let b = sign_in(&w, &sb, &w.org).await;
	let first = b
		.request_keys(&w.org, &res.id, &drive.to_string(), "Photos")
		.await
		.unwrap();
	let again = b
		.request_keys(&w.org, &res.id, &drive.to_string(), "Photos")
		.await
		.unwrap();
	assert_eq!(first.id, again.id);
	assert_eq!(first.format_device_id, again.format_device_id);
	a.approve_key_request(&drive.to_string(), &first.id, &b.fingerprint().to_string())
		.await
		.unwrap();
	b.finish_attach(&drive.to_string(), &a.fingerprint().to_string())
		.await
		.unwrap();
}

#[tokio::test]
async fn revoking_one_audience_keeps_another_renewable() {
	let w = world().await;
	let drive = drive_id(31);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Work").await.unwrap();
	let broker = CloudBroker::new(a.clone());
	let x = sd_backup_cloud::drives::new_format_id();
	let y = sd_backup_cloud::drives::new_format_id();
	let mint = |aud: sd_backup_format::ids::DeviceId| CredentialRequest {
		drive,
		audience: aud,
		audience_key: a.signing_public_key(),
		access: Access::ReadWrite,
		epoch: 0,
		ttl: Duration::from_secs(600),
		approval: approval(3600),
	};
	broker.mint(mint(x.clone())).await.unwrap();
	let cy = broker.mint(mint(y)).await.unwrap();
	broker.revoke(drive, &x).await.unwrap();
	w.clock.advance(301);
	broker.renew(&cy.id).await.unwrap();
}

fn proof_form(r: &sd_backup_cloud::mock::Recorded) -> (bool, bool) {
	let has = |n: &str| r.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(n));
	(
		has(proof::PROOF_HEADER),
		has(proof::PROOF_CLAIMS_HEADER) && has(proof::PROOF_SIGNATURE_HEADER),
	)
}

#[tokio::test]
async fn body_bound_routes_send_the_two_proof_headers() {
	let w = world().await;
	let drive = drive_id(20);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Work").await.unwrap();
	CloudBroker::new(a.clone())
		.mint(CredentialRequest {
			drive,
			audience: sd_backup_cloud::drives::new_format_id(),
			audience_key: a.signing_public_key(),
			access: Access::Read,
			epoch: 0,
			ttl: Duration::from_secs(600),
			approval: approval(3600),
		})
		.await
		.unwrap();
	w.clock.advance(400);
	a.list_drives(&w.org).await.unwrap();

	let reqs = w.mock.requests();
	let form = |pred: &dyn Fn(&str, &str) -> bool| {
		let hits: Vec<_> = reqs
			.iter()
			.filter(|r| pred(&r.method, &r.path))
			.map(proof_form)
			.collect();
		assert!(!hits.is_empty());
		hits
	};
	for f in form(&|m, p| m == "POST" && p == "/v1/oauth/token")
		.into_iter()
		.chain(form(&|_, p| p.ends_with("/devices/refresh")))
	{
		assert_eq!(f, (true, false), "sign-in and refresh keep one header");
	}
	for f in form(&|m, p| m == "PUT" && p.ends_with("/keys"))
		.into_iter()
		.chain(form(&|m, p| {
			m == "POST" && p.ends_with("/storage-credentials")
		}))
		.chain(form(&|m, p| m == "POST" && p.contains("/heads/")))
	{
		assert_eq!(f, (false, true), "body-bound proofs use two headers");
	}
}

#[tokio::test]
async fn signing_back_in_rebinds_to_the_same_device() {
	let w = world().await;
	let drive = drive_id(21);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Taxes").await.unwrap();
	let device = a.device_in(&w.org).await.unwrap();
	a.sign_out(&typed(&drive, "Taxes")).await.unwrap();

	let a = Account::open(w.http.clone(), secrets.clone(), &w.user)
		.await
		.unwrap();
	w.mock.clear_requests();
	let mut s = a.start_rebind(&w.org, "Laptop", "linux").await.unwrap();
	let start = w
		.mock
		.requests()
		.into_iter()
		.find(|r| r.path == "/v1/oauth/device_authorization")
		.unwrap();
	assert_eq!(proof_form(&start), (false, true));
	assert!(start.body.contains(&device));
	assert!(s.poll().await.unwrap().is_none());
	w.mock.approve_grant(s.user_code(), &w.user, &w.org);
	w.clock.advance(5);
	let a = s.finish().await.unwrap();
	assert_eq!(a.device_in(&w.org).await.unwrap(), device);
	assert_eq!(w.mock.devices().len(), 1, "no new record");
	assert!(a.list_drives(&w.org).await.is_ok());

	w.mock.revoke_device(&device);
	assert!(a.start_rebind(&w.org, "Laptop", "linux").await.is_err());
}

#[tokio::test]
async fn the_mock_accepts_only_unpadded_two_header_rebind_proofs() {
	let w = world().await;
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	let device = a.device_in(&w.org).await.unwrap();
	let path = "/v1/oauth/device_authorization";
	let body = serde_json::to_vec(&sd_backup_cloud::wire::DeviceAuthorizationRequest {
		name: "Laptop".into(),
		platform: "linux".into(),
		client_version: "2.0.0".into(),
		public_key: sd_backup_format::b64::encode(&a.signing_public_key()),
		device_id: Some(device),
	})
	.unwrap();
	let client = reqwest::Client::new();
	let send = |headers: Vec<(&'static str, String)>| {
		let mut req = client
			.post(w.mock.origin.join(path).unwrap())
			.header("content-type", "application/json")
			.body(body.clone());
		for (k, v) in headers {
			req = req.header(k, v);
		}
		async move { req.send().await.unwrap().status().as_u16() }
	};
	let fresh = || {
		proof::sign(
			&a.signing_key(),
			&w.http.aud(path),
			proof::Purpose::Rebind,
			"POST",
			&body,
			w.clock.now(),
		)
	};
	let h = fresh();
	assert_eq!(
		send(vec![(
			proof::PROOF_HEADER,
			format!("{}.{}", h[0].1, h[1].1)
		)])
		.await,
		403,
		"the single-header form is refused for a rebind"
	);
	let h = fresh();
	assert_eq!(
		send(vec![h[0].clone(), (h[1].0, format!("{}==", h[1].1))]).await,
		403,
		"a padded signature is refused"
	);
	assert_eq!(send(fresh()).await, 200);
}

fn recovery_key(n: u8) -> RecoveryKey {
	RecoveryKey::from_bytes([n; 32])
}

fn proof_key_text(rk: &RecoveryKey) -> String {
	serde_json::to_value(RecoveryProofKey::derive(rk))
		.unwrap()
		.as_str()
		.unwrap()
		.to_string()
}

fn sent(w: &World, method: &str, suffix: &str) -> serde_json::Value {
	let r = w
		.mock
		.requests()
		.into_iter()
		.rev()
		.find(|r| r.method == method && r.path.ends_with(suffix))
		.unwrap();
	serde_json::from_str(&r.body).unwrap()
}

async fn raw(
	a: &Account,
	org: &str,
	method: Method,
	path: String,
	body: Option<serde_json::Value>,
) -> Result<serde_json::Value, CloudError> {
	let mut req = Request::new(method, path);
	if let Some(b) = &body {
		req = req.json(b);
	}
	let resp = a.call(org, req).await?;
	Ok(resp
		.parse::<serde_json::Value>()
		.unwrap_or(serde_json::Value::Null))
}

fn drive_path(w: &World, res: &str, tail: &str) -> String {
	format!("/v1/orgs/{}/drives/{res}{tail}", w.org)
}

#[tokio::test]
async fn every_recovery_upload_carries_its_proof_key() {
	let w = world().await;
	let drive = drive_id(40);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	let rk = recovery_key(1);
	a.create_drive_with_recovery(&w.org, drive, "Taxes", Some(&rk))
		.await
		.unwrap();
	let create = sent(&w, "POST", "/drives");
	assert!(create["recovery"].is_object());
	assert_eq!(create["recovery_proof_key"], proof_key_text(&rk));
	assert!(!proof_key_text(&rk).contains('='));

	let rk2 = recovery_key(2);
	a.put_recovery(&drive.to_string(), &rk2).await.unwrap();
	let put = sent(&w, "PUT", "/recovery");
	assert!(put["recovery"].is_object());
	assert_eq!(put["recovery_proof_key"], proof_key_text(&rk2));

	let plain = drive_id(41);
	a.create_drive(&w.org, plain, "Plain").await.unwrap();
	let create = sent(&w, "POST", "/drives");
	assert!(create.get("recovery").is_none() && create.get("recovery_proof_key").is_none());
}

#[tokio::test]
async fn half_a_recovery_upload_is_refused() {
	let w = world().await;
	let drive = drive_id(42);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	let rk = recovery_key(3);
	let res = a
		.create_drive_with_recovery(&w.org, drive, "Taxes", Some(&rk))
		.await
		.unwrap();
	let full = serde_json::to_value(
		RecoveryUpload::seal(&rk, &drive, Incarnation(1), &Keyring::new()).unwrap(),
	)
	.unwrap();
	let path = drive_path(&w, &res.id, "/recovery");
	for body in [
		serde_json::json!({ "recovery": full["recovery"] }),
		serde_json::json!({ "recovery_proof_key": full["recovery_proof_key"] }),
		serde_json::json!({ "recovery": full["recovery"], "recovery_proof_key": "AAA=" }),
	] {
		let e = raw(&a, &w.org, Method::PUT, path.clone(), Some(body))
			.await
			.unwrap_err();
		assert_eq!(e.code(), Some("validation_failed"));
	}
	let rotate = drive_path(&w, &res.id, "/keys/rotate");
	let e = raw(
		&a,
		&w.org,
		Method::POST,
		rotate,
		Some(
			serde_json::json!({ "key_epoch": 2, "wrapped_keys": [], "recovery": full["recovery"] }),
		),
	)
	.await
	.unwrap_err();
	assert_eq!(e.code(), Some("validation_failed"));
}

#[tokio::test]
async fn a_rotation_must_replace_an_existing_recovery_blob() {
	let w = world().await;
	let drive = drive_id(43);
	let sa = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &sa, &w.org).await;
	let old = recovery_key(4);
	let res = a
		.create_drive_with_recovery(&w.org, drive, "Taxes", Some(&old))
		.await
		.unwrap();
	let rotate = drive_path(&w, &res.id, "/keys/rotate");
	let e = raw(
		&a,
		&w.org,
		Method::POST,
		rotate.clone(),
		Some(serde_json::json!({ "key_epoch": 2, "wrapped_keys": [] })),
	)
	.await
	.unwrap_err();
	assert!(is_recovery_missing(&e), "{e:?}");

	let new = recovery_key(5);
	let mut ring = Keyring::new();
	ring.insert(Epoch(1), DriveKey::from_bytes([1; 32]));
	ring.insert(Epoch(2), DriveKey::from_bytes([2; 32]));
	let upload = RecoveryUpload::seal(&new, &drive, Incarnation(1), &ring).unwrap();
	let mut body = serde_json::to_value(&upload).unwrap();
	body["key_epoch"] = 2.into();
	body["wrapped_keys"] = serde_json::json!([]);
	raw(&a, &w.org, Method::POST, rotate, Some(body))
		.await
		.unwrap();

	// The old key's verifier went with the old blob; the new key attaches.
	let sb = Arc::new(MemSecretStore::default());
	let b = sign_in(&w, &sb, &w.org).await;
	let fid = sd_backup_cloud::drives::new_format_id();
	let forged = RecoveryProofKey::derive(&old).attach_proof(&drive, Incarnation(1), &fid);
	let e = raw(
		&b,
		&w.org,
		Method::POST,
		drive_path(&w, &res.id, "/keys/self-attach"),
		Some(serde_json::json!({
			"format_device_id": fid.as_str(),
			"wrapped_keys": [],
			"recovery_proof": sd_backup_format::b64::encode(&forged),
		})),
	)
	.await
	.unwrap_err();
	assert_eq!(e.code(), Some("forbidden"));
	b.attach_with_recovery(&w.org, drive, &new).await.unwrap();
	assert!(b
		.index()
		.await
		.unwrap()
		.drives
		.contains_key(&drive.to_string()));
}

#[tokio::test]
async fn recovery_attach_needs_a_stored_verifier() {
	let w = world().await;
	let drive = drive_id(44);
	let sa = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &sa, &w.org).await;
	let rk = recovery_key(6);
	let res = a
		.create_drive_with_recovery(&w.org, drive, "Taxes", Some(&rk))
		.await
		.unwrap();
	let sb = Arc::new(MemSecretStore::default());
	let b = sign_in(&w, &sb, &w.org).await;
	let attach = drive_path(&w, &res.id, "/keys/self-attach");
	let e = raw(
		&b,
		&w.org,
		Method::POST,
		attach.clone(),
		Some(serde_json::json!({ "format_device_id": "abc", "wrapped_keys": [] })),
	)
	.await
	.unwrap_err();
	assert_eq!(e.code(), Some("validation_failed"), "no proof at all");

	a.delete_recovery(&drive.to_string()).await.unwrap();
	assert!(matches!(
		b.attach_with_recovery(&w.org, drive, &rk).await,
		Err(CloudError::RecoveryMissing)
	));
	assert!(
		!has(&sb, "cloud_drive_"),
		"nothing kept from a refused attach"
	);
	let fid = sd_backup_cloud::drives::new_format_id();
	let proof = RecoveryProofKey::derive(&rk).attach_proof(&drive, Incarnation(1), &fid);
	let e = raw(
		&b,
		&w.org,
		Method::POST,
		attach,
		Some(serde_json::json!({
			"format_device_id": fid.as_str(),
			"wrapped_keys": [],
			"recovery_proof": sd_backup_format::b64::encode(&proof),
		})),
	)
	.await
	.unwrap_err();
	assert!(is_recovery_missing(&e), "{e:?}");
	assert_eq!(e.status(), Some(409));
}

#[derive(Clone, Default)]
struct LogBuf(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
	fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
		self.0.lock().unwrap().extend_from_slice(b);
		Ok(b.len())
	}
	fn flush(&mut self) -> std::io::Result<()> {
		Ok(())
	}
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuf {
	type Writer = LogBuf;
	fn make_writer(&'a self) -> LogBuf {
		self.clone()
	}
}

#[tokio::test]
async fn the_recovery_proof_key_never_leaves_a_request() {
	let logs = LogBuf::default();
	let subscriber = tracing_subscriber::fmt()
		.with_max_level(tracing::Level::TRACE)
		.with_writer(logs.clone())
		.finish();
	let _guard = tracing::subscriber::set_default(subscriber);

	let w = world().await;
	let drive = drive_id(45);
	let sa = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &sa, &w.org).await;
	let rk = recovery_key(7);
	a.create_drive_with_recovery(&w.org, drive, "Taxes", Some(&rk))
		.await
		.unwrap();
	a.put_recovery(&drive.to_string(), &rk).await.unwrap();
	let sb = Arc::new(MemSecretStore::default());
	let b = sign_in(&w, &sb, &w.org).await;
	b.attach_with_recovery(&w.org, drive, &rk).await.unwrap();

	let key = proof_key_text(&rk);
	let raw_key = RecoveryProofKey::derive(&rk);
	let hex: String = serde_json::to_vec(&raw_key)
		.unwrap()
		.iter()
		.map(|b| format!("{b:02x}"))
		.collect();
	let logged = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
	assert!(logged.contains("recovery key"), "the capture saw the flow");
	assert!(!logged.contains(&key));
	for store in [&sa, &sb] {
		for name in store.names() {
			let value = store.get(&name).await.unwrap().unwrap_or_default();
			let text = String::from_utf8_lossy(&value);
			assert!(!text.contains(&key), "{name} holds the proof key");
			assert!(!text.contains(&hex));
		}
	}
	let upload = RecoveryUpload::seal(&rk, &drive, Incarnation(1), &Keyring::new()).unwrap();
	assert!(!format!("{upload:?}").contains(&key));
	assert!(!format!("{raw_key:?}").contains(&key));
	assert_eq!(format!("{raw_key:?}"), "RecoveryProofKey(..)");
	let status = serde_json::to_string(&a.status().await.unwrap()).unwrap();
	assert!(!status.contains(&key));
}

fn rw(drive: DriveId, a: &Account, ttl: u64, approve: u64) -> CredentialRequest {
	CredentialRequest {
		drive,
		audience: sd_backup_cloud::drives::new_format_id(),
		audience_key: a.signing_public_key(),
		access: Access::ReadWrite,
		epoch: 0,
		ttl: Duration::from_secs(ttl),
		approval: approval(approve),
	}
}

#[tokio::test]
async fn the_returned_expiry_wins_and_renewal_stops_at_the_approval() {
	let w = world().await;
	let drive = drive_id(46);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Work").await.unwrap();
	let broker = CloudBroker::new(a.clone());
	let t0 = w.clock.now();
	let cred = broker.mint(rw(drive, &a, 900, 1000)).await.unwrap();
	assert_eq!(cred.approved_until, t0 + 1000);
	assert_eq!(cred.expires_at, t0 + 900);
	assert_eq!(
		sent(&w, "POST", "/storage-credentials")["approval_seconds"],
		1000
	);

	w.clock.advance(450);
	let renewed = broker.renew(&cred.id).await.unwrap();
	assert_eq!(
		renewed.expires_at,
		t0 + 1000,
		"capped by the approval, not now + ttl"
	);
	assert_eq!(renewed.approved_until, t0 + 1000, "renewal never moves it");
	let listed = broker.list(drive).await.unwrap();
	assert_eq!(listed.len(), 1);
	assert_eq!(listed[0].approved_until, t0 + 1000);

	w.clock.advance(550);
	w.mock.clear_requests();
	match broker.renew(&renewed.id).await {
		Err(CredentialError::ApprovalExpired { approved_until, .. }) => {
			assert_eq!(approved_until, t0 + 1000)
		}
		other => panic!("{other:?}"),
	}
	assert!(w.mock.requests().is_empty(), "no retry and no new mint");

	// The server's own answer is not mistaken for an ended session.
	let e = renew_raw(&w, &a, drive, &renewed.id.0).await;
	let e = match e {
		Err(e) => e,
		Ok(_) => panic!("renewed past the approval"),
	};
	assert!(matches!(e, CloudError::ApprovalExpired), "{e:?}");
	let reqs = w.mock.requests();
	let renew_at = reqs
		.iter()
		.position(|r| r.path.ends_with("/renew"))
		.unwrap();
	assert!(
		!reqs[renew_at..]
			.iter()
			.any(|r| r.path.ends_with("/devices/refresh")),
		"no token refresh after the refusal"
	);
	assert_eq!(
		reqs.iter().filter(|r| r.path.ends_with("/renew")).count(),
		1
	);
	assert!(!reqs
		.iter()
		.any(|r| r.method == "POST" && r.path.ends_with("/storage-credentials")));
}

/// A renew sent straight to the server, past the broker's own checks.
async fn renew_raw(
	w: &World,
	a: &Account,
	drive: DriveId,
	id: &str,
) -> Result<sd_backup_cloud::http::Response, CloudError> {
	let res = resource(a, drive).await;
	let key = a.signing_key();
	a.call(
		&w.org,
		Request::new(
			Method::POST,
			format!("{}/{id}/renew", drive_path(w, &res, "/storage-credentials")),
		)
		.proof(&key, Purpose::CredentialMint),
	)
	.await
}

async fn resource(a: &Account, drive: DriveId) -> String {
	a.index().await.unwrap().drives[&drive.to_string()]
		.resource_id
		.clone()
}

#[tokio::test]
async fn read_credentials_are_never_renewed() {
	let w = world().await;
	let drive = drive_id(47);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Work").await.unwrap();
	let broker = CloudBroker::new(a.clone());
	let mut req = rw(drive, &a, 600, 3600);
	req.access = Access::Read;
	let cred = broker.mint(req).await.unwrap();
	w.clock.advance(400);
	w.mock.clear_requests();
	assert!(matches!(
		broker.renew(&cred.id).await,
		Err(CredentialError::NotRenewable)
	));
	assert!(w.mock.requests().is_empty());
	let e = renew_raw(&w, &a, drive, &cred.id.0).await.unwrap_err();
	assert_eq!(e.code(), Some("not_renewable"));
}

#[tokio::test]
async fn a_revoked_credential_is_dropped_not_re_approved() {
	let w = world().await;
	let drive = drive_id(48);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Work").await.unwrap();
	let broker = CloudBroker::new(a.clone());
	let cred = broker.mint(rw(drive, &a, 600, 3600)).await.unwrap();
	let res = resource(&a, drive).await;
	raw(
		&a,
		&w.org,
		Method::DELETE,
		format!(
			"{}/{}",
			drive_path(&w, &res, "/storage-credentials"),
			cred.id.0
		),
		None,
	)
	.await
	.unwrap();
	w.clock.advance(301);
	assert!(matches!(
		broker.renew(&cred.id).await,
		Err(CredentialError::Revoked(_))
	));
	assert!(matches!(
		broker.renew(&cred.id).await,
		Err(CredentialError::Unknown)
	));
}

#[tokio::test]
async fn approvals_outside_the_window_are_refused() {
	let w = world().await;
	let drive = drive_id(49);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Work").await.unwrap();
	for secs in [899, 43_201] {
		assert!(matches!(
			UserApproval::granted(Duration::from_secs(secs)),
			Err(ApprovalOutOfRange)
		));
	}
	UserApproval::granted(Duration::from_secs(900)).unwrap();
	UserApproval::granted(Duration::from_secs(43_200)).unwrap();

	let res = resource(&a, drive).await;
	let path = drive_path(&w, &res, "/storage-credentials");
	let key = a.signing_key();
	let mint = |approval: Option<u64>| {
		let mut body = serde_json::json!({
			"audience": "aud",
			"audience_key": sd_backup_format::b64::encode(&a.signing_public_key()),
			"access": "read_write",
			"epoch": 0,
			"ttl_seconds": 600,
		});
		if let Some(s) = approval {
			body["approval_seconds"] = s.into();
		}
		Request::new(Method::POST, path.clone())
			.json(&body)
			.proof(&key, Purpose::CredentialMint)
	};
	let e = a.call(&w.org, mint(Some(899))).await.unwrap_err();
	assert_eq!(e.code(), Some("validation_failed"));
	let r: sd_backup_cloud::wire::CredentialResponse =
		a.call(&w.org, mint(None)).await.unwrap().parse().unwrap();
	assert_eq!(r.approved_until, w.clock.now() + 3600, "the server default");
}

#[tokio::test]
async fn an_interrupted_recovery_attach_resumes() {
	let w = world().await;
	let sa = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &sa, &w.org).await;
	let rk = recovery_key(8);
	let sb = Arc::new(MemSecretStore::default());
	let b = sign_in(&w, &sb, &w.org).await;
	let unavailable = Fault {
		status: 503,
		code: "unavailable".into(),
		retry_after: None,
	};

	// The request never reached the server.
	let first = drive_id(50);
	a.create_drive_with_recovery(&w.org, first, "Taxes", Some(&rk))
		.await
		.unwrap();
	w.mock.inject("keys/self-attach", unavailable, 6);
	assert!(b.attach_with_recovery(&w.org, first, &rk).await.is_err());
	b.attach_with_recovery(&w.org, first, &rk).await.unwrap();

	// The server attached, and only the answer was lost.
	let second = drive_id(51);
	a.create_drive_with_recovery(&w.org, second, "Photos", Some(&rk))
		.await
		.unwrap();
	w.mock.lose_response("keys/self-attach", 6);
	assert!(b.attach_with_recovery(&w.org, second, &rk).await.is_err());
	let posts = || {
		w.mock
			.requests()
			.iter()
			.filter(|r| r.method == "POST" && r.path.ends_with("/keys/self-attach"))
			.count()
	};
	let before = posts();
	b.attach_with_recovery(&w.org, second, &rk).await.unwrap();
	assert_eq!(
		posts(),
		before,
		"the resumed attach found its wraps and sent nothing"
	);
	let idx = b.index().await.unwrap();
	assert!(idx.drives.contains_key(&first.to_string()));
	assert!(idx.drives.contains_key(&second.to_string()));
}

#[tokio::test]
async fn listing_keeps_an_expired_token_renewable() {
	let w = world().await;
	let drive = drive_id(52);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Work").await.unwrap();
	let broker = CloudBroker::new(a.clone());
	let cred = broker.mint(rw(drive, &a, 600, 3600)).await.unwrap();
	w.clock.advance(601);
	let listed = broker.list(drive).await.unwrap();
	assert_eq!(listed.len(), 1, "still within its approval");
	let renewed = broker.renew(&cred.id).await.unwrap();
	assert_eq!(renewed.approved_until, cred.approved_until);
}

async fn cloud_store(w: &World, a: &Arc<Account>, drive: DriveId) -> CloudStore {
	let res = resource(a, drive).await;
	CloudStore::new(a.clone(), &w.org, &res, None)
}

async fn commit(
	store: &CloudStore,
	head: Head,
	body: &'static [u8],
	expected: Option<sd_backup::store::HeadTag>,
	ctx: CommitContext,
) -> Result<CommitOutcome, StoreError> {
	let bytes = Bytes::from_static(body);
	store.put_object(&name_of(&bytes), bytes.clone()).await?;
	store.commit_head(head, bytes, expected, ctx).await
}

fn committed(outcome: Result<CommitOutcome, StoreError>) -> sd_backup::store::HeadTag {
	match outcome.unwrap() {
		CommitOutcome::Committed { tag } => tag,
		other => panic!("expected a commit, got {other:?}"),
	}
}

#[tokio::test]
async fn a_root_head_commit_carries_both_epochs_and_its_refs() {
	let w = world().await;
	let drive = drive_id(60);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	let res = a.create_drive(&w.org, drive, "Work").await.unwrap().id;
	let store = cloud_store(&w, &a, drive).await;

	let node = name_of(b"directory node");
	let list = name_of(b"device list");
	let first = committed(
		commit(
			&store,
			Head::Root,
			b"root 1",
			None,
			CommitContext {
				expected_epoch: 3,
				authority_epoch: None,
				refs: vec![node, list],
			},
		)
		.await,
	);
	let body = sent(&w, "POST", "/heads/root");
	assert_eq!(body["expected_epoch"], 3);
	assert_eq!(body["authority_epoch"], 3);
	assert_eq!(
		body["refs"],
		serde_json::json!([node.to_string(), list.to_string()])
	);

	let prior = name_of(b"root 1");
	committed(
		commit(
			&store,
			Head::Root,
			b"root 2",
			Some(first.clone()),
			CommitContext {
				expected_epoch: 3,
				authority_epoch: Some(4),
				refs: vec![node, prior, list],
			},
		)
		.await,
	);
	let body = sent(&w, "POST", "/heads/root");
	assert_eq!(body["expected_epoch"], 3);
	assert_eq!(body["authority_epoch"], 4);
	assert_eq!(body["refs"].as_array().unwrap().len(), 3);

	let read = raw(
		&a,
		&w.org,
		Method::GET,
		drive_path(&w, &res, "/heads/root"),
		None,
	)
	.await
	.unwrap();
	assert_eq!(
		read["authority_epoch"], 4,
		"the server stored the new epoch"
	);
}

#[tokio::test]
async fn a_default_context_sends_its_epoch_twice_and_no_refs() {
	let w = world().await;
	let drive = drive_id(61);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Work").await.unwrap();
	let store = cloud_store(&w, &a, drive).await;
	committed(
		commit(
			&store,
			Head::Root,
			b"root 1",
			None,
			CommitContext::default(),
		)
		.await,
	);
	let body = sent(&w, "POST", "/heads/root");
	assert_eq!(body["expected_epoch"], 0);
	assert_eq!(body["authority_epoch"], 0);
	assert_eq!(body["refs"], serde_json::json!([]));
}

#[tokio::test]
async fn a_device_list_commit_carries_refs_and_no_epochs() {
	let w = world().await;
	let drive = drive_id(62);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Work").await.unwrap();
	let store = cloud_store(&w, &a, drive).await;
	let read = sd_backup::store::BackupStore::read_head(&store, Head::DeviceList)
		.await
		.unwrap()
		.unwrap();
	let node = name_of(b"referenced");
	committed(
		commit(
			&store,
			Head::DeviceList,
			b"devices 2",
			Some(read.tag),
			CommitContext {
				expected_epoch: 9,
				authority_epoch: Some(10),
				refs: vec![node],
			},
		)
		.await,
	);
	let body = sent(&w, "POST", "/heads/device-list");
	assert!(body.get("expected_epoch").is_none());
	assert!(body.get("authority_epoch").is_none());
	assert_eq!(body["refs"], serde_json::json!([node.to_string()]));
}

#[tokio::test]
async fn a_stale_expected_epoch_is_a_conflict_and_never_stale() {
	let w = world().await;
	let drive = drive_id(63);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	a.create_drive(&w.org, drive, "Work").await.unwrap();
	let store = cloud_store(&w, &a, drive).await;
	let first = committed(
		commit(
			&store,
			Head::Root,
			b"root 1",
			None,
			CommitContext {
				expected_epoch: 1,
				authority_epoch: Some(1),
				refs: Vec::new(),
			},
		)
		.await,
	);
	let second = committed(
		commit(
			&store,
			Head::Root,
			b"root 2",
			Some(first),
			CommitContext {
				expected_epoch: 1,
				authority_epoch: Some(2),
				refs: Vec::new(),
			},
		)
		.await,
	);
	let lost = commit(
		&store,
		Head::Root,
		b"root 3",
		Some(second),
		CommitContext {
			expected_epoch: 1,
			authority_epoch: None,
			refs: Vec::new(),
		},
	)
	.await;
	let Err(StoreError::Backend(msg)) = lost else {
		panic!("a lost authority is an error, not a rebase: {lost:?}");
	};
	assert!(msg.contains("authority_epoch_conflict"), "{msg}");
}

#[tokio::test]
async fn the_mock_enforces_the_epoch_and_ref_rules() {
	let w = world().await;
	let drive = drive_id(64);
	let secrets = Arc::new(MemSecretStore::default());
	let a = sign_in(&w, &secrets, &w.org).await;
	let res = a.create_drive(&w.org, drive, "Work").await.unwrap().id;
	let path = drive_path(&w, &res, "/heads/root");
	let post = |body: serde_json::Value| {
		let (a, org, path) = (a.clone(), w.org.clone(), path.clone());
		async move {
			let key = a.signing_key();
			let req = Request::new(Method::POST, path)
				.json(&body)
				.proof(&key, Purpose::HeadCommit);
			a.call(&org, req).await.map(|_| ())
		}
	};
	let record = sd_backup_format::b64::encode(b"root");
	let body = |extra: serde_json::Value| {
		let mut b = serde_json::json!({
			"base_version": null, "prior_hash": null, "version": 1,
			"record": record, "refs": [],
		});
		b.as_object_mut()
			.unwrap()
			.extend(extra.as_object().unwrap().clone());
		b
	};
	let code = |r: Result<(), CloudError>| r.unwrap_err().code().map(str::to_string);

	let missing = post(body(serde_json::json!({"expected_epoch": 1}))).await;
	assert_eq!(code(missing).as_deref(), Some("validation_failed"));
	let jump = post(body(
		serde_json::json!({"expected_epoch": 1, "authority_epoch": 3}),
	))
	.await;
	assert_eq!(code(jump).as_deref(), Some("validation_failed"));
	let first_advance = post(body(
		serde_json::json!({"expected_epoch": 1, "authority_epoch": 2}),
	))
	.await;
	assert_eq!(
		code(first_advance).as_deref(),
		Some("validation_failed"),
		"a first commit adopts the epoch it names"
	);
	let junk = post(body(
		serde_json::json!({"expected_epoch": 1, "authority_epoch": 1, "refs": ["not a name"]}),
	))
	.await;
	assert_eq!(code(junk).as_deref(), Some("validation_failed"));
	let n = name_of(b"n").to_string();
	let repeated = post(body(
		serde_json::json!({"expected_epoch": 1, "authority_epoch": 1, "refs": [n, n]}),
	))
	.await;
	assert_eq!(code(repeated).as_deref(), Some("validation_failed"));
	post(body(
		serde_json::json!({"expected_epoch": 1, "authority_epoch": 1}),
	))
	.await
	.unwrap();
}
