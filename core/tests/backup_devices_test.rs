//! A drive's device list on a real S3-compatible service, through the
//! daemon's volume bridge: attach with the bucket inbox, revoke, rotate and
//! a repair past a garbage head.
//!
//! Uses the environment of `backup_bucket_test`: `SD_TEST_S3_ENDPOINT`,
//! `SD_TEST_S3_PLAIN_BUCKET` or `SD_TEST_S3_BUCKET`, and the access keys.
//! Without an endpoint it skips with a reason unless `SD_REQUIRE_S3` is set.
//! Keys are public test keys; nothing here is a real custody model.

use std::sync::Arc;

use bytes::Bytes;

use sd_backup::{
	devices::{fork::RepairOutcome, AttachInbox, BucketAttachInbox, DeviceError, Devices},
	drive::{CreateOptions, Drive},
	keys::{KeyProvider, MemKeyProvider},
	store::{
		bucket::{BucketStore, ObjectBucket, PutCondition},
		BackupStore,
	},
};
use sd_backup_format::ids::{DeviceId, DriveId, Epoch, Incarnation, Version};
use sd_core::ops::backup::bucket::VolumeBucket;
use sd_core::volume::{CloudBackend, VolumeBackend};
use uuid::Uuid;

struct Live {
	backend: Arc<CloudBackend>,
	prefix: String,
}

async fn live() -> Option<Live> {
	let Ok(endpoint) = std::env::var("SD_TEST_S3_ENDPOINT") else {
		let reason = "SD_TEST_S3_ENDPOINT is not set";
		if std::env::var_os("SD_REQUIRE_S3").is_some() {
			panic!("SD_REQUIRE_S3 is set but {reason}");
		}
		tracing::warn!("skipping: {reason}");
		return None;
	};
	let bucket = std::env::var("SD_TEST_S3_PLAIN_BUCKET")
		.or_else(|_| std::env::var("SD_TEST_S3_BUCKET"))
		.unwrap_or_else(|_| "spacedrive-test".into());
	let access = std::env::var("SD_TEST_S3_ACCESS_KEY").unwrap_or_else(|_| "test".into());
	let secret = std::env::var("SD_TEST_S3_SECRET_KEY").unwrap_or_else(|_| "test".into());
	let backend = CloudBackend::new_s3(&bucket, "us-east-1", &access, &secret, Some(endpoint))
		.await
		.expect("S3 backend");
	Some(Live {
		backend: Arc::new(backend),
		prefix: format!("backup-devices/{}", Uuid::now_v7().simple()),
	})
}

struct Node {
	id: DeviceId,
	keys: Arc<MemKeyProvider>,
	devices: Devices,
}

struct Case {
	bucket: Arc<VolumeBucket>,
	store: Arc<dyn BackupStore>,
	prefix: String,
	space: Uuid,
}

impl Case {
	fn new(live: &Live, name: &str) -> Self {
		let bucket = Arc::new(VolumeBucket::new(live.backend.clone()));
		let prefix = format!("{}/{name}", live.prefix);
		let store: Arc<dyn BackupStore> = Arc::new(BucketStore::new(bucket.clone(), &prefix));
		Self {
			bucket,
			store,
			prefix,
			space: Uuid::now_v7(),
		}
	}

	fn drive_id(&self) -> DriveId {
		DriveId::from_bytes(*self.space.as_bytes()).unwrap()
	}

	fn node(&self, label: &str) -> Node {
		let id = DeviceId::new(label).unwrap();
		let keys = Arc::new(MemKeyProvider::new());
		keys.insert_device(id.clone(), MemKeyProvider::test_device_keys(label));
		let devices = Devices::new(
			self.store.clone(),
			keys.clone(),
			self.drive_id(),
			Incarnation(1),
			id.clone(),
		);
		Node { id, keys, devices }
	}

	fn inbox(&self) -> BucketAttachInbox<Arc<VolumeBucket>> {
		BucketAttachInbox::new(self.bucket.clone(), &self.prefix, Incarnation(1))
	}

