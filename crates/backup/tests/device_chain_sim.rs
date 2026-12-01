//! # Device list rules against the simulator
//!
//! `sd-device-list-sim` models the device list rules over symbolic objects.
//! These tests rebuild every simulator world as real objects (Ed25519
//! signatures, XChaCha20-Poly1305 objects opened under their AAD number,
//! BLAKE3 names), judge them with `sd_backup::devices::chain`, and require
//! the same answers the simulator gives: every verdict, the fork state, each
//! recovery's membership, each repair's target category and each root
//! verdict. The directed shapes the simulator pins (the nested-recovery
//! re-list, the copy-and-remove eviction, the rejected union filter repros)
//! also get direct assertions on the real result.
//!
//! The simulator treats every stored version as readable. A real reader
//! cannot open an object encrypted under a number no held version gives, so
//! it has no verdict on it, and none on anything built on it, where the
//! simulator may call it a fault. That is the one difference allowed, and it
//! never touches a valid verdict.

use std::collections::{BTreeSet, HashMap};

use ed25519_dalek::SigningKey;

use sd_backup::devices::chain::{root_accepted, Chain, ForkState, Held, RepairTarget, Verdict};
use sd_backup::devices::policy::ListedDevicesOnly;
use sd_backup::devices::testing::{timestamp, TestDrive};
use sd_backup_format::canonical::canonicalize;
use sd_backup_format::entropy::SeededEntropy;
use sd_backup_format::ids::{DeviceId, Epoch, ObjectName, Version};
use sd_backup_format::model::{DeviceEntry, RootBasis, RootKind, RootRecord};
use sd_backup_format::object::name_of;
use sd_backup_format::sign::{sign_device_list, sign_root};

use sd_device_list_sim::fork::ForkState as SimForkState;
use sd_device_list_sim::model::{Entry, Hash, Obj, World};
use sd_device_list_sim::rng::Rng;
use sd_device_list_sim::roots::root_accepted as sim_root_accepted;
use sd_device_list_sim::rules::{Judge, RepairTarget as SimRepairTarget, Verdict as SimVerdict};
use sd_device_list_sim::{Builder, Kind, Rules, Scenario, Sim};

fn derived(purpose: &str, n: u64) -> [u8; 32] {
	let mut h = blake3::Hasher::new();
	h.update(b"device chain sim bridge\0");
	h.update(purpose.as_bytes());
	h.update(&n.to_be_bytes());
	*h.finalize().as_bytes()
}

fn device_id(id: u32) -> DeviceId {
	DeviceId::new(format!("d{id:05}")).unwrap()
}

fn signing_key(key: u32) -> SigningKey {
	SigningKey::from_bytes(&derived("sign", key as u64))
}

fn entry(e: &Entry) -> DeviceEntry {
	DeviceEntry {
		device_id: device_id(e.id),
		signing_public_key: signing_key(e.sign).verifying_key().to_bytes(),
		wrapping_public_key: derived("wrap", e.wrap as u64),
		role: None,
		expires_at: None,
	}
}

/// A simulator world rebuilt as real objects.
struct Bridge<'w> {
	world: &'w World,
	drive: TestDrive,
	names: HashMap<Hash, ObjectName>,
	raw: Vec<(ObjectName, Vec<u8>)>,
	roots: Vec<(ObjectName, RootRecord)>,
}

impl<'w> Bridge<'w> {
	fn new(world: &'w World) -> Self {
		let mut b = Bridge {
			world,
			drive: TestDrive::new("sim bridge"),
			names: HashMap::new(),
			raw: Vec::new(),
			roots: Vec::new(),
		};
		let all: Vec<Hash> = world.objects.keys().copied().collect();
		for h in all {
			b.name(h);
		}
		b
	}

