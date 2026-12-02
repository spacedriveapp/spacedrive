//! # Device list writer
//!
//! Attach, revoke, rotate, repair and fork recovery through `Devices`, on an
//! in-memory bucket with test keys. Each device has its own key provider, as
//! it would on its own machine.

use std::sync::Arc;

use bytes::Bytes;
use ed25519_dalek::SigningKey;

use sd_backup::devices::chain::Verdict;
use sd_backup::devices::fork::RepairOutcome;
use sd_backup::devices::{AttachInbox, DeviceError, Devices, MemAttachInbox};
use sd_backup::drive::{CreateOptions, Drive};
use sd_backup::keys::{KeyProvider, MemKeyProvider};
use sd_backup::store::bucket::{BucketError, BucketStore, ObjectBucket, PutCondition};
use sd_backup::store::memory::MemBucket;
use sd_backup::store::{
	BackupStore, CommitContext, CommitOutcome, Head, HeadRead, HeadTag, ObjectMeta,
	Result as StoreResult, SlotWrite, StoreInfo, StoreKind,
};
use sd_backup::testing::{Fault, FaultBucket, Op};
use sd_backup_format::canonical::canonicalize;
use sd_backup_format::entropy::OsEntropy;
use sd_backup_format::ids::{DeviceId, DriveId, Epoch, Incarnation, ObjectName, Version};
use sd_backup_format::keys::{derive, Keyring};
use sd_backup_format::model::{DeviceEntry, DeviceList};
use sd_backup_format::object::{seal_index, IndexAad};
use sd_backup_format::sign::sign_device_list;
use sd_backup_format::wrap::wrapping_public_key;

const PREFIX: &str = "drive";

fn drive_id() -> DriveId {
	DriveId::parse("01890a5d-ac96-7b4e-8000-0000000000aa").unwrap()
}

struct World {
	bucket: Arc<FaultBucket<MemBucket>>,
	store: Arc<dyn BackupStore>,
	inbox: MemAttachInbox,
}

struct Node {
	id: DeviceId,
	keys: Arc<MemKeyProvider>,
	devices: Devices,
}

impl World {
	fn new() -> Self {
		let bucket = Arc::new(FaultBucket::new(MemBucket::new()));
		let store: Arc<dyn BackupStore> = Arc::new(BucketStore::new(bucket.clone(), PREFIX));
		World {
			bucket,
			store,
			inbox: MemAttachInbox::default(),
		}
	}

	fn node(&self, label: &str) -> Node {
		let id = DeviceId::new(label).unwrap();
		let keys = Arc::new(MemKeyProvider::new());
		keys.insert_device(id.clone(), MemKeyProvider::test_device_keys(label));
		let devices = Devices::new(
			self.store.clone(),
			keys.clone(),
			drive_id(),
			Incarnation(1),
			id.clone(),
		);
		Node { id, keys, devices }
	}

	async fn create(&self, label: &str) -> Node {
		let n = self.node(label);
		Drive::new(
			self.store.clone(),
			n.keys.clone(),
			*drive_id().as_bytes(),
			Incarnation(1),
			n.id.clone(),
		)
		.unwrap()
		.create(CreateOptions { authority_epoch: 0 })
		.await
		.unwrap();
		n
	}

	/// `approver` attaches `joiner` the way a person would: the joiner posts,
	/// the approver confirms the fingerprint the joiner shows.
	async fn attach(&self, approver: &Node, joiner: &Node) -> Version {
		let req = joiner
			.devices
			.publish_attach_request(&self.inbox, joiner.id.as_str(), "linux")
			.await
			.unwrap();
		let shown = joiner.devices.fingerprint(&req);
		let pending = approver
			.devices
			.pending_attach_requests(&self.inbox)
			.await
			.unwrap();
		let req = pending.iter().find(|r| r.device_id == joiner.id).unwrap();
		let v = approver.devices.approve(req, &shown).await.unwrap();
		let approver_fp = approver.devices.own_fingerprint().await.unwrap();
		joiner.devices.finish_attach(&approver_fp).await.unwrap();
		self.inbox.remove(&joiner.id).await.unwrap();
		v
	}

	/// Signs `list` with `key`, stores it under its name and, like a writer
	/// with bucket credentials and no regard for conditions, sets it as the
	/// head.
	async fn plant(
		&self,
		keyring: &Keyring,
		mut list: DeviceList,
		key: &SigningKey,
		aad: u32,
	) -> ObjectName {
		sign_device_list(key, &mut list).unwrap();
		self.plant_signed(keyring, &list, aad).await
	}

	async fn plant_signed(&self, keyring: &Keyring, list: &DeviceList, aad: u32) -> ObjectName {
		let (epoch, k) = keyring.current().unwrap();
		let sealed = seal_index(
			&derive(k),
			epoch,
			IndexAad::DeviceList {
				drive: drive_id(),
				incarnation: Incarnation(1),
				version: Version(aad),
			},
			&canonicalize(list).unwrap(),
			&mut OsEntropy,
		);
		self.store
			.put_object(&sealed.name, Bytes::from(sealed.bytes.clone()))
			.await
			.unwrap();
		self.set_head(Bytes::from(sealed.bytes)).await;
		sealed.name
	}

	async fn set_head(&self, bytes: Bytes) {
		self.bucket
			.put(
				&format!("{PREFIX}/head/device-list"),
				bytes,
				PutCondition::Unconditional,
			)
			.await
			.unwrap();
	}
}

async fn keyring(n: &Node) -> Keyring {
	n.keys
		.keyring(&drive_id(), Incarnation(1))
		.await
		.unwrap()
		.unwrap()
}

fn signing(label: &str) -> SigningKey {
	MemKeyProvider::test_device_keys(label).signing
}

