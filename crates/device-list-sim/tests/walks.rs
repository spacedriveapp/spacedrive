//! # Walk tests
//!
//! The walk engine under work caps, restarts, joins and live extension,
//! checked against the verdict each head's own full path gives with no cap.
//! Covers vectors (al), (an), (ao), (ap), (ar), (as) and (au), the two walk
//! seeds of the frozen open items, and the live walk extension seed.

use std::collections::BTreeSet;

use sd_device_list_sim::rng::Rng;
use sd_device_list_sim::walk::{oracle, JoinRule, Name, Object, Outcome, Reader, Store};

const UNCAPPED: usize = usize::MAX;

fn chain(store: &mut Store, from: Name, names: std::ops::RangeInclusive<Name>) -> Name {
	let mut parent = from;
	for n in names {
		store.put(
			n,
			Object::Version {
				parent: Some(parent),
			},
		);
		parent = n;
	}
	parent
}

fn base() -> Store {
	let mut s = Store::default();
	s.put(1, Object::Version { parent: None });
	s
}

struct Case {
	store: Store,
	serves: Vec<(usize, Name)>,
	restarts: BTreeSet<usize>,
}

fn random_case(seed: u64) -> Case {
	let mut rng = Rng::new(seed);
	let mut store = base();
	let mut versions: Vec<Name> = vec![1];
	let mut next: Name = 2;
	let mut heads = Vec::new();
	for _ in 0..1 + rng.below(3) {
		let from = versions[rng.below(versions.len() as u64) as usize];
		let len = 1 + rng.below(14);
		let top = chain(&mut store, from, next..=next + len - 1);
		versions.extend(next..=top);
		next = top + 1;
		heads.push(top);
	}
	let bad: Vec<Name> = (next..next + rng.below(7)).collect();
	next += bad.len() as Name;
	for &g in &bad {
		let aid = match rng.below(4) {
			0 => None,
			1 => Some(versions[rng.below(versions.len() as u64) as usize]),
			2 => Some(10_000 + rng.below(5)),
			_ => Some(bad[rng.below(bad.len() as u64) as usize]),
		};
		store.put(g, Object::Bad { aid });
		heads.push(g);
	}
	for _ in 0..rng.below(3) {
		heads.push(versions[rng.below(versions.len() as u64) as usize]);
	}
	let span = 1 + rng.below(30) as usize;
	let serves = heads
		.into_iter()
		.map(|h| (rng.below(span as u64) as usize, h))
		.collect();
	let restarts = (0..rng.below(7))
		.map(|_| rng.below(span as u64 + 10) as usize)
		.collect();
	let _ = next;
	Case {
		store,
		serves,
		restarts,
	}
}

fn run(case: &Case, cap: usize, durable_cursor: bool, join: JoinRule) -> Reader {
	let mut store = case.store.clone();
	let mut r = Reader::holding(&[1], durable_cursor);
	r.join = join;
	let last = case
		.serves
		.iter()
		.map(|(a, _)| *a)
		.chain(case.restarts.iter().copied())
		.max()
		.unwrap_or(0);
	for a in 0..=last {
		for (_, h) in case.serves.iter().filter(|(at, _)| *at == a) {
			r.serve(*h);
		}
		if case.restarts.contains(&a) {
			r.restart();
		}
		r.attempt(&mut store, cap);
	}
	assert!(
		r.drain(&mut store, cap, 10_000),
		"walks never finished: cap {cap} durable {durable_cursor} {join:?} {:?}",
		r.pending
	);
	r
}

fn mismatches(case: &Case, r: &Reader) -> Vec<Name> {
	let held0: BTreeSet<Name> = [1].into_iter().collect();
	let mut out = Vec::new();
	for (_, h) in &case.serves {
		let want = oracle(&case.store, &held0, *h);
		if r.outcome(*h) != Some(want) || r.sighted.contains(h) != (want == Outcome::Valid) {
			out.push(*h);
		}
	}
	out
}