	fn name(&mut self, h: Hash) -> ObjectName {
		if let Some(n) = self.names.get(&h) {
			return *n;
		}
		let n = match self.world.objects.get(&h) {
			None => ObjectName::from_bytes(derived("missing", h)),
			Some(Obj::Garbage(nonce)) => {
				let mut bytes = Vec::new();
				for i in 0..4 {
					bytes.extend_from_slice(&derived("garbage", ((*nonce as u64) << 8) | i));
				}
				let n = name_of(&bytes);
				self.raw.push((n, bytes));
				n
			}
			Some(Obj::List(v)) => {
				let v = v.clone();
				let parent = v.parent.map(|p| self.name(p));
				let recovers = v.recovers.map(|[a, b]| {
					let (x, y) = (self.name(a), self.name(b));
					let (lo, hi) = if x < y { (x, y) } else { (y, x) };
					if a < b {
						vec![lo, hi]
					} else if a > b {
						vec![hi, lo]
					} else {
						vec![x, x]
					}
				});
				let repairs = v.repairs.map(|t| self.name(t));
				let root_basis = v.root_basis.map(|rb| RootBasis {
					version: Version(rb.version),
					hash: self.name(rb.hash),
				});
				let mut list = self.drive.unsigned(
					v.number,
					parent,
					&device_id(v.author),
					v.devices.iter().map(entry).collect(),
					v.nonce as u64,
				);
				list.recovers = recovers;
				list.repairs = repairs;
				list.root_basis = root_basis;
				sign_device_list(&signing_key(v.signed_with), &mut list).unwrap();
				let mut entropy = SeededEntropy::new(&format!("sim object {h}"));
				let sealed = self.drive.seal_signed(&list, Version(v.aad), &mut entropy);
				self.raw.push((sealed.name, sealed.bytes));
				sealed.name
			}
			Some(Obj::Root(r)) => {
				let r = r.clone();
				let prior = r.prior.map(|p| self.name(p));
				let cites = self.name(r.cites);
				let supersedes = r.supersedes.map(|s| self.name(s));
				let mut record = RootRecord {
					format: 1,
					kind: RootKind,
					drive_id: self.drive.drive,
					incarnation: self.drive.incarnation,
					version: Version(r.number),
					parent_version: (r.number > 1).then(|| Version(r.number - 1)),
					prior_root_hash: prior,
					created_at: timestamp(r.nonce as u64),
					author_device_id: device_id(r.author),
					key_epoch: Epoch(1),
					authority_epoch: 0,
					authority_holder: None,
					device_list_version: Version(r.cites_number),
					device_list_hash: cites,
					min_client_version: "0.1.0".into(),
					root: ObjectName::from_bytes(derived("tree", h)),
					supersedes,
					signature: None,
				};
				sign_root(&signing_key(r.signed_with), &mut record).unwrap();
				let n = name_of(canonicalize(&record).unwrap().as_bytes());
				self.roots.push((n, record));
				n
			}
		};
		self.names.insert(h, n);
		n
	}

	fn held(&self) -> Held {
		let mut held = if self.world.hosted {
			Held::hosted()
		} else {
			Held::default()
		};
		held.open(
			&self.drive.keyring,
			&self.drive.drive,
			self.drive.incarnation,
			self.raw.iter().map(|(n, b)| (*n, b.as_slice())),
			&[],
		);
		for (n, r) in &self.roots {
			held.insert_root(*n, r.clone());
		}
		for h in &self.world.sighted {
			held.sight(self.names[h]);
		}
		if let Some(committed) = held.committed.as_mut() {
			for (h, n) in &self.world.committed {
				committed.insert(self.names[h], *n);
			}
		}
		held
	}
}

fn same(sim: &SimVerdict, real: &Verdict) -> bool {
	match (sim, real) {
		(SimVerdict::Valid, Verdict::Valid) => true,
		(SimVerdict::NoVerdict, Verdict::NoVerdict) => true,
		(SimVerdict::Fault(a), Verdict::Fault(b)) => a == b,
		_ => false,
	}
}

/// What one comparison covered.
#[derive(Default, Debug)]
struct Tally {
	versions: usize,
	unreadable: usize,
	shapes: usize,
	repairs: usize,
	roots: usize,
}

