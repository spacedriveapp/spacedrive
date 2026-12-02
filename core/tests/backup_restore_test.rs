//! Restores from a backup drive into an existing space go through the write
//! path: they are attributed, logged as restores and undoable. A space with
//! versioning off restores from its backup, and a version whose content
//! local retention pruned is read from the backup instead.
//!
//! The drives here are written by the test fixture with public test keys.

#![cfg(unix)]

mod helpers;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use helpers::*;
use sd_backup::format::b64;
use sd_backup::restore::{open_reader, DriveContext, MemCheckpoint, ReaderDeps, RootSelector};
use sd_backup::store::{bucket::BucketStore, memory::MemBucket};
use sd_backup::testing::chain::{LinearChain, StaticKeys};
use sd_backup::testing::fixture::{DriveFixture, TestDevice, WrittenFile};
use sd_backup::testing::unique_prefix;
use sd_core::{
	context::CoreContext,
	domain::{Space, SpaceKind},
	infra::{action::LibraryAction, api::SessionContext, query::LibraryQuery},
	library::Library,
	ops::{
		actors::ActorKind,
		files::undo::UndoJob,
		spaces::{
			restore::backup::{install, BackupReaders, OpenedBackup},
			versioning, BackupRestoreRef, ChangeOrder, SpaceChangesInput, SpaceChangesQuery,
			SpaceCreateAction, SpaceCreateInput, SpaceHistoryInput, SpaceHistoryQuery,
			SpaceRestoreAction, SpaceRestoreInput, SpaceRestoreOutput, SpaceUpdateAction,
			SpaceUpdateInput,
		},
	},
};
use uuid::Uuid;

/// Backup drives by space, for every test in this binary.
#[derive(Default)]
struct Drives(Mutex<HashMap<Uuid, (ReaderDeps, DriveContext)>>);

#[async_trait]
impl BackupReaders for Drives {
	async fn open(
		&self,
		_context: &Arc<CoreContext>,
		_library: &Arc<Library>,
		space: Uuid,
		_drive: Option<Uuid>,
		at: RootSelector,
	) -> Result<Option<OpenedBackup>, String> {
		let Some((deps, cx)) = self.0.lock().unwrap().get(&space).cloned() else {
			return Ok(None);
		};
		let reader = open_reader(&deps, &cx, at)
			.await
			.map_err(|e| e.to_string())?;
		Ok(Some(OpenedBackup {
			deps,
			reader,
			lease: None,
		}))
	}
}

fn drives() -> &'static Arc<Drives> {
	static DRIVES: OnceLock<Arc<Drives>> = OnceLock::new();
	DRIVES.get_or_init(|| {
		let drives = Arc::new(Drives::default());
		install(drives.clone());
		drives
	})
}

struct Backup {
	fixture: DriveFixture,
	alice: TestDevice,
}

impl Backup {
	async fn new(label: &str) -> Self {
		let alice = TestDevice::new("alice");
		let store = Arc::new(BucketStore::new(MemBucket::new(), &unique_prefix(label)));
		let fixture = DriveFixture::create(store, label, &[&alice]).await;
		Self { fixture, alice }
	}

	/// Serves this drive as `space`'s backup.
	fn attach(&self, space: &Space) {
		let store = self.fixture.store.clone();
		let deps = ReaderDeps {
			store: store.clone(),
			keys: Arc::new(StaticKeys(self.fixture.keyring())),
			membership: Arc::new(LinearChain {
				store,
				keys: Arc::new(StaticKeys(self.fixture.keyring())),
			}),
			checkpoint: Arc::new(MemCheckpoint::default()),
			hash_index: None,
		};
		let cx = DriveContext {
			drive: self.fixture.drive,
			incarnation: self.fixture.incarnation,
		};
		drives().0.lock().unwrap().insert(space.id, (deps, cx));
	}
}

