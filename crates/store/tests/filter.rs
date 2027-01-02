//! Filtered copies hold nothing of the folders left out, and everything else.

use std::path::{Path, PathBuf};

use sd_store::{
	file::{FileKind, FileWrite, Ledger, Observation},
	filesystem_schema,
	filter::{filter_copy, LeftOut},
	record::ContentIdentity,
	ContentSidecarRow, GrantRow, OverlayEvidence, ProvenanceRow, SourceDb, SourceManager, SpaceRow,
	Stamp, TagAssertion,
};
use uuid::Uuid;

/// Leaves out `own` but for what is in `own/spaces/one`, and files that end
/// in `.private`.
struct Own;

impl LeftOut for Own {
	fn path(&self, path: &str) -> bool {
		let beneath = |folder: &str| {
			path.strip_prefix(folder)
				.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
		};
		path.ends_with(".private") || beneath("own") && !beneath("own/spaces/one")
	}

	fn elsewhere(&self, path: &Path) -> bool {
		path.starts_with("/home/own")
	}

	fn link(&self, folder: &str, target: &str) -> bool {
		folder == "docs" && target == "../own/key"
	}

	fn names_like(&self) -> &str {
		"%.private%"
	}
}

struct Nothing;

impl LeftOut for Nothing {
	fn path(&self, _: &str) -> bool {
		false
	}

	fn elsewhere(&self, _: &Path) -> bool {
		false
	}

	fn link(&self, _: &str, _: &str) -> bool {
		false
	}

	fn names_like(&self) -> &str {
		"%.private%"
	}
}

fn stamp() -> Stamp {
	Stamp {
		hlc: "0001".into(),
		device_uuid: Uuid::from_u128(9),
	}
}

async fn store(dir: &Path) -> SourceDb {
	let db = SourceManager::new(dir.join("sources"))
		.ensure("drive", &filesystem_schema())
		.await
		.unwrap();
	db.begin_sync().await.unwrap();
	let mut ledger = Ledger::load(db.pool()).await.unwrap();
	let mut writes = Vec::new();
	use FileKind::{Directory, File, Symlink};
	for (path, kind, target) in [
		("docs", Directory, None),
		("docs/a.txt", File, None),
		("docs/link", Symlink, Some("../own/key")),
		("docs/open-link", Symlink, Some("a.txt")),
		("docs/seen.private", File, None),
		("own", Directory, None),
		("own/key", File, None),
		("own/logs", Directory, None),
		("own/logs/old.log", File, None),
		("own/spaces", Directory, None),
		("own/spaces/loose.txt", File, None),
		("own/spaces/one", Directory, None),
		("own/spaces/one/note.md", File, None),
		("owner.txt", File, None),
	] {
		let name = path.rsplit('/').next().unwrap().to_string();
		let observation = Observation {
			external_id: path.to_string(),
			kind,
			is_hidden: false,
			extension: None,
			name,
			size: 1,
			mtime: 1,
			created: None,
			accessed: None,
			inode: None,
			mode: None,
			uid: None,
			gid: None,
			link_target: target.map(str::to_string),
			identity: None,
		};
		let resolution = ledger.resolve(&observation);
		let parent_uuid = path
			.rsplit_once('/')
			.and_then(|(parent, _)| ledger.uuid_of(parent));
		writes.push(FileWrite {
			resolution,
			parent_uuid,
			observation,
		});
	}
	db.apply_files(&writes, &[], &[], None).await.unwrap();
	db
}

async fn uuid_of(db: &SourceDb, path: &str) -> Uuid {
	db.resolve_path(path).await.unwrap().expect(path)
}

/// A copy the way an export makes one.
async fn copy(db: &SourceDb, to: PathBuf) -> PathBuf {
	sqlx::query("VACUUM INTO ?")
		.bind(to.to_str().unwrap())
		.execute(db.pool())
		.await
		.unwrap();
	to
}

fn holds(file: &Path, text: &str) -> bool {
	let bytes = std::fs::read(file).unwrap();
	bytes.windows(text.len()).any(|at| at == text.as_bytes())
}

fn space(id: u128, name: &str, root: &str) -> SpaceRow {
	SpaceRow {
		uuid: Uuid::from_u128(id),
		name: name.into(),
		kind: "folder".into(),
		root: root.into(),
		content_indexing: true,
		versioning: false,
		protected: "[]".into(),
		authority_epoch: 0,
		retention_days: 30,
		origin: "user".into(),
		visibility: "visible".into(),
		created_at: "2026-11-27T00:00:00Z".into(),
		deleted: false,
		updated_hlc: "0001".into(),
		origin_device: Uuid::from_u128(9),
	}
}