fn ids(list: &DeviceList) -> Vec<&str> {
	list.devices.iter().map(|e| e.device_id.as_str()).collect()
}

#[tokio::test]
async fn attach_happy_path() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	let v1 = a.devices.refresh().await.unwrap().current().unwrap();
	assert_eq!(w.attach(&a, &b).await, Version(2));

	let ra = keyring(&a).await;
	let rb = keyring(&b).await;
	assert_eq!(
		ra.get(Epoch(1)).unwrap().expose(),
		rb.get(Epoch(1)).unwrap().expose()
	);
	let view = b.devices.refresh().await.unwrap();
	let cur = view.current_list().unwrap();
	assert_eq!(cur.version, Version(2));
	assert_eq!(cur.author_device_id, a.id);
	assert_eq!(cur.parent_hash, Some(v1));
	assert_eq!(ids(cur), vec!["a", "b"]);
	assert_eq!(view.head_verdict, Verdict::Valid);
}

#[tokio::test]
async fn approval_needs_the_fingerprint_the_new_device_shows() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	let req = b.devices.attach_request("b", "linux").await.unwrap();
	let shown = b.devices.fingerprint(&req);

	// The store replaced B's keys with its own: the user confirms what B's
	// screen shows, which no longer matches the request.
	let mut swapped = req.clone();
	swapped.signing_public_key = signing("store").verifying_key().to_bytes();
	assert!(matches!(
		a.devices.approve(&swapped, &shown).await,
		Err(DeviceError::FingerprintMismatch)
	));
	let other = w.node("c");
	let wrong = other
		.devices
		.fingerprint(&other.devices.attach_request("c", "x").await.unwrap());
	assert!(matches!(
		a.devices.approve(&req, &wrong).await,
		Err(DeviceError::FingerprintMismatch)
	));
	let view = a.devices.refresh().await.unwrap();
	assert_eq!(view.current_list().unwrap().version, Version(1));
}

#[tokio::test]
async fn approval_rerun_finishes_after_a_crash_before_the_wraps() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	let req = b
		.devices
		.publish_attach_request(&w.inbox, "b", "linux")
		.await
		.unwrap();
	let shown = b.devices.fingerprint(&req);
	w.bucket.fault_matching(
		Op::Put,
		"keys/1/b/",
		Fault::Fail(BucketError::Other("power cut".into())),
	);
	assert!(a.devices.approve(&req, &shown).await.is_err());
	let view = a.devices.refresh().await.unwrap();
	assert_eq!(ids(view.current_list().unwrap()), vec!["a", "b"]);
	let afp = a.devices.own_fingerprint().await.unwrap();
	assert!(matches!(
		b.devices.finish_attach(&afp).await,
		Err(DeviceError::NoKeysYet)
	));
	w.bucket.clear_faults();
	assert_eq!(a.devices.approve(&req, &shown).await.unwrap(), Version(2));
	assert_eq!(b.devices.finish_attach(&afp).await.unwrap(), 1);
	let view = a.devices.refresh().await.unwrap();
	assert_eq!(view.current_list().unwrap().version, Version(2));
}

#[tokio::test]
async fn revoke_then_rotate_leaves_the_removed_device_out() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	let c = w.node("c");
	w.attach(&a, &b).await;
	w.attach(&a, &c).await;

	let root = w.store.read_head(Head::Root).await.unwrap().unwrap();
	let out = a.devices.revoke_device(&c.id, None).await.unwrap();
	assert_eq!(out.version, Version(4));
	assert!(out.rotate_bucket_credentials && out.rotate_drive_key);
	let view = b.devices.refresh().await.unwrap();
	let cur = view.current_list().unwrap();
	assert_eq!(ids(cur), vec!["a", "b"]);
	let basis = cur.root_basis.as_ref().unwrap();
	assert_eq!(basis.version, Version(1));
	assert_eq!(basis.hash, sd_backup_format::object::name_of(&root.bytes));

	// C still reads the list with its old keyring, and sees it is out.
	assert!(matches!(
		c.devices.revoke_device(&b.id, None).await,
		Err(DeviceError::NotListed)
	));

	let epoch = a.devices.rotate(std::slice::from_ref(&b.id)).await.unwrap();
	assert_eq!(epoch, Epoch(2));
	for (id, has) in [(&a.id, true), (&b.id, true), (&c.id, false)] {
		let wrap = w
			.store
			.get_wrapped_key(Incarnation(1), id, Epoch(2))
			.await
			.unwrap();
		assert_eq!(wrap.is_some(), has, "{id}");
	}
	// B has not imported epoch 2 yet, so a rotation of its own would mint a
	// second epoch 2 key; it is told to import instead.
	assert!(matches!(
		b.devices.rotate(&[]).await,
		Err(DeviceError::RotationPending(Epoch(2)))
	));
	assert_eq!(b.devices.import_keys().await.unwrap(), 1);
	assert!(keyring(&b).await.get(Epoch(2)).is_ok());
	assert_eq!(b.devices.import_keys().await.unwrap(), 0);

	// A store that loses B's epoch 2 wrap cannot shrink B's keyring.
	w.bucket
		.delete(&format!("{PREFIX}/keys/1/b/2"))
		.await
		.unwrap();
	assert_eq!(b.devices.import_keys().await.unwrap(), 0);
	assert!(keyring(&b).await.get(Epoch(2)).is_ok());
	assert!(a.devices.rotate(std::slice::from_ref(&c.id)).await.is_err());

	// A removed id never comes back, even with a fresh approval.
	let req = c.devices.attach_request("c", "linux").await.unwrap();
	let shown = c.devices.fingerprint(&req);
	assert!(matches!(
		a.devices.approve(&req, &shown).await,
		Err(DeviceError::Removed(_))
	));
}