	async fn create(&self, label: &str) -> Node {
		let n = self.node(label);
		Drive::new(
			self.store.clone(),
			n.keys.clone(),
			*self.space.as_bytes(),
			Incarnation(1),
			n.id.clone(),
		)
		.unwrap()
		.create(CreateOptions::default())
		.await
		.unwrap();
		n
	}

	async fn attach(&self, approver: &Node, joiner: &Node) -> Version {
		let inbox = self.inbox();
		let posted = joiner
			.devices
			.publish_attach_request(&inbox, joiner.id.as_str(), "linux")
			.await
			.unwrap();
		let shown = joiner.devices.fingerprint(&posted);
		let pending = approver
			.devices
			.pending_attach_requests(&inbox)
			.await
			.unwrap();
		let request = pending.iter().find(|r| r.device_id == joiner.id).unwrap();
		let version = approver.devices.approve(request, &shown).await.unwrap();
		let anchor = approver.devices.own_fingerprint().await.unwrap();
		joiner.devices.finish_attach(&anchor).await.unwrap();
		inbox.remove(&joiner.id).await.unwrap();
		version
	}
}

/// One runtime for every case, as in `backup_bucket_test`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_devices_on_s3() {
	let Some(live) = live().await else { return };
	assert!(live.backend.conditional_writes());
	attach_revoke_rotate(&live).await;
	garbage_head_is_repaired(&live).await;
}

async fn attach_revoke_rotate(live: &Live) {
	let case = Case::new(live, "attach");
	let a = case.create("a").await;
	let b = case.node("b");
	let c = case.node("c");
	assert_eq!(case.attach(&a, &b).await, Version(2));
	assert_eq!(case.attach(&a, &c).await, Version(3));
	assert!(case.inbox().pending().await.unwrap().is_empty());

	let out = a.devices.revoke_device(&c.id, None).await.unwrap();
	assert_eq!(out.version, Version(4));
	assert!(out.rotate_bucket_credentials);
	let view = b.devices.refresh().await.unwrap();
	let listed: Vec<&str> = view
		.current_list()
		.unwrap()
		.devices
		.iter()
		.map(|e| e.device_id.as_str())
		.collect();
	assert_eq!(listed, vec!["a", "b"]);

	assert_eq!(
		a.devices.rotate(std::slice::from_ref(&b.id)).await.unwrap(),
		Epoch(2)
	);
	assert!(case
		.store
		.get_wrapped_key(Incarnation(1), &c.id, Epoch(2))
		.await
		.unwrap()
		.is_none());
	assert_eq!(b.devices.import_keys().await.unwrap(), 1);
	let ring = b
		.keys
		.keyring(&case.drive_id(), Incarnation(1))
		.await
		.unwrap()
		.unwrap();
	assert!(ring.get(Epoch(2)).is_ok());

	let req = c.devices.attach_request("c", "linux").await.unwrap();
	let shown = c.devices.fingerprint(&req);
	assert!(matches!(
		a.devices.approve(&req, &shown).await,
		Err(DeviceError::Removed(_))
	));
}

async fn garbage_head_is_repaired(live: &Live) {
	let case = Case::new(live, "repair");
	let a = case.create("a").await;
	let b = case.node("b");
	case.attach(&a, &b).await;
	case.bucket
		.put(
			&format!("{}/head/device-list", case.prefix),
			Bytes::from_static(b"not a device list"),
			PutCondition::Unconditional,
		)
		.await
		.unwrap();
	match b.devices.repair(None).await.unwrap() {
		RepairOutcome::Committed {
			version, removed, ..
		} => {
			assert_eq!(version, Version(3));
			assert_eq!(removed, None);
		}
		other => panic!("{other:?}"),
	}
	let view = a.devices.refresh().await.unwrap();
	assert_eq!(view.current_list().unwrap().version, Version(3));
	assert!(!view.forked());
}