#[tokio::test]
async fn a_copy_holds_nothing_of_what_is_left_out() {
	let dir = tempfile::tempdir().unwrap();
	let db = store(dir.path()).await;

	// The same bytes in a file that stays and one that does not, and bytes
	// only the latter has.
	for (path, hash) in [
		("docs/a.txt", "shared-hash"),
		("own/key", "shared-hash"),
		("own/logs/old.log", "private-hash"),
	] {
		let identity = ContentIdentity {
			sampled_hash: Some(hash.into()),
			size: Some(1),
			..Default::default()
		};
		db.set_content_identity(uuid_of(&db, path).await, &identity)
			.await
			.unwrap();
	}
	let contents: Vec<(Uuid, String)> = sqlx::query_as("SELECT uuid, sampled_hash FROM content")
		.fetch_all(db.pool())
		.await
		.unwrap();
	assert_eq!(contents.len(), 2);
	for (content_uuid, hash) in &contents {
		db.put_content_sidecar(&ContentSidecarRow {
			content_uuid: *content_uuid,
			producer: "test".into(),
			kind: "thumb".into(),
			variant: format!("made of {hash}"),
			format: "webp".into(),
			producer_version: None,
			size: 1,
			checksum: None,
			created_at: 1,
		})
		.await
		.unwrap();
	}

	// Assertions, one of them about a record that is gone.
	for (uuid, path) in [
		(uuid_of(&db, "docs/a.txt").await, "docs/a.txt"),
		(uuid_of(&db, "own/key").await, "own/key"),
		(Uuid::from_u128(77), "own/removed-before"),
	] {
		let evidence = OverlayEvidence {
			type_: "file".into(),
			external_id: path.into(),
			content_uuid: None,
		};
		let fields = serde_json::json!({ "note": format!("about {path}") });
		db.set_overlay(uuid, &evidence, &stamp(), &fields)
			.await
			.unwrap();
		db.append_tag_assertions(&[TagAssertion {
			tag_uuid: Uuid::from_u128(5),
			record_uuid: uuid,
			external_id: Some(path.into()),
			content_uuid: None,
			asserted: true,
			stamp: stamp(),
		}])
		.await
		.unwrap();
	}
	db.put_space(&space(1, "Docs", "docs")).await.unwrap();
	db.put_space(&space(2, "Logs space", "own/logs"))
		.await
		.unwrap();
	for (id, space, path, from) in [
		(11, 1, "a.txt", "/home/a.txt"),
		(12, 1, "b.txt", "/home/own/copied-from"),
		(13, 2, "copied-to", "/home/a.txt"),
	] {
		db.put_provenance(&ProvenanceRow {
			uuid: Uuid::from_u128(id),
			space_uuid: Uuid::from_u128(space),
			path: path.into(),
			content_hash: "x".into(),
			size: 1,
			kind: "copy_in".into(),
			from_path: from.into(),
			from_device: Uuid::from_u128(9),
			from_size: 1,
			from_modified_ns: None,
			from_inode: None,
			copied_at: "2026-11-27T00:00:00Z".into(),
			actor_id: Uuid::from_u128(9),
			actor_label: None,
			consent: "user".into(),
			event_seq: None,
			undo_id: None,
			state: "kept".into(),
			updated_hlc: "0001".into(),
			origin_device: Uuid::from_u128(9),
		})
		.await
		.unwrap();
	}
	db.set_deep_scope(&["docs".into(), "own/logs".into()], &stamp())
		.await
		.unwrap();

	let private = [
		"own/key",
		"own/logs",
		"old.log",
		"loose.txt",
		"seen.private",
		"private-hash",
		"removed-before",
		"Logs space",
		"copied-from",
		"copied-to",
	];
	let whole = copy(&db, dir.path().join("whole.db")).await;
	for text in private {
		assert!(holds(&whole, text), "{text}");
	}

	let first = copy(&db, dir.path().join("first.db")).await;
	assert!(filter_copy(&first, &Own).await.unwrap());
	for text in private {
		assert!(!holds(&first, text), "{text}");
	}
	let left = SourceManager::open_file_read_only(&first).await.unwrap();
	assert_eq!(
		left.revision().await.unwrap(),
		db.revision().await.unwrap(),
		"the copy is of the same revision"
	);
	// The folders above the one that stays are kept, and nothing else of it.
	for path in [
		"docs/a.txt",
		"docs/link",
		"own/spaces/one/note.md",
		"owner.txt",
	] {
		assert_eq!(uuid_of(&left, path).await, uuid_of(&db, path).await);
	}
	for path in ["own/key", "own/logs", "own/spaces/loose.txt"] {
		assert_eq!(left.resolve_path(path).await.unwrap(), None, "{path}");
	}
	let count = |sql: &'static str| {
		let pool = left.pool().clone();
		async move {
			sqlx::query_scalar::<_, i64>(sql)
				.fetch_one(&pool)
				.await
				.unwrap()
		}
	};
	assert_eq!(count("SELECT COUNT(*) FROM record").await, 9);
	assert_eq!(count("SELECT COUNT(*) FROM facet_file").await, 9);
	assert_eq!(count("SELECT COUNT(*) FROM content").await, 1);
	assert_eq!(count("SELECT COUNT(*) FROM content_sidecar").await, 1);
	assert_eq!(count("SELECT COUNT(*) FROM record_overlay").await, 1);
	assert_eq!(count("SELECT COUNT(*) FROM tag_assertion").await, 1);
	assert_eq!(count("SELECT COUNT(*) FROM space_provenance").await, 1);
	assert_eq!(
		count("SELECT COUNT(*) FROM facet_file WHERE link_target IS NOT NULL").await,
		1
	);
	assert_eq!(left.spaces().await.unwrap().len(), 1);
	assert_eq!(left.deep_scope().await.unwrap().unwrap(), ["docs"]);
	left.pool().close().await;

	// The same bytes again, which a resumed transfer depends on.
	let second = copy(&db, dir.path().join("second.db")).await;
	assert!(filter_copy(&second, &Own).await.unwrap());
	assert!(std::fs::read(&first).unwrap() == std::fs::read(&second).unwrap());

	// The store itself keeps everything.
	uuid_of(&db, "own/logs/old.log").await;
}