/// A listed device commits a key swap as the head. The next writer repairs
/// past it, removing the device whose key signed it, numbered V + 2.
#[tokio::test]
async fn repair_removes_the_device_that_signed_a_fault() {
	let w = World::new();
	let a = w.create("a").await;
	let m = w.node("m");
	w.attach(&a, &m).await;
	let view = a.devices.refresh().await.unwrap();
	let v2 = view.current().unwrap();
	let parent = view.current_list().unwrap().clone();
	let mut fault = parent.clone();
	fault.version = Version(3);
	fault.parent_hash = Some(v2);
	fault.author_device_id = m.id.clone();
	fault.signature = None;
	fault.devices[0].wrapping_public_key =
		wrapping_public_key(&MemKeyProvider::test_device_keys("m2").wrapping);
	let ring = keyring(&a).await;
	let bad = w.plant(&ring, fault, &signing("m"), 3).await;

	let view = a.devices.refresh().await.unwrap();
	assert!(matches!(view.head_verdict, Verdict::Fault(_)));
	match a.devices.repair(None).await.unwrap() {
		RepairOutcome::Committed {
			version, removed, ..
		} => {
			assert_eq!(version, Version(4));
			assert_eq!(removed, Some(m.id.clone()));
		}
		other => panic!("{other:?}"),
	}
	let view = a.devices.refresh().await.unwrap();
	let cur = view.current_list().unwrap();
	assert_eq!(cur.repairs, Some(bad));
	assert_eq!(ids(cur), vec!["a"]);
	assert!(matches!(
		a.devices.repair(None).await.unwrap(),
		RepairOutcome::HeadValid
	));
}

/// Garbage as the head: nobody is attributed, the repair is V + 1 and
/// removes no one, and ordinary changes repair on their own first.
#[tokio::test]
async fn garbage_head_gets_a_no_removal_repair() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	w.attach(&a, &b).await;
	w.set_head(Bytes::from_static(b"not a device list")).await;
	let c = w.node("c");
	let req = c.devices.attach_request("c", "linux").await.unwrap();
	let shown = c.devices.fingerprint(&req);
	assert_eq!(a.devices.approve(&req, &shown).await.unwrap(), Version(4));
	let view = b.devices.refresh().await.unwrap();
	let line: Vec<&DeviceList> = view
		.held
		.line(&view.current().unwrap())
		.iter()
		.map(|n| view.held.list(n).unwrap())
		.collect();
	let repair = line[1];
	assert_eq!(repair.version, Version(3));
	assert!(repair.repairs.is_some() && repair.root_basis.is_none());
	assert_eq!(ids(repair), vec!["a", "b"]);
	assert_eq!(ids(line[0]), vec!["a", "b", "c"]);
}

/// A split brain on a store that ignored a condition: two valid version 3s
/// with the same parent, both seen as the head. Commits stop until a
/// recovery resolves them; the recovery lists the chosen tip's devices.
#[tokio::test]
async fn forced_fork_freezes_until_resolved() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	w.attach(&a, &b).await;
	let d = w.node("d");
	let ours = w.attach(&a, &d).await;
	assert_eq!(ours, Version(3));

	let view = b.devices.refresh().await.unwrap();
	let line = view.held.line(&view.current().unwrap());
	let v2 = line[1];
	let parent = view.held.list(&v2).unwrap().clone();
	let mut theirs = parent.clone();
	theirs.version = Version(3);
	theirs.parent_hash = Some(v2);
	theirs.author_device_id = b.id.clone();
	theirs.signature = None;
	let e = DeviceEntry {
		device_id: DeviceId::new("e").unwrap(),
		signing_public_key: signing("e").verifying_key().to_bytes(),
		wrapping_public_key: wrapping_public_key(&MemKeyProvider::test_device_keys("e").wrapping),
		role: None,
		expires_at: None,
	};
	theirs.devices.push(e);
	theirs.devices.sort_by(|x, y| x.device_id.cmp(&y.device_id));
	let ring = keyring(&a).await;
	w.plant(&ring, theirs, &signing("b"), 3).await;

	let view = a.devices.refresh().await.unwrap();
	assert!(view.forked());
	let f = w.node("f");
	let req = f.devices.attach_request("f", "linux").await.unwrap();
	let shown = f.devices.fingerprint(&req);
	assert!(matches!(
		a.devices.approve(&req, &shown).await,
		Err(DeviceError::Forked)
	));
	assert!(matches!(
		a.devices.repair(None).await,
		Err(DeviceError::Forked)
	));

	let ours_name = view
		.fork
		.tips
		.iter()
		.copied()
		.find(|t| view.held.list(t).unwrap().author_device_id == a.id)
		.unwrap();
	let (_, number) = a.devices.resolve_fork(Some(ours_name), None).await.unwrap();
	assert_eq!(number, Version(4));
	let view = b.devices.refresh().await.unwrap();
	assert!(!view.forked());
	let cur = view.current_list().unwrap();
	assert_eq!(cur.parent_hash, Some(ours_name));
	assert_eq!(ids(cur), vec!["a", "b", "d"]);
	assert_eq!(a.devices.approve(&req, &shown).await.unwrap(), Version(5));
	assert!(matches!(
		a.devices.resolve_fork(None, None).await,
		Err(DeviceError::NotForked)
	));
}

/// The bucket inbox writes create-only and reads back what was posted.
#[tokio::test]
async fn bucket_inbox_round_trip() {
	use sd_backup::devices::BucketAttachInbox;
	let w = World::new();
	let inbox = BucketAttachInbox::new(w.bucket.clone(), PREFIX, Incarnation(1));
	let b = w.node("b");
	let req = b.devices.attach_request("b", "linux").await.unwrap();
	inbox.post(&req).await.unwrap();
	inbox.post(&req).await.unwrap();
	let mut other = req.clone();
	other.signing_public_key = signing("x").verifying_key().to_bytes();
	assert!(inbox.post(&other).await.is_err());
	assert_eq!(inbox.pending().await.unwrap(), vec![req.clone()]);
	inbox.remove(&req.device_id).await.unwrap();
	assert!(inbox.pending().await.unwrap().is_empty());
}

