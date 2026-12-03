//! # Device list writer
//!
//! [`Devices`] keeps one device's view of a drive's device list: it reads
//! the head, fetches every object the held versions name (parents, recovery
//! tips, repair targets and the versions roots cite), opens them, judges
//! them with [`Chain`], and commits new versions through the conditional
//! head commit. Before it commits anything it judges its own version against
//! what it holds and refuses one that would not be valid, so an honest
//! writer never signs a chain fault.
//!
//! The held objects live in memory for the life of the value. With a
//! [`ChainStore`] attached they are also kept on disk: the first refresh
//! loads what an earlier run held, and every refresh or commit that adds
//! something saves it, so a restart neither forgets a removal it saw nor
//! follows a head the store rolled back.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use ed25519_dalek::SigningKey;

use sd_backup_format::canonical::canonicalize;
use sd_backup_format::entropy::OsEntropy;
use sd_backup_format::ids::{DeviceId, DriveId, Incarnation, ObjectName, Version};
use sd_backup_format::keys::{derive, Keyring};
use sd_backup_format::model::{DeviceEntry, DeviceList, DeviceListKind, RootBasis};
use sd_backup_format::object::{name_of, seal_index, IndexAad};
use sd_backup_format::sign::sign_device_list;
use sd_backup_format::wrap::wrapping_public_key;

use super::chain::{root_accepted, Chain, ForkState, Held, Verdict};
use super::checkpoint::{ChainRecord, ChainStore};
use super::policy::{ListedDevicesOnly, SigningPolicy};
use super::{DeviceError, Result};
use crate::commit::{commit_record, find_root_version};
use crate::drive::{now, HEAD_SEARCH_CAP};
use crate::keys::{DeviceKeys, KeyProvider};
use crate::lease::{Lease, LeaseTiming};
use crate::store::memory::{Clock, SystemClock};
use crate::store::{
	BackupStore, CommitContext, CommitOutcome, Head, HeadTag, StoreError, StoreKind,
};

/// How far above the highest held number the bootstrap search looks for a
/// head it cannot open otherwise. A local work limit: the format leaves it to
/// the engine, and a head beyond it has no verdict until more is held.
pub const BOOTSTRAP_SEARCH: u32 = 4096;

/// How many times a writer re-reads and retries after losing the head race.
pub const COMMIT_ATTEMPTS: u32 = 8;

#[derive(Clone)]
struct State {
	raw: BTreeMap<ObjectName, Bytes>,
	held: Held,
	root_hint: Version,
	/// Whether the checkpoint, if any, has been loaded into this state.
	loaded: bool,
	/// The size of what the checkpoint last held, so an unchanged state is
	/// not written again. Every part only grows, so sizes are enough.
	saved: (usize, usize, usize, usize, u32),
	/// Roots whose prior links down to where a chain walk may stop are all
	/// held, so a later walk for a verdict can stop at one of them.
	linked: BTreeSet<ObjectName>,
}

/// One read of the device list: what the head was, and what the reader
/// derived from everything it holds.
#[derive(Clone, Debug)]
pub struct ListView {
	/// The head's name and tag, `None` before the first commit.
	pub head: Option<(ObjectName, HeadTag)>,
	pub head_verdict: Verdict,
	pub fork: ForkState,
	/// A snapshot of every object held when the view was taken.
	pub held: Held,
}

impl ListView {
	/// The version an unforked reader reads and writes under.
	pub fn current(&self) -> Option<ObjectName> {
		self.fork.current()
	}

	pub fn current_list(&self) -> Option<&DeviceList> {
		self.current().and_then(|c| self.held.list(&c))
	}

	pub fn forked(&self) -> bool {
		self.fork.forked()
	}

	/// The head tag a commit must name, `None` for an empty head.
	pub fn head_tag(&self) -> Option<HeadTag> {
		self.head.as_ref().map(|(_, tag)| tag.clone())
	}
}

/// One device's view of a drive's device list.
///
/// A refresh fetches without holding the state lock and replaces the state
/// when it finishes, so callers sharing one `Devices` run their operations
/// one at a time. Two overlapping refreshes would keep only the later one's
/// sightings.
pub struct Devices {
	pub(super) store: Arc<dyn BackupStore>,
	pub(super) keys: Arc<dyn KeyProvider>,
	pub(super) drive: DriveId,
	pub(super) incarnation: Incarnation,
	pub(super) device: DeviceId,
	policy: Arc<dyn SigningPolicy>,
	checkpoint: Option<Arc<dyn ChainStore>>,
	lease_timing: LeaseTiming,
	clock: Arc<dyn Clock>,
	state: Mutex<State>,
}

