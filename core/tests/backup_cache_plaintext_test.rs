//! A backup drive mounted through the byte plane leaves no plaintext on
//! disk: its provider is cached in memory only. The control read through
//! the ordinary persistent cache does write blocks, which proves this test
//! can see them.

use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use sd_backup::restore::{
	open_reader, DriveContext, DriveReader, MemCheckpoint, ReaderDeps, RootSelector,
};
use sd_backup::store::{bucket::BucketStore, memory::MemBucket};
use sd_backup::testing::chain::{LinearChain, StaticKeys};
use sd_backup::testing::fixture::{Content, DriveFixture, FileSpec, TestDevice};
use sd_backup::testing::unique_prefix;
use sd_backup_format::chunk::Chunking;
use sd_core::infra::source_dirs::SourceDirs;
use sd_core::service::mounts::backup::{cached, BackupProvider};
use sd_core::service::mounts::cache::{BlockCache, CachedProvider};
use sd_core::service::mounts::provider::{
	ByteError, ByteProvider, ByteStat, ByteTarget, ProviderClass,
};
use uuid::Uuid;

const MIB: u64 = 1024 * 1024;
const PROBE: &[u8; 32] = b"sd-plaintext-probe-7f3a91c2e8d4b";

/// One mebibyte of filler with the probe at its start.
fn block() -> Bytes {
	let mut out = vec![0u8; MIB as usize];
	for (i, byte) in out.iter_mut().enumerate() {
		*byte = (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[1];
	}
	out[..PROBE.len()].copy_from_slice(PROBE);
	Bytes::from(out)
}

/// Every file under `dir` that holds the probe.
fn files_with_probe(dir: &Path) -> Vec<std::path::PathBuf> {
	let mut found = Vec::new();
	let mut stack = vec![dir.to_path_buf()];
	while let Some(at) = stack.pop() {
		let Ok(entries) = std::fs::read_dir(&at) else {
			continue;
		};
		for entry in entries.flatten() {
			let path = entry.path();
			if path.is_dir() {
				stack.push(path);
			} else if let Ok(bytes) = std::fs::read(&path) {
				if bytes.windows(PROBE.len()).any(|w| w == PROBE) {
					found.push(path);
				}
			}
		}
	}
	found
}

/// Streams a whole file through `provider` the way a mount reads it.
async fn stream(provider: &dyn ByteProvider, target: &ByteTarget) -> u64 {
	let size = provider.stat(target).await.unwrap().size;
	let mut offset = 0;
	while offset < size {
		let end = (offset + provider.max_read()).min(size);
		let bytes = provider.read_range(target, offset..end).await.unwrap();
		assert!(!bytes.is_empty());
		offset += bytes.len() as u64;
	}
	offset
}

/// An ordinary remote source, for the control read.
struct PlainCloud(Bytes);

#[async_trait]
impl ByteProvider for PlainCloud {
	async fn stat(&self, _target: &ByteTarget) -> Result<ByteStat, ByteError> {
		Ok(ByteStat {
			size: self.0.len() as u64,
			modified: None,
			version: Some(1),
		})
	}

	async fn read_range(
		&self,
		_target: &ByteTarget,
		range: Range<u64>,
	) -> Result<Bytes, ByteError> {
		let end = (range.end as usize).min(self.0.len());
		Ok(self.0.slice(range.start as usize..end))
	}

	fn class(&self) -> ProviderClass {
		ProviderClass::Cloud
	}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_streamed_backup_read_writes_no_plaintext_to_disk() {
	let alice = TestDevice::new("alice");
	let store = Arc::new(BucketStore::new(
		MemBucket::new(),
		&unique_prefix("plaintext"),
	));
	let mut fixture = DriveFixture::create(store.clone(), "plaintext", &[&alice]).await;
	let spec = FileSpec {
		content: Content::Repeat {
			block: block(),
			count: 100,
		},
		mode: 0o644,
		modified_at: None,
		chunking: Some(Chunking::Fixed { size: MIB as u32 }),
		lie_hash: None,
	};
	fixture.write_spec("Footage/A001.mov", spec).await;
	fixture.commit_root(&alice).await;
	let deps = ReaderDeps {
		store: store.clone(),
		keys: Arc::new(StaticKeys(fixture.keyring())),
		membership: Arc::new(LinearChain {
			store: store.clone(),
			keys: Arc::new(StaticKeys(fixture.keyring())),
		}),
		checkpoint: Arc::new(MemCheckpoint::default()),
		hash_index: None,
	};
	let cx = DriveContext {
		drive: fixture.drive,
		incarnation: fixture.incarnation,
	};
	let reader: Arc<dyn DriveReader> = open_reader(&deps, &cx, RootSelector::Head).await.unwrap();

	let data = tempfile::tempdir().unwrap();
	let dirs = SourceDirs::new(data.path().join("sources")).unwrap();
	let cache = Arc::new(BlockCache::new(dirs.clone(), 4096 * MIB));
	let drive_source = Uuid::new_v4();
	std::fs::create_dir_all(dirs.blocks_dir(drive_source)).unwrap();
	let target = ByteTarget {
		source_id: drive_source,
		path: "Footage/A001.mov".into(),
	};

	let provider = cached(BackupProvider::new(reader.clone()), Some(cache.clone()));
	assert_eq!(stream(provider.as_ref(), &target).await, 100 * MIB);
	// A second pass is served from memory.
	assert_eq!(stream(provider.as_ref(), &target).await, 100 * MIB);
	drop(provider);
	assert!(
		files_with_probe(data.path()).is_empty(),
		"plaintext reached the disk"
	);
	assert_eq!(cache.snapshot().l2_blocks, 0);

	// Control: an ordinary cloud source through the same cache writes L2.
	let plain: Vec<u8> = (0..4).flat_map(|_| block().to_vec()).collect();
	let control_source = Uuid::new_v4();
	std::fs::create_dir_all(dirs.blocks_dir(control_source)).unwrap();
	let control = CachedProvider::new(Arc::new(PlainCloud(Bytes::from(plain))), cache.clone());
	let control_target = ByteTarget {
		source_id: control_source,
		path: "plain.bin".into(),
	};
	stream(&control, &control_target).await;
	assert!(
		!files_with_probe(data.path()).is_empty(),
		"the control read should have written blocks"
	);
}