/// A hostile store that makes up its own drive key and chain: a version 1
/// it signs itself, listing the joiner's real entry, and a wrap of its key
/// to the joiner. Without the approver's fingerprint every other check
/// would pass; with it the joiner refuses.
#[tokio::test]
async fn joiner_refuses_keys_from_anyone_but_the_confirmed_approver() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	let x = w.node("x");
	let afp = a.devices.own_fingerprint().await.unwrap();

	let mut fake = Keyring::new();
	fake.insert(
		Epoch(1),
		sd_backup_format::keys::test_key("store's own key"),
	);
	let xk = MemKeyProvider::test_device_keys("x");
	let bk = MemKeyProvider::test_device_keys("b");
	let entry = |id: &str, k: &sd_backup::keys::DeviceKeys| DeviceEntry {
		device_id: DeviceId::new(id).unwrap(),
		signing_public_key: k.signing.verifying_key().to_bytes(),
		wrapping_public_key: wrapping_public_key(&k.wrapping),
		role: None,
		expires_at: None,
	};
	let list = DeviceList {
		format: 1,
		kind: sd_backup_format::model::DeviceListKind,
		drive_id: drive_id(),
		incarnation: Incarnation(1),
		version: Version(1),
		parent_hash: None,
		created_at: sd_backup::drive::now(),
		author_device_id: x.id.clone(),
		devices: vec![entry("b", &bk), entry("x", &xk)],
		recovers: None,
		repairs: None,
		root_basis: None,
		signature: None,
	};
	w.plant(&fake, list, &xk.signing, 1).await;
	let wrapped = sd_backup_format::wrap::wrap_drive_key(
		sd_backup_format::wrap::WrapBinding {
			drive: &drive_id(),
			incarnation: Incarnation(1),
			epoch: Epoch(1),
			recipient: &b.id,
		},
		fake.get(Epoch(1)).unwrap(),
		&wrapping_public_key(&bk.wrapping),
		&x.id,
		&xk.signing,
		&mut OsEntropy,
	)
	.unwrap();
	w.store
		.create_wrapped_key(
			Incarnation(1),
			&b.id,
			Epoch(1),
			Bytes::from(canonicalize(&wrapped).unwrap().into_bytes()),
		)
		.await
		.unwrap();
	assert!(matches!(
		b.devices.finish_attach(&afp).await,
		Err(DeviceError::BadWrap(_))
	));
	assert!(b
		.keys
		.keyring(&drive_id(), Incarnation(1))
		.await
		.unwrap()
		.is_none());
	let _ = a;
}

/// An attached device with a fresh `Devices` (no verified chain in memory)
/// is offered a new epoch by a hostile store: an attacker key wrapped to it
/// and signed by a device listed only in a chain sealed under that same key.
/// The import reads the list under keys it already held, finds no such
/// signer there, and keeps its keyring as it was.
#[tokio::test]
async fn import_refuses_an_epoch_vouched_for_only_by_itself() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	w.attach(&a, &b).await;
	let fresh_b = Devices::new(
		w.store.clone(),
		b.keys.clone(),
		drive_id(),
		Incarnation(1),
		b.id.clone(),
	);

	let x = w.node("x");
	let xk = MemKeyProvider::test_device_keys("x");
	let bk = MemKeyProvider::test_device_keys("b");
	let mut fake = keyring(&b).await;
	fake.insert(
		Epoch(2),
		sd_backup_format::keys::test_key("store's epoch 2"),
	);
	let entry = |id: &str, k: &sd_backup::keys::DeviceKeys| DeviceEntry {
		device_id: DeviceId::new(id).unwrap(),
		signing_public_key: k.signing.verifying_key().to_bytes(),
		wrapping_public_key: wrapping_public_key(&k.wrapping),
		role: None,
		expires_at: None,
	};
	let list = DeviceList {
		format: 1,
		kind: sd_backup_format::model::DeviceListKind,
		drive_id: drive_id(),
		incarnation: Incarnation(1),
		version: Version(1),
		parent_hash: None,
		created_at: sd_backup::drive::now(),
		author_device_id: x.id.clone(),
		devices: vec![entry("b", &bk), entry("x", &xk)],
		recovers: None,
		repairs: None,
		root_basis: None,
		signature: None,
	};
	w.plant(&fake, list, &xk.signing, 1).await;
	let wrapped = sd_backup_format::wrap::wrap_drive_key(
		sd_backup_format::wrap::WrapBinding {
			drive: &drive_id(),
			incarnation: Incarnation(1),
			epoch: Epoch(2),
			recipient: &b.id,
		},
		fake.get(Epoch(2)).unwrap(),
		&wrapping_public_key(&bk.wrapping),
		&x.id,
		&xk.signing,
		&mut OsEntropy,
	)
	.unwrap();
	w.store
		.create_wrapped_key(
			Incarnation(1),
			&b.id,
			Epoch(2),
			Bytes::from(canonicalize(&wrapped).unwrap().into_bytes()),
		)
		.await
		.unwrap();
	assert!(fresh_b.import_keys().await.is_err());
	assert!(keyring(&b).await.get(Epoch(2)).is_err());
}

/// A bucket that holds the first wrapped key write of epoch 2 until the test
/// lets it through, so two rotations interleave the same way every run.
struct Gated<B> {
	inner: B,
	armed: std::sync::atomic::AtomicBool,
	reached: tokio::sync::Notify,
	release: tokio::sync::Notify,
}