impl Devices {
	pub fn new(
		store: Arc<dyn BackupStore>,
		keys: Arc<dyn KeyProvider>,
		drive: DriveId,
		incarnation: Incarnation,
		device: DeviceId,
	) -> Self {
		// A hosted backend reports which copies were committed to a head.
		// Until its provider supplies those numbers none counts as
		// committed, so an uncommitted copy a root names is never cited.
		let held = match store.info().kind {
			StoreKind::Bucket => Held::default(),
			StoreKind::Cloud => Held::hosted(),
		};
		Devices {
			store,
			keys,
			drive,
			incarnation,
			device,
			policy: Arc::new(ListedDevicesOnly),
			checkpoint: None,
			lease_timing: LeaseTiming::default(),
			clock: Arc::new(SystemClock),
			state: Mutex::new(State {
				raw: BTreeMap::new(),
				held,
				root_hint: Version(1),
				loaded: false,
				saved: (0, 0, 0, 0, 0),
				linked: BTreeSet::new(),
			}),
		}
	}

	pub fn for_drive(drive: &crate::drive::Drive) -> Self {
		let devices = Self::new(
			drive.store.clone(),
			drive.keys.clone(),
			drive.drive,
			drive.incarnation,
			drive.device.clone(),
		);
		match drive.chain_store() {
			Some(store) => devices.with_checkpoint(store),
			None => devices,
		}
	}

	/// Keeps what this value fetches and judges in `store`, and starts from
	/// what an earlier run kept there.
	pub fn with_checkpoint(mut self, store: Arc<dyn ChainStore>) -> Self {
		self.checkpoint = Some(store);
		self
	}

	/// Sets how the write lease of a root commit waits for a collector.
	pub fn with_lease_timing(mut self, timing: LeaseTiming, clock: Arc<dyn Clock>) -> Self {
		self.lease_timing = timing;
		self.clock = clock;
		self
	}

	/// The write lease a root commit holds from its first read of the store
	/// until its head commit, so a collector never deletes an object the
	/// root reuses. `None` on a store that collects its own garbage.
	pub(super) async fn write_lease(&self) -> Result<Option<Lease>> {
		Ok(Lease::write_fenced(self.store.clone(), self.lease_timing, self.clock.clone()).await?)
	}

	/// Loads the checkpoint into the held state once. Objects are checked
	/// against their names here and opened by the refresh that follows, so
	/// a damaged record can only withhold versions, never vouch for one.
	async fn load_checkpoint(&self) -> Result<()> {
		let Some(store) = &self.checkpoint else {
			return Ok(());
		};
		if self.state.lock().expect("device state").loaded {
			return Ok(());
		}
		let record = store.load(&self.drive, self.incarnation).await?;
		let mut st = self.state.lock().expect("device state");
		if st.loaded {
			return Ok(());
		}
		st.loaded = true;
		let Some(record) = record else {
			return Ok(());
		};
		for (name, bytes) in record.objects {
			if name_of(&bytes) == name {
				st.raw.entry(name).or_insert(bytes);
			}
		}
		for (name, root) in record.roots {
			st.held.roots.entry(name).or_insert(root);
		}
		for name in record.sighted {
			st.held.sight(name);
		}
		if let (Some(ours), Some(theirs)) = (st.held.committed.as_mut(), record.committed) {
			for (name, n) in theirs {
				ours.entry(name).or_insert(n);
			}
		}
		st.root_hint = st.root_hint.max(Version(record.root_hint));
		Ok(())
	}

