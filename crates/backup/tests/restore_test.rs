//! Restore and the pinned reader against drives the test fixture commits.
//!
//! Every drive here is signed and encrypted with public test keys. The
//! device list verifier is the straight-chain test provider, so these tests
//! check how the reader uses a verdict, not the device list rules.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use sd_backup::restore::{
	open_reader, restore_to_directory, timestamp_of, DirectoryRestore, DriveContext, DriveReader,
	EntryKind, FileCheckpoint, MemCheckpoint, ObjectKind, ReadError, ReaderDeps, RestoreOptions,
	RootSelector,
};
use sd_backup::store::{bucket::BucketStore, memory::MemBucket};
use sd_backup::testing::chain::{LinearChain, StaticKeys, StoreKeys};
use sd_backup::testing::fixture::{Content, DriveFixture, FileSpec, TestDevice};
use sd_backup::testing::{unique_prefix, TamperStore};
use sd_backup_format::chunk::Chunking;
use sd_backup_format::ids::{ContentHash, Version};
use sd_backup_format::keys::Keyring;
use sd_backup_format::FormatError;

const MIB: usize = 1024 * 1024;

struct Env {
	fixture: DriveFixture,
	tamper: Arc<TamperStore>,
	alice: TestDevice,
}

impl Env {
	async fn new(label: &str) -> Self {
		let alice = TestDevice::new("alice");
		let inner = Arc::new(BucketStore::new(MemBucket::new(), &unique_prefix(label)));
		let tamper = Arc::new(TamperStore::new(inner));
		let fixture = DriveFixture::create(tamper.clone(), label, &[&alice]).await;
		Self {
			fixture,
			tamper,
			alice,
		}
	}

	fn cx(&self) -> DriveContext {
		DriveContext {
			drive: self.fixture.drive,
			incarnation: self.fixture.incarnation,
		}
	}

	fn deps(&self) -> ReaderDeps {
		self.deps_with(self.fixture.keyring(), Arc::new(MemCheckpoint::default()))
	}

	fn deps_with(
		&self,
		keys: Keyring,
		checkpoint: Arc<dyn sd_backup::restore::ChainCheckpoint>,
	) -> ReaderDeps {
		ReaderDeps {
			store: self.tamper.clone(),
			keys: Arc::new(StaticKeys(keys)),
			membership: Arc::new(LinearChain {
				store: self.tamper.clone(),
				keys: Arc::new(StaticKeys(self.fixture.keyring())),
			}),
			checkpoint,
			hash_index: None,
		}
	}
}

/// Deterministic bytes, so a failure reproduces.
fn noise(seed: u64, len: usize) -> Bytes {
	let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
	let mut out = Vec::with_capacity(len + 8);
	while out.len() < len {
		x ^= x << 13;
		x ^= x >> 7;
		x ^= x << 17;
		out.extend_from_slice(&x.to_le_bytes());
	}
	out.truncate(len);
	Bytes::from(out)
}

fn hash_file(path: &Path) -> [u8; 32] {
	*blake3::hash(&std::fs::read(path).unwrap()).as_bytes()
}

#[cfg(unix)]
fn mode_of(meta: &std::fs::Metadata) -> u32 {
	use std::os::unix::fs::PermissionsExt;
	meta.permissions().mode() & 0o7777
}

