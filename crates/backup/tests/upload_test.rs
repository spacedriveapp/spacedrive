//! Upload pipeline acceptance tests against an in-memory bucket.

use std::{
	collections::BTreeMap,
	io::Read,
	path::{Path, PathBuf},
	sync::{Arc, Mutex},
	time::Duration,
};

use async_trait::async_trait;
use bytes::Bytes;

use sd_backup::{
	devices::Devices,
	drive::{CreateOptions, Drive},
	keys::{KeyProvider, MemKeyProvider},
	store::{
		bucket::{BucketStore, ObjectBucket},
		memory::MemBucket,
		BackupStore, CommitContext, CommitOutcome, Head, HeadRead, HeadTag, ObjectMeta, SlotWrite,
		StoreError, StoreInfo,
	},
	testing::{FakeClock, Fault, FaultBucket, Op as BucketOp, RecordingBucket},
	upload::{
		detect::Why,
		source::{Change, ChangeOp, FileStat, FsSource, LogBounds, SpaceSource},
		state::State,
		RunMode, RunReport, Uploader,
	},
	BackupError,
};
use sd_backup_format::{
	canonical::{canonicalize, parse},
	chunk::open_chunk,
	entropy::OsEntropy,
	ids::{DeviceId, DriveId, Epoch, Incarnation, ObjectName, Version},
	keys::{derive, derive_file, test_key, Keyring},
	model::{
		ChunkListSegment, DeviceEntry, DeviceList, DeviceListKind, DirEntry, DirectoryNode,
		FileManifest, RootBasis,
	},
	object::{
		name_of, object_epoch, open_chunk_list, open_file_manifest, open_index, seal_index,
		IndexAad, DEFAULT_DECOMPRESSION_CAP,
	},
	sign::sign_device_list,
	wrap::wrapping_public_key,
	SPEC_VERSION,
};

const SPACE: [u8; 16] = [
	0x01, 0x93, 0x8a, 0x5e, 0x7c, 0x3b, 0x7d, 0x4e, 0x8f, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde,
];

fn device(label: &str) -> DeviceId {
	DeviceId::new(label).unwrap()
}

/// A directory with a change log the test writes by hand.
struct LogSource {
	fs: FsSource,
	log: Mutex<Vec<Change>>,
	pruned_below: Mutex<i64>,
	epoch: Mutex<u64>,
}

impl LogSource {
	fn new(root: &Path) -> Arc<Self> {
		Arc::new(Self {
			fs: FsSource::new(root),
			log: Mutex::new(Vec::new()),
			pruned_below: Mutex::new(0),
			epoch: Mutex::new(0),
		})
	}

	fn record(&self, op: ChangeOp, path: &str, to: Option<&str>) {
		let mut log = self.log.lock().unwrap();
		let seq = log.last().map_or(1, |c| c.seq + 1);
		log.push(Change {
			seq,
			op,
			path: path.into(),
			to_path: to.map(Into::into),
			authority_epoch: *self.epoch.lock().unwrap(),
		});
	}

	fn prune_all(&self) {
		let mut log = self.log.lock().unwrap();
		if let Some(last) = log.last() {
			*self.pruned_below.lock().unwrap() = last.seq + 1;
		}
		log.clear();
	}
}

#[async_trait]
impl SpaceSource for LogSource {
	async fn authority_epoch(&self) -> sd_backup::error::Result<u64> {
		Ok(*self.epoch.lock().unwrap())
	}
	async fn walk(&self) -> sd_backup::error::Result<Vec<FileStat>> {
		self.fs.walk().await
	}
	async fn stat(&self, path: &str) -> sd_backup::error::Result<Option<FileStat>> {
		self.fs.stat(path).await
	}
	fn open(&self, path: &str) -> std::io::Result<Box<dyn Read + Send>> {
		self.fs.open(path)
	}
	async fn changes(&self, since: i64, limit: u32) -> sd_backup::error::Result<Vec<Change>> {
		Ok(self
			.log
			.lock()
			.unwrap()
			.iter()
			.filter(|c| c.seq > since)
			.take(limit as usize)
			.cloned()
			.collect())
	}
	async fn log_bounds(&self) -> sd_backup::error::Result<LogBounds> {
		let log = self.log.lock().unwrap();
		let pruned = *self.pruned_below.lock().unwrap();
		Ok(LogBounds {
			oldest: log
				.first()
				.map(|c| c.seq)
				.or((pruned > 0).then_some(pruned)),
			newest: log
				.last()
				.map(|c| c.seq)
				.or((pruned > 0).then_some(pruned - 1)),
		})
	}
}

struct Env {
	bucket: Arc<RecordingBucket<FaultBucket<MemBucket>>>,
	store: Arc<dyn BackupStore>,
	keys: Arc<MemKeyProvider>,
	clock: Arc<FakeClock>,
	_dirs: Vec<tempfile::TempDir>,
}

impl Env {
	fn new() -> Self {
		let clock = Arc::new(FakeClock::new(std::time::SystemTime::now()));
		let bucket = Arc::new(RecordingBucket::new(FaultBucket::new(
			MemBucket::with_clock(clock.clone()),
		)));
		let store: Arc<dyn BackupStore> = Arc::new(BucketStore::new(bucket.clone(), "drive"));
		let keys = Arc::new(MemKeyProvider::new());
		keys.insert_device(device("studio"), MemKeyProvider::test_device_keys("studio"));
		keys.insert_device(device("laptop"), MemKeyProvider::test_device_keys("laptop"));
		keys.insert_device(device("nas"), MemKeyProvider::test_device_keys("nas"));
		Self {
			bucket,
			store,
			keys,
			clock,
			_dirs: Vec::new(),
		}
	}

	fn drive(&self, who: &str) -> Drive {
		Drive::new(
			self.store.clone(),
			self.keys.clone(),
			SPACE,
			Incarnation(1),
			device(who),
		)
		.unwrap()
	}

	fn dir(&mut self) -> PathBuf {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().to_path_buf();
		self._dirs.push(dir);
		path
	}

	async fn create(&self) {
		self.drive("studio")
			.create(CreateOptions::default())
			.await
			.unwrap();
	}

	async fn uploader(&self, who: &str, source: Arc<dyn SpaceSource>) -> Uploader {
		let ring = self
			.keys
			.keyring(&DriveId::from_bytes(SPACE).unwrap(), Incarnation(1))
			.await
			.unwrap()
			.unwrap_or_default();
		let mut up = Uploader::new(
			self.drive(who),
			source,
			State::in_memory(ring).await.unwrap(),
		);
		up.clock = self.clock.clone();
		up
	}

	async fn ring(&self) -> Keyring {
		self.keys
			.keyring(&DriveId::from_bytes(SPACE).unwrap(), Incarnation(1))
			.await
			.unwrap()
			.unwrap()
	}

	fn object_puts(&self) -> usize {
		self.bucket.puts_to("/objects/").len()
	}
}

fn write(root: &Path, rel: &str, bytes: &[u8]) {
	let path = root.join(rel);
	std::fs::create_dir_all(path.parent().unwrap()).unwrap();
	std::fs::write(path, bytes).unwrap();
}

fn pattern(len: usize, seed: u64) -> Vec<u8> {
	let mut x = seed
		.wrapping_mul(6364136223846793005)
		.wrapping_add(1442695040888963407);
	(0..len)
		.map(|_| {
			x ^= x << 13;
			x ^= x >> 7;
			x ^= x << 17;
			x as u8
		})
		.collect()
}

/// Reads the whole head tree back, decrypting every file.
struct Restored {
	files: BTreeMap<String, Vec<u8>>,
	manifests: BTreeMap<String, (ObjectName, FileManifest, Vec<u8>)>,
	tombstones: Vec<String>,
	modes: BTreeMap<String, u32>,
	symlinks: Vec<String>,
	version: u32,
}

async fn read_back(store: &dyn BackupStore, ring: &Keyring, hint: u32) -> Restored {
	let drive = DriveId::from_bytes(SPACE).unwrap();
	let head = store.read_head(Head::Root).await.unwrap().unwrap();
	let root = sd_backup::commit::find_root_version(
		ring,
		drive,
		Incarnation(1),
		&name_of(&head.bytes),
		&head.bytes,
		Version(hint.max(1)),
		1000,
	)
	.unwrap();
	let mut out = Restored {
		files: BTreeMap::new(),
		manifests: BTreeMap::new(),
		tombstones: Vec::new(),
		modes: BTreeMap::new(),
		symlinks: Vec::new(),
		version: root.version.0,
	};
	let mut stack = vec![(root.root, String::new())];
	while let Some((name, prefix)) = stack.pop() {
		let bytes = store.get_object(&name, None).await.unwrap();
		let json = open_index(
			ring,
			&name,
			&bytes,
			IndexAad::Directory { drive },
			DEFAULT_DECOMPRESSION_CAP,
		)
		.unwrap();
		let node: DirectoryNode = parse(&json).unwrap();
		let entries = match (node.entries, node.pages) {
			(Some(e), _) => e,
			(None, Some(pages)) => {
				let mut all = Vec::new();
				for p in pages {
					let b = store.get_object(&p, None).await.unwrap();
					let j = open_index(
						ring,
						&p,
						&b,
						IndexAad::Directory { drive },
						DEFAULT_DECOMPRESSION_CAP,
					)
					.unwrap();
					all.extend(parse::<DirectoryNode>(&j).unwrap().entries.unwrap());
				}
				all
			}
			_ => panic!("bad node"),
		};
		for entry in entries {
			let path = if prefix.is_empty() {
				entry.name().to_owned()
			} else {
				format!("{prefix}/{}", entry.name())
			};
			match entry {
				DirEntry::Directory { directory, .. } => stack.push((directory, path)),
				DirEntry::File {
					file_manifest,
					size,
					mode,
					..
				} => {
					out.modes.insert(path.clone(), mode);
					let mb = store.get_object(&file_manifest, None).await.unwrap();
					let (key, body) = open_file_manifest(
						ring,
						&drive,
						&file_manifest,
						&mb,
						DEFAULT_DECOMPRESSION_CAP,
					)
					.unwrap();
					let manifest: FileManifest = parse(&body).unwrap();
					let fsub = derive_file(&key);
					let mut refs = manifest.chunks.clone().unwrap_or_default();
					for seg in manifest.segments.iter().flatten() {
						let sb = store.get_object(&seg.name, None).await.unwrap();
						let sj = open_chunk_list(&fsub, &seg.name, &sb, DEFAULT_DECOMPRESSION_CAP)
							.unwrap();
						refs.extend(parse::<ChunkListSegment>(&sj).unwrap().chunks);
					}
					let mut data = Vec::new();
					for c in &refs {
						let cb = store.get_object(&c.name, None).await.unwrap();
						data.extend(open_chunk(&fsub, &c.name, &cb).unwrap());
					}
					assert_eq!(data.len() as u64, size);
					assert_eq!(
						blake3::hash(&data).as_bytes(),
						&manifest.content_hash.0,
						"content hash of {path}"
					);
					out.files.insert(path.clone(), data);
					out.manifests
						.insert(path, (file_manifest, manifest, mb.to_vec()));
				}
				DirEntry::Tombstone { .. } => out.tombstones.push(path),
				DirEntry::Symlink { .. } => out.symlinks.push(path),
			}
		}
	}
	out
}

async fn run(up: &mut Uploader, mode: RunMode) -> RunReport {
	up.run(mode).await.unwrap()
}

#[tokio::test]
async fn first_backup_round_trips() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	write(&root, "notes.md", b"hello");
	write(&root, "docs/a/deep.txt", &pattern(300_000, 1));
	write(&root, "empty", b"");
	let mut up = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	let report = run(&mut up, RunMode::Incremental).await;
	assert!(report.committed);
	assert_eq!(report.reconcile, Some(Why::FirstRun));
	let back = read_back(env.store.as_ref(), &env.ring().await, 1).await;
	assert_eq!(back.version, 2);
	assert_eq!(back.files["notes.md"], b"hello");
	assert_eq!(back.files["docs/a/deep.txt"], pattern(300_000, 1));
	// An empty file is a manifest with no chunks.
	let (_, empty, _) = &back.manifests["empty"];
	assert_eq!(empty.chunks.as_deref(), Some(&[][..]));
	assert_eq!(empty.candidate_hash, None);

	// Nothing changed: no commit.
	let again = run(&mut up, RunMode::Reconcile).await;
	assert!(!again.committed);
	assert_eq!(again.root_version, 2);
}

#[tokio::test]
async fn change_detection_from_the_log_and_after_a_gap() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	write(&root, "keep.txt", b"keep");
	write(&root, "edit.txt", b"v1");
	write(&root, "move.txt", b"moving");
	write(&root, "gone.txt", b"bye");
	let source = LogSource::new(&root);
	let mut up = env.uploader("studio", source.clone()).await;
	run(&mut up, RunMode::Incremental).await;

	write(&root, "new.txt", b"new");
	source.record(ChangeOp::Create, "new.txt", None);
	std::thread::sleep(Duration::from_millis(5));
	write(&root, "edit.txt", b"v2 longer");
	source.record(ChangeOp::Modify, "edit.txt", None);
	std::fs::rename(root.join("move.txt"), root.join("moved.txt")).unwrap();
	source.record(ChangeOp::Move, "move.txt", Some("moved.txt"));
	std::fs::remove_file(root.join("gone.txt")).unwrap();
	source.record(ChangeOp::Delete, "gone.txt", None);

	let report = run(&mut up, RunMode::Incremental).await;
	assert_eq!(report.reconcile, None);
	assert!(report.committed);
	let back = read_back(env.store.as_ref(), &env.ring().await, 2).await;
	assert_eq!(back.files["new.txt"], b"new");
	assert_eq!(back.files["edit.txt"], b"v2 longer");
	assert_eq!(back.files["moved.txt"], b"moving");
	assert!(!back.files.contains_key("move.txt"));
	assert!(!back.files.contains_key("gone.txt"));
	let mut tombstones = back.tombstones.clone();
	tombstones.sort();
	assert_eq!(tombstones, vec!["gone.txt", "move.txt"]);
	// A rename reuses the manifest's content and uploads no chunk.
	assert_eq!(report.counters.files_by_reference, 1);

	// The same kinds of change again, but the log loses them: the gap is
	// detected and a reconcile finds them.
	write(&root, "new2.txt", b"new2");
	source.record(ChangeOp::Create, "new2.txt", None);
	std::fs::remove_file(root.join("keep.txt")).unwrap();
	source.record(ChangeOp::Delete, "keep.txt", None);
	source.prune_all();
	write(&root, "later.txt", b"after the prune");
	source.record(ChangeOp::Create, "later.txt", None);
	let report = run(&mut up, RunMode::Incremental).await;
	assert_eq!(report.reconcile, Some(Why::Gap));
	let back = read_back(env.store.as_ref(), &env.ring().await, 3).await;
	assert_eq!(back.files["new2.txt"], b"new2");
	assert_eq!(back.files["later.txt"], b"after the prune");
	assert!(!back.files.contains_key("keep.txt"));
}

