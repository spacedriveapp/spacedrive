//! Checks every [`SnapshotStore`] implementation must pass.
//!
//! A production adapter is held to the same suite as the test stores. The
//! head rules here match what a reader of the backup root record enforces, so
//! a store that passes cannot accept a head a reader would later reject.
//! Each check panics with a message naming the rule it broke.

use tokio::io::AsyncReadExt;
use uuid::Uuid;

use super::store::{
	BytesSource, EntryKey, HeadExpect, NewHead, ObjectId, ObjectKind, SnapshotStore, StoreError,
};

/// The plaintext a canary object carries.
pub const CANARY: &[u8] = b"CANARY-7f3a9c41-worktree-snapshot-plaintext";

async fn put(store: &dyn SnapshotStore, entry: EntryKey, bytes: &[u8]) -> ObjectId {
	let id = ObjectId::of(bytes);
	store
		.put(
			entry,
			id,
			ObjectKind::FileContent,
			&BytesSource(bytes.to_vec()),
		)
		.await
		.expect("put a valid object");
	id
}

fn head(
	record: ObjectId,
	seq: u64,
	epoch: u64,
	holder: &str,
	references: Vec<ObjectId>,
) -> NewHead {
	NewHead {
		record,
		seq,
		epoch,
		holder: holder.to_string(),
		references,
	}
}

/// Runs every check against stores made by `make`, a fresh empty store each
/// time.
pub async fn run<S, F>(make: F)
where
	S: SnapshotStore,
	F: Fn() -> S,
{
	objects(&make()).await;
	hash_mismatch(&make()).await;
	entries_are_separate(&make()).await;
	head_rules(&make()).await;
	missing_references(&make()).await;
	barrier(&make()).await;
}

async fn objects(store: &dyn SnapshotStore) {
	let entry = EntryKey(Uuid::new_v4());
	let bytes = b"some file content".to_vec();
	let id = ObjectId::of(&bytes);
	assert_eq!(
		store.missing(entry, &[id]).await.unwrap(),
		vec![id],
		"missing lists an object never put"
	);
	let first = store
		.put(
			entry,
			id,
			ObjectKind::FileContent,
			&BytesSource(bytes.clone()),
		)
		.await
		.unwrap();
	assert!(first.stored, "the first put stores the object");
	let second = store
		.put(
			entry,
			id,
			ObjectKind::FileContent,
			&BytesSource(bytes.clone()),
		)
		.await
		.unwrap();
	assert!(!second.stored, "put is idempotent per entry and id");
	assert!(store.missing(entry, &[id]).await.unwrap().is_empty());
	let mut read = Vec::new();
	store
		.get(entry, id)
		.await
		.unwrap()
		.read_to_end(&mut read)
		.await
		.unwrap();
	assert_eq!(read, bytes, "get returns the plaintext put");
}

async fn hash_mismatch(store: &dyn SnapshotStore) {
	let entry = EntryKey(Uuid::new_v4());
	let claimed = ObjectId::of(b"what the caller hashed");
	let result = store
		.put(
			entry,
			claimed,
			ObjectKind::FileContent,
			&BytesSource(b"what the source holds now".to_vec()),
		)
		.await;
	assert_eq!(
		result,
		Err(StoreError::HashMismatch),
		"put refuses bytes that do not hash to the id"
	);
	assert_eq!(
		store.missing(entry, &[claimed]).await.unwrap(),
		vec![claimed],
		"a refused put stores nothing"
	);
}

async fn entries_are_separate(store: &dyn SnapshotStore) {
	let a = EntryKey(Uuid::new_v4());
	let b = EntryKey(Uuid::new_v4());
	let id = put(store, a, b"only in a").await;
	assert_eq!(
		store.missing(b, &[id]).await.unwrap(),
		vec![id],
		"an object belongs to the entry it was put under"
	);
	let record = put(store, b, b"record of b").await;
	assert!(
		matches!(
			store
				.commit_head(b, HeadExpect::Absent, head(record, 1, 0, "dev-a", vec![id]))
				.await,
			Err(StoreError::Missing(_))
		),
		"a head may not name another entry's object"
	);
}

