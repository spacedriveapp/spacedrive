//! The checked-in vectors must equal what the generator produces now. A
//! failure means a byte rule changed: regenerate with
//! `cargo run -p sd-backup-format --bin vectors` and review the diff, never
//! edit a vector by hand.

use std::path::Path;

#[test]
fn vectors_are_current() {
	let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("vectors");
	let checked_in = sd_backup_format::vectors::read(&dir).expect("read vectors/");
	let generated = sd_backup_format::vectors::generate();
	let names = |m: &std::collections::BTreeMap<String, _>| m.keys().cloned().collect::<Vec<_>>();
	assert_eq!(
		names(&checked_in),
		names(&generated),
		"vector file set differs"
	);
	for (name, value) in &generated {
		assert!(
			checked_in[name] == *value,
			"{name} is stale; regenerate the vectors"
		);
	}
}

#[test]
fn checked_in_vectors_conform() {
	let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("vectors");
	let files = sd_backup_format::vectors::read(&dir).expect("read vectors/");
	assert_eq!(
		sd_backup_format::vectors::verify(&files),
		Vec::<String>::new()
	);
}