#[tokio::test]
async fn reconcile_after_local_state_is_lost_uploads_nothing_new() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	write(&root, "a.bin", &pattern(2_000_000, 3));
	let mut up = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	run(&mut up, RunMode::Incremental).await;
	let before = env.object_puts();
	let mut fresh = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	let report = run(&mut fresh, RunMode::Incremental).await;
	assert_eq!(report.reconcile, Some(Why::FirstRun));
	assert!(!report.committed);
	assert_eq!(env.object_puts(), before);
}

#[tokio::test]
async fn cdc_edit_uploads_few_chunks_and_fixed_edit_uploads_one() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	let mut cdc = pattern(50 << 20, 7);
	let mut fixed = pattern(200 << 20, 8);
	write(&root, "cdc.bin", &cdc);
	write(&root, "fixed.bin", &fixed);
	let source = LogSource::new(&root);
	let mut up = env.uploader("studio", source.clone()).await;
	run(&mut up, RunMode::Incremental).await;

	cdc[25 << 20] ^= 0xff;
	write(&root, "cdc.bin", &cdc);
	source.record(ChangeOp::Modify, "cdc.bin", None);
	let report = run(&mut up, RunMode::Incremental).await;
	let chunks = report.counters.objects_put - 1;
	assert!(chunks <= 3, "{chunks} new chunks for a one-byte CDC edit");

	fixed[100 << 20] ^= 0xff;
	write(&root, "fixed.bin", &fixed);
	source.record(ChangeOp::Modify, "fixed.bin", None);
	let report = run(&mut up, RunMode::Incremental).await;
	assert_eq!(report.counters.objects_put, 2, "one chunk and one manifest");
	let back = read_back(env.store.as_ref(), &env.ring().await, 4).await;
	assert_eq!(back.files["fixed.bin"], fixed);
	assert_eq!(back.files["cdc.bin"], cdc);
}

#[tokio::test]
async fn identical_files_upload_once_and_share_chunks() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	let data = pattern(20 << 20, 9);
	write(&root, "one.bin", &data);
	let source = LogSource::new(&root);
	let mut up = env.uploader("studio", source.clone()).await;
	run(&mut up, RunMode::Incremental).await;
	write(&root, "two.bin", &data);
	source.record(ChangeOp::Create, "two.bin", None);
	let report = run(&mut up, RunMode::Incremental).await;
	assert_eq!(report.counters.objects_put, 1, "only the new manifest");
	let back = read_back(env.store.as_ref(), &env.ring().await, 3).await;
	let (n1, m1, b1) = &back.manifests["one.bin"];
	let (n2, m2, b2) = &back.manifests["two.bin"];
	assert_ne!(n1, n2);
	assert_eq!(m1.chunks, m2.chunks);
	assert_ne!(m1.file_version_id, m2.file_version_id);
	// Same file key, different key slot bytes.
	assert_ne!(b1[..77], b2[..77]);
}

#[tokio::test]
async fn growth_past_the_cdc_threshold_rechunks() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	let mut data = pattern(60 << 20, 10);
	write(&root, "grow.bin", &data);
	let source = LogSource::new(&root);
	let mut up = env.uploader("studio", source.clone()).await;
	run(&mut up, RunMode::Incremental).await;
	let back = read_back(env.store.as_ref(), &env.ring().await, 2).await;
	let old: Vec<_> = back.manifests["grow.bin"].1.chunks.clone().unwrap();
	data.extend(pattern(8 << 20, 11));
	write(&root, "grow.bin", &data);
	source.record(ChangeOp::Modify, "grow.bin", None);
	let report = run(&mut up, RunMode::Incremental).await;
	let back = read_back(env.store.as_ref(), &env.ring().await, 3).await;
	let (_, m, _) = &back.manifests["grow.bin"];
	assert!(matches!(
		m.chunking,
		sd_backup_format::chunk::Chunking::Fixed { .. }
	));
	let new = m.chunks.clone().unwrap();
	assert_eq!(report.counters.objects_put as usize, new.len() + 1);
	assert!(new.iter().all(|c| !old.iter().any(|o| o.name == c.name)));
	assert_eq!(back.files["grow.bin"], data);
}

#[tokio::test]
async fn no_hash_or_plaintext_reaches_the_store() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	let secret = b"a very recognizable plaintext line".repeat(5000);
	write(&root, "secret.txt", &secret);
	write(&root, "small.txt", b"tiny secret");
	let mut up = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	run(&mut up, RunMode::Incremental).await;
	for data in [&secret[..], &b"tiny secret"[..]] {
		let confirmed = blake3::hash(data);
		let candidate =
			sd_backup_format::hash::candidate_hash(std::io::Cursor::new(data), data.len() as u64)
				.unwrap()
				.unwrap();
		assert!(!env.bucket.any_put_contains(confirmed.as_bytes()));
		assert!(!env.bucket.any_put_contains(&candidate.0));
		assert!(!env.bucket.any_put_contains(confirmed.to_hex().as_bytes()));
		for request in env.bucket.requests() {
			assert!(!request.key.contains(confirmed.to_hex().as_str()));
			assert!(!request.key.contains(&hex(&candidate.0)));
		}
	}
	assert!(!env
		.bucket
		.any_put_contains(b"a very recognizable plaintext line"));
	assert!(!env.bucket.any_put_contains(b"secret.txt"));
}

fn hex(bytes: &[u8]) -> String {
	bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
async fn crash_points_converge_without_duplicate_uploads() {
	// Fail the nth object put, rerun, and check the final tree and that no
	// object that landed was uploaded twice.
	for fail_at in [2u64, 101, 102, 104] {
		let mut env = Env::new();
		env.create().await;
		let root = env.dir();
		// 100 chunks of a fixed-chunk file would be 800 MiB; CDC cuts a
		// 100 MiB... keep this fast: many small files give many objects.
		for i in 0..100 {
			write(
				&root,
				&format!("dir/f{i:03}.txt"),
				format!("file {i}").as_bytes(),
			);
		}
		let puts_before = env.bucket.inner().calls(BucketOp::Put);
		env.bucket.inner().fault_nth(
			BucketOp::Put,
			puts_before + fail_at,
			Fault::Fail(sd_backup::store::bucket::BucketError::Other("crash".into())),
		);
		let source = Arc::new(FsSource::new(&root));
		let mut up = env.uploader("studio", source.clone()).await;
		assert!(
			up.run(RunMode::Incremental).await.is_err(),
			"fail at {fail_at}"
		);
		let report = up.run(RunMode::Incremental).await.unwrap();
		assert!(report.committed);
		let back = read_back(env.store.as_ref(), &env.ring().await, 1).await;
		assert_eq!(back.files.len(), 100);
		// Only the put that the fault refused may be sent a second time.
		let mut counts: BTreeMap<String, usize> = BTreeMap::new();
		for request in env.bucket.puts_to("/objects/") {
			*counts.entry(request.key).or_default() += 1;
		}
		let repeated: Vec<_> = counts.values().filter(|n| **n > 1).collect();
		assert!(
			repeated.len() <= 1 && repeated.iter().all(|n| **n == 2),
			"objects uploaded twice at fail point {fail_at}: {repeated:?}"
		);
	}
}

#[tokio::test]
async fn crash_after_head_commit_before_state_write_reruns_cleanly() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	write(&root, "a.txt", b"a");
	let source = Arc::new(FsSource::new(&root));
	let mut up = env.uploader("studio", source.clone()).await;
	run(&mut up, RunMode::Incremental).await;
	// A fresh state is what a crash before the state write looks like.
	let mut again = env.uploader("studio", source).await;
	let before = env.object_puts();
	let report = run(&mut again, RunMode::Incremental).await;
	assert!(!report.committed);
	assert_eq!(env.object_puts(), before);
}

#[tokio::test]
async fn same_holder_concurrent_runs_keep_both_changes_and_conflict_copies() {
	let mut env = Env::new();
	env.create().await;
	let r1 = env.dir();
	let r2 = env.dir();
	for r in [&r1, &r2] {
		write(r, "shared.txt", b"base");
	}
	let s1 = LogSource::new(&r1);
	let s2 = LogSource::new(&r2);
	let mut u1 = env.uploader("studio", s1.clone()).await;
	let mut u2 = env.uploader("studio", s2.clone()).await;
	run(&mut u1, RunMode::Incremental).await;
	run(&mut u2, RunMode::Incremental).await;

	write(&r1, "left/one.txt", b"one");
	s1.record(ChangeOp::Create, "left/one.txt", None);
	write(&r2, "right/two.txt", b"two");
	s2.record(ChangeOp::Create, "right/two.txt", None);
	write(&r1, "shared.txt", b"from one");
	s1.record(ChangeOp::Modify, "shared.txt", None);
	write(&r2, "shared.txt", b"from two!");
	s2.record(ChangeOp::Modify, "shared.txt", None);

	let (a, b) = tokio::join!(u1.run(RunMode::Incremental), u2.run(RunMode::Incremental));
	let (a, b) = (a.unwrap(), b.unwrap());
	assert!(a.committed && b.committed);
	let conflicts: Vec<_> = a.conflicts.iter().chain(&b.conflicts).cloned().collect();
	assert_eq!(conflicts.len(), 1, "{conflicts:?}");
	let back = read_back(env.store.as_ref(), &env.ring().await, 2).await;
	assert_eq!(back.files["left/one.txt"], b"one");
	assert_eq!(back.files["right/two.txt"], b"two");
	let mut both = vec![
		back.files["shared.txt"].clone(),
		back.files[&conflicts[0]].clone(),
	];
	both.sort();
	assert_eq!(both, vec![b"from one".to_vec(), b"from two!".to_vec()]);
	assert!(conflicts[0].starts_with("shared (conflict studio "));
}

#[tokio::test]
async fn a_later_edit_on_an_older_base_becomes_a_conflict_copy() {
	let mut env = Env::new();
	env.create().await;
	let r1 = env.dir();
	let r2 = env.dir();
	for r in [&r1, &r2] {
		write(r, "shared.txt", b"base");
	}
	let s1 = LogSource::new(&r1);
	let s2 = LogSource::new(&r2);
	let mut u1 = env.uploader("studio", s1.clone()).await;
	let mut u2 = env.uploader("studio", s2.clone()).await;
	run(&mut u1, RunMode::Incremental).await;
	run(&mut u2, RunMode::Incremental).await;

	write(&r1, "shared.txt", b"from one");
	s1.record(ChangeOp::Modify, "shared.txt", None);
	assert!(run(&mut u1, RunMode::Incremental).await.committed);
	write(&r2, "shared.txt", b"from two!");
	s2.record(ChangeOp::Modify, "shared.txt", None);
	let b = run(&mut u2, RunMode::Incremental).await;
	assert_eq!(b.conflicts.len(), 1, "{:?}", b.conflicts);
	let back = read_back(env.store.as_ref(), &env.ring().await, 3).await;
	assert_eq!(back.files["shared.txt"], b"from one");
	assert_eq!(back.files[&b.conflicts[0]], b"from two!");
}

#[tokio::test]
async fn an_edit_after_an_identical_content_merge_is_not_a_conflict() {
	let mut env = Env::new();
	env.create().await;
	let r1 = env.dir();
	let r2 = env.dir();
	for r in [&r1, &r2] {
		write(r, "shared.txt", b"base");
	}
	let s1 = LogSource::new(&r1);
	let s2 = LogSource::new(&r2);
	let mut u1 = env.uploader("studio", s1.clone()).await;
	let mut u2 = env.uploader("studio", s2.clone()).await;
	run(&mut u1, RunMode::Incremental).await;
	run(&mut u2, RunMode::Incremental).await;

	for (r, s) in [(&r1, &s1), (&r2, &s2)] {
		write(r, "shared.txt", b"same on both");
		s.record(ChangeOp::Modify, "shared.txt", None);
	}
	run(&mut u1, RunMode::Incremental).await;
	assert!(run(&mut u2, RunMode::Incremental)
		.await
		.conflicts
		.is_empty());
	write(&r2, "shared.txt", b"a later edit");
	s2.record(ChangeOp::Modify, "shared.txt", None);
	let report = run(&mut u2, RunMode::Incremental).await;
	assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
	let back = read_back(env.store.as_ref(), &env.ring().await, 3).await;
	assert_eq!(back.files["shared.txt"], b"a later edit");
}

/// One writer adds `d/new.txt` while another, which never saw it, deletes
/// `d`. Whichever commits first, the new file survives.
async fn directory_delete_against_a_concurrent_add(delete_first: bool) {
	let mut env = Env::new();
	env.create().await;
	let r1 = env.dir();
	let r2 = env.dir();
	for r in [&r1, &r2] {
		write(r, "d/a.txt", b"a");
	}
	let s1 = LogSource::new(&r1);
	let s2 = LogSource::new(&r2);
	let mut u1 = env.uploader("studio", s1.clone()).await;
	let mut u2 = env.uploader("studio", s2.clone()).await;
	run(&mut u1, RunMode::Incremental).await;
	run(&mut u2, RunMode::Incremental).await;

	write(&r1, "d/new.txt", b"new");
	s1.record(ChangeOp::Create, "d/new.txt", None);
	std::fs::remove_dir_all(r2.join("d")).unwrap();
	s2.record(ChangeOp::Delete, "d", None);
	if delete_first {
		assert!(run(&mut u2, RunMode::Incremental).await.committed);
		assert!(run(&mut u1, RunMode::Incremental).await.committed);
	} else {
		assert!(run(&mut u1, RunMode::Incremental).await.committed);
		assert!(run(&mut u2, RunMode::Incremental).await.committed);
	}
	let back = read_back(env.store.as_ref(), &env.ring().await, 3).await;
	assert_eq!(back.files["d/new.txt"], b"new");
	assert!(!back.files.contains_key("d/a.txt"));
}

#[tokio::test]
async fn a_stale_delete_keeps_an_edit_committed_before_it() {
	let mut env = Env::new();
	env.create().await;
	let r1 = env.dir();
	let r2 = env.dir();
	for r in [&r1, &r2] {
		write(r, "shared.txt", b"base");
	}
	let s1 = LogSource::new(&r1);
	let s2 = LogSource::new(&r2);
	let mut u1 = env.uploader("studio", s1.clone()).await;
	let mut u2 = env.uploader("studio", s2.clone()).await;
	run(&mut u1, RunMode::Incremental).await;
	run(&mut u2, RunMode::Incremental).await;

	write(&r1, "shared.txt", b"edited");
	s1.record(ChangeOp::Modify, "shared.txt", None);
	assert!(run(&mut u1, RunMode::Incremental).await.committed);
	std::fs::remove_file(r2.join("shared.txt")).unwrap();
	s2.record(ChangeOp::Delete, "shared.txt", None);
	run(&mut u2, RunMode::Incremental).await;
	let back = read_back(env.store.as_ref(), &env.ring().await, 3).await;
	assert_eq!(back.files["shared.txt"], b"edited");
}

#[tokio::test]
async fn a_directory_delete_keeps_a_file_added_there_before_it() {
	directory_delete_against_a_concurrent_add(false).await;
}

#[tokio::test]
async fn a_directory_delete_keeps_a_file_added_there_after_it() {
	directory_delete_against_a_concurrent_add(true).await;
}