impl<B> Gated<B> {
	fn new(inner: B) -> Self {
		Gated {
			inner,
			armed: std::sync::atomic::AtomicBool::new(true),
			reached: tokio::sync::Notify::new(),
			release: tokio::sync::Notify::new(),
		}
	}
}

#[async_trait::async_trait]
impl<B: ObjectBucket> ObjectBucket for Gated<B> {
	async fn put(
		&self,
		key: &str,
		bytes: Bytes,
		condition: PutCondition,
	) -> Result<String, BucketError> {
		if key.contains("/keys/1/")
			&& key.ends_with("/2")
			&& self.armed.swap(false, std::sync::atomic::Ordering::SeqCst)
		{
			self.reached.notify_one();
			self.release.notified().await;
		}
		self.inner.put(key, bytes, condition).await
	}
	async fn get(
		&self,
		key: &str,
		range: Option<std::ops::Range<u64>>,
	) -> Result<Bytes, BucketError> {
		self.inner.get(key, range).await
	}
	async fn etag(&self, key: &str) -> Result<Option<String>, BucketError> {
		self.inner.etag(key).await
	}
	async fn delete(&self, key: &str) -> Result<(), BucketError> {
		self.inner.delete(key).await
	}
	fn list(
		&self,
		prefix: &str,
	) -> futures::stream::BoxStream<'_, Result<sd_backup::store::bucket::BucketEntry, BucketError>>
	{
		self.inner.list(prefix)
	}
	fn conditional_writes(&self) -> bool {
		self.inner.conditional_writes()
	}
}

fn wrapped_by(bytes: &[u8]) -> DeviceId {
	sd_backup_format::canonical::parse::<sd_backup_format::model::WrappedKey>(bytes)
		.unwrap()
		.wrapped_by_device_id
}

/// Two devices rotate from the same version at once. B has checked that no
/// epoch 2 exists yet and is held before its first wrap while A finishes.
/// The slots are create-only and both rotations write them in the same
/// order, so B finds the first one taken, writes nothing and keeps its
/// keyring. A replaced-in-place slot with a read-back would have let both
/// rotations succeed with different epoch 2 keys.
#[tokio::test]
async fn two_rotations_at_once_leave_one_epoch_key() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	let c = w.node("c");
	w.attach(&a, &b).await;
	w.attach(&a, &c).await;

	let gated = Arc::new(Gated::new(w.bucket.clone()));
	let racing = Devices::new(
		Arc::new(BucketStore::new(gated.clone(), PREFIX)),
		b.keys.clone(),
		drive_id(),
		Incarnation(1),
		b.id.clone(),
	);
	let keep = vec![a.id.clone(), c.id.clone()];
	let race = tokio::spawn(async move { racing.rotate(&keep).await });
	gated.reached.notified().await;

	let epoch = a
		.devices
		.rotate(&[b.id.clone(), c.id.clone()])
		.await
		.unwrap();
	assert_eq!(epoch, Epoch(2));
	gated.release.notify_one();
	assert!(matches!(
		race.await.unwrap(),
		Err(DeviceError::RotationConflict(Epoch(2)))
	));
	assert!(keyring(&b).await.get(Epoch(2)).is_err());

	for id in [&a.id, &b.id, &c.id] {
		let slot = w
			.store
			.get_wrapped_key(Incarnation(1), id, Epoch(2))
			.await
			.unwrap()
			.unwrap();
		assert_eq!(wrapped_by(&slot), a.id, "{id}");
	}
	let winner = keyring(&a).await.get(Epoch(2)).unwrap().expose().to_owned();
	for n in [&b, &c] {
		assert_eq!(n.devices.import_keys().await.unwrap(), 1);
		assert_eq!(
			keyring(n).await.get(Epoch(2)).unwrap().expose(),
			&winner,
			"{}",
			n.id
		);
	}
}

/// A rotation cut off after its first slot is retried. The key comes from
/// this device's secret and the epoch, so the retry mints the same key, keeps
/// the slot the first attempt wrote, and finishes.
#[tokio::test]
async fn an_interrupted_rotation_resumes_with_the_same_key() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	w.attach(&a, &b).await;

	w.bucket.fault_matching(
		Op::Put,
		"keys/1/b/2",
		Fault::Fail(BucketError::Other("connection reset".into())),
	);
	assert!(b.devices.rotate(std::slice::from_ref(&a.id)).await.is_err());
	let first = w
		.store
		.get_wrapped_key(Incarnation(1), &a.id, Epoch(2))
		.await
		.unwrap()
		.unwrap();
	assert_eq!(wrapped_by(&first), b.id);
	assert!(keyring(&b).await.get(Epoch(2)).is_err());

	w.bucket.clear_faults();
	assert_eq!(
		b.devices.rotate(std::slice::from_ref(&a.id)).await.unwrap(),
		Epoch(2)
	);
	assert_eq!(
		w.store
			.get_wrapped_key(Incarnation(1), &a.id, Epoch(2))
			.await
			.unwrap()
			.unwrap(),
		first
	);
	assert_eq!(a.devices.import_keys().await.unwrap(), 1);
	assert_eq!(
		keyring(&a).await.get(Epoch(2)).unwrap().expose(),
		keyring(&b).await.get(Epoch(2)).unwrap().expose()
	);
}