fn session(harness: &IndexingHarness) -> SessionContext {
	let device_id = sd_core::device::get_current_device_id();
	let device_name = sd_core::device::get_current_device_slug();
	let mut session = SessionContext::device_session(device_id, device_name);
	session.current_library_id = Some(harness.library.id());
	session
}

async fn space(harness: &IndexingHarness, path: &Path) -> anyhow::Result<Space> {
	Ok(SpaceCreateAction::from_input(SpaceCreateInput {
		name: None,
		kind: SpaceKind::Folder,
		path: Some(path.to_path_buf()),
		content_indexing: None,
		protected: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?
	.space)
}

async fn restore(
	harness: &IndexingHarness,
	space: &Space,
	version: Option<i64>,
	backup: Option<BackupRestoreRef>,
	path: Option<&str>,
) -> anyhow::Result<SpaceRestoreOutput> {
	Ok(SpaceRestoreAction::from_input(SpaceRestoreInput {
		id: space.id,
		version,
		snapshot: None,
		backup,
		path: path.map(str::to_string),
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?)
}

async fn undo(harness: &IndexingHarness, id: Uuid) {
	let handle = harness
		.library
		.jobs()
		.dispatch(UndoJob::new(id, None))
		.await
		.expect("dispatched");
	tokio::time::timeout(Duration::from_secs(30), handle.wait())
		.await
		.expect("in time")
		.expect("completed");
}

fn file_version(file: &WrittenFile) -> String {
	b64::encode(&file.file_version_id.0)
}

#[tokio::test]
async fn a_backed_up_version_restores_through_the_write_path() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("backup_restore_version")
		.disable_watcher()
		.build()
		.await?;
	let home = harness.create_test_dir("home").await?;
	home.write_file("project/notes.md", "draft 5").await?;
	let tracked = home.track().await?;
	let project = space(&harness, &tracked.root.join("project")).await?;
	assert!(
		!project.versioning,
		"restores from a backup need no local versions"
	);

	let mut backup = Backup::new("restore-version").await;
	let mut versions = Vec::new();
	for i in 1..=5 {
		versions.push(backup.fixture.write("notes.md", format!("draft {i}")).await);
		backup.fixture.commit_root(&backup.alice).await;
	}
	backup.attach(&project);

	let restored = restore(
		&harness,
		&project,
		None,
		Some(BackupRestoreRef {
			file_version: Some(file_version(&versions[1])),
			..Default::default()
		}),
		Some("notes.md"),
	)
	.await?;
	assert!(restored.failed.is_empty(), "{:?}", restored.failed);
	assert_eq!(restored.restored.len(), 1);
	let notes = tracked.root.join("project/notes.md");
	assert_eq!(tokio::fs::read_to_string(&notes).await?, "draft 2");

	let feed = SpaceChangesQuery::from_input(SpaceChangesInput {
		id: project.id,
		order: Some(ChangeOrder::Newest),
		since: None,
		before: None,
		path: Some("notes.md".into()),
		limit: Some(1),
	})
	.expect("input")
	.execute(harness.core.context.clone(), session(&harness))
	.await?;
	let change = &feed.changes[0];
	assert_eq!(change.origin, "restore");
	assert_eq!(change.actor.kind, ActorKind::Person);
	assert_eq!(
		change.after_hash.as_deref(),
		Some(blake3::hash(b"draft 2").to_hex().as_str())
	);

	undo(&harness, restored.restored[0].undo.expect("undoable")).await;
	assert_eq!(tokio::fs::read_to_string(&notes).await?, "draft 5");

	// The same content already in place is left alone.
	let again = restore(
		&harness,
		&project,
		None,
		Some(BackupRestoreRef {
			file_version: Some(file_version(&versions[4])),
			..Default::default()
		}),
		Some("notes.md"),
	)
	.await?;
	assert_eq!(again.unchanged, 1);
	Ok(())
}

#[tokio::test]
async fn an_older_backup_root_restores_a_folder() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("backup_restore_root")
		.disable_watcher()
		.build()
		.await?;
	let home = harness.create_test_dir("home").await?;
	home.write_file("project/README.md", "now").await?;
	let tracked = home.track().await?;
	let project = space(&harness, &tracked.root.join("project")).await?;

	let mut backup = Backup::new("restore-root").await;
	backup.fixture.write("README.md", "then").await;
	backup.fixture.write("docs/a.md", "a").await;
	backup.fixture.write("docs/b.md", "b").await;
	backup
		.fixture
		.write(".sd-worktrees/x/file", "snapshot")
		.await;
	backup.fixture.commit_root(&backup.alice).await;
	backup.fixture.remove("docs/b.md");
	backup.fixture.write("README.md", "later").await;
	backup.fixture.commit_root(&backup.alice).await;
	backup.attach(&project);

	let restored = restore(
		&harness,
		&project,
		None,
		Some(BackupRestoreRef {
			root_version: Some(1),
			..Default::default()
		}),
		None,
	)
	.await?;
	assert!(restored.failed.is_empty(), "{:?}", restored.failed);
	let root = tracked.root.join("project");
	assert_eq!(
		tokio::fs::read_to_string(root.join("README.md")).await?,
		"then"
	);
	assert_eq!(
		tokio::fs::read_to_string(root.join("docs/b.md")).await?,
		"b"
	);
	assert!(!root.join(".sd-worktrees").exists());

	let pruned = restore(
		&harness,
		&project,
		None,
		Some(BackupRestoreRef {
			root_version: Some(9),
			..Default::default()
		}),
		None,
	)
	.await;
	assert!(pruned.is_err());
	Ok(())
}

#[tokio::test]
async fn a_pruned_local_version_falls_back_to_the_backup() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("backup_restore_fallback")
		.disable_watcher()
		.build()
		.await?;
	let home = harness.create_test_dir("home").await?;
	home.write_file("project/notes.md", "kept in the backup")
		.await?;
	let tracked = home.track().await?;
	let project = space(&harness, &tracked.root.join("project")).await?;
	let project = SpaceUpdateAction::from_input(SpaceUpdateInput {
		id: project.id,
		name: None,
		content_indexing: None,
		protected: None,
		versioning: Some(true),
		retention_days: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?
	.space;

	// The baseline captures the file; wait for it.
	let mut id = None;
	for _ in 0..100 {
		let seen = SpaceHistoryQuery::from_input(SpaceHistoryInput {
			id: project.id,
			path: Some("notes.md".into()),
			before: None,
			limit: None,
		})
		.expect("input")
		.execute(harness.core.context.clone(), session(&harness))
		.await?;
		if let Some(v) = seen.versions.first() {
			id = Some(v.id);
			break;
		}
		tokio::time::sleep(Duration::from_millis(100)).await;
	}
	let id = id.expect("a baseline version");

	// Only an older backup root still holds the baseline content.
	let mut backup = Backup::new("restore-fallback").await;
	backup.fixture.write("notes.md", "kept in the backup").await;
	backup.fixture.commit_root(&backup.alice).await;
	backup.fixture.write("notes.md", "a later edit").await;
	backup.fixture.commit_root(&backup.alice).await;
	backup.attach(&project);

	// Lose the local bytes, as if retention had collected them.
	let blobs = versioning::space_dir(&harness.core.context, project.source_id, project.id)
		.expect("store dir")
		.join(sd_store::BLOBS_DIR);
	tokio::fs::remove_dir_all(&blobs).await?;
	tokio::fs::write(tracked.root.join("project/notes.md"), "edited").await?;

	let restored = restore(&harness, &project, Some(id), None, None).await?;
	assert!(restored.failed.is_empty(), "{:?}", restored.failed);
	assert_eq!(
		tokio::fs::read_to_string(tracked.root.join("project/notes.md")).await?,
		"kept in the backup"
	);
	Ok(())
}