#[tokio::test]
async fn two_conflicts_in_one_minute_keep_both_copies() {
	let mut env = Env::new();
	env.create().await;
	let roots: Vec<_> = (0..3).map(|_| env.dir()).collect();
	let mut ups = Vec::new();
	let mut sources = Vec::new();
	for r in &roots {
		write(r, "shared.txt", b"base");
		let s = LogSource::new(r);
		let mut u = env.uploader("studio", s.clone()).await;
		run(&mut u, RunMode::Incremental).await;
		sources.push(s);
		ups.push(u);
	}
	let mut conflicts = Vec::new();
	for (i, (r, s)) in roots.iter().zip(&sources).enumerate() {
		write(r, "shared.txt", format!("edit {i}").as_bytes());
		s.record(ChangeOp::Modify, "shared.txt", None);
		conflicts.extend(run(&mut ups[i], RunMode::Incremental).await.conflicts);
	}
	assert_eq!(conflicts.len(), 2, "{conflicts:?}");
	assert_ne!(conflicts[0], conflicts[1]);
	let back = read_back(env.store.as_ref(), &env.ring().await, 4).await;
	assert_eq!(back.files["shared.txt"], b"edit 0");
	assert_eq!(back.files[&conflicts[0]], b"edit 1");
	assert_eq!(back.files[&conflicts[1]], b"edit 2");
}

#[tokio::test]
async fn an_emptied_change_log_is_a_gap() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	let source = LogSource::new(&root);
	let mut up = env.uploader("studio", source.clone()).await;
	write(&root, "a.txt", b"a");
	source.record(ChangeOp::Create, "a.txt", None);
	run(&mut up, RunMode::Incremental).await;
	source.log.lock().unwrap().clear();
	write(&root, "lost.txt", b"no event for this");
	let report = run(&mut up, RunMode::Incremental).await;
	assert_eq!(report.reconcile, Some(Why::Gap));
	let back = read_back(env.store.as_ref(), &env.ring().await, 2).await;
	assert_eq!(back.files["lost.txt"], b"no event for this");
}

#[cfg(unix)]
#[tokio::test]
async fn reconcile_removes_a_deleted_symlink_and_records_a_mode_change() {
	use std::os::unix::fs::PermissionsExt;
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	write(&root, "tool.sh", b"#!/bin/sh");
	std::os::unix::fs::symlink("tool.sh", root.join("link")).unwrap();
	let mut up = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	run(&mut up, RunMode::Reconcile).await;
	let back = read_back(env.store.as_ref(), &env.ring().await, 2).await;
	assert_eq!(back.symlinks, vec!["link".to_owned()]);

	std::fs::remove_file(root.join("link")).unwrap();
	std::fs::set_permissions(root.join("tool.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
	let report = run(&mut up, RunMode::Reconcile).await;
	assert!(report.committed);
	let back = read_back(env.store.as_ref(), &env.ring().await, 3).await;
	assert!(back.symlinks.is_empty(), "{:?}", back.symlinks);
	assert_eq!(back.modes["tool.sh"], 0o755);
}

#[cfg(unix)]
#[tokio::test]
async fn special_files_are_skipped() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	write(&root, "a.txt", b"a");
	let made = std::process::Command::new("mkfifo")
		.arg(root.join("pipe"))
		.status()
		.unwrap();
	assert!(made.success());
	let mut up = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	let report = tokio::time::timeout(Duration::from_secs(30), up.run(RunMode::Reconcile))
		.await
		.expect("a FIFO must not block the run")
		.unwrap();
	assert!(report.committed);
	let back = read_back(env.store.as_ref(), &env.ring().await, 2).await;
	assert!(back.files.contains_key("a.txt") && !back.files.contains_key("pipe"));
}

#[tokio::test]
async fn many_same_holder_races_lose_no_update() {
	let mut env = Env::new();
	env.create().await;
	let mut uploaders = Vec::new();
	let mut sources = Vec::new();
	let mut roots = Vec::new();
	for _ in 0..4 {
		let r = env.dir();
		let s = LogSource::new(&r);
		let mut u = env.uploader("studio", s.clone()).await;
		run(&mut u, RunMode::Incremental).await;
		uploaders.push(u);
		sources.push(s);
		roots.push(r);
	}
	for round in 0..10 {
		for (i, (r, s)) in roots.iter().zip(&sources).enumerate() {
			let path = format!("w{i}/r{round}.txt");
			write(r, &path, path.as_bytes());
			s.record(ChangeOp::Create, &path, None);
		}
		let results =
			futures::future::join_all(uploaders.iter_mut().map(|u| u.run(RunMode::Incremental)))
				.await;
		for r in results {
			assert!(r.unwrap().committed);
		}
	}
	let back = read_back(env.store.as_ref(), &env.ring().await, 30).await;
	assert_eq!(back.files.len(), 40);
}

#[tokio::test]
async fn resumed_large_upload_sends_only_the_rest() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	// 13 fixed chunks; the run dies after 8 land.
	let data = pattern(100 << 20, 12);
	write(&root, "big.bin", &data);
	let source = Arc::new(FsSource::new(&root));
	let mut up = env.uploader("studio", source).await;
	let puts_before = env.bucket.inner().calls(BucketOp::Put);
	env.bucket.inner().fault_nth(
		BucketOp::Put,
		puts_before + 9,
		Fault::Fail(sd_backup::store::bucket::BucketError::Other("cut".into())),
	);
	assert!(up.run(RunMode::Incremental).await.is_err());
	let landed = env.object_puts();
	let report = run(&mut up, RunMode::Incremental).await;
	let reused = report.counters.chunks_reused;
	assert!((8..13).contains(&reused), "{reused} chunks reused");
	assert_eq!(report.counters.objects_put, 13 - reused + 1);
	assert!(env.object_puts() > landed);
	let back = read_back(env.store.as_ref(), &env.ring().await, 1).await;
	assert_eq!(back.files["big.bin"], data);
}

/// A store that, on its first root commit, simulates a day passing and a
/// collector deleting the run's uploads, then reports the race as lost.
struct CollectOnce {
	inner: Arc<dyn BackupStore>,
	bucket: Arc<RecordingBucket<FaultBucket<MemBucket>>>,
	clock: Arc<FakeClock>,
	fired: Mutex<bool>,
}

#[async_trait]
impl BackupStore for CollectOnce {
	fn info(&self) -> StoreInfo {
		self.inner.info()
	}
	async fn probe(&self) -> Result<StoreInfo, StoreError> {
		self.inner.probe().await
	}
	async fn put_object(&self, n: &ObjectName, b: Bytes) -> Result<(), StoreError> {
		self.inner.put_object(n, b).await
	}
	async fn has_object(&self, n: &ObjectName) -> Result<bool, StoreError> {
		self.inner.has_object(n).await
	}
	async fn have_objects(&self, n: &[ObjectName]) -> Result<Vec<bool>, StoreError> {
		self.inner.have_objects(n).await
	}
	async fn get_object(
		&self,
		n: &ObjectName,
		r: Option<std::ops::Range<u64>>,
	) -> Result<Bytes, StoreError> {
		self.inner.get_object(n, r).await
	}
	async fn read_head(&self, h: Head) -> Result<Option<HeadRead>, StoreError> {
		self.inner.read_head(h).await
	}
	async fn commit_head(
		&self,
		head: Head,
		bytes: Bytes,
		expected: Option<HeadTag>,
		ctx: CommitContext,
	) -> Result<CommitOutcome, StoreError> {
		let fire = head == Head::Root
			&& expected.is_some()
			&& !std::mem::replace(&mut *self.fired.lock().unwrap(), true);
		if fire {
			self.clock.advance(Duration::from_secs(25 * 3600));
			let chunks: Vec<String> = self
				.bucket
				.puts_to("/objects/")
				.into_iter()
				.map(|r| r.key)
				.collect();
			// The collector removes everything the run wrote except the
			// committed tree's objects, which a real one would keep.
			for key in &chunks[..chunks.len().saturating_sub(3)] {
				self.bucket.inner().inner().delete(key).await.unwrap();
			}
			return Ok(CommitOutcome::Stale { current: expected });
		}
		self.inner.commit_head(head, bytes, expected, ctx).await
	}
	async fn create_wrapped_key(
		&self,
		i: Incarnation,
		d: &DeviceId,
		e: Epoch,
		b: Bytes,
	) -> Result<SlotWrite, StoreError> {
		self.inner.create_wrapped_key(i, d, e, b).await
	}
	async fn get_wrapped_key(
		&self,
		i: Incarnation,
		d: &DeviceId,
		e: Epoch,
	) -> Result<Option<Bytes>, StoreError> {
		self.inner.get_wrapped_key(i, d, e).await
	}
	async fn put_recovery(&self, i: Incarnation, id: &str, b: Bytes) -> Result<(), StoreError> {
		self.inner.put_recovery(i, id, b).await
	}
	fn list_objects(&self) -> futures::stream::BoxStream<'_, Result<ObjectMeta, StoreError>> {
		self.inner.list_objects()
	}
	async fn delete_object(&self, n: &ObjectName) -> Result<(), StoreError> {
		self.inner.delete_object(n).await
	}
}

#[tokio::test]
async fn long_commit_reverifies_and_reuploads_collected_objects() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	let data = pattern(3 << 20, 13);
	write(&root, "late.bin", &data);
	env.bucket.clear();
	let store: Arc<dyn BackupStore> = Arc::new(CollectOnce {
		inner: env.store.clone(),
		bucket: env.bucket.clone(),
		clock: env.clock.clone(),
		fired: Mutex::new(false),
	});
	let mut up = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	up.drive.store = store.clone();
	let report = run(&mut up, RunMode::Incremental).await;
	assert!(report.committed);
	assert!(report.reuploaded > 0);
	let back = read_back(env.store.as_ref(), &env.ring().await, 2).await;
	assert_eq!(back.files["late.bin"], data);
}

#[tokio::test]
async fn rotation_rekeys_only_changed_files() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	write(&root, "same.txt", b"unchanged");
	write(&root, "changes.txt", b"before");
	let source = LogSource::new(&root);
	let mut up = env.uploader("studio", source.clone()).await;
	run(&mut up, RunMode::Incremental).await;
	let drive = DriveId::from_bytes(SPACE).unwrap();
	let mut ring = env.ring().await;
	ring.insert(Epoch(2), test_key("rotation epoch 2"));
	env.keys
		.store_keyring(&drive, Incarnation(1), &ring)
		.await
		.unwrap();
	let before = read_back(env.store.as_ref(), &ring, 2).await;

	write(&root, "changes.txt", b"after!");
	source.record(ChangeOp::Modify, "changes.txt", None);
	run(&mut up, RunMode::Incremental).await;
	let after = read_back(env.store.as_ref(), &ring, 3).await;
	assert_eq!(
		after.manifests["same.txt"].0,
		before.manifests["same.txt"].0
	);
	assert_eq!(
		object_epoch(&after.manifests["same.txt"].2).unwrap(),
		Epoch(1)
	);
	assert_eq!(
		object_epoch(&after.manifests["changes.txt"].2).unwrap(),
		Epoch(2)
	);
	let drive = DriveId::from_bytes(SPACE).unwrap();
	let (old_key, _) = open_file_manifest(
		&ring,
		&drive,
		&before.manifests["changes.txt"].0,
		&before.manifests["changes.txt"].2,
		DEFAULT_DECOMPRESSION_CAP,
	)
	.unwrap();
	let (new_key, _) = open_file_manifest(
		&ring,
		&drive,
		&after.manifests["changes.txt"].0,
		&after.manifests["changes.txt"].2,
		DEFAULT_DECOMPRESSION_CAP,
	)
	.unwrap();
	assert_ne!(old_key, new_key);
}

async fn head_name(env: &Env, head: Head) -> ObjectName {
	name_of(&env.store.read_head(head).await.unwrap().unwrap().bytes)
}

fn basis(version: u32, hash: ObjectName) -> Option<RootBasis> {
	Some(RootBasis {
		version: Version(version),
		hash,
	})
}

/// Commits a device list version signed by `author`.
async fn commit_list(
	env: &Env,
	version: u32,
	author: &str,
	devices: &[&str],
	parent: ObjectName,
	root_basis: Option<RootBasis>,
) {
	let ring = env.ring().await;
	let drive = DriveId::from_bytes(SPACE).unwrap();
	let mut entries: Vec<DeviceEntry> = devices
		.iter()
		.map(|d| {
			let k = MemKeyProvider::test_device_keys(d);
			DeviceEntry {
				device_id: device(d),
				signing_public_key: k.signing.verifying_key().to_bytes(),
				wrapping_public_key: wrapping_public_key(&k.wrapping),
				role: None,
				expires_at: None,
			}
		})
		.collect();
	entries.sort_by(|a, b| a.device_id.cmp(&b.device_id));
	let mut list = DeviceList {
		format: SPEC_VERSION,
		kind: DeviceListKind,
		drive_id: drive,
		incarnation: Incarnation(1),
		version: Version(version),
		parent_hash: Some(parent),
		created_at: sd_backup::drive::now(),
		author_device_id: device(author),
		devices: entries,
		recovers: None,
		repairs: None,
		root_basis,
		signature: None,
	};
	sign_device_list(&MemKeyProvider::test_device_keys(author).signing, &mut list).unwrap();
	let sealed = seal_index(
		&derive(ring.get(Epoch(1)).unwrap()),
		Epoch(1),
		IndexAad::DeviceList {
			drive,
			incarnation: Incarnation(1),
			version: Version(version),
		},
		&canonicalize(&list).unwrap(),
		&mut OsEntropy,
	);
	let head = env
		.store
		.read_head(Head::DeviceList)
		.await
		.unwrap()
		.unwrap();
	let out = sd_backup::commit::commit_record(
		env.store.as_ref(),
		Head::DeviceList,
		&sealed,
		Some(head.tag),
		CommitContext::default(),
	)
	.await
	.unwrap();
	assert!(matches!(out, CommitOutcome::Committed { .. }));
}

#[tokio::test]
async fn revoked_device_refuses_before_uploading() {
	let mut env = Env::new();
	env.create().await;
	let v1 = name_of(
		&env.store
			.read_head(Head::DeviceList)
			.await
			.unwrap()
			.unwrap()
			.bytes,
	);
	commit_list(&env, 2, "studio", &["studio", "laptop"], v1, None).await;
	let v2 = name_of(
		&env.store
			.read_head(Head::DeviceList)
			.await
			.unwrap()
			.unwrap()
			.bytes,
	);
	let r1 = head_name(&env, Head::Root).await;
	commit_list(&env, 3, "laptop", &["laptop"], v2, basis(1, r1)).await;
	let root = env.dir();
	write(&root, "x.txt", b"should never upload");
	let mut up = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	let before = env.object_puts();
	let err = up.run(RunMode::Incremental).await.unwrap_err();
	assert!(matches!(err, BackupError::DeviceRevoked), "{err}");
	assert_eq!(env.object_puts(), before);
}