	/// Saves the held state when it grew since the last save.
	async fn save_checkpoint(&self) -> Result<()> {
		let Some(store) = &self.checkpoint else {
			return Ok(());
		};
		let (record, size) = {
			let st = self.state.lock().expect("device state");
			let record = ChainRecord {
				objects: st
					.raw
					.iter()
					.filter(|(n, _)| st.held.get(n).is_some())
					.map(|(n, b)| (*n, b.clone()))
					.collect(),
				roots: st.held.roots.clone(),
				sighted: st.held.sighted.clone(),
				committed: st.held.committed.clone(),
				root_hint: st.root_hint.0,
			};
			let size = (
				record.objects.len(),
				record.roots.len(),
				record.sighted.len(),
				record.committed.as_ref().map_or(0, |c| c.len()),
				record.root_hint,
			);
			if size == st.saved {
				return Ok(());
			}
			(record, size)
		};
		store.save(&self.drive, self.incarnation, &record).await?;
		let mut st = self.state.lock().expect("device state");
		st.saved = size;
		Ok(())
	}

	/// Replaces the signing policy. Only [`ListedDevicesOnly`] exists until
	/// the owner decides who else may sign.
	pub fn with_policy(mut self, policy: Arc<dyn SigningPolicy>) -> Self {
		self.policy = policy;
		self
	}

	pub fn device(&self) -> &DeviceId {
		&self.device
	}

	pub fn drive(&self) -> &DriveId {
		&self.drive
	}

	pub fn policy(&self) -> &dyn SigningPolicy {
		self.policy.as_ref()
	}

	pub fn chain<'a>(&'a self, held: &'a Held) -> Chain<'a> {
		Chain::new(held, self.policy.as_ref())
	}

	pub(super) async fn keyring(&self) -> Result<Keyring> {
		self.keys
			.keyring(&self.drive, self.incarnation)
			.await?
			.filter(|r| !r.is_empty())
			.ok_or(DeviceError::Backup(crate::BackupError::NoKeyring))
	}

	pub(super) async fn device_keys(&self) -> Result<DeviceKeys> {
		self.keys
			.device_keys(&self.device)
			.await?
			.ok_or(DeviceError::Backup(crate::BackupError::NoDeviceKeys))
	}

	/// This device's entry as its keys give it.
	pub(super) fn own_entry(keys: &DeviceKeys, id: &DeviceId) -> DeviceEntry {
		DeviceEntry {
			device_id: id.clone(),
			signing_public_key: keys.signing.verifying_key().to_bytes(),
			wrapping_public_key: wrapping_public_key(&keys.wrapping),
			role: None,
			expires_at: None,
		}
	}

	/// The bytes of a fetched object, as held.
	pub(super) fn raw(&self, name: &ObjectName) -> Option<Bytes> {
		self.state
			.lock()
			.expect("device state")
			.raw
			.get(name)
			.cloned()
	}

	/// Adds a root record the caller verified elsewhere as a citation.
	pub fn cite_root(&self, name: ObjectName, root: sd_backup_format::model::RootRecord) {
		self.state
			.lock()
			.expect("device state")
			.held
			.insert_root(name, root);
	}

	pub(super) fn is_linked(&self, name: &ObjectName) -> bool {
		self.state
			.lock()
			.expect("device state")
			.linked
			.contains(name)
	}

	pub(super) fn mark_linked(&self, names: impl IntoIterator<Item = ObjectName>) {
		self.state
			.lock()
			.expect("device state")
			.linked
			.extend(names);
	}

	/// The root version a head search starts from.
	pub(super) fn root_hint(&self) -> Version {
		self.state.lock().expect("device state").root_hint
	}

	/// Holds a root this device read or committed as a citation, and raises
	/// the head search start to it.
	pub(super) fn note_root(&self, name: ObjectName, root: sd_backup_format::model::RootRecord) {
		let mut st = self.state.lock().expect("device state");
		st.root_hint = st.root_hint.max(root.version);
		st.held.insert_root(name, root);
	}

	/// Fetches one object a caller names, such as a device list version a
	/// root cites, so the next refresh judges it. A missing object or one
	/// whose body does not hash to its name is skipped.
	pub async fn fetch_named(&self, name: ObjectName) -> Result<()> {
		if self
			.state
			.lock()
			.expect("device state")
			.raw
			.contains_key(&name)
		{
			return Ok(());
		}
		match self.store.get_object(&name, None).await {
			Ok(bytes) if name_of(&bytes) == name => {
				self.state
					.lock()
					.expect("device state")
					.raw
					.insert(name, bytes);
				Ok(())
			}
			Ok(_) | Err(StoreError::NotFound) => Ok(()),
			Err(e) => Err(e.into()),
		}
	}

