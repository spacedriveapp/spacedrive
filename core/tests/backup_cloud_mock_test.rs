//! The `backup.cloud.*` ops against the in-process Cloud mock: the surface
//! stays off until configured, then sign-in, drive creation and a sign-out
//! that asks for typed confirmation of a drive at risk. No real Cloud
//! endpoint is called and the keys are generated for the test.

use std::collections::BTreeMap;
use std::sync::Arc;

use sd_backup_cloud::{
	clock::{Clock, FakeClock, SystemClock},
	mock::MockCloud,
	secrets::MemSecretStore,
};
use sd_core::{
	config::AppConfig,
	infra::{action::CoreAction, query::CoreQuery},
	ops::backup::cloud::{
		set_secret_store, CloudCredentialAccess, CloudCredentialMintAction,
		CloudCredentialMintInput, CloudCredentialsListInput, CloudCredentialsListQuery,
		CloudDriveCreateAction, CloudDriveCreateInput, CloudDrivesListInput, CloudDrivesListQuery,
		CloudSignInPollAction, CloudSignInPollInput, CloudSignInStartAction, CloudSignInStartInput,
		CloudSignOutAction, CloudSignOutInput, CloudStatusInput, CloudStatusQuery,
	},
	Core,
};
use uuid::Uuid;

fn session(core: &Core) -> sd_core::infra::api::SessionContext {
	let device_id = core.context.device_manager.device_id().unwrap_or_default();
	sd_core::infra::api::SessionContext::device_session(device_id, "test".to_string())
}

async fn status(core: &Core) -> sd_core::ops::backup::cloud::CloudStatusOutput {
	CloudStatusQuery::from_input(CloudStatusInput {})
		.unwrap()
		.execute(core.context.clone(), session(core))
		.await
		.unwrap()
}