/// Studio and laptop listed at version 2, studio removed by laptop at 3,
/// and a root by the laptop citing version 3 right after, as a revoker
/// commits one.
async fn studio_revoked(env: &mut Env) -> (ObjectName, ObjectName) {
	env.create().await;
	let v1 = head_name(env, Head::DeviceList).await;
	commit_list(env, 2, "studio", &["studio", "laptop"], v1, None).await;
	let v2 = head_name(env, Head::DeviceList).await;
	let r1 = head_name(env, Head::Root).await;
	commit_list(env, 3, "laptop", &["laptop"], v2, basis(1, r1)).await;
	let v3 = head_name(env, Head::DeviceList).await;
	let root = env.dir();
	write(&root, "revoked.txt", b"cites version 3");
	let mut laptop = env.uploader("laptop", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut laptop, RunMode::Incremental).await.committed);
	assert_eq!(head_root(env).await.device_list_hash, v3);
	(v2, v3)
}

/// `who`'s device list writer on `store`, with no checkpoint.
fn devices_on(env: &Env, store: Arc<dyn BackupStore>, who: &str) -> Devices {
	Devices::new(
		store,
		env.keys.clone(),
		DriveId::from_bytes(SPACE).unwrap(),
		Incarnation(1),
		device(who),
	)
}

/// Studio, laptop and nas listed at version 2, by the studio. Returns
/// version 2 and root 1.
async fn three_listed(env: &Env) -> (ObjectName, ObjectName) {
	env.create().await;
	let v1 = head_name(env, Head::DeviceList).await;
	commit_list(env, 2, "studio", &["studio", "laptop", "nas"], v1, None).await;
	(
		head_name(env, Head::DeviceList).await,
		head_name(env, Head::Root).await,
	)
}

/// The laptop revokes the studio through `Devices`, which commits the
/// removal and a root citing it.
#[tokio::test]
async fn revoke_commits_a_root_citing_the_removal() {
	let mut env = Env::new();
	let (_, r1) = three_listed(&env).await;
	let root = env.dir();
	write(&root, "kept.txt", b"in root 1");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let before = head_root(&env).await;
	assert_ne!(head_name(&env, Head::Root).await, r1);

	let laptop = devices_on(&env, env.store.clone(), "laptop");
	let out = laptop.revoke_device(&device("studio"), None).await.unwrap();
	assert_eq!(out.version, Version(3));
	assert!(out.rotate_bucket_credentials && out.rotate_drive_key);
	assert_eq!(head_name(&env, Head::DeviceList).await, out.name);
	let cites = head_root(&env).await;
	assert_eq!(cites.device_list_hash, out.name);
	assert_eq!(cites.device_list_version, Version(3));
	assert_eq!(cites.author_device_id, device("laptop"));
	assert_eq!(cites.version.0, before.version.0 + 1);
	assert_eq!(cites.root, before.root);
	assert_eq!(cites.authority_epoch, before.authority_epoch);
	assert_eq!(
		read_back(env.store.as_ref(), &env.ring().await, 1)
			.await
			.files["kept.txt"],
		b"in root 1"
	);

	// A second revoke of the same device changes nothing.
	let heads = env.bucket.puts_to("head/").len();
	assert_eq!(
		laptop.revoke_device(&device("studio"), None).await.unwrap(),
		out
	);
	assert_eq!(env.bucket.puts_to("head/").len(), heads);
	assert_eq!(head_root(&env).await, cites);
	assert_eq!(head_name(&env, Head::DeviceList).await, out.name);

	write(&root, "after.txt", b"nas keeps writing");
	let mut fresh = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut fresh, RunMode::Incremental).await.committed);
	assert_eq!(head_root(&env).await.device_list_hash, out.name);
}

/// After a revoke, the studio still holds bucket credentials and overwrites
/// the device list head with a sibling of its removal that keeps it listed.
/// Devices that never fetched the removal find it through the root that
/// cites it, see two cited versions at number 3, and refuse to write. The
/// studio cannot write either.
#[tokio::test]
async fn a_fresh_reader_refuses_the_removed_devices_forged_head() {
	let mut env = Env::new();
	let (v2, _) = three_listed(&env).await;
	let out = devices_on(&env, env.store.clone(), "laptop")
		.revoke_device(&device("studio"), None)
		.await
		.unwrap();
	commit_list(&env, 3, "studio", &["studio", "laptop", "nas"], v2, None).await;
	assert_ne!(head_name(&env, Head::DeviceList).await, out.name);

	let root = env.dir();
	write(&root, "x.txt", b"must not land");
	let before = env.object_puts();
	for who in ["nas", "studio", "laptop"] {
		let mut fresh = env.uploader(who, Arc::new(FsSource::new(&root))).await;
		let err = fresh.run(RunMode::Incremental).await.unwrap_err();
		assert!(bad_head(&err), "{who}: {err}");
	}
	assert_eq!(env.object_puts(), before);
	let fresh = devices_on(&env, env.store.clone(), "nas");
	fresh.cite_root(head_name(&env, Head::Root).await, head_root(&env).await);
	assert!(fresh.refresh().await.unwrap().forked());
}

/// A revoke cut off after the removal commits, before or after its root
/// lands, is run again and only finishes the citation.
#[tokio::test]
async fn a_revoke_interrupted_between_its_commits_finishes_on_rerun() {
	for fault in [
		Fault::Fail(sd_backup::store::bucket::BucketError::Other(
			"connection reset".into(),
		)),
		Fault::DropResponse,
	] {
		let env = Env::new();
		let (v2, r1) = three_listed(&env).await;
		env.bucket
			.inner()
			.fault_matching(BucketOp::Put, "head/root", fault.clone());
		let laptop = devices_on(&env, env.store.clone(), "laptop");
		assert!(laptop.revoke_device(&device("studio"), None).await.is_err());
		env.bucket.inner().clear_faults();
		let removal = head_name(&env, Head::DeviceList).await;
		assert_ne!(removal, v2);
		let landed = fault == Fault::DropResponse;
		assert_eq!(head_name(&env, Head::Root).await != r1, landed, "{fault:?}");

		// A new process: nothing carried over but the store.
		let rerun = devices_on(&env, env.store.clone(), "laptop");
		let lists = env.bucket.puts_to("head/device-list").len();
		let roots = env.bucket.puts_to("head/root").len();
		let out = rerun.revoke_device(&device("studio"), None).await.unwrap();
		assert_eq!((out.name, out.version), (removal, Version(3)), "{fault:?}");
		assert!(out.rotate_bucket_credentials);
		assert_eq!(env.bucket.puts_to("head/device-list").len(), lists);
		assert_eq!(
			env.bucket.puts_to("head/root").len(),
			roots + usize::from(!landed),
			"{fault:?}"
		);
		let head = head_root(&env).await;
		assert_eq!(head.device_list_hash, removal);
		assert_eq!(head.version, Version(2));
		assert_eq!(head_name(&env, Head::DeviceList).await, removal);

		commit_list(&env, 3, "studio", &["studio", "laptop", "nas"], v2, None).await;
		let mut env = env;
		let root = env.dir();
		write(&root, "x.txt", b"must not land");
		let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
		let err = nas.run(RunMode::Incremental).await.unwrap_err();
		assert!(bad_head(&err), "{fault:?}: {err}");
	}
}

/// Commits `record`, re-signed by the studio, over the root head.
async fn studio_root(env: &Env, mut record: sd_backup_format::model::RootRecord) {
	record.created_at = sd_backup::drive::now();
	record.author_device_id = device("studio");
	record.signature = None;
	let tag = env.store.read_head(Head::Root).await.unwrap().unwrap().tag;
	let (outcome, _, _) = sd_backup::commit::commit_root(
		env.store.as_ref(),
		&env.ring().await,
		&MemKeyProvider::test_device_keys("studio").signing,
		record,
		Some(tag),
		CommitContext::default(),
		&mut OsEntropy,
	)
	.await
	.unwrap();
	assert!(matches!(outcome, CommitOutcome::Committed { .. }));
}

/// Between a revoke's two commits the studio, which still has bucket
/// credentials, writes the root head: a swap of the root the removal was
/// based on, or a root above the basis that cites the removal. Neither is a
/// citation the rerun may accept or build on. The root above the basis is
/// superseded by a repair root. The swap leaves nothing valid on its own
/// prior links, so no repair can keep root 1 and the rerun signs nothing.
#[tokio::test]
async fn a_revoke_rerun_refuses_a_root_the_removed_device_wrote() {
	for swap_basis in [true, false] {
		let env = Env::new();
		let (_, r1) = three_listed(&env).await;
		env.bucket.inner().fault_matching(
			BucketOp::Put,
			"head/root",
			Fault::Fail(sd_backup::store::bucket::BucketError::Other(
				"connection reset".into(),
			)),
		);
		assert!(devices_on(&env, env.store.clone(), "laptop")
			.revoke_device(&device("studio"), None)
			.await
			.is_err());
		env.bucket.inner().clear_faults();
		let removal = head_name(&env, Head::DeviceList).await;
		assert_eq!(head_name(&env, Head::Root).await, r1);

		let mut record = head_root(&env).await;
		if !swap_basis {
			record.version = Version(2);
			record.parent_version = Some(Version(1));
			record.prior_root_hash = Some(r1);
			record.device_list_version = Version(3);
			record.device_list_hash = removal;
		}
		studio_root(&env, record).await;
		let planted = head_name(&env, Head::Root).await;

		let roots = env.bucket.puts_to("head/root").len();
		let rerun = devices_on(&env, env.store.clone(), "laptop")
			.revoke_device(&device("studio"), None)
			.await;
		if swap_basis {
			let repair = rerun.unwrap().repaired_root.expect("superseded");
			assert_eq!(env.bucket.puts_to("head/root").len(), roots + 1);
			assert_eq!((repair.superseded, repair.parent), (planted, r1));
			assert_eq!(
				(repair.version, repair.parent_version),
				(Version(2), Version(1))
			);
			continue;
		}
		let repair = rerun.unwrap().repaired_root.expect("superseded");
		assert_eq!(env.bucket.puts_to("head/root").len(), roots + 1);
		assert_eq!(repair.superseded, planted);
		assert_eq!((repair.parent, repair.parent_version), (r1, Version(1)));
		let head = head_root(&env).await;
		assert_eq!(head.supersedes, Some(planted));
		assert_eq!(head.device_list_hash, removal);
	}
}

/// A bucket that holds the first put to a key containing `key` until the
/// test lets it through.
struct HoldFirst<B> {
	inner: B,
	key: &'static str,
	armed: std::sync::atomic::AtomicBool,
	reached: tokio::sync::Notify,
	release: tokio::sync::Notify,
}

impl<B> HoldFirst<B> {
	fn new(inner: B, key: &'static str) -> Arc<Self> {
		Arc::new(HoldFirst {
			inner,
			key,
			armed: std::sync::atomic::AtomicBool::new(true),
			reached: tokio::sync::Notify::new(),
			release: tokio::sync::Notify::new(),
		})
	}
}

#[async_trait]
impl<B: ObjectBucket> ObjectBucket for HoldFirst<B> {
	async fn put(
		&self,
		key: &str,
		bytes: Bytes,
		condition: sd_backup::store::bucket::PutCondition,
	) -> Result<String, sd_backup::store::bucket::BucketError> {
		if key.contains(self.key) && self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
			self.reached.notify_one();
			self.release.notified().await;
		}
		self.inner.put(key, bytes, condition).await
	}
	async fn get(
		&self,
		key: &str,
		range: Option<std::ops::Range<u64>>,
	) -> Result<Bytes, sd_backup::store::bucket::BucketError> {
		self.inner.get(key, range).await
	}
	async fn etag(
		&self,
		key: &str,
	) -> Result<Option<String>, sd_backup::store::bucket::BucketError> {
		self.inner.etag(key).await
	}
	async fn delete(&self, key: &str) -> Result<(), sd_backup::store::bucket::BucketError> {
		self.inner.delete(key).await
	}
	fn list(
		&self,
		prefix: &str,
	) -> futures::stream::BoxStream<
		'_,
		Result<sd_backup::store::bucket::BucketEntry, sd_backup::store::bucket::BucketError>,
	> {
		self.inner.list(prefix)
	}
	fn conditional_writes(&self) -> bool {
		self.inner.conditional_writes()
	}
}

/// An upload that read both heads before the removal is held at its root
/// commit while the laptop revokes the studio. It loses the head race,
/// rebases onto the citing root, and cites the removal too.
#[tokio::test]
async fn an_upload_racing_a_revoke_rebases_onto_the_citing_root() {
	let mut env = Env::new();
	three_listed(&env).await;
	let root = env.dir();
	write(&root, "racing.txt", b"from the nas");
	let gate = HoldFirst::new(env.bucket.clone(), "head/root");
	let mut nas = Uploader::new(
		Drive::new(
			Arc::new(BucketStore::new(gate.clone(), "drive")),
			env.keys.clone(),
			SPACE,
			Incarnation(1),
			device("nas"),
		)
		.unwrap(),
		Arc::new(FsSource::new(&root)),
		State::in_memory(env.ring().await).await.unwrap(),
	);
	nas.clock = env.clock.clone();
	let race = tokio::spawn(async move { nas.run(RunMode::Incremental).await });
	gate.reached.notified().await;

	let out = devices_on(&env, env.store.clone(), "laptop")
		.revoke_device(&device("studio"), None)
		.await
		.unwrap();
	let cites = head_name(&env, Head::Root).await;
	assert_eq!(head_root(&env).await.device_list_hash, out.name);
	gate.release.notify_one();
	let report = race.await.unwrap().unwrap();
	assert!(report.committed);
	assert!(report.commit_attempts >= 2, "{}", report.commit_attempts);

	let head = head_root(&env).await;
	assert_eq!(head.author_device_id, device("nas"));
	assert_eq!(head.prior_root_hash, Some(cites));
	assert_eq!(head.device_list_hash, out.name);
	assert_eq!(
		read_back(env.store.as_ref(), &env.ring().await, 1)
			.await
			.files["racing.txt"],
		b"from the nas"
	);
}

/// The revoke is held at its root commit while an upload that already sees
/// the removal commits. The upload's root cites the removal, so the revoke
/// finds its job done and commits no root of its own.
#[tokio::test]
async fn a_revoke_racing_an_upload_keeps_the_uploads_citing_root() {
	let mut env = Env::new();
	three_listed(&env).await;
	let gate = HoldFirst::new(env.bucket.clone(), "head/root");
	let laptop = devices_on(
		&env,
		Arc::new(BucketStore::new(gate.clone(), "drive")),
		"laptop",
	);
	let race = tokio::spawn(async move { laptop.revoke_device(&device("studio"), None).await });
	gate.reached.notified().await;

	let removal = head_name(&env, Head::DeviceList).await;
	let root = env.dir();
	write(&root, "between.txt", b"landed between the commits");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let uploaded = head_name(&env, Head::Root).await;
	assert_eq!(head_root(&env).await.device_list_hash, removal);

	let roots = env.bucket.puts_to("head/root").len();
	gate.release.notify_one();
	let out = race.await.unwrap().unwrap();
	assert_eq!(out.name, removal);
	assert_eq!(env.bucket.puts_to("head/root").len(), roots + 1);
	assert_eq!(head_name(&env, Head::Root).await, uploaded);
	assert_eq!(
		read_back(env.store.as_ref(), &env.ring().await, 1)
			.await
			.files["between.txt"],
		b"landed between the commits"
	);
}