/// Judges `world` with both implementations and fails on any difference.
fn compare(world: &World, context: &str) -> Tally {
	let bridge = Bridge::new(world);
	let held = bridge.held();
	let chain = Chain::new(&held, &ListedDevicesOnly);
	let judge = Judge::new(world, Rules::REV14);
	let map = |h: &Hash| bridge.names[h];
	let back: HashMap<ObjectName, Hash> = bridge.names.iter().map(|(h, n)| (*n, *h)).collect();
	let mut tally = Tally::default();

	// Objects the real reader could not open, and everything built on them.
	let mut unreadable: BTreeSet<Hash> = BTreeSet::new();
	for (h, _) in world.versions() {
		if held.get(&map(&h)).is_none() {
			unreadable.insert(h);
		}
	}
	let mut grew = true;
	while grew {
		grew = false;
		for (h, v) in world.versions() {
			if !unreadable.contains(&h) && v.parent.is_some_and(|p| unreadable.contains(&p)) {
				unreadable.insert(h);
				grew = true;
			}
		}
	}

	for (h, v) in world.versions() {
		tally.versions += 1;
		let sim = judge.verdict(h);
		let real = chain.verdict(&map(&h));
		if unreadable.contains(&h) {
			tally.unreadable += 1;
			assert!(
				sim != SimVerdict::Valid && real == Verdict::NoVerdict,
				"{context}: unreadable version {h:x}: sim {sim:?}, real {real:?}"
			);
			continue;
		}
		assert!(
			same(&sim, &real),
			"{context}: verdict on v{} {h:x}: sim {sim:?}, real {real:?}",
			v.number
		);
		if let Some(t) = v.repairs {
			let (Some(p), true) = (v.parent, sim != SimVerdict::NoVerdict) else {
				continue;
			};
			tally.repairs += 1;
			let s = judge.repair_category(p, t);
			let r = chain.repair_category(&map(&p), &map(&t));
			let s = match s {
				SimRepairTarget::FaultyChild => RepairTarget::FaultyChild,
				SimRepairTarget::NotAChild => RepairTarget::NotAChild,
				SimRepairTarget::ValidChild => RepairTarget::ValidChild,
				SimRepairTarget::Pending => RepairTarget::Pending,
			};
			assert_eq!(s, r, "{context}: repair target category of {h:x}");
		}
		if sim == SimVerdict::Valid && v.recovers.is_some() {
			tally.shapes += 1;
			let s = judge.shape_of(h).expect("valid recovery has a shape");
			let r = chain
				.shape_of(&map(&h))
				.expect("valid recovery has a shape");
			let ids = |set: &BTreeSet<u32>| -> BTreeSet<DeviceId> {
				set.iter().map(|i| device_id(*i)).collect()
			};
			let s_excluded: BTreeSet<u32> = s.excluded.keys().copied().collect();
			assert_eq!(ids(&s.union), r.union, "{context}: union of {h:x}");
			assert_eq!(
				ids(&s_excluded),
				r.excluded.keys().cloned().collect::<BTreeSet<_>>(),
				"{context}: excluded set of {h:x}"
			);
			for (id, entries) in &s.excluded {
				let real: BTreeSet<[u8; 32]> = r.excluded[&device_id(*id)]
					.iter()
					.map(|e| e.signing_public_key)
					.collect();
				let sim: BTreeSet<[u8; 32]> = entries
					.iter()
					.map(|e| signing_key(e.sign).verifying_key().to_bytes())
					.collect();
				assert_eq!(sim, real, "{context}: excluded entries of {id} in {h:x}");
			}
			assert_eq!(map(&s.c), r.c, "{context}: common ancestor of {h:x}");
		}
	}
	for (h, _) in world
		.objects
		.iter()
		.filter(|(_, o)| matches!(o, Obj::Garbage(_)))
	{
		assert_eq!(
			chain.verdict(&map(h)),
			Verdict::NoVerdict,
			"{context}: garbage"
		);
	}

	let sfs = SimForkState::compute(&judge);
	let rfs = ForkState::compute(&chain);
	let to_sim =
		|set: &BTreeSet<ObjectName>| -> BTreeSet<Hash> { set.iter().map(|n| back[n]).collect() };
	assert_eq!(sfs.citable, to_sim(&rfs.citable), "{context}: citable");
	assert_eq!(sfs.open, to_sim(&rfs.open), "{context}: open");
	assert_eq!(
		sfs.tips.iter().copied().collect::<BTreeSet<_>>(),
		to_sim(&rfs.tips.iter().copied().collect()),
		"{context}: tips"
	);
	assert_eq!(
		sfs.current().map(|h| map(&h)),
		rfs.current(),
		"{context}: current"
	);
	let sim_pairs: BTreeSet<(Hash, Hash)> = sfs
		.pairs(&judge)
		.into_iter()
		.map(|(a, b)| (a.min(b), a.max(b)))
		.collect();
	let real_pairs: BTreeSet<(Hash, Hash)> = rfs
		.pairs(&chain)
		.into_iter()
		.map(|(a, b)| (back[&a].min(back[&b]), back[&a].max(back[&b])))
		.collect();
	assert_eq!(sim_pairs, real_pairs, "{context}: pairs");

	for (h, _) in world.roots() {
		tally.roots += 1;
		let s = sim_root_accepted(&judge, &sfs, h);
		let r = root_accepted(&chain, &rfs, &map(&h));
		assert_eq!(s, r, "{context}: root {h:x}");
	}
	tally
}