	/// Reads the head and fetches everything the held versions and roots
	/// name, then judges it all with this device's keyring.
	pub async fn refresh(&self) -> Result<ListView> {
		let keyring = self.keyring().await?;
		self.refresh_with(&keyring).await
	}

	pub(super) async fn refresh_with(&self, keyring: &Keyring) -> Result<ListView> {
		self.load_checkpoint().await?;
		let head = self.store.read_head(Head::DeviceList).await?;
		let mut st = self.state.lock().expect("device state").clone();
		let head = head.map(|h| {
			let name = name_of(&h.bytes);
			st.raw.insert(name, h.bytes);
			(name, h.tag)
		});
		let mut gone: BTreeSet<ObjectName> = BTreeSet::new();
		let mut searched: BTreeSet<ObjectName> = BTreeSet::new();
		loop {
			st.held.open(
				keyring,
				&self.drive,
				self.incarnation,
				st.raw.iter().map(|(n, b)| (*n, b.as_ref())),
				&[],
			);
			// Bootstrap: the head, or a parent a held version names, that no
			// held number opens is searched for by number once per refresh.
			let top = st
				.held
				.lists()
				.map(|(_, l)| l.list.version.0)
				.max()
				.unwrap_or(0);
			let mut targets: Vec<(ObjectName, u32)> = Vec::new();
			if let Some((h, _)) = &head {
				targets.push((*h, top.saturating_add(1)));
			}
			for (_, l) in st.held.lists() {
				if let Some(p) = l.list.parent_hash {
					targets.push((p, l.list.version.0.saturating_sub(1)));
				}
			}
			let mut found = false;
			for (name, start) in targets {
				if st.held.get(&name).is_some() || !searched.insert(name) {
					continue;
				}
				let Some(bytes) = st.raw.get(&name).cloned() else {
					continue;
				};
				found |= st.held.search(
					keyring,
					&self.drive,
					self.incarnation,
					name,
					&bytes,
					start,
					BOOTSTRAP_SEARCH,
				);
			}
			if found {
				continue;
			}
			let mut want: BTreeSet<ObjectName> = BTreeSet::new();
			for (_, l) in st.held.lists() {
				want.extend(l.list.parent_hash);
				want.extend(l.list.repairs);
				want.extend(l.list.recovers.iter().flatten().copied());
			}
			want.extend(st.held.roots.values().map(|r| r.device_list_hash));
			let missing: Vec<ObjectName> = want
				.into_iter()
				.filter(|n| !st.raw.contains_key(n) && !gone.contains(n))
				.collect();
			if missing.is_empty() {
				break;
			}
			for name in missing {
				match self.store.get_object(&name, None).await {
					Ok(bytes) if name_of(&bytes) == name => {
						st.raw.insert(name, bytes);
					}
					// A wrong body or a missing object gives no verdict on
					// what needs it; the next refresh asks again.
					Ok(_) | Err(StoreError::NotFound) => {
						gone.insert(name);
					}
					Err(e) => return Err(e.into()),
				}
			}
		}
		let head_verdict = match &head {
			Some((name, _)) => self.chain(&st.held).verdict(name),
			None => Verdict::NoVerdict,
		};
		if let (Some((name, _)), Verdict::Valid) = (&head, &head_verdict) {
			st.held.sight(*name);
		}
		let fork = ForkState::compute(&self.chain(&st.held));
		let view = ListView {
			head,
			head_verdict,
			fork,
			held: st.held.clone(),
		};
		*self.state.lock().expect("device state") = st;
		self.save_checkpoint().await?;
		Ok(view)
	}

	/// The root position this device verified as highest, which a removal
	/// signs as `root_basis`. The root head is read, opened, added as a
	/// citation and accepted under the device list rules first.
	pub async fn root_basis(&self, keyring: &Keyring) -> Result<RootBasis> {
		let head = self
			.store
			.read_head(Head::Root)
			.await?
			.ok_or(DeviceError::NoRootBasis)?;
		let name = name_of(&head.bytes);
		let hint = self.state.lock().expect("device state").root_hint;
		let record = find_root_version(
			keyring,
			self.drive,
			self.incarnation,
			&name,
			&head.bytes,
			hint,
			HEAD_SEARCH_CAP,
		)
		.map_err(|_| DeviceError::NoRootBasis)?;
		let version = record.version;
		{
			let mut st = self.state.lock().expect("device state");
			st.held.insert_root(name, record.clone());
			st.root_hint = st.root_hint.max(version);
		}
		self.hold_head_chain(keyring, name, &record).await?;
		let view = self.refresh_with(keyring).await?;
		let chain = self.chain(&view.held);
		if let Some(basis) = super::chain::pinned_above(&chain, version) {
			return Err(DeviceError::HeadBelowRemovalBasis {
				head: version.0,
				basis: basis.0,
			});
		}
		if root_accepted(&chain, &view.fork, &name) != Some(true)
			|| super::chain::replaces_removal_basis(&chain, &name, &record)
		{
			return Err(DeviceError::NoRootBasis);
		}
		Ok(RootBasis {
			version,
			hash: name,
		})
	}