/// The head root record, opened.
async fn head_root(env: &Env) -> sd_backup_format::model::RootRecord {
	let head = env.store.read_head(Head::Root).await.unwrap().unwrap();
	sd_backup::commit::find_root_version(
		&env.ring().await,
		DriveId::from_bytes(SPACE).unwrap(),
		Incarnation(1),
		&name_of(&head.bytes),
		&head.bytes,
		Version(1),
		1000,
	)
	.unwrap()
}

fn bad_head(err: &BackupError) -> bool {
	matches!(err, BackupError::BadHead(_))
}

#[tokio::test]
async fn revoked_device_cannot_sign_itself_back_in() {
	let mut env = Env::new();
	let (_, v3) = studio_revoked(&mut env).await;
	let r1 = head_name(&env, Head::Root).await;
	commit_list(&env, 4, "studio", &["studio", "laptop"], v3, basis(1, r1)).await;
	let root = env.dir();
	write(&root, "x.txt", b"only the laptop uploads this");

	// The forged version 4 is a chain fault: the revoked device stays out.
	let before = env.object_puts();
	let mut studio = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	let err = studio.run(RunMode::Incremental).await.unwrap_err();
	assert!(
		matches!(err, BackupError::DeviceRevoked | BackupError::BadHead(_)),
		"{err}"
	);
	assert_eq!(env.object_puts(), before);

	// The honest device keeps writing under version 3, the last valid one.
	let mut laptop = env.uploader("laptop", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut laptop, RunMode::Incremental).await.committed);
	let head = head_root(&env).await;
	assert_eq!(head.device_list_version, Version(3));
	assert_eq!(head.device_list_hash, v3);
}

#[tokio::test]
async fn revoked_device_cannot_replace_the_root_its_removal_was_based_on() {
	let mut env = Env::new();
	env.create().await;
	let v1 = head_name(&env, Head::DeviceList).await;
	commit_list(&env, 2, "studio", &["studio", "laptop"], v1, None).await;
	let v2 = head_name(&env, Head::DeviceList).await;
	let r1 = head_name(&env, Head::Root).await;
	commit_list(&env, 3, "laptop", &["laptop"], v2, basis(1, r1)).await;

	// The removed studio re-signs root 1 with other contents.
	let mut forged = head_root(&env).await;
	forged.created_at = sd_backup::drive::now();
	forged.signature = None;
	let tag = env.store.read_head(Head::Root).await.unwrap().unwrap().tag;
	let (outcome, _, _) = sd_backup::commit::commit_root(
		env.store.as_ref(),
		&env.ring().await,
		&MemKeyProvider::test_device_keys("studio").signing,
		forged,
		Some(tag),
		CommitContext::default(),
		&mut OsEntropy,
	)
	.await
	.unwrap();
	assert!(matches!(outcome, CommitOutcome::Committed { .. }));
	assert_ne!(head_name(&env, Head::Root).await, r1);

	let root = env.dir();
	write(&root, "x.txt", b"must not build on the replaced root");
	let before = env.object_puts();
	let mut laptop = env.uploader("laptop", Arc::new(FsSource::new(&root))).await;
	let err = laptop.run(RunMode::Incremental).await.unwrap_err();
	assert!(
		matches!(&err, BackupError::BadHead(why) if why.contains("removal was based on")),
		"{err}"
	);
	assert_eq!(env.object_puts(), before);
}

#[tokio::test]
async fn a_recovery_keeps_the_root_basis_of_a_discarded_removal() {
	let mut env = Env::new();
	env.create().await;
	let r1 = head_name(&env, Head::Root).await;
	let v1 = head_name(&env, Head::DeviceList).await;
	commit_list(&env, 2, "studio", &["studio", "laptop"], v1, None).await;
	let v2 = head_name(&env, Head::DeviceList).await;
	let root = env.dir();
	write(&root, "a.txt", b"root 2");
	let mut studio = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut studio, RunMode::Incremental).await.committed);
	let r2 = head_name(&env, Head::Root).await;

	// Branch A removes the studio based on root 1, branch B keeps it, and
	// the laptop sees both before it recovers onto B with basis root 2.
	let laptop = sd_backup::devices::Devices::for_drive(&env.drive("laptop"));
	commit_list(&env, 3, "laptop", &["laptop"], v2, basis(1, r1)).await;
	laptop.refresh().await.unwrap();
	commit_list(&env, 3, "studio", &["studio", "laptop"], v2, None).await;
	let b = head_name(&env, Head::DeviceList).await;
	assert!(laptop.refresh().await.unwrap().forked());
	laptop.resolve_fork(Some(b), basis(2, r2)).await.unwrap();
	assert!(!laptop.refresh().await.unwrap().forked());

	// The removed studio replaces the head with another root 1.
	let bytes = env.store.get_object(&r1, None).await.unwrap();
	let mut forged = sd_backup::commit::find_root_version(
		&env.ring().await,
		DriveId::from_bytes(SPACE).unwrap(),
		Incarnation(1),
		&r1,
		&bytes,
		Version(1),
		10,
	)
	.unwrap();
	forged.created_at = sd_backup::drive::now();
	forged.signature = None;
	let tag = env.store.read_head(Head::Root).await.unwrap().unwrap().tag;
	let (outcome, _, _) = sd_backup::commit::commit_root(
		env.store.as_ref(),
		&env.ring().await,
		&MemKeyProvider::test_device_keys("studio").signing,
		forged,
		Some(tag),
		CommitContext::default(),
		&mut OsEntropy,
	)
	.await
	.unwrap();
	assert!(matches!(outcome, CommitOutcome::Committed { .. }));

	let root = env.dir();
	write(&root, "x.txt", b"must not build on the replaced root");
	let before = env.object_puts();
	let mut fresh = env.uploader("laptop", Arc::new(FsSource::new(&root))).await;
	let err = fresh.run(RunMode::Incremental).await.unwrap_err();
	assert!(bad_head(&err), "{err}");
	assert_eq!(env.object_puts(), before);
}

#[tokio::test]
async fn revoked_device_cannot_fork_around_its_removal() {
	let mut env = Env::new();
	let (v2, _) = studio_revoked(&mut env).await;
	let root = env.dir();
	write(&root, "a.txt", b"laptop sees version 3");
	let mut laptop = env.uploader("laptop", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut laptop, RunMode::Incremental).await.committed);
	commit_list(&env, 3, "studio", &["studio", "laptop"], v2, None).await;
	write(&root, "b.txt", b"must not land");
	let before = env.object_puts();
	let err = laptop.run(RunMode::Incremental).await.unwrap_err();
	assert!(bad_head(&err), "{err}");
	assert_eq!(env.object_puts(), before);
}

#[tokio::test]
async fn removal_without_root_basis_is_refused() {
	let mut env = Env::new();
	env.create().await;
	let v1 = head_name(&env, Head::DeviceList).await;
	commit_list(&env, 2, "studio", &["studio", "laptop"], v1, None).await;
	let v2 = head_name(&env, Head::DeviceList).await;
	commit_list(&env, 3, "laptop", &["laptop"], v2, None).await;
	let root = env.dir();
	write(&root, "x.txt", b"never uploaded by the laptop");
	// Version 3 is a chain fault, so the removal never happened and nothing
	// the laptop committed makes its own version current.
	let before = env.object_puts();
	let mut laptop = env.uploader("laptop", Arc::new(FsSource::new(&root))).await;
	let err = laptop.run(RunMode::Incremental).await.unwrap_err();
	assert!(
		matches!(err, BackupError::DeviceRevoked | BackupError::BadHead(_)),
		"{err}"
	);
	assert_eq!(env.object_puts(), before);
	let mut studio = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut studio, RunMode::Incremental).await.committed);
	assert_ne!(
		head_root(&env).await.device_list_hash,
		head_name(&env, Head::DeviceList).await
	);
}

#[tokio::test]
async fn removed_author_root_above_the_basis_is_refused() {
	let mut env = Env::new();
	env.create().await;
	let v1 = head_name(&env, Head::DeviceList).await;
	commit_list(&env, 2, "studio", &["studio", "laptop"], v1, None).await;
	let v2 = head_name(&env, Head::DeviceList).await;
	let r1 = head_name(&env, Head::Root).await;
	let root = env.dir();
	write(&root, "a.txt", b"studio root 2");
	let mut studio = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut studio, RunMode::Incremental).await.committed);
	commit_list(&env, 3, "laptop", &["laptop"], v2, basis(1, r1)).await;
	let mut laptop = env.uploader("laptop", Arc::new(FsSource::new(&root))).await;
	let err = laptop.run(RunMode::Incremental).await.unwrap_err();
	assert!(bad_head(&err), "{err}");
}

#[tokio::test]
async fn the_upload_state_answers_hash_lookups_for_the_reader() {
	use sd_backup::hash_index::HashIndex;
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	write(&root, "a.txt", b"indexed bytes");
	let mut up = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	run(&mut up, RunMode::Reconcile).await;
	let ring = env.ring().await;
	let back = read_back(env.store.as_ref(), &ring, 2).await;
	let (manifest_name, manifest, _) = &back.manifests["a.txt"];
	let head = env.store.read_head(Head::Root).await.unwrap().unwrap();
	let record = sd_backup::commit::find_root_version(
		&ring,
		DriveId::from_bytes(SPACE).unwrap(),
		Incarnation(1),
		&name_of(&head.bytes),
		&head.bytes,
		Version(2),
		10,
	)
	.unwrap();
	let pinned = sd_backup::restore::VerifiedRoot {
		drive: record.drive_id,
		incarnation: record.incarnation,
		version: record.version,
		name: name_of(&head.bytes),
		record,
	};
	let found = up
		.state
		.lookup(&pinned, &manifest.content_hash)
		.await
		.unwrap();
	assert_eq!(found.len(), 1);
	assert_eq!(found[0].path, "a.txt");
	assert_eq!(found[0].manifest, *manifest_name);
	assert_eq!(found[0].file_version_id, manifest.file_version_id);
}

#[tokio::test]
async fn store_without_conditional_put_is_refused_at_create() {
	let env = Env::new();
	env.bucket.inner().ignore_conditions();
	let err = env
		.drive("studio")
		.create(CreateOptions::default())
		.await
		.unwrap_err();
	assert!(
		matches!(err, BackupError::Store(StoreError::ProbeFailed { .. })),
		"{err}"
	);
	let keys = env.bucket.inner().inner().keys();
	assert!(
		keys.iter().all(|k| k.contains("/probe/")) || keys.is_empty(),
		"{keys:?}"
	);
	assert!(keys.is_empty(), "the probe object is deleted: {keys:?}");
}

#[tokio::test]
async fn create_refuses_a_non_v7_space() {
	let env = Env::new();
	let mut v5 = SPACE;
	v5[6] = 0x5e;
	assert!(matches!(
		Drive::new(
			env.store.clone(),
			env.keys.clone(),
			v5,
			Incarnation(1),
			device("studio")
		),
		Err(BackupError::DriveIdNotV7)
	));
}

#[tokio::test]
async fn create_resumes_after_a_crash_before_the_root() {
	let env = Env::new();
	let puts = env.bucket.inner().calls(BucketOp::Put);
	// probe uses 3 puts; then device list copy, head, wrapped key, dir, root copy, head.
	env.bucket.inner().fault_nth(
		BucketOp::Put,
		puts + 7,
		Fault::Fail(sd_backup::store::bucket::BucketError::Other("crash".into())),
	);
	assert!(env
		.drive("studio")
		.create(CreateOptions::default())
		.await
		.is_err());
	env.drive("studio")
		.create(CreateOptions::default())
		.await
		.unwrap();
	assert!(matches!(
		env.drive("studio").create(CreateOptions::default()).await,
		Err(BackupError::DriveExists)
	));
}

#[tokio::test]
async fn authority_epoch_mismatch_refuses() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	let source = LogSource::new(&root);
	*source.epoch.lock().unwrap() = 1;
	let mut up = env.uploader("studio", source).await;
	assert!(matches!(
		up.run(RunMode::Incremental).await,
		Err(BackupError::AuthorityEpoch { local: 1, drive: 0 })
	));
}

#[tokio::test]
async fn directory_pages_past_the_entry_cap() {
	let mut env = Env::new();
	env.create().await;
	let root = env.dir();
	for i in 0..16_500 {
		write(&root, &format!("many/{i:05}"), b"x");
	}
	let mut up = env.uploader("studio", Arc::new(FsSource::new(&root))).await;
	run(&mut up, RunMode::Incremental).await;
	let back = read_back(env.store.as_ref(), &env.ring().await, 2).await;
	assert_eq!(back.files.len(), 16_500);
}

/// Signs `record` as `who` over the root head and returns its name.
async fn root_by(
	env: &Env,
	who: &str,
	mut record: sd_backup_format::model::RootRecord,
) -> ObjectName {
	record.created_at = sd_backup::drive::now();
	record.author_device_id = device(who);
	record.signature = None;
	let tag = env.store.read_head(Head::Root).await.unwrap().unwrap().tag;
	let (outcome, _, sealed) = sd_backup::commit::commit_root(
		env.store.as_ref(),
		&env.ring().await,
		&MemKeyProvider::test_device_keys(who).signing,
		record,
		Some(tag),
		CommitContext::default(),
		&mut OsEntropy,
	)
	.await
	.unwrap();
	assert!(matches!(outcome, CommitOutcome::Committed { .. }));
	sealed.name
}

/// The tree `base` with a copy of the file at `from` added under each name
/// in `names`.
async fn tree_plus(env: &Env, base: ObjectName, from: &str, names: &[&str]) -> ObjectName {
	use sd_backup::upload::tree::{Nodes, Tree};
	let ring = env.ring().await;
	let nodes = Nodes {
		store: env.store.as_ref(),
		keyring: &ring,
		drive: DriveId::from_bytes(SPACE).unwrap(),
	};
	let mut tree = Tree::new(base);
	let entry = tree.get(&nodes, from).await.unwrap().unwrap();
	for name in names {
		let mut copy = entry.clone();
		if let DirEntry::File { name: n, .. } = &mut copy {
			*n = name.to_string();
		}
		tree.set(&nodes, name, copy).await.unwrap();
	}
	tree.write(&nodes, ring.current().unwrap().0)
		.await
		.unwrap()
		.0
}

/// A restore reader with no history of its own.
async fn fresh_reader(
	env: &Env,
	selector: sd_backup::restore::RootSelector,
) -> Result<Arc<sd_backup::restore::PinnedReader>, sd_backup::restore::ReadError> {
	reader_with(env, selector, Arc::default()).await
}