#[tokio::test]
async fn cloud_ops_sign_in_create_and_sign_out_against_the_mock() {
	let dir = tempfile::tempdir().unwrap();
	let data_dir = dir.path().to_path_buf();
	let core = Core::new(data_dir.clone()).await.unwrap();

	let off = status(&core).await;
	assert!(!off.available);

	let clock = Arc::new(FakeClock::new(SystemClock.now()));
	let mock = MockCloud::start(clock).await;
	let user = mock.add_user("jane@example.com", "Jane");
	let org = mock.add_org("Jane's files");
	mock.add_member(&org, &user, "owner");

	let mut config = AppConfig::load_from(&data_dir).unwrap();
	config.backup.cloud_enabled = true;
	config.backup.cloud_origin = Some(mock.origin.to_string());
	config.save().unwrap();
	set_secret_store(Some(Arc::new(MemSecretStore::default())));
	assert!(status(&core).await.available);

	let started = CloudSignInStartAction::from_input(CloudSignInStartInput {
		device_name: "Test machine".into(),
		platform: "linux".into(),
		add_to_account: None,
	})
	.unwrap()
	.execute(core.context.clone())
	.await
	.unwrap();
	assert_eq!(started.fingerprint.len(), 39);
	mock.approve_grant(&started.user_code, &user, &org);
	let polled = CloudSignInPollAction::from_input(CloudSignInPollInput {})
		.unwrap()
		.execute(core.context.clone())
		.await
		.unwrap();
	let account_id = polled.account_id.expect("signed in");
	assert_eq!(account_id, user);

	let space = Uuid::now_v7();
	CloudDriveCreateAction::from_input(CloudDriveCreateInput {
		account_id: account_id.clone(),
		org_id: org.clone(),
		space_id: space,
		name: "Notes".into(),
	})
	.unwrap()
	.execute(core.context.clone())
	.await
	.unwrap();
	let drives = CloudDrivesListQuery::from_input(CloudDrivesListInput {
		account_id: account_id.clone(),
		org_id: org.clone(),
	})
	.unwrap()
	.execute(core.context.clone(), session(&core))
	.await
	.unwrap();
	assert_eq!(drives.len(), 1);
	assert_eq!(drives[0].name.as_deref(), Some("Notes"));
	assert!(drives[0].attached);

	let minted = CloudCredentialMintAction::from_input(CloudCredentialMintInput {
		account_id: account_id.clone(),
		drive_id: space.to_string(),
		audience_name: "Build server".into(),
		audience_device_id: "client_1".into(),
		audience_key: sd_backup_format::b64::encode(&[7; 32]),
		access: CloudCredentialAccess::ReadWrite,
		epoch: 0,
		ttl_seconds: 900,
		approval_seconds: 900,
	})
	.unwrap()
	.execute(core.context.clone())
	.await
	.unwrap();
	assert_eq!(minted.expires_at, minted.approved_until);
	assert!(!format!("{minted:?}").contains(&minted.token));
	let listed = CloudCredentialsListQuery::from_input(CloudCredentialsListInput {
		account_id: account_id.clone(),
		drive_id: space.to_string(),
	})
	.unwrap()
	.execute(core.context.clone(), session(&core))
	.await
	.unwrap();
	assert_eq!(listed.len(), 1);
	assert_eq!(listed[0].approved_until, minted.approved_until);
	assert!(
		CloudCredentialMintAction::from_input(CloudCredentialMintInput {
			account_id: account_id.clone(),
			drive_id: space.to_string(),
			audience_name: "Build server".into(),
			audience_device_id: "client_1".into(),
			audience_key: sd_backup_format::b64::encode(&[7; 32]),
			access: CloudCredentialAccess::ReadWrite,
			epoch: 0,
			ttl_seconds: 900,
			approval_seconds: 60,
		})
		.is_err()
	);

	let sign_out = |typed: BTreeMap<String, String>| {
		CloudSignOutAction::from_input(CloudSignOutInput {
			account_id: account_id.clone(),
			typed,
		})
		.unwrap()
		.execute(core.context.clone())
	};
	let first = sign_out(BTreeMap::new()).await.unwrap();
	assert!(!first.done);
	assert_eq!(first.needs_confirmation.len(), 1);
	assert_eq!(first.needs_confirmation[0].name, "Notes");
	let second = sign_out(BTreeMap::from([(space.to_string(), "Notes".to_string())]))
		.await
		.unwrap();
	assert!(second.done);
	assert!(status(&core).await.accounts.is_empty());
	assert!(mock
		.requests()
		.iter()
		.all(|r| !r.body.contains("Notes") && r.headers.iter().all(|(k, _)| k != "origin")));
	set_secret_store(None);
}

fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
	for entry in std::fs::read_dir(dir).unwrap() {
		let path = entry.unwrap().path();
		if path.is_dir() {
			sources(&path, out);
		} else if path.extension().is_some_and(|e| e == "rs") {
			out.push(path);
		}
	}
}

/// The server cannot tell a mint the user approved from one a program made
/// up, so the daemon must have exactly one path to a mint: the approval
/// action. The backup scheduler and upload path live in `sd-backup` and in
/// the other `ops::backup` modules; none of them may reach the broker.
#[test]
fn only_the_approval_action_can_mint() {
	let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
	let gate = root.join("src/ops/backup/cloud.rs");
	let markers = [
		"CloudBroker",
		"StorageCredentialBroker",
		"UserApproval",
		"CredentialRequest",
		"CloudCredentialMintAction",
		"credentials.mint",
	];
	let mut files = Vec::new();
	sources(&root.join("src"), &mut files);
	sources(&root.join("../crates/backup/src"), &mut files);
	assert!(files.iter().any(|f| f.ends_with("ops/backup/run.rs")));
	for file in files {
		if file == gate {
			continue;
		}
		let text = std::fs::read_to_string(&file).unwrap();
		for m in markers {
			assert!(!text.contains(m), "{} mentions {m}", file.display());
		}
	}
	let backup = std::fs::read_to_string(root.join("../crates/backup/Cargo.toml")).unwrap();
	assert!(
		!backup.contains("sd-backup-cloud"),
		"the backup engine cannot depend on the cloud broker"
	);
	let gate = std::fs::read_to_string(gate).unwrap();
	assert_eq!(
		gate.matches(".mint(").count(),
		1,
		"one mint call, in the action"
	);
	assert_eq!(gate.matches("UserApproval::granted").count(), 2);
}