/// Every regular file and symlink under `root`, by relative path.
fn snapshot(root: &Path) -> BTreeMap<String, (String, u64, u32, std::time::SystemTime, [u8; 32])> {
	let mut out = BTreeMap::new();
	let mut stack = vec![root.to_path_buf()];
	while let Some(dir) = stack.pop() {
		for entry in std::fs::read_dir(&dir).unwrap() {
			let path = entry.unwrap().path();
			let rel = path
				.strip_prefix(root)
				.unwrap()
				.to_string_lossy()
				.into_owned();
			let meta = std::fs::symlink_metadata(&path).unwrap();
			if meta.file_type().is_symlink() {
				let target = std::fs::read_link(&path)
					.unwrap()
					.to_string_lossy()
					.into_owned();
				out.insert(
					rel,
					(
						format!("link:{target}"),
						0,
						0,
						std::time::UNIX_EPOCH,
						[0; 32],
					),
				);
			} else if meta.is_dir() {
				stack.push(path);
			} else {
				#[cfg(unix)]
				let mode = mode_of(&meta);
				#[cfg(not(unix))]
				let mode = 0;
				// The format keeps milliseconds.
				let mtime =
					sd_backup::restore::system_time(&timestamp_of(meta.modified().unwrap()));
				out.insert(
					rel,
					("file".into(), meta.len(), mode, mtime, hash_file(&path)),
				);
			}
		}
	}
	out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_round_trip_into_a_new_directory() {
	let mut env = Env::new("round-trip").await;
	let source = tempfile::tempdir().unwrap();
	let root = source.path();
	std::fs::create_dir_all(root.join("a/b/c")).unwrap();
	std::fs::create_dir_all(root.join("media")).unwrap();
	std::fs::write(root.join("empty"), b"").unwrap();
	std::fs::write(root.join("one-byte"), b"x").unwrap();
	std::fs::write(root.join("media/exact-64"), noise(1, 64 * MIB)).unwrap();
	std::fs::write(root.join("media/over-64"), noise(2, 65 * MIB)).unwrap();
	for i in 0..496u64 {
		let dir = match i % 4 {
			0 => "",
			1 => "a",
			2 => "a/b",
			_ => "a/b/c",
		};
		let size = (i as usize * 7919) % (300 * 1024);
		let path = root.join(dir).join(format!("f{i:03}.bin"));
		std::fs::write(&path, noise(100 + i, size)).unwrap();
		#[cfg(unix)]
		if i % 5 == 0 {
			use std::os::unix::fs::PermissionsExt;
			std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
		}
	}
	#[cfg(unix)]
	{
		std::os::unix::fs::symlink("f000.bin", root.join("link-to-file")).unwrap();
		std::os::unix::fs::symlink("b/c", root.join("a/link-to-dir")).unwrap();
	}
	let expected = snapshot(root);
	assert!(expected.values().filter(|v| v.0 == "file").count() >= 500);

	env.fixture.import_dir(root).await;
	env.fixture.commit_root(&env.alice).await;
	drop(source);

	let deps = env.deps();
	let reader = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	let target = tempfile::tempdir().unwrap();
	let request = DirectoryRestore {
		path: None,
		file_version: None,
		target: target.path().join("restored"),
	};
	let report = restore_to_directory(&deps, &reader, &request, &RestoreOptions::default())
		.await
		.unwrap();
	assert!(report.failed.is_empty(), "{:?}", report.failed);
	assert_eq!(snapshot(&target.path().join("restored")), expected);
}

#[tokio::test]
async fn reads_match_and_open_by_hash_finds_the_same_bytes() {
	let mut env = Env::new("hydrate").await;
	let data = noise(7, 3 * MIB + 17);
	let file = env.fixture.write("docs/report.pdf", data.clone()).await;
	env.fixture.commit_root(&env.alice).await;

	let reader = open_reader(&env.deps(), &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	let view = reader.stat("docs/report.pdf").await.unwrap();
	assert_eq!(view.size, data.len() as u64);
	assert_eq!(
		reader
			.read_range("docs/report.pdf", 0..u64::MAX)
			.await
			.unwrap(),
		data
	);
	assert_eq!(
		reader
			.read_range("docs/report.pdf", 1_000_000..1_000_010)
			.await
			.unwrap(),
		data.slice(1_000_000..1_000_010)
	);

	let hydrated = reader
		.open_by_hash(&file.content_hash)
		.await
		.unwrap()
		.unwrap();
	assert_eq!(
		hydrated.read_range(0..data.len() as u64).await.unwrap(),
		data
	);
	hydrated.finish().await.unwrap();
	assert!(reader
		.open_by_hash(&ContentHash([9; 32]))
		.await
		.unwrap()
		.is_none());
}

#[tokio::test]
async fn a_manifest_that_lies_about_its_hash_fails_at_finish() {
	let mut env = Env::new("liar").await;
	let lie = ContentHash([0x42; 32]);
	let mut spec = FileSpec::bytes(noise(3, 4096));
	spec.lie_hash = Some(lie);
	env.fixture.write_spec("liar.txt", spec).await;
	env.fixture.commit_root(&env.alice).await;

	let deps = env.deps();
	let reader = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	let hydrated = reader.open_by_hash(&lie).await.unwrap().unwrap();
	// Range reads authenticate chunks, so they succeed; only finish() knows.
	assert_eq!(hydrated.read_range(0..16).await.unwrap().len(), 16);
	assert!(matches!(
		hydrated.finish().await,
		Err(ReadError::ContentMismatch(_))
	));

	let target = tempfile::tempdir().unwrap();
	let request = DirectoryRestore {
		path: Some("liar.txt".into()),
		file_version: None,
		target: target.path().to_path_buf(),
	};
	let report = restore_to_directory(&deps, &reader, &request, &RestoreOptions::default())
		.await
		.unwrap();
	assert_eq!(report.files, 0);
	assert_eq!(report.failed.len(), 1);
	assert_eq!(
		std::fs::read_dir(target.path()).unwrap().count(),
		0,
		"partial file left behind"
	);
}

#[tokio::test]
async fn an_older_root_restores_files_deleted_later() {
	let mut env = Env::new("older").await;
	env.fixture.write("keep.txt", "keep v1").await;
	env.fixture.write("gone.txt", "deleted later").await;
	let v1 = env.fixture.commit_root(&env.alice).await;
	env.fixture.write("keep.txt", "keep v2").await;
	env.fixture.remove("gone.txt");
	env.fixture.commit_root(&env.alice).await;

	let deps = env.deps();
	let head = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	assert!(matches!(
		head.list("")
			.await
			.unwrap()
			.iter()
			.find(|e| e.name == "gone.txt")
			.unwrap()
			.kind,
		EntryKind::Tombstone { .. }
	));
	assert!(matches!(
		head.stat("gone.txt").await,
		Err(ReadError::NotAFile(_))
	));

	let old = open_reader(&deps, &env.cx(), RootSelector::Version(v1.version))
		.await
		.unwrap();
	assert_eq!(old.root().version, v1.version);
	let target = tempfile::tempdir().unwrap();
	let request = DirectoryRestore {
		path: None,
		file_version: None,
		target: target.path().to_path_buf(),
	};
	let report = restore_to_directory(&deps, &old, &request, &RestoreOptions::default())
		.await
		.unwrap();
	assert_eq!(report.files, 2);
	assert_eq!(
		std::fs::read(target.path().join("gone.txt")).unwrap(),
		b"deleted later"
	);
	assert_eq!(
		std::fs::read(target.path().join("keep.txt")).unwrap(),
		b"keep v1"
	);

	// Restoring the head skips tombstones.
	let target = tempfile::tempdir().unwrap();
	let request = DirectoryRestore {
		path: None,
		file_version: None,
		target: target.path().to_path_buf(),
	};
	restore_to_directory(&deps, &head, &request, &RestoreOptions::default())
		.await
		.unwrap();
	assert!(!target.path().join("gone.txt").exists());
}

#[tokio::test]
async fn point_in_time_picks_the_newest_root_at_or_before() {
	let mut env = Env::new("at").await;
	let mut roots = Vec::new();
	for i in 0..4 {
		env.fixture.write("f", format!("v{i}")).await;
		roots.push(env.fixture.commit_root(&env.alice).await);
	}
	let deps = env.deps();
	for (i, root) in roots.iter().enumerate() {
		let reader = open_reader(
			&deps,
			&env.cx(),
			RootSelector::At(root.record.created_at.clone()),
		)
		.await
		.unwrap();
		assert_eq!(reader.root().version, root.version);
		assert_eq!(
			reader.read_range("f", 0..10).await.unwrap(),
			format!("v{i}").as_bytes()
		);
	}
	// A moment between root 2 and 3 picks root 2.
	let between = sd_backup::restore::system_time(&roots[1].record.created_at)
		+ std::time::Duration::from_secs(1);
	let reader = open_reader(&deps, &env.cx(), RootSelector::At(timestamp_of(between)))
		.await
		.unwrap();
	assert_eq!(reader.root().version, roots[1].version);
	let before = sd_backup::restore::system_time(&roots[0].record.created_at)
		- std::time::Duration::from_secs(1);
	assert!(matches!(
		open_reader(&deps, &env.cx(), RootSelector::At(timestamp_of(before))).await,
		Err(ReadError::NothingThatOld { oldest: 1, .. })
	));
}

#[tokio::test]
async fn a_retention_gap_is_reported_as_pruned_not_corrupt() {
	let mut env = Env::new("gap").await;
	let mut roots = Vec::new();
	for i in 0..5 {
		env.fixture.write("f", format!("v{i}")).await;
		roots.push(env.fixture.commit_root(&env.alice).await);
	}
	env.tamper.hide(roots[1].name);
	let deps = env.deps();
	match open_reader(&deps, &env.cx(), RootSelector::Version(Version(1))).await {
		Err(ReadError::VersionPruned {
			requested: 1,
			oldest: 3,
		}) => {}
		other => panic!("{other:?}"),
	}
	match open_reader(
		&deps,
		&env.cx(),
		RootSelector::At(roots[0].record.created_at.clone()),
	)
	.await
	{
		Err(ReadError::NothingThatOld { oldest: 3, .. }) => {}
		other => panic!("{other:?}"),
	}
	assert!(matches!(
		open_reader(&deps, &env.cx(), RootSelector::Version(Version(9))).await,
		Err(ReadError::FutureVersion(9))
	));
	// Versions above the gap still open.
	open_reader(&deps, &env.cx(), RootSelector::Version(Version(3)))
		.await
		.unwrap();
}

#[tokio::test]
async fn a_file_version_is_found_in_older_roots() {
	let mut env = Env::new("history").await;
	let mut versions = Vec::new();
	for i in 0..5 {
		versions.push(env.fixture.write("notes.md", format!("version {i}")).await);
		env.fixture.commit_root(&env.alice).await;
	}
	env.fixture.remove("notes.md");
	env.fixture.commit_root(&env.alice).await;

	let deps = env.deps();
	let head = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	for (i, file) in versions.iter().enumerate() {
		let target = tempfile::tempdir().unwrap();
		let request = DirectoryRestore {
			path: Some("notes.md".into()),
			file_version: Some(file.file_version_id),
			target: target.path().to_path_buf(),
		};
		let report = restore_to_directory(&deps, &head, &request, &RestoreOptions::default())
			.await
			.unwrap();
		assert_eq!(report.files, 1);
		assert_eq!(
			std::fs::read_to_string(target.path().join("notes.md")).unwrap(),
			format!("version {i}")
		);
	}

	// With version 2's root gone, version 1 of the file is past retention.
	env.tamper.hide(env.fixture.roots[1].name);
	let target = tempfile::tempdir().unwrap();
	let request = DirectoryRestore {
		path: Some("notes.md".into()),
		file_version: Some(versions[0].file_version_id),
		target: target.path().to_path_buf(),
	};
	assert!(matches!(
		restore_to_directory(&deps, &head, &request, &RestoreOptions::default()).await,
		Err(ReadError::FileVersionNotFound { .. })
	));
}

#[tokio::test]
async fn corruption_is_reported_by_object_and_leaves_no_partial_file() {
	let mut env = Env::new("corrupt").await;
	let file = env.fixture.write("dir/data.bin", noise(5, 2 * MIB)).await;
	let root = env.fixture.commit_root(&env.alice).await;
	let deps = env.deps();
	let name_mismatch = |r: Result<_, ReadError>, kind: ObjectKind| match r {
		Err(ReadError::Corrupt {
			kind: k,
			error: FormatError::NameMismatch,
		}) if k == kind => {}
		Err(e) => panic!("expected a {kind} name mismatch, got {e}"),
		Ok(_) => panic!("expected a {kind} name mismatch, read succeeded"),
	};

	let reader = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	env.tamper.flip(file.chunks[0]);
	name_mismatch(
		reader.read_range("dir/data.bin", 0..10).await.map(drop),
		ObjectKind::Chunk,
	);

	let target = tempfile::tempdir().unwrap();
	let request = DirectoryRestore {
		path: Some("dir".into()),
		file_version: None,
		target: target.path().to_path_buf(),
	};
	let report = restore_to_directory(&deps, &reader, &request, &RestoreOptions::default())
		.await
		.unwrap();
	assert_eq!(report.files, 0);
	assert!(report.failed[0].1.contains("chunk"), "{:?}", report.failed);
	assert_eq!(
		std::fs::read_dir(target.path()).unwrap().count(),
		0,
		"partial file left behind"
	);
	env.tamper.heal();

	env.tamper.flip(file.manifest);
	let fresh = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	name_mismatch(
		fresh.stat("dir/data.bin").await.map(drop),
		ObjectKind::FileManifest,
	);
	env.tamper.heal();

	env.tamper.flip(root.directories[0]);
	let fresh = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	name_mismatch(fresh.list("dir").await.map(drop), ObjectKind::Directory);
	env.tamper.heal();

	// A historical root is reached by name, so a flipped copy is caught.
	env.fixture.write("x", "y").await;
	env.fixture.commit_root(&env.alice).await;
	env.tamper.flip(root.name);
	name_mismatch(
		open_reader(&deps, &env.cx(), RootSelector::Version(root.version))
			.await
			.map(drop),
		ObjectKind::Root,
	);
}

#[tokio::test]
async fn an_older_head_is_rollback_once_a_newer_one_was_seen() {
	let mut env = Env::new("rollback").await;
	env.fixture.write("f", "1").await;
	let first = env.fixture.commit_root(&env.alice).await;
	env.fixture.write("f", "2").await;
	env.fixture.commit_root(&env.alice).await;

	let dir = tempfile::tempdir().unwrap();
	let checkpoint = Arc::new(FileCheckpoint::new(dir.path()));
	let deps = env.deps_with(env.fixture.keyring(), checkpoint);
	let reader = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	assert_eq!(reader.root().version, Version(2));

	env.fixture.serve_root_head(first.bytes.clone()).await;
	match open_reader(&deps, &env.cx(), RootSelector::Head).await {
		Err(ReadError::Rollback {
			seen: (1, 2),
			served: (1, 1),
		}) => {}
		other => panic!("{:?}", other.map(|r| r.root().version)),
	}
	// The checkpoint is durable: a new reader process still refuses it.
	let deps = env.deps_with(
		env.fixture.keyring(),
		Arc::new(FileCheckpoint::new(dir.path())),
	);
	assert!(matches!(
		open_reader(&deps, &env.cx(), RootSelector::Head).await,
		Err(ReadError::Rollback { .. })
	));
	// Without the checkpoint the older head would have been accepted.
	assert!(open_reader(&env.deps(), &env.cx(), RootSelector::Head)
		.await
		.is_ok());
	// The reader pinned before keeps its verified root.
	assert_eq!(reader.read_range("f", 0..1).await.unwrap(), "2".as_bytes());
}

#[tokio::test]
async fn a_root_citing_a_lower_device_list_version_is_refused() {
	let mut env = Env::new("dl-rollback").await;
	let bob = TestDevice::new("bob");
	env.fixture.write("f", "1").await;
	env.fixture.commit_root(&env.alice).await;
	let old_list = env.fixture.lists[0].clone();
	env.fixture
		.commit_device_list(&[&env.alice, &bob], &env.alice, None)
		.await;
	env.fixture.commit_root(&env.alice).await;
	env.fixture.write("f", "3").await;
	env.fixture
		.commit_root_with(&env.alice, |r| {
			r.device_list_version = old_list.list.version;
			r.device_list_hash = old_list.name;
		})
		.await;
	match open_reader(&env.deps(), &env.cx(), RootSelector::Head).await {
		Err(ReadError::DeviceListRollback {
			root: 3,
			cited: 1,
			parent: 2,
		}) => {}
		other => panic!("{:?}", other.map(|r| r.root().version)),
	}
}

#[tokio::test]
async fn a_root_by_a_removed_device_is_refused_and_the_pinned_root_stays() {
	let mut env = Env::new("revoked").await;
	let mallory = TestDevice::new("mallory");
	env.fixture
		.commit_device_list(&[&env.alice, &mallory], &env.alice, None)
		.await;
	env.fixture.write("f", "honest").await;
	env.fixture.commit_root(&env.alice).await;
	let deps = env.deps();
	let pinned = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();

	// Removed from the list it cites.
	env.fixture
		.commit_device_list(&[&env.alice], &env.alice, Some(Version(1)))
		.await;
	env.fixture.write("f", "forged").await;
	env.fixture.commit_root(&mallory).await;
	match open_reader(&deps, &env.cx(), RootSelector::Head).await {
		Err(ReadError::UnknownAuthor { root: 2, author }) => assert_eq!(author, mallory.id),
		other => panic!("{:?}", other.map(|r| r.root().version)),
	}
	assert_eq!(
		pinned.read_range("f", 0..16).await.unwrap(),
		"honest".as_bytes()
	);
}

#[tokio::test]
async fn a_root_citing_an_old_list_by_a_since_removed_device_is_refused() {
	let mut env = Env::new("rule8").await;
	let mallory = TestDevice::new("mallory");
	env.fixture
		.commit_device_list(&[&env.alice, &mallory], &env.alice, None)
		.await;
	env.fixture.write("f", "1").await;
	env.fixture.commit_root(&env.alice).await;
	let listed = env.fixture.lists[1].clone();
	env.fixture
		.commit_device_list(&[&env.alice], &env.alice, Some(Version(1)))
		.await;
	env.fixture.write("f", "forged").await;
	env.fixture
		.commit_root_with(&mallory, |r| {
			r.device_list_version = listed.list.version;
			r.device_list_hash = listed.name;
		})
		.await;
	match open_reader(&env.deps(), &env.cx(), RootSelector::Head).await {
		Err(ReadError::RevokedAuthor { root: 2, .. }) => {}
		other => panic!("{:?}", other.map(|r| r.root().version)),
	}
}

#[tokio::test]
async fn a_bad_signature_is_refused() {
	let mut env = Env::new("bad-sig").await;
	let eve = TestDevice::new("eve");
	env.fixture.write("f", "1").await;
	// Signed by a key that is not alice's, under alice's id.
	let alice_id = env.alice.id.clone();
	let mut forger = eve.clone();
	forger.id = alice_id;
	env.fixture.commit_root(&forger).await;
	assert!(matches!(
		open_reader(&env.deps(), &env.cx(), RootSelector::Head).await,
		Err(ReadError::BadSignature { root: 1 })
	));
}

#[tokio::test]
async fn a_seek_fetches_only_the_chunk_it_needs() {
	let mut env = Env::new("seek").await;
	// 16,385 chunks of 64 KiB: just over one segment, and the same block
	// each time so the fixture seals it once.
	let block = noise(11, 64 * 1024);
	let spec = FileSpec {
		content: Content::Repeat {
			block: block.clone(),
			count: 16_385,
		},
		mode: 0o644,
		modified_at: None,
		chunking: Some(Chunking::Fixed { size: 64 * 1024 }),
		lie_hash: None,
	};
	let file = env.fixture.write_spec("big.mov", spec).await;
	assert_eq!(file.segments.len(), 2);
	env.fixture.commit_root(&env.alice).await;
	let reader = open_reader(&env.deps(), &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	reader.stat("big.mov").await.unwrap();
	env.tamper.take_reads();

	let offset = 16_384u64 * 64 * 1024 + 100;
	let bytes = reader
		.read_range("big.mov", offset..offset + 10)
		.await
		.unwrap();
	assert_eq!(bytes, block.slice(100..110));
	let reads = env.tamper.take_reads();
	assert_eq!(
		reads,
		vec![file.segments[1], file.chunks[16_384]],
		"fetched more than one segment and chunk"
	);

	let offset = 700u64 * 1024 * 1024;
	reader
		.read_range("big.mov", offset..offset + 10)
		.await
		.unwrap();
	let reads = env.tamper.take_reads();
	assert_eq!(reads.len(), 2, "{reads:?}");
	assert_eq!(reads[0], file.segments[0]);
}

#[tokio::test]
async fn a_rotated_drive_needs_every_epoch_it_reads() {
	let mut env = Env::new("rotate").await;
	env.fixture.write("old.txt", "epoch one").await;
	env.fixture.commit_root(&env.alice).await;
	let alice = env.alice.clone();
	env.fixture.rotate(&[&alice], &alice).await;
	env.fixture.write("new.txt", "epoch two").await;
	env.fixture.commit_root(&env.alice).await;

	let both = env.deps();
	let reader = open_reader(&both, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	assert_eq!(
		reader.read_range("old.txt", 0..64).await.unwrap(),
		"epoch one".as_bytes()
	);
	assert_eq!(
		reader.read_range("new.txt", 0..64).await.unwrap(),
		"epoch two".as_bytes()
	);

	let only_two = env.deps_with(
		env.fixture.keyring_of(&[2]),
		Arc::new(MemCheckpoint::default()),
	);
	let reader = open_reader(&only_two, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	assert_eq!(
		reader.read_range("new.txt", 0..64).await.unwrap(),
		"epoch two".as_bytes()
	);
	assert!(matches!(
		reader.stat("old.txt").await,
		Err(ReadError::MissingEpoch(1))
	));
}

#[tokio::test]
async fn a_removed_device_keeps_old_keys_but_gets_no_new_epoch() {
	let mut env = Env::new("revoked-keys").await;
	let bob = TestDevice::new("bob");
	let alice = env.alice.clone();
	env.fixture
		.commit_device_list(&[&alice, &bob], &alice, None)
		.await;
	env.fixture
		.wrap_to(sd_backup_format::ids::Epoch(1), &bob, &alice)
		.await;
	env.fixture.write("old.txt", "before").await;
	env.fixture.commit_root(&alice).await;

	let bob_keys = |env: &Env| StoreKeys {
		store: env.tamper.clone(),
		device: bob.clone(),
		wrappers: [(alice.id.clone(), alice.public_key())].into(),
		max_epoch: 8,
	};
	let mut deps = env.deps();
	deps.keys = Arc::new(bob_keys(&env));
	let pinned = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();

	env.fixture
		.commit_device_list(&[&alice], &alice, Some(Version(1)))
		.await;
	env.fixture.rotate(&[&alice], &alice).await;
	env.fixture.write("new.txt", "after").await;
	env.fixture.commit_root(&alice).await;

	use sd_backup::restore::KeyringSource;
	let ring = bob_keys(&env)
		.keyring(&env.fixture.drive, env.fixture.incarnation)
		.await
		.unwrap()
		.unwrap();
	assert_eq!(ring.epochs().map(|(e, _)| e.0).collect::<Vec<_>>(), [1]);
	assert!(matches!(
		open_reader(&deps, &env.cx(), RootSelector::Head).await,
		Err(ReadError::MissingEpoch(2))
	));
	// What it already held stays readable: the documented limit.
	assert_eq!(
		pinned.read_range("old.txt", 0..16).await.unwrap(),
		"before".as_bytes()
	);
}

#[cfg(unix)]
#[tokio::test]
async fn an_escaping_symlink_is_refused_and_nothing_outside_is_written() {
	let mut env = Env::new("symlink").await;
	env.fixture.symlink("a/b/passwd", "../../etc/passwd");
	env.fixture.symlink("a/abs", "/etc/passwd");
	env.fixture.symlink("a/ok", "b/inside");
	env.fixture.write("a/b/inside", "fine").await;
	env.fixture.commit_root(&env.alice).await;

	let deps = env.deps();
	let reader = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	let outer = tempfile::tempdir().unwrap();
	let target = outer.path().join("restore");
	let request = DirectoryRestore {
		path: None,
		file_version: None,
		target: target.clone(),
	};
	let report = restore_to_directory(&deps, &reader, &request, &RestoreOptions::default())
		.await
		.unwrap();
	let mut refused: Vec<_> = report.failed.iter().map(|(p, _)| p.clone()).collect();
	refused.sort();
	assert_eq!(refused, ["a/abs", "a/b/passwd"]);
	assert_eq!(report.symlinks, 1);
	assert!(std::fs::symlink_metadata(target.join("a/b/passwd")).is_err());
	assert!(std::fs::symlink_metadata(target.join("a/abs")).is_err());
	assert_eq!(
		std::fs::read_link(target.join("a/ok")).unwrap(),
		Path::new("b/inside")
	);
	assert_eq!(std::fs::read_dir(outer.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn worktree_snapshots_are_left_out_of_a_whole_drive_restore() {
	let mut env = Env::new("worktrees").await;
	env.fixture.write("src/main.rs", "fn main() {}").await;
	env.fixture
		.write(".sd-worktrees/abc/src/main.rs", "snapshot")
		.await;
	env.fixture.commit_root(&env.alice).await;
	let deps = env.deps();
	let reader = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	let target = tempfile::tempdir().unwrap();
	let request = DirectoryRestore {
		path: None,
		file_version: None,
		target: target.path().to_path_buf(),
	};
	let report = restore_to_directory(&deps, &reader, &request, &RestoreOptions::default())
		.await
		.unwrap();
	assert_eq!(report.files, 1);
	assert!(!target.path().join(".sd-worktrees").exists());

	// Asked for by path, the snapshot directory restores like any other.
	let target = tempfile::tempdir().unwrap();
	let request = DirectoryRestore {
		path: Some(".sd-worktrees/abc".into()),
		file_version: None,
		target: target.path().to_path_buf(),
	};
	restore_to_directory(&deps, &reader, &request, &RestoreOptions::default())
		.await
		.unwrap();
	assert_eq!(
		std::fs::read(target.path().join("src/main.rs")).unwrap(),
		b"snapshot"
	);
}

#[tokio::test]
async fn a_file_reference_from_another_root_is_refused() {
	let mut env = Env::new("pinned-ref").await;
	env.fixture.write("f", "one").await;
	env.fixture.commit_root(&env.alice).await;
	let deps = env.deps();
	let first = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	env.fixture.write("f", "two").await;
	env.fixture.commit_root(&env.alice).await;
	let second = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	let newer = second.stat("f").await.unwrap();
	assert!(matches!(
		first.read_file_range(&newer.file, 0..3).await,
		Err(ReadError::NotInRoot)
	));
	assert_eq!(first.read_range("f", 0..3).await.unwrap(), "one".as_bytes());
}

#[tokio::test]
async fn a_large_directory_is_read_across_pages() {
	let mut env = Env::new("pages").await;
	for i in 0..16_500 {
		env.fixture.mkdir(&format!("d/{i:05}"));
	}
	env.fixture.write("d/zzz", "last").await;
	env.fixture.commit_root(&env.alice).await;
	let reader = open_reader(&env.deps(), &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	let listing = reader.list("d").await.unwrap();
	assert_eq!(listing.len(), 16_501);
	assert_eq!(
		reader.read_range("d/zzz", 0..4).await.unwrap(),
		"last".as_bytes()
	);
	assert_eq!(reader.list("d/16499").await.unwrap().len(), 0);
}

#[tokio::test]
async fn a_manifest_with_short_inner_segments_reads_every_chunk() {
	let mut env = Env::new("short-segments").await;
	env.fixture.segment_len = 100;
	let spec = FileSpec {
		content: Content::Repeat {
			block: noise(12, 64 * 1024),
			count: 250,
		},
		mode: 0o644,
		modified_at: None,
		chunking: Some(Chunking::Fixed { size: 64 * 1024 }),
		lie_hash: None,
	};
	let file = env.fixture.write_spec("odd.bin", spec).await;
	assert_eq!(file.segments.len(), 3);
	env.fixture.commit_root(&env.alice).await;
	let reader = open_reader(&env.deps(), &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	let block = noise(12, 64 * 1024);
	for chunk in [0u64, 99, 100, 199, 200, 249] {
		let offset = chunk * 64 * 1024 + 7;
		assert_eq!(
			reader
				.read_range("odd.bin", offset..offset + 5)
				.await
				.unwrap(),
			block.slice(7..12),
			"chunk {chunk}"
		);
	}
	reader
		.open_by_hash(&file.content_hash)
		.await
		.unwrap()
		.unwrap()
		.finish()
		.await
		.unwrap();
}

#[tokio::test]
async fn two_entries_sharing_a_manifest_keep_their_own_paths() {
	let mut env = Env::new("alias").await;
	env.fixture.write("a/one.txt", "shared").await;
	env.fixture.alias("b/two.txt", "a/one.txt");
	env.fixture.commit_root(&env.alice).await;
	let reader = open_reader(&env.deps(), &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	assert_eq!(reader.stat("a/one.txt").await.unwrap().path, "a/one.txt");
	assert_eq!(reader.stat("b/two.txt").await.unwrap().path, "b/two.txt");
	assert_eq!(
		reader.read_range("b/two.txt", 0..6).await.unwrap(),
		"shared".as_bytes()
	);
}

#[tokio::test]
async fn a_hidden_parent_cannot_carry_a_head_past_the_checkpoint() {
	let mut env = Env::new("hidden-parent").await;
	env.fixture.write("f", "1").await;
	env.fixture.commit_root(&env.alice).await;
	let deps = env.deps();
	open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	env.fixture.write("f", "2").await;
	let second = env.fixture.commit_root(&env.alice).await;
	env.fixture.write("f", "3").await;
	env.fixture.commit_root(&env.alice).await;
	env.tamper.hide(second.name);
	match open_reader(&deps, &env.cx(), RootSelector::Head).await {
		Err(ReadError::UnverifiedHistory {
			checkpoint: 1,
			reached: 3,
		}) => {}
		other => panic!("{:?}", other.map(|r| r.root().version)),
	}
	// A reader with no checkpoint has nothing to roll back from.
	assert!(open_reader(&env.deps(), &env.cx(), RootSelector::Head)
		.await
		.is_ok());
	env.tamper.heal();
	assert_eq!(
		open_reader(&deps, &env.cx(), RootSelector::Head)
			.await
			.unwrap()
			.root()
			.version,
		Version(3)
	);
}

#[tokio::test]
async fn a_restore_refuses_a_target_that_is_not_empty() {
	let mut env = Env::new("non-empty").await;
	env.fixture.write("f", "1").await;
	env.fixture.commit_root(&env.alice).await;
	let deps = env.deps();
	let reader = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	let target = tempfile::tempdir().unwrap();
	tokio::fs::write(target.path().join("already"), "here")
		.await
		.unwrap();
	let request = DirectoryRestore {
		path: None,
		file_version: None,
		target: target.path().to_path_buf(),
	};
	assert!(matches!(
		restore_to_directory(&deps, &reader, &request, &RestoreOptions::default()).await,
		Err(ReadError::Exists(_))
	));
}

#[tokio::test]
async fn content_only_an_older_root_holds_is_found_by_hash() {
	let mut env = Env::new("hash-history").await;
	let old = env.fixture.write("f", "older content").await;
	env.fixture.commit_root(&env.alice).await;
	env.fixture.write("f", "newer content").await;
	env.fixture.commit_root(&env.alice).await;
	let deps = env.deps();
	let head = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	assert!(head
		.open_by_hash(&old.content_hash)
		.await
		.unwrap()
		.is_none());
	let found = sd_backup::restore::materialize::find_by_hash(&deps, &head, &old.content_hash)
		.await
		.unwrap()
		.unwrap();
	found.finish().await.unwrap();
	assert_eq!(found.view.size, "older content".len() as u64);
}

#[tokio::test]
async fn an_unopenable_old_root_does_not_hide_a_newer_ancestor() {
	let mut env = Env::new("partial-history").await;
	env.fixture.write("f", "epoch one").await;
	env.fixture.commit_root(&env.alice).await;
	let alice = env.alice.clone();
	env.fixture.rotate(&[&alice], &alice).await;
	let wanted = env.fixture.write("f", "content A").await;
	env.fixture.commit_root(&env.alice).await;
	env.fixture.write("f", "content B").await;
	env.fixture.commit_root(&env.alice).await;

	let deps = env.deps_with(
		env.fixture.keyring_of(&[2]),
		Arc::new(MemCheckpoint::default()),
	);
	let head = open_reader(&deps, &env.cx(), RootSelector::Head)
		.await
		.unwrap();
	let found = sd_backup::restore::materialize::find_by_hash(&deps, &head, &wanted.content_hash)
		.await
		.unwrap()
		.unwrap();
	found.finish().await.unwrap();
	assert_eq!(
		found.read_range(0..9).await.unwrap(),
		"content A".as_bytes()
	);
}