/// A restore reader that keeps its checkpoint in `checkpoint`.
async fn reader_with(
	env: &Env,
	selector: sd_backup::restore::RootSelector,
	checkpoint: Arc<sd_backup::restore::MemCheckpoint>,
) -> Result<Arc<sd_backup::restore::PinnedReader>, sd_backup::restore::ReadError> {
	use sd_backup::devices::ChainMembership;
	use sd_backup::restore::{open_reader, DriveContext, KeyringSource, ProviderKeys, ReaderDeps};
	let keys: Arc<dyn KeyringSource> = Arc::new(ProviderKeys(env.keys.clone()));
	let deps = ReaderDeps {
		store: env.store.clone(),
		keys: keys.clone(),
		membership: Arc::new(ChainMembership::new(env.store.clone(), keys)),
		checkpoint,
		hash_index: None,
	};
	let cx = DriveContext {
		drive: DriveId::from_bytes(SPACE).unwrap(),
		incarnation: Incarnation(1),
	};
	open_reader(&deps, &cx, selector).await
}

async fn names_at_head(env: &Env) -> Vec<String> {
	use sd_backup::restore::{DriveReader, RootSelector};
	let reader = fresh_reader(env, RootSelector::Head).await.unwrap();
	let mut names: Vec<String> = reader
		.list("")
		.await
		.unwrap()
		.into_iter()
		.map(|e| e.name)
		.collect();
	names.sort();
	names
}

/// The interleaving revoke leaves open on a bucket: the removal lands, the
/// citing root fails, and the studio lands root 3 above the removal's basis
/// with a file of its own. The nas, which had not fetched the removal yet,
/// builds root 4 on it. The rerun walks down from root 4, finds root 3
/// refused under the removal, and supersedes root 4 instead of citing on
/// it. The repair keeps the nas's change, leaves the studio's out, and a
/// fresh reader and a fresh upload both accept it.
#[tokio::test]
async fn a_repair_supersedes_the_root_the_removed_device_landed_between_the_revoke_commits() {
	use sd_backup::restore::{DriveReader, RootSelector};

	let mut env = Env::new();
	let (v2, _) = three_listed(&env).await;
	let root = env.dir();
	write(&root, "kept.txt", b"honest root 2");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let r2 = head_name(&env, Head::Root).await;
	let base = head_root(&env).await;

	env.bucket.inner().fault_matching(
		BucketOp::Put,
		"head/root",
		Fault::Fail(sd_backup::store::bucket::BucketError::Other(
			"connection reset".into(),
		)),
	);
	let laptop = devices_on(&env, env.store.clone(), "laptop");
	assert!(laptop.revoke_device(&device("studio"), None).await.is_err());
	env.bucket.inner().clear_faults();
	let removal = head_name(&env, Head::DeviceList).await;
	assert_ne!(removal, v2);

	let mut studio = base.clone();
	studio.version = Version(3);
	studio.parent_version = Some(Version(2));
	studio.prior_root_hash = Some(r2);
	studio.root = tree_plus(&env, base.root, "kept.txt", &["studio.txt"]).await;
	let r3 = root_by(&env, "studio", studio.clone()).await;
	let mut honest = studio.clone();
	honest.version = Version(4);
	honest.parent_version = Some(Version(3));
	honest.prior_root_hash = Some(r3);
	honest.root = tree_plus(&env, studio.root, "kept.txt", &["nas.txt"]).await;
	let r4 = root_by(&env, "nas", honest).await;

	write(&root, "blocked.txt", b"written after the repair");

	let out = devices_on(&env, env.store.clone(), "laptop")
		.revoke_device(&device("studio"), None)
		.await
		.unwrap();
	assert_eq!((out.name, out.version), (removal, Version(3)));
	let repair = out.repaired_root.expect("the rerun supersedes the head");
	assert_eq!(repair.superseded, r4);
	assert_eq!((repair.parent, repair.parent_version), (r2, Version(2)));
	assert_eq!(repair.rebased, vec![(Version(4), device("nas"))]);
	assert_eq!(repair.excluded, vec![(Version(3), device("studio"))]);

	let head = head_root(&env).await;
	assert_eq!(head.version, Version(5));
	assert_eq!(head.parent_version, Some(Version(2)));
	assert_eq!(
		(head.prior_root_hash, head.supersedes),
		(Some(r4), Some(r4))
	);
	assert_eq!(head.device_list_hash, removal);
	assert_eq!(head.author_device_id, device("laptop"));

	assert_eq!(names_at_head(&env).await, vec!["kept.txt", "nas.txt"]);
	let older = fresh_reader(&env, RootSelector::Version(Version(2)))
		.await
		.unwrap();
	assert_eq!(older.root().name, r2);
	assert!(fresh_reader(&env, RootSelector::Version(Version(3)))
		.await
		.is_err());

	// Idempotent: nothing left to repair, and a second revoke writes nothing.
	let heads = env.bucket.puts_to("head/").len();
	assert_eq!(laptop.repair_root().await.unwrap(), None);
	let again = devices_on(&env, env.store.clone(), "laptop")
		.revoke_device(&device("studio"), None)
		.await
		.unwrap();
	assert_eq!(again.repaired_root, None);
	assert_eq!(env.bucket.puts_to("head/").len(), heads);

	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let after = head_root(&env).await;
	assert_eq!(
		(after.version, after.parent_version),
		(Version(6), Some(Version(5)))
	);
	assert_eq!(after.supersedes, None);
	let names = names_at_head(&env).await;
	assert!(names.contains(&"blocked.txt".to_string()), "{names:?}");
	assert!(!names.contains(&"studio.txt".to_string()), "{names:?}");
}

/// A repair interrupted at its root commit, with the put failing or its
/// response lost, finishes on the next `repair` and never writes twice.
#[tokio::test]
async fn an_interrupted_root_repair_finishes_on_rerun() {
	use sd_backup::devices::fork::RepairOutcome;

	for fault in [
		Fault::Fail(sd_backup::store::bucket::BucketError::Other(
			"connection reset".into(),
		)),
		Fault::DropResponse,
	] {
		let env = Env::new();
		let (_, r1) = three_listed(&env).await;
		commit_list(
			&env,
			3,
			"laptop",
			&["laptop", "nas"],
			head_name(&env, Head::DeviceList).await,
			basis(1, r1),
		)
		.await;
		let mut planted = head_root(&env).await;
		planted.version = Version(2);
		planted.parent_version = Some(Version(1));
		planted.prior_root_hash = Some(r1);
		let r2 = root_by(&env, "studio", planted).await;

		env.bucket
			.inner()
			.fault_matching(BucketOp::Put, "head/root", fault.clone());
		assert!(devices_on(&env, env.store.clone(), "nas")
			.repair(None)
			.await
			.is_err());
		env.bucket.inner().clear_faults();
		let landed = head_name(&env, Head::Root).await != r2;
		assert_eq!(landed, fault == Fault::DropResponse, "{fault:?}");

		let roots = env.bucket.puts_to("head/root").len();
		let rerun = devices_on(&env, env.store.clone(), "nas")
			.repair(None)
			.await
			.unwrap();
		match (&rerun, landed) {
			(RepairOutcome::HeadValid, true) => {}
			(RepairOutcome::RootSuperseded(r), false) => {
				assert_eq!((r.superseded, r.parent), (r2, r1), "{fault:?}");
			}
			other => panic!("{fault:?}: {other:?}"),
		}
		assert_eq!(
			env.bucket.puts_to("head/root").len(),
			roots + usize::from(!landed),
			"{fault:?}"
		);
		let head = head_root(&env).await;
		assert_eq!((head.version, head.supersedes), (Version(3), Some(r2)));
		assert!(matches!(
			devices_on(&env, env.store.clone(), "nas")
				.repair(None)
				.await
				.unwrap(),
			RepairOutcome::HeadValid
		));
		assert_eq!(names_at_head(&env).await, Vec::<String>::new());
	}
}

/// The removed studio forges a repair of its own over the honest repair:
/// it supersedes the head and builds on its own root above the basis. The
/// device list refuses its author above the basis, so a fresh reader and
/// an upload refuse it, and the next repair supersedes it in turn.
#[tokio::test]
async fn a_forged_repair_by_the_removed_device_is_refused() {
	use sd_backup::devices::fork::RepairOutcome;
	use sd_backup::restore::RootSelector;

	let mut env = Env::new();
	let (v2, r1) = three_listed(&env).await;
	commit_list(&env, 3, "laptop", &["laptop", "nas"], v2, basis(1, r1)).await;
	let removal = head_name(&env, Head::DeviceList).await;
	let mut planted = head_root(&env).await;
	planted.version = Version(2);
	planted.parent_version = Some(Version(1));
	planted.prior_root_hash = Some(r1);
	let r2 = root_by(&env, "studio", planted.clone()).await;
	let laptop = devices_on(&env, env.store.clone(), "laptop");
	let honest = match laptop.repair(None).await.unwrap() {
		RepairOutcome::RootSuperseded(r) => r,
		other => panic!("{other:?}"),
	};
	assert_eq!(honest.superseded, r2);

	let mut forged = head_root(&env).await;
	forged.version = Version(4);
	forged.parent_version = Some(Version(2));
	forged.prior_root_hash = Some(honest.name);
	forged.supersedes = Some(honest.name);
	forged.device_list_version = Version(3);
	forged.device_list_hash = removal;
	let forged_name = root_by(&env, "studio", forged).await;

	assert!(fresh_reader(&env, RootSelector::Head).await.is_err());
	let root = env.dir();
	write(&root, "x.txt", b"must not land on the forged head");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(bad_head(&nas.run(RunMode::Incremental).await.unwrap_err()));

	let second = match laptop.repair(None).await.unwrap() {
		RepairOutcome::RootSuperseded(r) => r,
		other => panic!("{other:?}"),
	};
	assert_eq!(second.superseded, forged_name);
	assert_eq!(second.excluded, vec![(Version(4), device("studio"))]);
	assert_eq!((second.parent, second.version), (honest.name, Version(5)));
	assert!(fresh_reader(&env, RootSelector::Head).await.is_ok());
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
}

/// The plain interleaving: the studio's root above the basis is the head.
/// Uploads and a fresh reader refuse it until the rerun repairs it.
#[tokio::test]
async fn the_removed_devices_root_between_the_revoke_commits_blocks_until_repaired() {
	use sd_backup::restore::RootSelector;

	let mut env = Env::new();
	let (_, r1) = three_listed(&env).await;
	env.bucket.inner().fault_matching(
		BucketOp::Put,
		"head/root",
		Fault::Fail(sd_backup::store::bucket::BucketError::Other(
			"connection reset".into(),
		)),
	);
	let laptop = devices_on(&env, env.store.clone(), "laptop");
	assert!(laptop.revoke_device(&device("studio"), None).await.is_err());
	env.bucket.inner().clear_faults();
	let mut planted = head_root(&env).await;
	planted.version = Version(2);
	planted.parent_version = Some(Version(1));
	planted.prior_root_hash = Some(r1);
	let r2 = root_by(&env, "studio", planted).await;

	let root = env.dir();
	write(&root, "a.txt", b"waits for the repair");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(bad_head(&nas.run(RunMode::Incremental).await.unwrap_err()));
	assert!(fresh_reader(&env, RootSelector::Head).await.is_err());

	let out = laptop.revoke_device(&device("studio"), None).await.unwrap();
	let repair = out.repaired_root.unwrap();
	assert_eq!((repair.superseded, repair.parent), (r2, r1));
	assert!(fresh_reader(&env, RootSelector::Head).await.is_ok());
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	assert_eq!(names_at_head(&env).await, vec!["a.txt"]);
}

/// A reader verified the studio's root 2 before any removal existed. A
/// removal signed on a stale view pins root 1, so root 2 is above its basis
/// and the laptop supersedes it. The reader accepts the repair, since the
/// root it verified last is the one the repair names, while a reader that
/// verified a different root 2 refuses the repair as another history.
#[tokio::test]
async fn a_reader_that_verified_the_superseded_root_accepts_the_repair() {
	use sd_backup::devices::fork::RepairOutcome;
	use sd_backup::restore::{DriveReader, MemCheckpoint, RootSelector};

	let env = Env::new();
	let (v2, r1) = three_listed(&env).await;
	let mut planted = head_root(&env).await;
	planted.version = Version(2);
	planted.parent_version = Some(Version(1));
	planted.prior_root_hash = Some(r1);
	let r2 = root_by(&env, "studio", planted.clone()).await;
	let saw = Arc::new(MemCheckpoint::default());
	let reader = reader_with(&env, RootSelector::Head, saw.clone())
		.await
		.unwrap();
	assert_eq!(reader.root().name, r2);

	let other = Arc::new(MemCheckpoint::default());
	{
		use sd_backup::restore::{ChainCheckpoint, Checkpoint};
		other
			.advance(
				&DriveId::from_bytes(SPACE).unwrap(),
				Checkpoint {
					incarnation: Incarnation(1),
					version: Version(2),
					hash: ObjectName::from_bytes([7; 32]),
					device_list_version: Version(2),
				},
			)
			.await
			.unwrap();
	}

	commit_list(&env, 3, "laptop", &["laptop", "nas"], v2, basis(1, r1)).await;
	assert!(reader_with(&env, RootSelector::Head, saw.clone())
		.await
		.is_err());
	match devices_on(&env, env.store.clone(), "laptop")
		.repair(None)
		.await
		.unwrap()
	{
		RepairOutcome::RootSuperseded(r) => assert_eq!((r.superseded, r.parent), (r2, r1)),
		other => panic!("{other:?}"),
	}
	let reader = reader_with(&env, RootSelector::Head, saw).await.unwrap();
	assert_eq!(reader.root().version, Version(3));
	assert!(matches!(
		reader_with(&env, RootSelector::Head, other).await,
		Err(sd_backup::restore::ReadError::Rollback { .. })
	));
}

/// A surviving device's root above the refused one turns the file `swap`
/// into a directory and adds an empty directory. The repair replays both:
/// the file under the new directory survives the removal of the old leaf,
/// and the empty directory is kept.
#[tokio::test]
async fn a_repair_replays_directory_changes_of_a_surviving_device() {
	use sd_backup::restore::{DriveReader, RootSelector};
	use sd_backup::upload::tree::{Nodes, Tree};

	let mut env = Env::new();
	let (v2, _) = three_listed(&env).await;
	let root = env.dir();
	write(&root, "kept.txt", b"honest root 2");
	write(&root, "swap", b"a file for now");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let r2 = head_name(&env, Head::Root).await;
	let base = head_root(&env).await;
	commit_list(&env, 3, "laptop", &["laptop", "nas"], v2, basis(2, r2)).await;

	let mut studio = base.clone();
	studio.version = Version(3);
	studio.parent_version = Some(Version(2));
	studio.prior_root_hash = Some(r2);
	studio.root = tree_plus(&env, base.root, "kept.txt", &["studio.txt"]).await;
	let r3 = root_by(&env, "studio", studio.clone()).await;

	let ring = env.ring().await;
	let nodes = Nodes {
		store: env.store.as_ref(),
		keyring: &ring,
		drive: DriveId::from_bytes(SPACE).unwrap(),
	};
	let mut tree = Tree::new(studio.root);
	let mut inner = tree.get(&nodes, "kept.txt").await.unwrap().unwrap();
	if let DirEntry::File { name, .. } = &mut inner {
		*name = "inner.txt".into();
	}
	tree.set(&nodes, "swap/inner.txt", inner).await.unwrap();
	tree.mkdir(&nodes, "empty").await.unwrap();
	let mut honest = studio.clone();
	honest.version = Version(4);
	honest.parent_version = Some(Version(3));
	honest.prior_root_hash = Some(r3);
	honest.root = tree
		.write(&nodes, ring.current().unwrap().0)
		.await
		.unwrap()
		.0;
	root_by(&env, "nas", honest).await;

	let repair = devices_on(&env, env.store.clone(), "laptop")
		.repair_root()
		.await
		.unwrap()
		.unwrap();
	assert_eq!(repair.rebased, vec![(Version(4), device("nas"))]);
	assert_eq!(names_at_head(&env).await, vec!["empty", "kept.txt", "swap"]);
	let reader = fresh_reader(&env, RootSelector::Head).await.unwrap();
	let inside: Vec<String> = reader
		.list("swap")
		.await
		.unwrap()
		.into_iter()
		.map(|e| e.name)
		.collect();
	assert_eq!(inside, vec!["inner.txt"]);
	assert!(reader.list("empty").await.unwrap().is_empty());
	assert!(reader.stat("swap/inner.txt").await.is_ok());
}

