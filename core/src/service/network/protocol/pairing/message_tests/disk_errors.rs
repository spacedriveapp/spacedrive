//! Unpairing while the disk under the key database fails. redb sees these
//! failures itself, unlike the per-secret faults of the other tests.

use super::*;
use crate::crypto::key_manager::TestDisk;

/// A node with one other paired device, on a disk that can fail.
async fn paired_on_test_disk() -> (Node, DeviceInfo, Arc<TestDisk>) {
	let target = Node::new("target").await;
	let info = other_device("removed").await;
	target.register(&info, PairingType::Direct).await;
	target.keys.set_secret("other", b"other").await.unwrap();
	let disk = target.keys.use_test_disk().await;
	(target, info, disk)
}

/// Stop, and start again from the files alone.
async fn start_again(target: &Node) -> (DeviceRegistry, Arc<KeyManager>) {
	target.keys.close().await.unwrap();
	let path = target.dir.path().to_path_buf();
	let keys = Arc::new(
		KeyManager::new_with_fallback(path.clone(), Some(path.join("device_key"))).unwrap(),
	);
	let mut registry =
		DeviceRegistry::new(target.devices.clone(), keys.clone(), Arc::new(SilentLogger));
	registry.load_paired_devices().await.unwrap();
	(registry, keys)
}

#[tokio::test]
async fn unpairing_again_saves_it_once_the_disk_works() {
	let (target, info, disk) = paired_on_test_disk().await;

	disk.break_writes();
	assert!(!target.revoke(info.device_id).await);
	assert!(!target.revoke(info.device_id).await, "still broken");

	disk.heal();
	assert!(target.revoke(info.device_id).await);

	let (registry, keys) = start_again(&target).await;
	assert!(registry.get_device_state(info.device_id).is_none());
	assert!(registry.vouch_needs_confirmation(&info).await);
	assert_eq!(keys.get_secret("other").await.unwrap(), b"other");
}

/// The revocation still reports the failure, and what can be saved right
/// after it is.
#[tokio::test]
async fn unpairing_after_one_disk_error_is_reported_and_remembered() {
	let (target, info, disk) = paired_on_test_disk().await;

	disk.fail_next_write();
	assert!(!target.revoke(info.device_id).await);

	let (registry, keys) = start_again(&target).await;
	assert!(registry.get_device_state(info.device_id).is_none());
	assert!(registry.vouch_needs_confirmation(&info).await);
	assert_eq!(keys.get_secret("other").await.unwrap(), b"other");
}

/// The limit: nothing can be saved on a disk that stays broken.
#[tokio::test]
async fn unpairing_on_a_disk_that_stays_broken_holds_only_until_exit() {
	let (target, info, disk) = paired_on_test_disk().await;
	let node = info.network_fingerprint.node_id.parse().unwrap();
	let lease = target.registry.read().await.lease_for_node(node).unwrap();

	disk.break_writes();
	for _ in 0..3 {
		assert!(!target.revoke(info.device_id).await);
	}
	assert!(!lease.is_active());
	let registry = target.registry.read().await;
	assert!(registry.lease_for_node(node).is_none());
	assert!(registry.vouch_needs_confirmation(&info).await);
	// With the file closed, there is nothing to reconnect from.
	let reconnect = registry.get_auto_reconnect_devices().await;
	assert!(reconnect.unwrap_or_default().is_empty());
	drop(registry);

	let (registry, keys) = start_again(&target).await;
	assert!(registry.get_device_state(info.device_id).is_some());
	assert_eq!(keys.get_secret("other").await.unwrap(), b"other");
}