/// Any cap, any restarts, either cursor: every head gets the verdict and the
/// sighting its own path gives with no cap.
#[test]
fn cap_and_restarts_change_attempts_only() {
	let mut literal_misses = 0;
	for seed in 0..3000 {
		let case = random_case(seed);
		for cap in [1, 2, 3, 5, UNCAPPED] {
			for durable in [false, true] {
				let r = run(&case, cap, durable, JoinRule::OwnPath);
				let m = mismatches(&case, &r);
				assert!(
					m.is_empty(),
					"seed {seed} cap {cap} durable {durable}: heads {m:?}"
				);
			}
			let r = run(&case, cap, false, JoinRule::Rev13Literal);
			if !mismatches(&case, &r).is_empty() {
				literal_misses += 1;
			}
		}
	}
	assert!(literal_misses > 0, "the literal join rule never diverged");
}

/// A garbage head G declares a valid version Y5 as parent. Its walk saves Y5,
/// then the head moves to the valid Y8, whose walk joins G's at Y5. G's
/// opening fails at G itself. Read word for word, rev 13 ends Y8 with G and
/// opens the writer path over a valid head; read by the join-is-a-shortcut
/// sentence, Y8 opens from the saved versions.
#[test]
fn joined_walk_failing_above_the_join_point() {
	let mut store = base();
	chain(&mut store, 1, 2..=9);
	let g = 50;
	store.put(g, Object::Bad { aid: Some(6) });
	for (join, want) in [
		(JoinRule::OwnPath, Outcome::Valid),
		(JoinRule::Rev13Literal, Outcome::Ended),
	] {
		let mut s = store.clone();
		let mut r = Reader::holding(&[1], false);
		r.join = join;
		r.serve(g);
		r.attempt(&mut s, 2);
		r.serve(9);
		assert!(r.drain(&mut s, 1, 1000));
		assert_eq!(r.outcome(g), Some(Outcome::Ended));
		assert_eq!(r.outcome(9), Some(want), "{join:?}");
		assert_eq!(
			oracle(&store, &[1].into_iter().collect(), 9),
			Outcome::Valid
		);
	}
}

/// Frozen open items seed 2: k-cycle joins with the head moving, caps from 1
/// to k + 2, and a restart with a cursor wipe at every attempt for a while.
#[test]
fn k_cycle_joins_all_end() {
	for k in 2..=6u64 {
		for cap in 1..=(k as usize + 2) {
			for wipes in [0, 1, 3 * k as usize] {
				let mut store = base();
				let honest = chain(&mut store, 1, 2..=4);
				let g: Vec<Name> = (100..100 + k).collect();
				for i in 0..k as usize {
					store.put(
						g[i],
						Object::Bad {
							aid: Some(g[(i + 1) % k as usize]),
						},
					);
				}
				let mut r = Reader::holding(&[1], false);
				for (a, &gi) in g.iter().enumerate() {
					r.serve(gi);
					if a < wipes {
						r.restart();
					}
					r.attempt(&mut store, cap);
				}
				r.serve(honest);
				for _ in 0..wipes {
					r.restart();
					r.attempt(&mut store, cap);
				}
				assert!(r.drain(&mut store, cap, 1000), "k {k} cap {cap}");
				for gi in &g {
					assert_eq!(r.outcome(*gi), Some(Outcome::Ended));
				}
				assert!(r.sighted.contains(&honest));
				assert_eq!(r.sighted.len(), 1);
			}
		}
	}
}