/// Replays `s` one operation at a time and compares after every step.
fn compare_scenario(s: &str) -> Tally {
	let sc: Scenario = s.parse().expect("scenario parses");
	let mut total = Tally::default();
	for n in 0..=sc.ops.len() {
		let prefix = Scenario {
			ops: sc.ops[..n].to_vec(),
			..sc.clone()
		};
		let mut sim = Sim::new(Rules::REV14, prefix.honest, prefix.hostile, prefix.hosted);
		sim.lag = prefix.lag as u64;
		for (i, op) in prefix.ops.iter().enumerate() {
			sim.world.clock += 1;
			sim.apply(op);
			sim.check(i + 1);
		}
		let t = compare(&sim.world, &format!("{s} after {n} ops"));
		total.versions += t.versions;
		total.unreadable += t.unreadable;
		total.shapes += t.shapes;
		total.repairs += t.repairs;
		total.roots += t.roots;
	}
	// The settled world too: honest writers repair and resolve at the end.
	let out = Sim::run(Rules::REV14, &sc);
	compare(&out.world, &format!("{s} settled"));
	total
}

/// The scenarios the simulator pins, under their own names.
const PINNED: &[&str] = &[
	// The rev 13 blocker: nested recovery re-lists a revoked key.
	"h2m1;A0.0;R0.0.2;A1.2;A1.1;S0.1;S0.2",
	"h2m1;A0.0;R0.0.2;A1.2;A1.1;S0.2;S0.2",
	// Copied entry under the tip-against-C union.
	"h1m2;A0.0;A0.0;R0.0.3;X0.0.4.0.",
	// Removals outside the named paths.
	"h3m1;A0.0;R0.0.3;A0.0;X1.0..0.;A3.1;X0.0.6.0.",
	"h3m2;A1.0;R1.0.2;R0.0.3;R0.1.2;X0.0..0.;X0.2..0.;X3.2..0.",
	// O-1 closure bound.
	"h1m2;R0.0.0;A0.0;X3.3.3.0.",
	"h1m2;R0.0.0;A0.0;X3.3.3.0.;S0.1",
	// A writer that only signs the overall lowest pair wedges.
	"h2m0;R0.0.0;X0.0..0.0;R0.1.0",
	// The rejected union filter's campaign repros.
	"h1m1;X0.0..0.;A0.0;R0.0.1;X0.0.2.0.0;Y0.0.0",
	"h1m1;A0.0;R1.0.0;X1.7..1.;F0.0.0;Q0.0;X0.8.14.0.;X2.5.2.0.0;Y0.2.0;A0.4;R1.1.1;Y0.1.0",
	"h3m1;A2.0;R2.2.0;X2.0..0.;R2.0.4;X1.4.14.0.2;R1.4.2;F0.0.0;X0.4..0.2;X3.9..0.0",
	// Campaign counterexamples kept by the simulator.
	"h1m1;A0.0;X0.0..0.;A0.1;X3.0.11.0.;X2.2..0.0",
	// Hosted, with revocation lag, roots, repairs and garbage heads.
	"h2m1H;A0.0;R0.0.2;T0",
	"h2m1H2;A0.0;R0.0.2;X0.0..0.;T0;Y0.0.0;S0.0",
	"h2m1;A0.0;F0.0.0;M0;T0;G0;M0;P0.0.3;U2",
];

#[test]
fn pinned_scenarios_match_the_simulator_at_every_step() {
	let mut total = Tally::default();
	for s in PINNED {
		let t = compare_scenario(s);
		total.versions += t.versions;
		total.shapes += t.shapes;
		total.repairs += t.repairs;
		total.roots += t.roots;
	}
	assert!(
		total.shapes > 0 && total.repairs > 0 && total.roots > 0,
		"{total:?}"
	);
}

