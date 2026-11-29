//! The backup format re-implements the two content hashes so it does not
//! depend on sd-core. This suite proves the two implementations agree on the
//! sizes where the sampling rules change.

use std::io::Cursor;

use sd_backup_format::{hash, vectors::pattern};
use sd_core::domain::content_identity::ContentHashGenerator;

const SIZES: [usize; 6] = [1, 1000, 102_400, 102_401, 300_000, 1024 * 1024 + 7];

#[tokio::test]
async fn backup_hashes_match_core() {
	let dir = tempfile::tempdir().unwrap();
	for size in SIZES {
		let data = pattern(size);
		let path = dir.path().join(format!("file-{size}"));
		std::fs::write(&path, &data).unwrap();

		let core_confirmed = ContentHashGenerator::generate_integrity_hash(&path)
			.await
			.unwrap();
		let confirmed = hash::confirmed_hash(data.as_slice()).unwrap();
		assert_eq!(
			core_confirmed,
			blake3::Hash::from_bytes(confirmed.0).to_hex().as_str(),
			"confirmed, {size} bytes"
		);

		let core_candidate = ContentHashGenerator::generate_content_hash(&path)
			.await
			.unwrap();
		let candidate = hash::candidate_hash(Cursor::new(&data), size as u64)
			.unwrap()
			.unwrap();
		let candidate_hex: String = candidate.0.iter().map(|b| format!("{b:02x}")).collect();
		assert_eq!(core_candidate, candidate_hex, "candidate, {size} bytes");
	}
}

#[tokio::test]
async fn empty_file_has_a_confirmed_hash_and_no_candidate() {
	let dir = tempfile::tempdir().unwrap();
	let path = dir.path().join("empty");
	std::fs::write(&path, b"").unwrap();
	let core_confirmed = ContentHashGenerator::generate_integrity_hash(&path)
		.await
		.unwrap();
	let confirmed = hash::confirmed_hash(std::io::empty()).unwrap();
	assert_eq!(
		core_confirmed,
		blake3::Hash::from_bytes(confirmed.0).to_hex().as_str()
	);
	assert_eq!(
		hash::candidate_hash(Cursor::new(Vec::new()), 0).unwrap(),
		None
	);
	assert!(ContentHashGenerator::generate_content_hash(&path)
		.await
		.is_err());
}
