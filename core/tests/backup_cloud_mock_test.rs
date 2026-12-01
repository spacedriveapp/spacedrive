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
		set_secret_store, CloudDriveCreateAction, CloudDriveCreateInput, CloudDrivesListInput,
		CloudDrivesListQuery, CloudSignInPollAction, CloudSignInPollInput, CloudSignInStartAction,
		CloudSignInStartInput, CloudSignOutAction, CloudSignOutInput, CloudStatusInput,
		CloudStatusQuery,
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