#[tokio::test]
async fn a_copy_with_nothing_to_leave_out_is_as_it_was() {
	let dir = tempfile::tempdir().unwrap();
	let db = store(dir.path()).await;
	let whole = copy(&db, dir.path().join("whole.db")).await;
	let before = std::fs::read(&whole).unwrap();
	assert!(!filter_copy(&whole, &Nothing).await.unwrap());
	assert!(std::fs::read(&whole).unwrap() == before);
}

/// A grant on a folder that is left out goes, and the others in its space stay.
#[tokio::test]
async fn a_copy_keeps_only_grants_on_what_stays() {
	let dir = tempfile::tempdir().unwrap();
	let db = store(dir.path()).await;
	db.put_space(&space(1, "All", "")).await.unwrap();
	db.put_space(&space(2, "Docs", "docs")).await.unwrap();
	for (id, space, subtree, label) in [
		(21, 1, "own/granted-name", "closed-label"),
		(22, 1, "docs", "docs-label"),
		(23, 1, "own/spaces/one", "workspace-label"),
		(24, 1, "", "whole-label"),
		// In the folder `docs`, which has an `own` of its own.
		(25, 2, "own/other-name", "nested-label"),
	] {
		db.put_grant(&GrantRow {
			uuid: Uuid::from_u128(id),
			space_uuid: Uuid::from_u128(space),
			actor_uuid: None,
			kind: "standing".into(),
			token_format: "signed".into(),
			subtree: subtree.into(),
			caps: "read".into(),
			label: Some(label.into()),
			issuer: Uuid::from_u128(9),
			epoch: 0,
			created_at: "2026-11-27T00:00:00Z".into(),
			expires_at: "2026-11-28T00:00:00Z".into(),
			updated_hlc: "0001".into(),
			origin_device: Uuid::from_u128(9),
		})
		.await
		.unwrap();
	}

	let whole = copy(&db, dir.path().join("whole.db")).await;
	let sent = copy(&db, dir.path().join("sent.db")).await;
	assert!(filter_copy(&sent, &Own).await.unwrap());
	for text in ["granted-name", "closed-label"] {
		assert!(holds(&whole, text), "{text}");
		assert!(!holds(&sent, text), "{text}");
	}
	let left = SourceManager::open_file_read_only(&sent).await.unwrap();
	for (space, kept) in [(1, vec![22, 23, 24]), (2, vec![25])] {
		let space = Uuid::from_u128(space);
		let mut expected = db.grants_on_space(space).await.unwrap();
		expected.retain(|grant| kept.contains(&grant.uuid.as_u128()));
		assert_eq!(expected.len(), kept.len());
		assert_eq!(left.grants_on_space(space).await.unwrap(), expected);
	}
	left.pool().close().await;
}