/// A slot a writer with bucket credentials filled in advance is not taken
/// for this device's own wrap on the strength of the ids it names. A replay
/// of a real wrap from an older epoch, and a wrap that names the rotating
/// device without its signature, both make the rotation lose.
#[tokio::test]
async fn a_rotation_only_resumes_over_wraps_it_signed() {
	use sd_backup_format::model::WrappedKey;

	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	w.attach(&a, &b).await;
	let to_b = w
		.store
		.get_wrapped_key(Incarnation(1), &b.id, Epoch(1))
		.await
		.unwrap()
		.unwrap();
	assert_eq!(wrapped_by(&to_b), a.id);

	// A's own epoch 1 wrap to B, replayed into B's epoch 2 slot.
	w.bucket
		.put(
			&format!("{PREFIX}/keys/1/b/2"),
			to_b.clone(),
			PutCondition::Absent,
		)
		.await
		.unwrap();
	assert!(matches!(
		a.devices.rotate(std::slice::from_ref(&b.id)).await,
		Err(DeviceError::RotationConflict(Epoch(2)))
	));
	assert!(keyring(&a).await.get(Epoch(2)).is_err());

	// On another drive, a wrap in A's epoch 2 slot that names B as its
	// wrapper, which B never signed. B rotates and meets it first.
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	w.attach(&a, &b).await;
	let to_b = w
		.store
		.get_wrapped_key(Incarnation(1), &b.id, Epoch(1))
		.await
		.unwrap()
		.unwrap();
	let mut forged: WrappedKey = sd_backup_format::canonical::parse(&to_b).unwrap();
	forged.device_id = a.id.clone();
	forged.epoch = Epoch(2);
	forged.wrapped_by_device_id = b.id.clone();
	w.bucket
		.put(
			&format!("{PREFIX}/keys/1/a/2"),
			Bytes::from(canonicalize(&forged).unwrap().into_bytes()),
			PutCondition::Absent,
		)
		.await
		.unwrap();
	assert!(matches!(
		b.devices.rotate(std::slice::from_ref(&a.id)).await,
		Err(DeviceError::RotationConflict(Epoch(2)))
	));
	assert!(keyring(&b).await.get(Epoch(2)).is_err());
}

/// A rotation wraps the new epoch to every listed device, so two rotations
/// from one version always contend for the same first slot. Leaving a listed
/// device out is refused; revoking it is how it loses access.
#[tokio::test]
async fn rotation_must_keep_every_listed_device() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	let c = w.node("c");
	w.attach(&a, &b).await;
	w.attach(&a, &c).await;
	assert!(matches!(
		a.devices.rotate(std::slice::from_ref(&b.id)).await,
		Err(DeviceError::NotKept(id)) if id == c.id
	));
	assert!(w
		.store
		.get_wrapped_key(Incarnation(1), &a.id, Epoch(2))
		.await
		.unwrap()
		.is_none());
	assert!(keyring(&a).await.get(Epoch(2)).is_err());
}

/// The honest case next to it: A rotates and then commits a version sealed
/// under the new epoch, so B cannot open the head with what it holds. B
/// trusts the highest version it verified under held keys and imports. A
/// `Devices` with nothing verified in memory fails closed instead, until a
/// durable verified-chain record exists.
#[tokio::test]
async fn import_after_a_rotation_and_a_commit_under_the_new_epoch() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	w.attach(&a, &b).await;
	a.devices.rotate(std::slice::from_ref(&b.id)).await.unwrap();
	let c = w.node("c");
	assert_eq!(w.attach(&a, &c).await, Version(3));
	let fresh_b = Devices::new(
		w.store.clone(),
		b.keys.clone(),
		drive_id(),
		Incarnation(1),
		b.id.clone(),
	);
	assert!(fresh_b.import_keys().await.is_err());
	assert_eq!(b.devices.import_keys().await.unwrap(), 1);
	let view = b.devices.refresh().await.unwrap();
	assert_eq!(view.current_list().unwrap().version, Version(3));
}

/// The bucket store under another kind, or cut off as if its credentials
/// were revoked.
struct Hosted(
	Arc<dyn BackupStore>,
	StoreKind,
	Arc<std::sync::atomic::AtomicBool>,
);

impl Hosted {
	fn live(&self) -> StoreResult<()> {
		if self.2.load(std::sync::atomic::Ordering::SeqCst) {
			Err(sd_backup::store::StoreError::Backend(
				"credentials revoked".into(),
			))
		} else {
			Ok(())
		}
	}
}

#[async_trait::async_trait]
impl BackupStore for Hosted {
	fn info(&self) -> StoreInfo {
		StoreInfo {
			kind: self.1,
			..self.0.info()
		}
	}
	async fn probe(&self) -> StoreResult<StoreInfo> {
		Ok(self.info())
	}
	async fn put_object(&self, name: &ObjectName, bytes: Bytes) -> StoreResult<()> {
		self.0.put_object(name, bytes).await
	}
	async fn has_object(&self, name: &ObjectName) -> StoreResult<bool> {
		self.0.has_object(name).await
	}
	async fn have_objects(&self, names: &[ObjectName]) -> StoreResult<Vec<bool>> {
		self.0.have_objects(names).await
	}
	async fn get_object(
		&self,
		name: &ObjectName,
		range: Option<std::ops::Range<u64>>,
	) -> StoreResult<Bytes> {
		self.live()?;
		self.0.get_object(name, range).await
	}
	async fn read_head(&self, head: Head) -> StoreResult<Option<HeadRead>> {
		self.live()?;
		self.0.read_head(head).await
	}
	async fn commit_head(
		&self,
		head: Head,
		bytes: Bytes,
		expected: Option<HeadTag>,
		ctx: CommitContext,
	) -> StoreResult<CommitOutcome> {
		self.0.commit_head(head, bytes, expected, ctx).await
	}
	async fn create_wrapped_key(
		&self,
		incarnation: Incarnation,
		device: &DeviceId,
		epoch: Epoch,
		bytes: Bytes,
	) -> StoreResult<SlotWrite> {
		self.0
			.create_wrapped_key(incarnation, device, epoch, bytes)
			.await
	}
	async fn get_wrapped_key(
		&self,
		incarnation: Incarnation,
		device: &DeviceId,
		epoch: Epoch,
	) -> StoreResult<Option<Bytes>> {
		self.0.get_wrapped_key(incarnation, device, epoch).await
	}
	async fn put_recovery(
		&self,
		incarnation: Incarnation,
		id: &str,
		bytes: Bytes,
	) -> StoreResult<()> {
		self.0.put_recovery(incarnation, id, bytes).await
	}
	fn list_objects(&self) -> futures::stream::BoxStream<'_, StoreResult<ObjectMeta>> {
		self.0.list_objects()
	}
	async fn delete_object(&self, name: &ObjectName) -> StoreResult<()> {
		self.0.delete_object(name).await
	}
}