/// The security outcome on the real rules, read off real verdicts: no valid
/// version an unforked reader reads lists a key an honest device revoked.
fn assert_no_revoked_key_current(s: &str) {
	let sc: Scenario = s.parse().unwrap();
	let out = Sim::run(Rules::REV14, &sc);
	assert!(
		!out.violations.iter().any(|v| v.kind.is_security()),
		"{s}: {:?}",
		out.violations
	);
	let bridge = Bridge::new(&out.world);
	let held = bridge.held();
	let chain = Chain::new(&held, &ListedDevicesOnly);
	let fs = ForkState::compute(&chain);
	let Some(cur) = fs.current() else { return };
	let removed = chain.line_removed(&cur);
	let current = held.list(&cur).unwrap();
	for e in &current.devices {
		assert!(
			!removed.keys.contains(&e.signing_public_key),
			"{s}: current version lists a removed key"
		);
	}
}

#[test]
fn blocker_and_filter_repros_stay_safe_on_real_objects() {
	for s in PINNED {
		assert_no_revoked_key_current(s);
	}
}

/// The rev 13 blocker: honest 0 adds 3 and removes it, honest 1 adds 4 on a
/// stale sibling of the removal and 5 on another, and two nested recoveries
/// follow. Under rev 13 the outer recovery listed 3 again; here neither
/// recovery nor anything valid above them lists it.
#[test]
fn nested_recovery_keeps_an_earlier_revocation() {
	let s = "h2m1;A0.0;R0.0.2;A1.2;A1.1;S0.1;S0.2";
	let out = Sim::run(Rules::REV14, &s.parse().unwrap());
	let bridge = Bridge::new(&out.world);
	let held = bridge.held();
	let chain = Chain::new(&held, &ListedDevicesOnly);
	let recoveries: Vec<ObjectName> = held
		.lists()
		.filter(|(n, l)| l.list.recovers.is_some() && chain.is_valid(n))
		.map(|(n, _)| *n)
		.collect();
	assert!(!recoveries.is_empty(), "{:?}", out.log);
	let revoked = device_id(3);
	for r in recoveries {
		assert!(held.list(&r).unwrap().device(&revoked).is_none());
		for (d, l) in held.lists() {
			if chain.is_valid(d) && held.line(d).contains(&r) {
				assert!(l.list.device(&revoked).is_none());
			}
		}
	}
}

fn kinds(b: &Builder) -> Vec<Kind> {
	let judge = Judge::new(&b.world, Rules::REV14);
	let fs = SimForkState::compute(&judge);
	let mut v = Vec::new();
	sd_device_list_sim::check::check_state(&judge, &fs, 0, &mut v);
	v.into_iter().map(|v| v.kind).collect()
}

/// The documented cost. D adds H and removes E; E, removed, copies H's entry
/// onto its own branch and removes H there. The union counts that removal,
/// so D's recovery drops H. It is denial only: H's key is not revoked for
/// good, and a signer outside X can add H again under a fresh id.
#[test]
fn copy_and_remove_eviction_is_a_denial_only_cost() {
	let (mut b, v1) = Builder::new(&[0, 1]);
	b.hostile.insert(1);
	let h = Entry::fresh(2);
	let d2 = b.edit(v1, 0, &[h], &[1], true);
	let e2 = b.edit(v1, 1, &[h], &[], false);
	let e3 = b.edit(e2, 1, &[], &[2], false);
	let r = b.recover(Rules::REV14, d2, e3, d2, 0, None);
	assert!(kinds(&b).contains(&Kind::CopyRemoveEviction));
	compare(&b.world, "copy and remove");

	let bridge = Bridge::new(&b.world);
	let held = bridge.held();
	let chain = Chain::new(&held, &ListedDevicesOnly);
	let rn = bridge.names[&r];
	assert_eq!(chain.verdict(&rn), Verdict::Valid);
	let listed: Vec<DeviceId> = held
		.list(&rn)
		.unwrap()
		.devices
		.iter()
		.map(|e| e.device_id.clone())
		.collect();
	assert_eq!(listed, vec![device_id(0)]);
	// A recovery that keeps H is a chain fault.
	let mut keep = b.clone();
	let bad = keep.recover(Rules::REV14, d2, e3, d2, 0, Some(&[Entry::fresh(0), h]));
	let bridge = Bridge::new(&keep.world);
	let held = bridge.held();
	let chain = Chain::new(&held, &ListedDevicesOnly);
	assert!(matches!(
		chain.verdict(&bridge.names[&bad]),
		Verdict::Fault(_)
	));
}