/// Frozen open items seed 3: a restart on every attempt at cap 1, with an
/// endless fabricated chain whose head sorts first. Rev 13 keeps the cursor
/// in the cache, so a one-name honest walk starves for as long as the
/// restarts go on; a durable cursor serves it on the second attempt. Once
/// the restarts stop, both finish.
#[test]
fn cursor_in_cache_starves_under_constant_restarts() {
	for durable in [false, true] {
		let mut store = base();
		store.put(0, Object::Bad { aid: Some(1_000) });
		store.extend_live(1_000, 1_001);
		store.put(2, Object::Version { parent: Some(1) });
		let mut r = Reader::holding(&[1], durable);
		r.serve(0);
		r.serve(2);
		let mut served_at = None;
		for a in 0..500 {
			r.restart();
			r.attempt(&mut store, 1);
			if served_at.is_none() && r.sighted.contains(&2) {
				served_at = Some(a);
			}
		}
		if durable {
			assert_eq!(served_at, Some(1));
		} else {
			assert_eq!(served_at, None);
			for _ in 0..3 {
				r.attempt(&mut store, 1);
			}
			assert!(r.sighted.contains(&2));
		}
		assert!(r.pending.contains(&0));
	}
}

/// Reconcile seed 6 and O-15: a bucket writer keeps a walk alive by
/// uploading each declared name just in time. The walk never gives a verdict
/// or a sighting while that goes on, never starves another walk, and ends
/// with no verdict soon after the credentials are rotated.
#[test]
fn live_extension_pends_until_rotation() {
	let mut rng = Rng::new(7);
	for _ in 0..200 {
		let rotate_at = 1 + rng.below(200) as usize;
		let cap = 1 + rng.below(4) as usize;
		let mut store = base();
		store.put(5, Object::Bad { aid: Some(1_000) });
		store.extend_live(1_000, 1_001);
		let honest = chain(&mut store, 1, 2..=4);
		let mut r = Reader::holding(&[1], false);
		r.serve(5);
		r.serve(honest);
		for a in 0..rotate_at {
			r.attempt(&mut store, cap);
			if a >= 6 {
				assert!(r.sighted.contains(&honest));
			}
			assert!(r.outcome(5).is_none());
		}
		store.rotated = true;
		assert!(r.drain(&mut store, cap, 3));
		assert_eq!(r.outcome(5), Some(Outcome::Ended));
		assert!(!r.sighted.contains(&5));
	}
}

/// (al): garbage set as head with a held version as its aid has no verdict.
#[test]
fn vector_al_garbage_over_held_has_no_verdict() {
	let mut store = base();
	chain(&mut store, 1, 2..=7);
	store.put(90, Object::Bad { aid: Some(7) });
	let mut r = Reader::holding(&[1, 2, 3, 4, 5, 6, 7], false);
	r.serve(90);
	assert!(r.drain(&mut store, 1, 10));
	assert_eq!(r.outcome(90), Some(Outcome::Ended));
	assert!(!r.held.contains(&90));
}

/// (an): two garbage objects whose aids name each other end the walk.
#[test]
fn vector_an_loop_ends() {
	let mut store = base();
	store.put(10, Object::Bad { aid: Some(11) });
	store.put(11, Object::Bad { aid: Some(10) });
	for cap in [1, 2, UNCAPPED] {
		let mut s = store.clone();
		let mut r = Reader::holding(&[1], false);
		r.serve(10);
		assert!(r.drain(&mut s, cap, 10));
		assert_eq!(r.outcome(10), Some(Outcome::Ended));
	}
}

/// (ao), (ap): a valid chain longer than one attempt's cap pauses the walk;
/// every engine ends with the same valid head and sighting, and a larger cap
/// only takes fewer attempts.
#[test]
fn vectors_ao_ap_long_chain() {
	let mut store = base();
	let top = chain(&mut store, 1, 2..=7);
	let yn = chain(&mut store, top, 100..=160);
	let mut attempts = Vec::new();
	for cap in [1, 8, 64, UNCAPPED] {
		let mut s = store.clone();
		let mut r = Reader::holding(&(1..=7).collect::<Vec<_>>(), false);
		r.serve(yn);
		r.attempt(&mut s, cap);
		if cap < 61 {
			assert!(r.outcome(yn).is_none(), "a cap hit is not a verdict");
		}
		assert!(r.drain(&mut s, cap, 1000));
		assert_eq!(r.outcome(yn), Some(Outcome::Valid));
		attempts.push(r.attempts);
	}
	assert!(attempts.windows(2).all(|w| w[0] >= w[1]), "{attempts:?}");
}