fn hosted(w: &World, n: &Node) -> Devices {
	Devices::new(
		Arc::new(Hosted(w.store.clone(), StoreKind::Cloud, Arc::default())),
		n.keys.clone(),
		drive_id(),
		Incarnation(1),
		n.id.clone(),
	)
}

#[tokio::test]
async fn hosted_store_refuses_approve_before_listing() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	let req = b.devices.attach_request("b", "linux").await.unwrap();
	let shown = b.devices.fingerprint(&req);
	assert!(matches!(
		hosted(&w, &a).approve(&req, &shown).await,
		Err(DeviceError::HostedWraps)
	));
	let view = a.devices.refresh().await.unwrap();
	assert_eq!(view.current_list().unwrap().version, Version(1));
	assert!(w
		.store
		.get_wrapped_key(Incarnation(1), &b.id, Epoch(1))
		.await
		.unwrap()
		.is_none());
}

#[tokio::test]
async fn hosted_store_refuses_rotate_before_any_wrap() {
	let w = World::new();
	let a = w.create("a").await;
	assert!(matches!(
		hosted(&w, &a).rotate(&[]).await,
		Err(DeviceError::HostedWraps)
	));
	assert!(w
		.store
		.get_wrapped_key(Incarnation(1), &a.id, Epoch(2))
		.await
		.unwrap()
		.is_none());
	assert!(keyring(&a).await.get(Epoch(2)).is_err());
}

#[tokio::test]
async fn list_device_lists_without_wraps_and_keeps_the_self_check() {
	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	let c = w.node("c");
	let entry = b
		.devices
		.attach_request("b", "linux")
		.await
		.unwrap()
		.entry();
	assert_eq!(a.devices.list_device(&entry).await.unwrap(), Version(2));
	assert_eq!(a.devices.list_device(&entry).await.unwrap(), Version(2));
	assert!(w
		.store
		.get_wrapped_key(Incarnation(1), &b.id, Epoch(1))
		.await
		.unwrap()
		.is_none());

	w.attach(&a, &c).await;
	a.devices.revoke_device(&c.id, None).await.unwrap();
	let again = c
		.devices
		.attach_request("c", "linux")
		.await
		.unwrap()
		.entry();
	assert!(matches!(
		a.devices.list_device(&again).await,
		Err(DeviceError::Removed(_))
	));
}

/// The reader's verifier answers from the same chain the writer keeps: the
/// signers a cited version lists, and the removal window a later revoke set.
#[tokio::test]
async fn chain_membership_reports_signers_and_removal_windows() {
	use sd_backup::devices::ChainMembership;
	use sd_backup::restore::{MembershipSource, ProviderKeys};

	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	let c = w.node("c");
	w.attach(&a, &b).await;
	w.attach(&a, &c).await;
	let v3 = a.devices.refresh().await.unwrap().current().unwrap();

	let reader = ChainMembership::new(w.store.clone(), Arc::new(ProviderKeys(b.keys.clone())));
	let m = reader
		.membership(&drive_id(), Incarnation(1), Version(3), &v3)
		.await
		.unwrap();
	let signers: Vec<&str> = m.signers.keys().map(|d| d.as_str()).collect();
	assert_eq!(signers, vec!["a", "b", "c"]);
	assert!(m.removals.is_empty() && !m.forked);
	assert!(reader
		.membership(&drive_id(), Incarnation(1), Version(2), &v3)
		.await
		.is_err());

	a.devices.revoke_device(&c.id, None).await.unwrap();
	let m = reader
		.membership(&drive_id(), Incarnation(1), Version(3), &v3)
		.await
		.unwrap();
	assert_eq!(m.removals.get(&c.id), Some(&Version(1)));
	assert_eq!(m.removals.len(), 1);
}

/// A store that serves an older device list head after a removal cannot
/// hide the removal from a reader that shares sightings with one that saw
/// it.
#[tokio::test]
async fn shared_sightings_keep_a_removal_after_the_head_rolls_back() {
	use sd_backup::devices::{ChainMembership, Sightings};
	use sd_backup::restore::{MembershipSource, ProviderKeys};

	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	let c = w.node("c");
	w.attach(&a, &b).await;
	w.attach(&a, &c).await;
	let v3 = a.devices.refresh().await.unwrap().current().unwrap();
	let v3_bytes = w.store.get_object(&v3, None).await.unwrap();
	a.devices.revoke_device(&c.id, None).await.unwrap();

	let sightings = Arc::new(Sightings::default());
	let reader = |s: Arc<Sightings>| {
		ChainMembership::with_sightings(w.store.clone(), Arc::new(ProviderKeys(b.keys.clone())), s)
	};
	let first = reader(sightings.clone())
		.membership(&drive_id(), Incarnation(1), Version(3), &v3)
		.await
		.unwrap();
	assert_eq!(first.removals.get(&c.id), Some(&Version(1)));

	w.set_head(v3_bytes).await;
	let again = reader(sightings)
		.membership(&drive_id(), Incarnation(1), Version(3), &v3)
		.await
		.unwrap();
	assert_eq!(again.removals.get(&c.id), Some(&Version(1)));

	let fresh = reader(Arc::default())
		.membership(&drive_id(), Incarnation(1), Version(3), &v3)
		.await
		.unwrap();
	assert!(fresh.removals.is_empty());
}