async fn head_rules(store: &dyn SnapshotStore) {
	let entry = EntryKey(Uuid::new_v4());
	assert_eq!(store.read_head(entry).await.unwrap(), None);
	let r1 = put(store, entry, b"record 1").await;
	let r2 = put(store, entry, b"record 2").await;
	let r3 = put(store, entry, b"record 3").await;

	assert!(
		matches!(
			store
				.commit_head(
					entry,
					HeadExpect::Version("nope".into()),
					head(r1, 1, 3, "dev-a", vec![])
				)
				.await,
			Err(StoreError::Conflict { current: None })
		),
		"expecting a version when no head exists conflicts"
	);

	let first = store
		.commit_head(entry, HeadExpect::Absent, head(r1, 1, 3, "dev-a", vec![]))
		.await
		.expect("the first commit adopts its epoch and holder");
	assert_eq!((first.epoch, first.holder.as_str()), (3, "dev-a"));
	assert_eq!(store.read_head(entry).await.unwrap(), Some(first.clone()));

	assert!(
		matches!(
			store
				.commit_head(entry, HeadExpect::Absent, head(r2, 2, 3, "dev-a", vec![]))
				.await,
			Err(StoreError::Conflict { current: Some(ref c) }) if *c == first
		),
		"expecting no head when one exists conflicts"
	);
	assert!(
		matches!(
			store
				.commit_head(
					entry,
					HeadExpect::Version(format!("{}x", first.version)),
					head(r2, 2, 3, "dev-a", vec![])
				)
				.await,
			Err(StoreError::Conflict { .. })
		),
		"a wrong version conflicts"
	);
	let expect = HeadExpect::Version(first.version.clone());
	assert_eq!(
		store
			.commit_head(entry, expect.clone(), head(r2, 2, 2, "dev-a", vec![]))
			.await,
		Err(StoreError::StaleEpoch { current: 3 }),
		"a lower epoch is stale even at the right version"
	);
	assert_eq!(
		store
			.commit_head(entry, expect.clone(), head(r2, 2, 5, "dev-b", vec![]))
			.await,
		Err(StoreError::EpochSkip { current: 3 }),
		"the epoch may not skip"
	);
	assert_eq!(
		store
			.commit_head(entry, expect.clone(), head(r2, 2, 3, "dev-b", vec![]))
			.await,
		Err(StoreError::NotHolder {
			epoch: 3,
			holder: "dev-a".into()
		}),
		"only the holder commits without advancing"
	);
	assert_eq!(
		store.read_head(entry).await.unwrap(),
		Some(first.clone()),
		"refused commits leave the head alone"
	);

	let same = store
		.commit_head(entry, expect, head(r2, 2, 3, "dev-a", vec![]))
		.await
		.expect("the holder commits at its epoch");
	assert_ne!(
		same.version, first.version,
		"every commit changes the version"
	);

	let claimed = store
		.commit_head(
			entry,
			HeadExpect::Version(same.version.clone()),
			head(r3, 3, 4, "dev-b", vec![]),
		)
		.await
		.expect("advancing by one makes the committer the holder");
	assert_eq!((claimed.epoch, claimed.holder.as_str()), (4, "dev-b"));

	let expect = HeadExpect::Version(claimed.version.clone());
	assert_eq!(
		store
			.commit_head(entry, expect.clone(), head(r1, 4, 3, "dev-a", vec![]))
			.await,
		Err(StoreError::StaleEpoch { current: 4 }),
		"the old holder is fenced at its old epoch"
	);
	assert!(
		matches!(
			store
				.commit_head(entry, expect, head(r1, 4, 4, "dev-a", vec![]))
				.await,
			Err(StoreError::NotHolder { .. })
		),
		"the old holder cannot reuse the new epoch"
	);
}