/// (ar): a head whose walk joins another head's saved, unfinished walk on a
/// valid chain opens when the joined walk finishes, at any cap.
#[test]
fn vector_ar_join_unfinished_walk() {
	let mut store = base();
	let y = chain(&mut store, 1, 100..=140);
	store.put(141, Object::Version { parent: Some(y) });
	for cap in [1, 3, UNCAPPED] {
		let mut s = store.clone();
		let mut r = Reader::holding(&[1], false);
		r.serve(y);
		r.attempt(&mut s, cap);
		r.serve(141);
		assert!(r.drain(&mut s, cap, 1000));
		assert_eq!(r.outcome(141), Some(Outcome::Valid));
		assert_eq!(r.outcome(y), Some(Outcome::Valid));
	}
}

/// (as): a restart between two sightings. Both readers sight Y_N whatever
/// their caps, and the restarted one only spends more fetches.
#[test]
fn vector_as_restart_between_sightings() {
	let mut store = base();
	let yn = chain(&mut store, 1, 100..=130);
	let mut p = Reader::holding(&[1], false);
	let mut d = Reader::holding(&[1], false);
	p.serve(yn);
	d.serve(yn);
	p.attempt(&mut store.clone(), UNCAPPED);
	d.attempt(&mut store.clone(), 4);
	d.restart();
	assert!(d.drain(&mut store.clone(), 4, 100));
	assert_eq!(p.sighted, d.sighted);
	assert!(d.fetches > p.fetches);
}

/// (au): two pending walks that join each other both end.
#[test]
fn vector_au_mutual_join_ends() {
	let mut store = base();
	store.put(10, Object::Bad { aid: Some(11) });
	store.put(11, Object::Bad { aid: Some(10) });
	for cap in [1, 2, UNCAPPED] {
		let mut s = store.clone();
		let mut r = Reader::holding(&[1], false);
		r.serve(10);
		r.attempt(&mut s, 1);
		r.serve(11);
		assert!(r.drain(&mut s, cap, 10));
		assert_eq!(r.outcome(10), Some(Outcome::Ended));
		assert_eq!(r.outcome(11), Some(Outcome::Ended));
	}
}

/// A walk that ended at a missing name has no verdict. Once the name is
/// uploaded, reading the head again walks it afresh and opens it.
#[test]
fn ended_walk_retries_on_a_new_read() {
	let mut store = base();
	store.put(3, Object::Version { parent: Some(2) });
	let mut r = Reader::holding(&[1], false);
	r.serve(3);
	assert!(r.drain(&mut store, 1, 10));
	assert_eq!(r.outcome(3), Some(Outcome::Ended));
	store.put(2, Object::Version { parent: Some(1) });
	r.serve(3);
	assert!(r.outcome(3).is_none());
	assert!(r.drain(&mut store, 1, 10));
	assert_eq!(r.outcome(3), Some(Outcome::Valid));
	assert!(r.sighted.contains(&3));
}

/// The retry does not join another head's ended walk: 4 joined 3's walk,
/// both ended at the missing 2, and once 2 arrives reading 4 again opens it.
#[test]
fn retry_does_not_join_a_stale_ended_walk() {
	let mut store = base();
	store.put(3, Object::Version { parent: Some(2) });
	store.put(4, Object::Version { parent: Some(3) });
	let mut r = Reader::holding(&[1], false);
	r.serve(3);
	assert!(r.drain(&mut store, 1, 10));
	r.serve(4);
	assert!(r.drain(&mut store, 1, 10));
	assert_eq!(r.outcome(4), Some(Outcome::Ended));
	store.put(2, Object::Version { parent: Some(1) });
	r.serve(4);
	assert!(r.drain(&mut store, 1, 10));
	assert_eq!(r.outcome(4), Some(Outcome::Valid));
	assert_eq!(r.outcome(3), Some(Outcome::Ended));
	r.serve(3);
	assert_eq!(r.outcome(3), Some(Outcome::Valid));
}