	/// A next version of `parent` with every field a version carries.
	pub(super) fn draft(
		&self,
		parent: (&ObjectName, &DeviceList),
		version: Version,
		devices: Vec<DeviceEntry>,
	) -> DeviceList {
		let mut devices = devices;
		devices.sort_by(|a, b| a.device_id.cmp(&b.device_id));
		DeviceList {
			format: sd_backup_format::SPEC_VERSION,
			kind: DeviceListKind,
			drive_id: self.drive,
			incarnation: self.incarnation,
			version,
			parent_hash: Some(*parent.0),
			created_at: now(),
			author_device_id: self.device.clone(),
			devices,
			recovers: None,
			repairs: None,
			root_basis: None,
			signature: None,
		}
	}

	/// Signs and seals `list` under `opened_under`, judges it against
	/// `view`, and commits it on the head `view` read. `None` means another
	/// writer moved the head first.
	pub(super) async fn commit(
		&self,
		keyring: &Keyring,
		signer: &SigningKey,
		mut list: DeviceList,
		opened_under: Version,
		view: &ListView,
	) -> Result<Option<ObjectName>> {
		sign_device_list(signer, &mut list)?;
		let (epoch, key) = keyring
			.current()
			.ok_or(DeviceError::Backup(crate::BackupError::NoKeyring))?;
		let sealed = seal_index(
			&derive(key),
			epoch,
			IndexAad::DeviceList {
				drive: self.drive,
				incarnation: self.incarnation,
				version: opened_under,
			},
			&canonicalize(&list)?,
			&mut OsEntropy,
		);
		let mut trial = view.held.clone();
		trial.insert_list(sealed.name, list.clone(), opened_under);
		match self.chain(&trial).verdict(&sealed.name) {
			Verdict::Valid => {}
			Verdict::Fault(why) => return Err(DeviceError::SelfCheck(why)),
			Verdict::NoVerdict => return Err(DeviceError::SelfCheck("no verdict")),
		}
		let outcome = commit_record(
			self.store.as_ref(),
			Head::DeviceList,
			&sealed,
			view.head_tag(),
			CommitContext::default(),
		)
		.await?;
		match outcome {
			CommitOutcome::Committed { .. } => {
				{
					let mut st = self.state.lock().expect("device state");
					st.raw.insert(sealed.name, Bytes::from(sealed.bytes));
					st.held.insert_list(sealed.name, list, opened_under);
					st.held.sight(sealed.name);
				}
				self.save_checkpoint().await?;
				Ok(Some(sealed.name))
			}
			CommitOutcome::Stale { .. } => Ok(None),
		}
	}

	/// The version an ordinary change builds on. A head this device has no
	/// valid verdict on is repaired first.
	pub(super) async fn ordinary_base(
		&self,
		keyring: &Keyring,
		keys: &DeviceKeys,
	) -> Result<ListView> {
		let mut view = self.refresh_with(keyring).await?;
		if view.forked() {
			return Err(DeviceError::Forked);
		}
		if view.head.is_some() && view.head_verdict != Verdict::Valid {
			self.repair_with(keyring, keys, None).await?;
			view = self.refresh_with(keyring).await?;
		}
		let current = view.current_list().ok_or(DeviceError::NoVerifiedVersion)?;
		if current.device(&self.device) != Some(&Self::own_entry(keys, &self.device)) {
			return Err(DeviceError::NotListed);
		}
		Ok(view)
	}

	/// The next ordinary number after `v`.
	pub(super) fn next(v: Version) -> Result<Version> {
		v.0.checked_add(1)
			.map(Version)
			.ok_or(DeviceError::Overflow(v))
	}
}