async fn missing_references(store: &dyn SnapshotStore) {
	let entry = EntryKey(Uuid::new_v4());
	let record = put(store, entry, b"a record").await;
	let absent = ObjectId::of(b"never stored");
	assert!(
		matches!(
			store
				.commit_head(entry, HeadExpect::Absent, head(record, 1, 0, "dev-a", vec![absent]))
				.await,
			Err(StoreError::Missing(ref ids)) if ids.contains(&absent)
		),
		"a head may not name a missing object"
	);
	let unput_record = ObjectId::of(b"record never stored");
	assert!(
		matches!(
			store
				.commit_head(
					entry,
					HeadExpect::Absent,
					head(unput_record, 1, 0, "dev-a", vec![])
				)
				.await,
			Err(StoreError::Missing(_))
		),
		"a head may not name a missing record"
	);
	assert_eq!(store.read_head(entry).await.unwrap(), None);
}

async fn barrier(store: &dyn SnapshotStore) {
	let entry = EntryKey(Uuid::new_v4());
	let mut ids = Vec::new();
	for i in 0..8u8 {
		ids.push(put(store, entry, &[i; 64]).await);
	}
	store.barrier().await.expect("barrier succeeds");
	assert!(
		store.missing(entry, &ids).await.unwrap().is_empty(),
		"everything put before a barrier is present after it"
	);
	let record = put(store, entry, b"barrier record").await;
	store
		.commit_head(entry, HeadExpect::Absent, head(record, 1, 0, "dev-a", ids))
		.await
		.expect("a head naming barriered objects commits");
}

/// Puts a canary object and a head naming it, then checks that none of the
/// raw bytes the backend holds contain the canary, its id or its entry.
pub async fn no_plaintext_reaches_backend<F>(store: &dyn SnapshotStore, raw: F)
where
	F: Fn() -> Vec<Vec<u8>>,
{
	assert!(store.capabilities().encrypts_before_upload);
	let entry = EntryKey(Uuid::new_v4());
	let content = put(store, entry, CANARY).await;
	let record = put(store, entry, b"record naming the canary").await;
	store
		.commit_head(
			entry,
			HeadExpect::Absent,
			head(record, 1, 0, "dev-a", vec![content]),
		)
		.await
		.unwrap();
	store.barrier().await.unwrap();
	let id_hex = content.to_hex();
	let entry_text = entry.0.to_string();
	let needles: [&[u8]; 4] = [CANARY, &content.0, id_hex.as_bytes(), entry_text.as_bytes()];
	let blobs = raw();
	assert!(!blobs.is_empty(), "the backend saw some bytes");
	for blob in blobs {
		for needle in needles {
			assert!(
				!blob.windows(needle.len()).any(|w| w == needle),
				"plaintext reached the backend"
			);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::ops::worktree_snapshot::{store_fs::FsStore, store_mem::MemStore};

	#[tokio::test]
	async fn mem_store_conforms() {
		run(MemStore::new).await;
		run(MemStore::write_behind).await;
	}

	#[tokio::test]
	async fn fs_store_conforms() {
		let dir = tempfile::tempdir().unwrap();
		run(|| FsStore::new(dir.path().join(Uuid::new_v4().to_string()))).await;
	}

	#[tokio::test]
	async fn write_behind_waits_for_barrier() {
		let store = MemStore::write_behind();
		let entry = EntryKey(Uuid::new_v4());
		let receipt = store
			.put(
				entry,
				ObjectId::of(b"x"),
				ObjectKind::FileContent,
				&BytesSource(b"x".to_vec()),
			)
			.await
			.unwrap();
		assert!(!receipt.durable);
		assert_eq!(store.pending(), 1);
		store.barrier().await.unwrap();
		assert_eq!(store.pending(), 0);
	}

	#[tokio::test]
	async fn fs_store_backend_never_sees_plaintext() {
		let dir = tempfile::tempdir().unwrap();
		let store = FsStore::new(dir.path());
		no_plaintext_reaches_backend(&store, || raw_files(dir.path())).await;
	}

	fn raw_files(dir: &std::path::Path) -> Vec<Vec<u8>> {
		let mut out = Vec::new();
		for entry in std::fs::read_dir(dir).unwrap() {
			let entry = entry.unwrap();
			let path = entry.path();
			out.push(
				entry
					.file_name()
					.to_string_lossy()
					.into_owned()
					.into_bytes(),
			);
			if entry.file_type().unwrap().is_dir() {
				out.extend(raw_files(&path));
			} else {
				out.push(std::fs::read(&path).unwrap());
			}
		}
		out
	}
}