/// The removed studio lands root 3 above its removal's basis, and the nas,
/// still listed, builds root 4 on it. Root 4's own author and citation are
/// fine, but it sits on a refused root, so an upload refuses it. Once a
/// repair supersedes root 4, the upload commits.
#[tokio::test]
async fn an_upload_refuses_a_listed_devices_head_on_a_refused_root() {
	let mut env = Env::new();
	let (v2, _) = three_listed(&env).await;
	let root = env.dir();
	write(&root, "kept.txt", b"honest root 2");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let r2 = head_name(&env, Head::Root).await;
	let base = head_root(&env).await;
	commit_list(&env, 3, "laptop", &["laptop", "nas"], v2, basis(2, r2)).await;
	let removal = head_name(&env, Head::DeviceList).await;

	let mut studio = base.clone();
	studio.version = Version(3);
	studio.parent_version = Some(Version(2));
	studio.prior_root_hash = Some(r2);
	let r3 = root_by(&env, "studio", studio.clone()).await;
	let mut honest = studio;
	honest.version = Version(4);
	honest.parent_version = Some(Version(3));
	honest.prior_root_hash = Some(r3);
	honest.device_list_version = Version(3);
	honest.device_list_hash = removal;
	let r4 = root_by(&env, "nas", honest).await;

	write(&root, "next.txt", b"waits for the repair");
	for who in ["nas", "laptop"] {
		let mut up = env.uploader(who, Arc::new(FsSource::new(&root))).await;
		let err = up.run(RunMode::Incremental).await.unwrap_err();
		assert!(bad_head(&err), "{who}: {err}");
	}
	assert_eq!(head_name(&env, Head::Root).await, r4);

	let repair = devices_on(&env, env.store.clone(), "laptop")
		.repair_root()
		.await
		.unwrap()
		.unwrap();
	assert_eq!((repair.superseded, repair.parent), (r4, r2));
	let mut up = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut up, RunMode::Incremental).await.committed);
}

/// With no removal on the drive nothing below the head can have been
/// refused later, so reading the head fetches no older root.
#[tokio::test]
async fn reading_the_head_walks_nothing_without_a_removal() {
	let mut env = Env::new();
	let _ = three_listed(&env).await;
	let root = env.dir();
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	let mut older = vec![head_name(&env, Head::Root).await];
	for i in 0..3 {
		write(&root, &format!("f{i}.txt"), b"x");
		assert!(run(&mut nas, RunMode::Incremental).await.committed);
		older.push(head_name(&env, Head::Root).await);
	}
	older.pop();
	env.bucket.clear();
	env.drive("laptop")
		.read_head(&env.ring().await, Version(1), None)
		.await
		.unwrap()
		.unwrap();
	let fetched: Vec<String> = env
		.bucket
		.requests()
		.into_iter()
		.filter(|r| r.op == BucketOp::Get)
		.map(|r| r.key)
		.collect();
	for name in older {
		assert!(
			!fetched.iter().any(|k| k.contains(&name.to_string())),
			"{name} fetched: {fetched:?}"
		);
	}
}

/// The same head as the upload case, read through the restore reader: root
/// 4's own author is listed, but it sits on the removed studio's root 3, so
/// a fresh reader refuses it until a repair supersedes it.
#[tokio::test]
async fn a_restore_refuses_a_listed_devices_head_on_a_refused_root() {
	use sd_backup::restore::{DriveReader, RootSelector};

	let mut env = Env::new();
	let (v2, _) = three_listed(&env).await;
	let root = env.dir();
	write(&root, "kept.txt", b"honest root 2");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let r2 = head_name(&env, Head::Root).await;
	let base = head_root(&env).await;
	commit_list(&env, 3, "laptop", &["laptop", "nas"], v2, basis(2, r2)).await;
	let removal = head_name(&env, Head::DeviceList).await;

	let mut studio = base.clone();
	studio.version = Version(3);
	studio.parent_version = Some(Version(2));
	studio.prior_root_hash = Some(r2);
	studio.root = tree_plus(&env, base.root, "kept.txt", &["studio.txt"]).await;
	let r3 = root_by(&env, "studio", studio.clone()).await;
	let mut honest = studio;
	honest.version = Version(4);
	honest.parent_version = Some(Version(3));
	honest.prior_root_hash = Some(r3);
	honest.device_list_version = Version(3);
	honest.device_list_hash = removal;
	root_by(&env, "nas", honest).await;

	let err = fresh_reader(&env, RootSelector::Head).await.unwrap_err();
	assert!(
		matches!(
			err,
			sd_backup::restore::ReadError::Invalid {
				kind: sd_backup::restore::ObjectKind::Root,
				..
			}
		),
		"{err}"
	);

	devices_on(&env, env.store.clone(), "laptop")
		.repair_root()
		.await
		.unwrap()
		.unwrap();
	let reader = fresh_reader(&env, RootSelector::Head).await.unwrap();
	assert_eq!(reader.root().version, Version(5));
	assert_eq!(names_at_head(&env).await, vec!["kept.txt"]);
}

/// The nas lands root 2, the laptop's revoke commits the removal pinned to
/// root 2 and loses its citing root, and the studio, which still holds
/// bucket credentials, replaces the root head with its own root 2 on root 1.
/// The nas's root 2 is then on none of the head's prior links. `saw` is a
/// reader checkpoint that verified the nas's root 2 before the swap. With
/// `same_tree` the studio re-signs the nas's tree unchanged, so both roots 2
/// reach the same directory.
async fn swap_the_removal_basis(
	env: &mut Env,
	same_tree: bool,
) -> (
	ObjectName,
	ObjectName,
	Arc<sd_backup::restore::MemCheckpoint>,
) {
	use sd_backup::restore::{DriveReader, RootSelector};

	three_listed(env).await;
	let root = env.dir();
	write(&root, "kept.txt", b"honest root 2");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let r2 = head_name(env, Head::Root).await;
	let honest = head_root(env).await;
	let saw = Arc::new(sd_backup::restore::MemCheckpoint::default());
	let reader = reader_with(env, RootSelector::Head, saw.clone())
		.await
		.unwrap();
	assert_eq!(reader.root().name, r2);

	env.bucket.inner().fault_matching(
		BucketOp::Put,
		"head/root",
		Fault::Fail(sd_backup::store::bucket::BucketError::Other(
			"connection reset".into(),
		)),
	);
	assert!(devices_on(env, env.store.clone(), "laptop")
		.revoke_device(&device("studio"), None)
		.await
		.is_err());
	env.bucket.inner().clear_faults();
	assert_eq!(head_name(env, Head::Root).await, r2);

	let mut swap = honest.clone();
	if !same_tree {
		swap.root = tree_plus(env, honest.root, "kept.txt", &["studio.txt"]).await;
	}
	let s2 = root_by(env, "studio", swap).await;
	assert_ne!(s2, r2);
	(r2, s2, saw)
}

/// The removed device swapped the root its removal pinned. The repair skips
/// the swapped root and builds on the pinned one by its hash, so the nas's
/// file stays and the studio's is left out. A fresh reader, a reader that
/// verified the pinned root, history at its version and an upload all accept
/// the result.
#[tokio::test]
async fn a_repair_builds_on_the_pinned_root_the_removed_device_swapped_out() {
	use sd_backup::restore::{DriveReader, RootSelector};

	let mut env = Env::new();
	let (r2, s2, saw) = swap_the_removal_basis(&mut env, false).await;
	let root = env.dir();
	write(&root, "later.txt", b"after the swap");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(bad_head(&nas.run(RunMode::Incremental).await.unwrap_err()));
	assert!(fresh_reader(&env, RootSelector::Head).await.is_err());

	let laptop = devices_on(&env, env.store.clone(), "laptop");
	let repair = laptop.repair_root().await.unwrap().expect("superseded");
	assert_eq!((repair.superseded, repair.parent), (s2, r2));
	assert_eq!(
		(repair.version, repair.parent_version),
		(Version(3), Version(2))
	);
	assert!(repair.rebased.is_empty());
	assert_eq!(repair.excluded, vec![(Version(2), device("studio"))]);
	let head = head_root(&env).await;
	assert_eq!(
		(head.prior_root_hash, head.supersedes, head.parent_version),
		(Some(s2), Some(s2), Some(Version(2)))
	);
	assert_eq!(names_at_head(&env).await, vec!["kept.txt"]);

	let reader = reader_with(&env, RootSelector::Head, saw).await.unwrap();
	assert_eq!(reader.root().version, Version(3));
	for (hash, follows) in [(s2, true), (ObjectName::from_bytes([7; 32]), false)] {
		use sd_backup::restore::{ChainCheckpoint, Checkpoint, MemCheckpoint};
		let held = Arc::new(MemCheckpoint::default());
		held.advance(
			&DriveId::from_bytes(SPACE).unwrap(),
			Checkpoint {
				incarnation: Incarnation(1),
				version: Version(2),
				hash,
				device_list_version: Version(2),
			},
		)
		.await
		.unwrap();
		let read = reader_with(&env, RootSelector::Head, held).await;
		assert_eq!(read.is_ok(), follows, "{:?}", read.err());
	}
	let older = fresh_reader(&env, RootSelector::Version(Version(2)))
		.await
		.unwrap();
	assert_eq!(older.root().name, r2);

	let heads = env.bucket.puts_to("head/").len();
	assert_eq!(laptop.repair_root().await.unwrap(), None);
	let out = laptop.revoke_device(&device("studio"), None).await.unwrap();
	assert_eq!(out.repaired_root, None);
	assert_eq!(env.bucket.puts_to("head/").len(), heads);
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	assert_eq!(names_at_head(&env).await, vec!["kept.txt", "later.txt"]);
}

/// The nas, which had not fetched the removal, built root 3 on the
/// studio's swapped root 2. The repair keeps the nas's change, rebased onto
/// the pinned root, and leaves the swapped root's out.
#[tokio::test]
async fn a_repair_over_a_swapped_basis_keeps_a_listed_devices_root_above_it() {
	let mut env = Env::new();
	let (r2, s2, _) = swap_the_removal_basis(&mut env, false).await;
	let swapped = head_root(&env).await;
	let mut above = swapped.clone();
	above.version = Version(3);
	above.parent_version = Some(Version(2));
	above.prior_root_hash = Some(s2);
	above.root = tree_plus(&env, swapped.root, "kept.txt", &["nas.txt"]).await;
	let r3 = root_by(&env, "nas", above).await;

	let out = devices_on(&env, env.store.clone(), "laptop")
		.revoke_device(&device("studio"), None)
		.await
		.unwrap();
	let repair = out.repaired_root.expect("superseded");
	assert_eq!((repair.superseded, repair.parent), (r3, r2));
	assert_eq!(
		(repair.version, repair.parent_version),
		(Version(4), Version(2))
	);
	assert_eq!(repair.rebased, vec![(Version(3), device("nas"))]);
	assert_eq!(repair.excluded, vec![(Version(2), device("studio"))]);
	assert_eq!(names_at_head(&env).await, vec!["kept.txt", "nas.txt"]);
}

/// After the removal pinned root 3, the studio put its own root 2 on root
/// 1 over the head. Rule 8 accepts a root of the removed device at that
/// version, but the head is below the root the removal pinned, so it was
/// rolled back. The revoke rerun and the repair refuse it instead of citing
/// on top, which would drop root 3 from the history.
#[tokio::test]
async fn revoke_and_repair_refuse_a_head_below_the_pinned_root() {
	let mut env = Env::new();
	let (_, r1) = three_listed(&env).await;
	let first = head_root(&env).await;
	let root = env.dir();
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	write(&root, "a.txt", b"root 2");
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	write(&root, "b.txt", b"root 3");
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let r3 = head_name(&env, Head::Root).await;
	assert_eq!(head_root(&env).await.version, Version(3));

	env.bucket.inner().fault_matching(
		BucketOp::Put,
		"head/root",
		Fault::Fail(sd_backup::store::bucket::BucketError::Other(
			"connection reset".into(),
		)),
	);
	let laptop = devices_on(&env, env.store.clone(), "laptop");
	assert!(laptop.revoke_device(&device("studio"), None).await.is_err());
	env.bucket.inner().clear_faults();
	assert_eq!(head_name(&env, Head::Root).await, r3);

	let mut rolled = first.clone();
	rolled.version = Version(2);
	rolled.parent_version = Some(Version(1));
	rolled.prior_root_hash = Some(r1);
	let s2 = root_by(&env, "studio", rolled).await;

	let heads = env.bucket.puts_to("head/").len();
	let below = |r: Result<_, sd_backup::devices::DeviceError>| {
		matches!(
			r,
			Err(sd_backup::devices::DeviceError::HeadBelowRemovalBasis { head: 2, basis: 3 })
		)
	};
	assert!(below(
		laptop
			.revoke_device(&device("studio"), None)
			.await
			.map(|_| ())
	));
	assert!(below(laptop.repair_root().await.map(|_| ())));
	// A new removal would sign the rolled-back head as its basis, so it is
	// refused before the device list is written.
	assert!(below(
		laptop.revoke_device(&device("nas"), None).await.map(|_| ())
	));
	assert_eq!(env.bucket.puts_to("head/").len(), heads);
	assert_eq!(head_name(&env, Head::Root).await, s2);
}

/// Collection keeps the pinned root a retained repair builds on, though it
/// is on none of the repair's prior links, so history at its version still
/// opens after older roots are collected.
#[tokio::test]
async fn collection_keeps_the_pinned_root_a_retained_repair_builds_on() {
	use sd_backup::gc::{collect, GcOptions, RetentionPolicy};
	use sd_backup::restore::{DriveReader, RootSelector};

	let mut env = Env::new();
	let (r2, s2, _) = swap_the_removal_basis(&mut env, true).await;
	let swapped = head_root(&env).await;
	let mut above = swapped.clone();
	above.version = Version(3);
	above.parent_version = Some(Version(2));
	above.prior_root_hash = Some(s2);
	above.root = tree_plus(&env, swapped.root, "kept.txt", &["nas.txt"]).await;
	root_by(&env, "nas", above).await;
	let out = devices_on(&env, env.store.clone(), "laptop")
		.revoke_device(&device("studio"), None)
		.await
		.unwrap();
	assert_eq!(out.repaired_root.expect("superseded").parent, r2);

	env.clock
		.advance(std::time::Duration::from_secs(2 * 86_400));
	let options = GcOptions {
		retain: RetentionPolicy {
			keep_last: 2,
			keep_days: 0,
		},
		seen: Version(4),
		hint: Version(4),
		..GcOptions::default()
	};
	collect(&env.drive("laptop"), &options, env.clock.clone())
		.await
		.unwrap();
	let older = fresh_reader(&env, RootSelector::Version(Version(2)))
		.await
		.unwrap();
	assert_eq!(older.root().name, r2);
	let mut names: Vec<String> = older
		.list("")
		.await
		.unwrap()
		.into_iter()
		.map(|e| e.name)
		.collect();
	names.sort();
	assert_eq!(names, vec!["kept.txt"]);
}