/// Shared sightings fetch through each reader's own store, so replacing a
/// backend's credentials never leaves verification on the old ones.
#[tokio::test]
async fn shared_sightings_fetch_through_the_current_readers_store() {
	use std::sync::atomic::{AtomicBool, Ordering};

	use sd_backup::devices::{ChainMembership, Sightings};
	use sd_backup::restore::{MembershipSource, ProviderKeys};

	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	w.attach(&a, &b).await;
	let v2 = a.devices.refresh().await.unwrap().current().unwrap();

	let sightings = Arc::new(Sightings::default());
	let revoked = Arc::new(AtomicBool::new(false));
	let reader = |store: Arc<dyn BackupStore>| {
		ChainMembership::with_sightings(
			store,
			Arc::new(ProviderKeys(b.keys.clone())),
			sightings.clone(),
		)
	};
	let old: Arc<dyn BackupStore> =
		Arc::new(Hosted(w.store.clone(), StoreKind::Bucket, revoked.clone()));
	reader(old)
		.membership(&drive_id(), Incarnation(1), Version(2), &v2)
		.await
		.unwrap();

	revoked.store(true, Ordering::SeqCst);
	let m = reader(w.store.clone())
		.membership(&drive_id(), Incarnation(1), Version(2), &v2)
		.await
		.unwrap();
	assert_eq!(m.signers.len(), 2);
}

/// A daemon restart between a removal and a rolled-back head. The reader
/// and the writer that saw the removal kept it in a file checkpoint, so
/// after the restart the reader still bounds C's roots and the writer still
/// reads C as removed, though the store now serves the version before the
/// removal as the head. Without the checkpoint both would follow the store.
#[tokio::test]
async fn a_restart_keeps_a_removal_after_the_head_rolls_back() {
	use sd_backup::devices::{ChainMembership, ChainStore, FileChainStore, Sightings};
	use sd_backup::restore::{MembershipSource, ProviderKeys};

	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	let c = w.node("c");
	w.attach(&a, &b).await;
	w.attach(&a, &c).await;
	let v3 = a.devices.refresh().await.unwrap().current().unwrap();
	let v3_bytes = w.store.get_object(&v3, None).await.unwrap();
	a.devices.revoke_device(&c.id, None).await.unwrap();

	let dir = tempfile::tempdir().unwrap();
	let file = || -> Arc<dyn ChainStore> { Arc::new(FileChainStore::new(dir.path())) };
	let reader = |checkpoint: Option<Arc<dyn ChainStore>>| {
		let r = ChainMembership::with_sightings(
			w.store.clone(),
			Arc::new(ProviderKeys(b.keys.clone())),
			Arc::new(Sightings::default()),
		);
		match checkpoint {
			Some(store) => r.with_checkpoint(store),
			None => r,
		}
	};
	let writer = |checkpoint: Arc<dyn ChainStore>| {
		Devices::new(
			w.store.clone(),
			b.keys.clone(),
			drive_id(),
			Incarnation(1),
			b.id.clone(),
		)
		.with_checkpoint(checkpoint)
	};

	let before = reader(Some(file()))
		.membership(&drive_id(), Incarnation(1), Version(3), &v3)
		.await
		.unwrap();
	assert_eq!(before.removals.get(&c.id), Some(&Version(1)));
	let view = writer(file()).refresh().await.unwrap();
	assert_eq!(ids(view.current_list().unwrap()), vec!["a", "b"]);

	// The daemon restarts and the store rolls the head back.
	w.set_head(v3_bytes).await;

	let after = reader(Some(file()))
		.membership(&drive_id(), Incarnation(1), Version(3), &v3)
		.await
		.unwrap();
	assert_eq!(after.removals.get(&c.id), Some(&Version(1)));
	let view = writer(file()).refresh().await.unwrap();
	assert_eq!(view.current_list().unwrap().version, Version(4));
	assert_eq!(ids(view.current_list().unwrap()), vec!["a", "b"]);

	let forgot = reader(None)
		.membership(&drive_id(), Incarnation(1), Version(3), &v3)
		.await
		.unwrap();
	assert!(forgot.removals.is_empty());
	let fresh = Devices::new(
		w.store.clone(),
		b.keys.clone(),
		drive_id(),
		Incarnation(1),
		b.id.clone(),
	);
	let view = fresh.refresh().await.unwrap();
	assert_eq!(ids(view.current_list().unwrap()), vec!["a", "b", "c"]);
}

/// The restart counterpart of the import test above: B verified version 2
/// into a checkpoint, then A rotated and committed version 3 under epoch 2.
/// A `Devices` started from the checkpoint trusts version 2, so it imports
/// epoch 2 and reads version 3, where a fresh one fails closed.
#[tokio::test]
async fn a_restart_imports_after_a_rotation_and_a_commit_under_the_new_epoch() {
	use sd_backup::devices::{ChainStore, MemChainStore};

	let w = World::new();
	let a = w.create("a").await;
	let b = w.node("b");
	w.attach(&a, &b).await;
	let checkpoint: Arc<dyn ChainStore> = Arc::new(MemChainStore::default());
	let restart = || {
		Devices::new(
			w.store.clone(),
			b.keys.clone(),
			drive_id(),
			Incarnation(1),
			b.id.clone(),
		)
		.with_checkpoint(checkpoint.clone())
	};
	restart().refresh().await.unwrap();

	a.devices.rotate(std::slice::from_ref(&b.id)).await.unwrap();
	let c = w.node("c");
	assert_eq!(w.attach(&a, &c).await, Version(3));

	let b_after = restart();
	assert_eq!(b_after.import_keys().await.unwrap(), 1);
	let view = b_after.refresh().await.unwrap();
	assert_eq!(view.current_list().unwrap().version, Version(3));
}