/// The review's shape against the rejected filter: E adds K, honest D
/// removes E and K, listed M copies K onto a sibling, and D's recovery takes
/// M's tip as parent. The adopted rules exclude K; a recovery that lists K
/// is a chain fault.
#[test]
fn honest_revocation_wins_over_a_copied_entry() {
	for honest_e in [false, true] {
		let (mut b, v1) = Builder::new(&[0, 1, 2]);
		b.hostile.insert(2);
		if !honest_e {
			b.hostile.insert(1);
		}
		let k = Entry::fresh(5);
		let (tip, m2) = if honest_e {
			let e2 = b.edit(v1, 1, &[k], &[], true);
			let e3 = b.edit(e2, 1, &[], &[5], true);
			let e4 = b.edit(e3, 0, &[], &[1], true);
			(e4, b.edit(v1, 2, &[k], &[], false))
		} else {
			let a2 = b.edit(v1, 1, &[k], &[], false);
			let a3 = b.edit(a2, 0, &[], &[1, 5], true);
			(a3, b.edit(v1, 2, &[k], &[], false))
		};
		let r = b.recover(Rules::REV14, tip, m2, m2, 0, None);
		let mut keep = b.clone();
		let ids: Vec<Entry> = keep.world.get(m2).unwrap().devices.clone();
		let bad = keep.recover(Rules::REV14, tip, m2, m2, 0, Some(&ids));
		compare(&keep.world, "honest revocation wins");
		let bridge = Bridge::new(&keep.world);
		let held = bridge.held();
		let chain = Chain::new(&held, &ListedDevicesOnly);
		assert_eq!(chain.verdict(&bridge.names[&r]), Verdict::Valid);
		assert!(held
			.list(&bridge.names[&r])
			.unwrap()
			.device(&device_id(5))
			.is_none());
		assert!(matches!(
			chain.verdict(&bridge.names[&bad]),
			Verdict::Fault(_)
		));
	}
}

/// A descendant of a recovery cannot list an id or key the recovery
/// excluded, even one its own line never listed.
#[test]
fn child_of_recovery_cannot_relist_an_excluded_key() {
	let (mut b, v1) = Builder::new(&[0, 1, 2]);
	b.hostile.insert(1);
	b.hostile.insert(2);
	let k = Entry::fresh(5);
	let a2 = b.edit(v1, 1, &[k], &[], false);
	let a3 = b.edit(a2, 0, &[], &[1, 5], true);
	let m2 = b.edit(v1, 2, &[], &[], false);
	let r = b.recover(Rules::REV14, a3, m2, m2, 0, None);
	let relist_id = b.edit(r, 2, &[k], &[], false);
	let other_id = Entry { id: 9, ..k };
	let relist_key = b.edit(r, 2, &[other_id], &[], false);
	compare(&b.world, "child of recovery");
	let bridge = Bridge::new(&b.world);
	let held = bridge.held();
	let chain = Chain::new(&held, &ListedDevicesOnly);
	assert_eq!(chain.verdict(&bridge.names[&r]), Verdict::Valid);
	assert_eq!(
		chain.verdict(&bridge.names[&relist_id]),
		Verdict::Fault("rule 5: re-lists a removed id")
	);
	assert_eq!(
		chain.verdict(&bridge.names[&relist_key]),
		Verdict::Fault("rule 5: lists a removed signing key")
	);
}

/// Seeds for the randomized differential run. CI runs a fixed set; set
/// `SD_DEVICE_CHAIN_SEEDS` to run more.
#[test]
fn random_campaign_matches_the_simulator() {
	let seeds: u64 = std::env::var("SD_DEVICE_CHAIN_SEEDS")
		.ok()
		.and_then(|s| s.parse().ok())
		.unwrap_or(300);
	let mut total = Tally::default();
	for seed in 0..seeds {
		let sc = Scenario::generate(&mut Rng::new(seed));
		let out = Sim::run(Rules::REV14, &sc);
		let t = compare(&out.world, &format!("seed {seed}: {sc}"));
		total.versions += t.versions;
		total.unreadable += t.unreadable;
		total.shapes += t.shapes;
		total.repairs += t.repairs;
		total.roots += t.roots;
		// Half way through, too, while the attacker still writes.
		let half = Scenario {
			ops: sc.ops[..sc.ops.len() / 2].to_vec(),
			..sc.clone()
		};
		compare(
			&Sim::run(Rules::REV14, &half).world,
			&format!("seed {seed} half: {half}"),
		);
	}
	eprintln!("random campaign: {seeds} seeds, {total:?}");
	assert!(total.shapes > 0 && total.repairs > 0 && total.roots > 0);
}