/// A second removal pins the first repair, the device it removes swaps that
/// repair out, and a second repair builds on it. Collection follows the
/// pinned parents through both repairs, so history at the first pinned root
/// still opens.
#[tokio::test]
async fn collection_follows_pinned_parents_through_successive_repairs() {
	use sd_backup::gc::{collect, GcOptions, RetentionPolicy};
	use sd_backup::restore::{DriveReader, RootSelector};

	let mut env = Env::new();
	let (r2, s2, _) = swap_the_removal_basis(&mut env, true).await;
	let swapped = head_root(&env).await;
	let mut above = swapped.clone();
	above.version = Version(3);
	above.parent_version = Some(Version(2));
	above.prior_root_hash = Some(s2);
	above.root = tree_plus(&env, swapped.root, "kept.txt", &["nas.txt"]).await;
	let r3 = root_by(&env, "nas", above).await;
	let laptop = devices_on(&env, env.store.clone(), "laptop");
	let first = laptop
		.revoke_device(&device("studio"), None)
		.await
		.unwrap()
		.repaired_root
		.expect("superseded");
	assert_eq!((first.version, first.parent), (Version(4), r2));
	let repaired = head_root(&env).await;

	env.bucket.inner().fault_matching(
		BucketOp::Put,
		"head/root",
		Fault::Fail(sd_backup::store::bucket::BucketError::Other(
			"connection reset".into(),
		)),
	);
	assert!(laptop.revoke_device(&device("nas"), None).await.is_err());
	env.bucket.inner().clear_faults();
	let mut swap = repaired.clone();
	swap.version = Version(4);
	swap.parent_version = Some(Version(3));
	swap.prior_root_hash = Some(r3);
	swap.supersedes = None;
	root_by(&env, "nas", swap).await;
	let second = laptop
		.revoke_device(&device("nas"), None)
		.await
		.unwrap()
		.repaired_root
		.expect("superseded");
	assert_eq!((second.version, second.parent), (Version(5), first.name));

	env.clock
		.advance(std::time::Duration::from_secs(2 * 86_400));
	let options = GcOptions {
		retain: RetentionPolicy {
			keep_last: 3,
			keep_days: 0,
		},
		seen: Version(5),
		hint: Version(5),
		..GcOptions::default()
	};
	collect(&env.drive("laptop"), &options, env.clock.clone())
		.await
		.unwrap();
	let older = fresh_reader(&env, RootSelector::Version(Version(2)))
		.await
		.unwrap();
	assert_eq!(older.root().name, r2);
	let names: Vec<String> = older
		.list("")
		.await
		.unwrap()
		.into_iter()
		.map(|e| e.name)
		.collect();
	assert_eq!(names, vec!["kept.txt"]);
}

fn fast_leases() -> sd_backup::lease::LeaseTiming {
	sd_backup::lease::LeaseTiming::default()
		.with_wait(Duration::from_millis(300), Duration::from_millis(50))
}

fn leased_devices(env: &Env, who: &str) -> Devices {
	devices_on(env, env.store.clone(), who).with_lease_timing(
		fast_leases(),
		Arc::new(sd_backup::store::memory::SystemClock),
	)
}

/// Checks the requests since the last clear: a write lease taken before
/// the root head is read, and released only after the root head commits.
fn assert_lease_wraps_root_commit(env: &Env) {
	let requests = env.bucket.requests();
	let take = requests
		.iter()
		.position(|r| r.op == BucketOp::Put && r.key.contains("/leases/write-"))
		.expect("a write lease is taken");
	let lease = requests[take].key.clone();
	let read = requests
		.iter()
		.position(|r| r.op == BucketOp::Get && r.key.ends_with("head/root"))
		.expect("the root head is read");
	let commit = requests
		.iter()
		.rposition(|r| r.op == BucketOp::Put && r.key.ends_with("head/root"))
		.expect("the root head is committed");
	let release = requests
		.iter()
		.rposition(|r| r.op == BucketOp::Delete && r.key == lease)
		.expect("the lease is released");
	assert!(
		take < read,
		"the lease comes before the first read of the head"
	);
	assert!(commit < release, "the lease is held until the root commits");
}

/// The studio, removed at root 2, lands root 3. The nas, still listed,
/// lands root 4 on it, which adds `copy.txt` reusing the manifest of
/// `kept.txt`. Returns roots 2 and 4 and that manifest.
async fn refused_head_with_reuse(env: &mut Env) -> (ObjectName, ObjectName, ObjectName) {
	let (v2, _) = three_listed(env).await;
	let root = env.dir();
	write(&root, "kept.txt", b"honest root 2");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let r2 = head_name(env, Head::Root).await;
	let base = head_root(env).await;
	commit_list(env, 3, "laptop", &["laptop", "nas"], v2, basis(2, r2)).await;

	let mut studio = base.clone();
	studio.version = Version(3);
	studio.parent_version = Some(Version(2));
	studio.prior_root_hash = Some(r2);
	let r3 = root_by(env, "studio", studio.clone()).await;
	let mut honest = studio;
	honest.version = Version(4);
	honest.parent_version = Some(Version(3));
	honest.prior_root_hash = Some(r3);
	honest.root = tree_plus(env, base.root, "kept.txt", &["copy.txt"]).await;
	let r4 = root_by(env, "nas", honest).await;

	use sd_backup::upload::tree::{Nodes, Tree};
	let ring = env.ring().await;
	let nodes = Nodes {
		store: env.store.as_ref(),
		keyring: &ring,
		drive: DriveId::from_bytes(SPACE).unwrap(),
	};
	let Some(DirEntry::File { file_manifest, .. }) =
		Tree::new(base.root).get(&nodes, "kept.txt").await.unwrap()
	else {
		panic!("kept.txt is a file");
	};
	(r2, r4, file_manifest)
}

#[tokio::test]
async fn a_repair_root_holds_a_write_lease_around_its_commit() {
	let mut env = Env::new();
	let (r2, r4, _) = refused_head_with_reuse(&mut env).await;
	env.bucket.clear();
	let repair = leased_devices(&env, "laptop")
		.repair_root()
		.await
		.unwrap()
		.unwrap();
	assert_eq!((repair.superseded, repair.parent), (r4, r2));
	assert_eq!(repair.rebased, vec![(Version(4), device("nas"))]);
	assert_lease_wraps_root_commit(&env);
	assert_eq!(names_at_head(&env).await, vec!["copy.txt", "kept.txt"]);
}

#[tokio::test]
async fn a_repair_root_waits_for_a_running_collector() {
	let mut env = Env::new();
	let (_, r4, _) = refused_head_with_reuse(&mut env).await;
	env.store.put_lease("gc-running").await.unwrap();
	let err = leased_devices(&env, "laptop")
		.repair_root()
		.await
		.unwrap_err();
	assert!(
		matches!(
			err,
			sd_backup::devices::DeviceError::Backup(BackupError::CollectorRunning)
		),
		"{err}"
	);
	assert_eq!(head_name(&env, Head::Root).await, r4);

	env.store.delete_lease("gc-running").await.unwrap();
	let repair = leased_devices(&env, "laptop")
		.repair_root()
		.await
		.unwrap()
		.unwrap();
	assert_eq!(repair.superseded, r4);
}

/// A collector removed the manifest the repair would reuse before the
/// repair fenced. The repair commits nothing rather than a root that
/// reaches a missing object.
#[tokio::test]
async fn a_repair_root_refuses_to_reuse_a_collected_object() {
	let mut env = Env::new();
	let (_, r4, manifest) = refused_head_with_reuse(&mut env).await;
	env.store.delete_object(&manifest).await.unwrap();
	let err = leased_devices(&env, "laptop")
		.repair_root()
		.await
		.unwrap_err();
	assert!(
		matches!(
			err,
			sd_backup::devices::DeviceError::ReusedObjectsMissing(1)
		),
		"{err}"
	);
	assert_eq!(head_name(&env, Head::Root).await, r4);
}

/// The removal commits without a lease, since a device list version
/// reuses nothing a collector deletes. The root citing it waits for the
/// collector, and a second revoke finishes the citation under a lease.
#[tokio::test]
async fn a_root_citing_a_removal_holds_a_write_lease() {
	let mut env = Env::new();
	let _ = three_listed(&env).await;
	let root = env.dir();
	write(&root, "kept.txt", b"in root 2");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let before = head_name(&env, Head::Root).await;

	env.store.put_lease("gc-running").await.unwrap();
	let err = leased_devices(&env, "laptop")
		.revoke_device(&device("studio"), None)
		.await
		.unwrap_err();
	assert!(
		matches!(
			err,
			sd_backup::devices::DeviceError::Backup(BackupError::CollectorRunning)
		),
		"{err}"
	);
	assert_eq!(head_name(&env, Head::Root).await, before);
	let removal = head_name(&env, Head::DeviceList).await;

	env.store.delete_lease("gc-running").await.unwrap();
	env.bucket.clear();
	let out = leased_devices(&env, "laptop")
		.revoke_device(&device("studio"), None)
		.await
		.unwrap();
	assert_eq!(out.name, removal);
	assert_eq!(head_root(&env).await.device_list_hash, removal);
	assert_lease_wraps_root_commit(&env);
}

/// Uploads `bytes` as a file nothing references yet, and returns its entry
/// and manifest.
async fn loose_file(env: &Env, name: &str, bytes: &[u8]) -> (DirEntry, ObjectName) {
	let ring = env.ring().await;
	sd_backup::upload::pipeline::upload_bytes(
		env.store.as_ref(),
		&ring,
		ring.current().unwrap().0,
		DriveId::from_bytes(SPACE).unwrap(),
		&device("nas"),
		name,
		bytes,
		&mut Default::default(),
	)
	.await
	.unwrap()
}

async fn tree_with(env: &Env, base: ObjectName, path: &str, entry: DirEntry) -> ObjectName {
	use sd_backup::upload::tree::{Nodes, Tree};
	let ring = env.ring().await;
	let nodes = Nodes {
		store: env.store.as_ref(),
		keyring: &ring,
		drive: DriveId::from_bytes(SPACE).unwrap(),
	};
	let mut tree = Tree::new(base);
	tree.set(&nodes, path, entry).await.unwrap();
	tree.write(&nodes, ring.current().unwrap().0)
		.await
		.unwrap()
		.0
}

/// Two skipped roots of the nas set `report.txt`, first to a manifest
/// that a collector later removed, then to one still stored. The repair
/// keeps only the second, so the removed one does not stop it.
#[tokio::test]
async fn a_repair_root_ignores_a_replayed_manifest_a_later_root_replaced() {
	let mut env = Env::new();
	let (v2, _) = three_listed(&env).await;
	let root = env.dir();
	write(&root, "kept.txt", b"honest root 2");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let r2 = head_name(&env, Head::Root).await;
	let base = head_root(&env).await;
	commit_list(&env, 3, "laptop", &["laptop", "nas"], v2, basis(2, r2)).await;

	let mut studio = base.clone();
	studio.version = Version(3);
	studio.parent_version = Some(Version(2));
	studio.prior_root_hash = Some(r2);
	let r3 = root_by(&env, "studio", studio.clone()).await;

	let (first, first_manifest) = loose_file(&env, "report.txt", b"first draft").await;
	let (second, _) = loose_file(&env, "report.txt", b"second draft").await;
	let mut four = studio.clone();
	four.version = Version(4);
	four.parent_version = Some(Version(3));
	four.prior_root_hash = Some(r3);
	four.root = tree_with(&env, base.root, "report.txt", first).await;
	let r4 = root_by(&env, "nas", four.clone()).await;
	let mut five = four.clone();
	five.version = Version(5);
	five.parent_version = Some(Version(4));
	five.prior_root_hash = Some(r4);
	five.root = tree_with(&env, four.root, "report.txt", second).await;
	let r5 = root_by(&env, "nas", five).await;

	env.store.delete_object(&first_manifest).await.unwrap();
	let repair = leased_devices(&env, "laptop")
		.repair_root()
		.await
		.unwrap()
		.unwrap();
	assert_eq!((repair.superseded, repair.parent), (r5, r2));
	let restored = read_back(env.store.as_ref(), &env.ring().await, 1).await;
	assert_eq!(restored.files["report.txt"], b"second draft");
	assert_eq!(restored.files["kept.txt"], b"honest root 2");
}

/// A lease that lapses while the named copy uploads stops the head write:
/// the copy is stored, the head does not move.
#[tokio::test]
async fn a_leased_root_commit_checks_the_lease_after_the_named_copy() {
	let mut env = Env::new();
	let _ = three_listed(&env).await;
	let root = env.dir();
	write(&root, "kept.txt", b"in root 2");
	let mut nas = env.uploader("nas", Arc::new(FsSource::new(&root))).await;
	assert!(run(&mut nas, RunMode::Incremental).await.committed);
	let before = env.store.read_head(Head::Root).await.unwrap().unwrap();
	let record = head_root(&env).await;

	let clock: Arc<dyn sd_backup::store::memory::Clock> = env.clock.clone();
	let lease = sd_backup::lease::Lease::write_fenced(
		env.store.clone(),
		sd_backup::lease::LeaseTiming::default(),
		clock,
	)
	.await
	.unwrap()
	.unwrap();
	env.clock.advance(sd_backup::lease::LEASE_TTL);

	let mut next = record.clone();
	next.version = Version(record.version.0 + 1);
	next.parent_version = Some(record.version);
	next.prior_root_hash = Some(name_of(&before.bytes));
	next.created_at = sd_backup::drive::now();
	next.author_device_id = device("nas");
	next.signature = None;
	let copies = env.bucket.puts_to("/objects/").len();
	let err = sd_backup::commit::commit_root_leased(
		env.store.as_ref(),
		&env.ring().await,
		&MemKeyProvider::test_device_keys("nas").signing,
		next,
		Some(before.tag.clone()),
		CommitContext::default(),
		&mut OsEntropy,
		Some(&lease),
	)
	.await
	.unwrap_err();
	assert!(matches!(err, BackupError::LeaseLapsed), "{err}");
	assert_eq!(
		env.store
			.read_head(Head::Root)
			.await
			.unwrap()
			.unwrap()
			.bytes,
		before.bytes
	);
	assert_eq!(
		env.bucket.puts_to("/objects/").len(),
		copies + 1,
		"the named copy is stored before the lease check"
	);
	lease.release().await;
}
