//! Copy-in: a file from outside every space copied into one through the write
//! path, with a provenance row that follows it, and the refusals that keep
//! the copy honest.
//!
//! `docs/core/design/spaces.md` has the space model.

#![cfg(unix)]

mod helpers;

use std::{path::Path, time::Duration};

use helpers::*;
use sd_core::{
	domain::{Space, SpaceKind},
	infra::{
		action::LibraryAction, api::SessionContext, job::output::JobOutput, query::LibraryQuery,
	},
	ops::{
		agent_write::{move_path, MoveInput, Precondition},
		files::undo::UndoJob,
		grants::{
			create::{CreateGrantAction, CreateGrantInput},
			GrantCap,
		},
		spaces::{
			ChangeOrder, CopyInConflict, SpaceChangesInput, SpaceChangesQuery, SpaceCopyInAction,
			SpaceCopyInInput, SpaceCopyInOutput, SpaceCreateAction, SpaceCreateInput,
			SpaceDeleteAction, SpaceDeleteInput, SpaceProvenanceInput, SpaceProvenanceOutput,
			SpaceProvenanceQuery,
		},
	},
};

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

fn input(space: &Space, source: &Path) -> SpaceCopyInInput {
	SpaceCopyInInput {
		id: space.id,
		source: source.to_path_buf(),
		dest: None,
		on_conflict: None,
		follow_symlink: false,
		actor: None,
	}
}

async fn copy_in(
	harness: &IndexingHarness,
	input: SpaceCopyInInput,
) -> anyhow::Result<SpaceCopyInOutput> {
	Ok(SpaceCopyInAction::from_input(input)
		.map_err(anyhow::Error::msg)?
		.execute(harness.library.clone(), harness.core.context.clone())
		.await?)
}

async fn provenance(
	harness: &IndexingHarness,
	space: &Space,
	path: Option<&str>,
	hash: Option<&str>,
) -> SpaceProvenanceOutput {
	SpaceProvenanceQuery::from_input(SpaceProvenanceInput {
		id: space.id,
		path: path.map(str::to_string),
		content_hash: hash.map(str::to_string),
		limit: None,
	})
	.expect("input")
	.execute(harness.core.context.clone(), session(harness))
	.await
	.expect("provenance")
}

async fn changes(
	harness: &IndexingHarness,
	space: &Space,
) -> Vec<sd_core::ops::spaces::SpaceChange> {
	SpaceChangesQuery::from_input(SpaceChangesInput {
		id: space.id,
		order: Some(ChangeOrder::Newest),
		since: None,
		before: None,
		path: None,
		limit: Some(100),
	})
	.expect("input")
	.execute(harness.core.context.clone(), session(harness))
	.await
	.expect("changes")
	.changes
}

fn blake3_hex(bytes: &[u8]) -> String {
	blake3::hash(bytes).to_hex().to_string()
}

#[tokio::test]
async fn a_copy_lands_with_its_provenance_and_leaves_the_source_alone() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("copy_in_basic")
		.disable_watcher()
		.build()
		.await?;
	let home = harness.create_test_dir("home").await?;
	home.write_file("project/README.md", "hello").await?;
	let tracked = home.track().await?;
	let project = space(&harness, &tracked.root.join("project")).await?;

	let outside = harness.create_test_dir("downloads").await?;
	let bytes: Vec<u8> = (0..1024).map(|i| (i % 256) as u8).collect();
	let source = outside.path().join("report.pdf");
	tokio::fs::write(&source, &bytes).await?;
	let before = std::fs::metadata(&source)?;

	let first = copy_in(
		&harness,
		SpaceCopyInInput {
			actor: Some("builder".into()),
			..input(&project, &source)
		},
	)
	.await?;
	assert_eq!(first.path, "inbox/report.pdf");
	assert!(!first.conflict);
	assert_eq!(first.content_hash, blake3_hex(&bytes));
	assert_eq!(first.size, 1024);
	assert_eq!(
		tokio::fs::read(tracked.root.join("project/inbox/report.pdf")).await?,
		bytes
	);
	let after = std::fs::metadata(&source)?;
	assert_eq!(
		tokio::fs::read(&source).await?,
		bytes,
		"the source is only read"
	);
	assert_eq!(after.modified()?, before.modified()?);
	{
		use std::os::unix::fs::MetadataExt;
		assert_eq!(after.ino(), before.ino());
	}
	let root = tokio::fs::canonicalize(tracked.root.join("project")).await?;
	let leftovers: Vec<_> = std::fs::read_dir(&root)?
		.filter_map(Result::ok)
		.filter(|entry| entry.file_name().to_string_lossy().ends_with(".sdpart"))
		.collect();
	assert!(
		leftovers.is_empty(),
		"no staging file is left: {leftovers:?}"
	);

	let seen = changes(&harness, &project).await;
	assert!(
		seen.iter().all(|c| c.origin == "copy_in"),
		"the copy and the folder it made are one copy-in: {seen:?}"
	);
	let copies: Vec<_> = seen.iter().filter(|c| c.op == "create").collect();
	assert_eq!(copies.len(), 1, "{seen:?}");
	assert!(copies[0].summary.contains("copied in"));
	assert_eq!(copies[0].path, "inbox/report.pdf");
	assert_eq!(Some(copies[0].seq), first.event_seq);
	assert_eq!(copies[0].undo_id, first.undo);

	let rows = provenance(&harness, &project, None, None).await;
	assert_eq!(rows.retention_days, 30, "the space's own retention");
	assert_eq!(rows.copies.len(), 1);
	let row = &rows.copies[0];
	assert_eq!(row.id, first.provenance_id);
	assert_eq!(row.path, "inbox/report.pdf");
	assert_eq!(row.content_hash, first.content_hash);
	assert_eq!(row.kind, "copy_in");
	assert_eq!(
		Path::new(&row.from_path),
		tokio::fs::canonicalize(&source).await?
	);
	assert_eq!(row.from_size, 1024);

	// A paired device is told of the copy, and not where it came from.
	let mut paired = session(&harness);
	paired.caller = sd_core::infra::api::Caller::Peer(uuid::Uuid::now_v7());
	let told = SpaceProvenanceQuery::from_input(SpaceProvenanceInput {
		id: project.id,
		path: None,
		content_hash: None,
		limit: None,
	})
	.map_err(|error| anyhow::anyhow!("{error}"))?
	.execute(harness.core.context.clone(), paired)
	.await
	.map_err(|error| anyhow::anyhow!("{error}"))?;
	assert_eq!(told.copies.len(), 1);
	assert_eq!(told.copies[0].id, row.id);
	assert_eq!(told.copies[0].path, row.path);
	assert_eq!(told.copies[0].from_path, "");
	assert_eq!(told.copies[0].from_modified_ns, None);
	assert!(row.from_modified_ns.is_some());
	assert_eq!(row.actor_label.as_deref(), Some("builder"));
	assert_eq!(row.consent, "user");
	assert_eq!(row.state, "kept");
	assert_eq!(row.event_seq, first.event_seq);

	// A second copy keeps both.
	let second = copy_in(&harness, input(&project, &source)).await?;
	assert!(second.conflict);
	assert_ne!(second.path, first.path);
	assert!(tracked.root.join("project").join(&second.path).exists());
	assert_eq!(
		provenance(&harness, &project, None, None)
			.await
			.copies
			.len(),
		2
	);

	// Refused on conflict when asked, with nothing written.
	let refused = copy_in(
		&harness,
		SpaceCopyInInput {
			on_conflict: Some(CopyInConflict::Fail),
			..input(&project, &source)
		},
	)
	.await;
	assert!(refused.is_err());
	assert_eq!(
		provenance(&harness, &project, None, None)
			.await
			.copies
			.len(),
		2
	);
	assert_eq!(
		std::fs::read_dir(root.join("inbox"))?.count(),
		2,
		"nothing written on a refused conflict"
	);

	// Lookup by content hash finds both copies.
	assert_eq!(
		provenance(&harness, &project, None, Some(&first.content_hash))
			.await
			.copies
			.len(),
		2
	);
	Ok(())
}

#[tokio::test]
async fn copies_that_would_mislead_are_refused() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("copy_in_refusals")
		.disable_watcher()
		.build()
		.await?;
	let home = harness.create_test_dir("home").await?;
	home.write_file("project/inside.md", "already here").await?;
	let tracked = home.track().await?;
	let project = space(&harness, &tracked.root.join("project")).await?;
	let outside = harness.create_test_dir("downloads").await?;
	let source = outside.path().join("notes.txt");
	tokio::fs::write(&source, "notes").await?;

	// A relative source never gets as far as the disk.
	assert!(SpaceCopyInAction::from_input(input(&project, Path::new("notes.txt"))).is_err());

	// A file already in the space is moved, not copied.
	let inside = copy_in(
		&harness,
		input(&project, &tracked.root.join("project/inside.md")),
	)
	.await;
	assert!(format!("{:?}", inside.unwrap_err()).contains("move it instead"));

	// Protected names stay protected.
	for dest in [".env", "AGENTS.md", ".git/config", "sub/.env.local"] {
		let refused = copy_in(
			&harness,
			SpaceCopyInInput {
				dest: Some(dest.into()),
				..input(&project, &source)
			},
		)
		.await;
		assert!(
			format!("{:?}", refused.unwrap_err()).contains("protected"),
			"{dest} is refused"
		);
	}

	// A destination outside the space is refused.
	assert!(copy_in(
		&harness,
		SpaceCopyInInput {
			dest: Some("../escape.txt".into()),
			..input(&project, &source)
		},
	)
	.await
	.is_err());

	// A folder is not a file.
	assert!(copy_in(&harness, input(&project, outside.path()))
		.await
		.is_err());

	// A link is refused unless the caller follows it, and then the target is
	// recorded.
	let link = outside.path().join("link.txt");
	std::os::unix::fs::symlink(&source, &link)?;
	let refused = copy_in(&harness, input(&project, &link)).await;
	assert!(format!("{:?}", refused.unwrap_err()).contains("symbolic link"));
	let followed = copy_in(
		&harness,
		SpaceCopyInInput {
			follow_symlink: true,
			..input(&project, &link)
		},
	)
	.await?;
	assert_eq!(followed.path, "inbox/link.txt");
	let rows = provenance(&harness, &project, None, None).await;
	assert_eq!(rows.copies.len(), 1, "only the followed copy has a row");
	assert_eq!(
		Path::new(&rows.copies[0].from_path),
		tokio::fs::canonicalize(&source).await?
	);

	// A read-only source copies like any other, whichever way the volume
	// copies it.
	let locked = outside.path().join("locked.txt");
	tokio::fs::write(&locked, "read only").await?;
	{
		use std::os::unix::fs::PermissionsExt;
		tokio::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o444)).await?;
	}
	let copied = copy_in(&harness, input(&project, &locked)).await?;
	assert_eq!(
		tokio::fs::read_to_string(tracked.root.join("project").join(&copied.path)).await?,
		"read only"
	);

	let root = tokio::fs::canonicalize(tracked.root.join("project")).await?;
	for refused in [".env", "AGENTS.md", ".git", "sub", "escape.txt"] {
		assert!(!root.join(refused).exists(), "{refused} was not written");
	}
	assert!(!root.parent().unwrap().join("escape.txt").exists());
	Ok(())
}

#[tokio::test]
async fn provenance_follows_moves_and_outlives_undo_and_delete() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("copy_in_follow")
		.disable_watcher()
		.build()
		.await?;
	let home = harness.create_test_dir("home").await?;
	home.write_file("project/README.md", "hello").await?;
	let tracked = home.track().await?;
	let project = space(&harness, &tracked.root.join("project")).await?;
	let outside = harness.create_test_dir("downloads").await?;
	let a = outside.path().join("a.txt");
	let b = outside.path().join("b.txt");
	tokio::fs::write(&a, "alpha").await?;
	tokio::fs::write(&b, "bravo").await?;

	let first = copy_in(&harness, input(&project, &a)).await?;
	let second = copy_in(&harness, input(&project, &b)).await?;

	let token = CreateGrantAction::from_input(CreateGrantInput {
		path: tracked.root.join("project"),
		caps: Some(GrantCap::ReadWrite),
		ttl_seconds: None,
		kind: None,
		token_format: None,
		label: Some("mover".to_string()),
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?
	.token;
	move_path(
		&harness.core.context,
		MoveInput {
			token,
			from: "inbox/a.txt".into(),
			to: "papers/a.txt".into(),
			expect: Precondition {
				revision: None,
				content_hash: Some(first.content_hash.clone()),
			},
			replace: None,
			exclusive: false,
		},
	)
	.await
	.map_err(|e| anyhow::anyhow!("{e:?}"))?;
	let moved = provenance(&harness, &project, Some("papers"), None).await;
	assert_eq!(moved.copies.len(), 1, "the row follows the move");
	assert_eq!(moved.copies[0].id, first.provenance_id);
	assert_eq!(moved.copies[0].path, "papers/a.txt");
	assert!(provenance(&harness, &project, Some("inbox/a.txt"), None)
		.await
		.copies
		.is_empty());

	// Undo removes the copy and keeps the row, marked.
	let handle = harness
		.library
		.jobs()
		.dispatch(UndoJob::new(second.undo.expect("journaled"), None))
		.await?;
	let output = tokio::time::timeout(Duration::from_secs(30), handle.wait())
		.await?
		.map_err(|e| anyhow::anyhow!("{e:?}"))?;
	assert!(matches!(output, JobOutput::Custom(_)));
	assert!(!tracked.root.join("project").join(&second.path).exists());
	let rows = provenance(&harness, &project, None, Some(&second.content_hash)).await;
	assert_eq!(rows.copies.len(), 1, "the row outlives the undo");
	assert_eq!(rows.copies[0].state, "undone");

	// Deleting the space drops its rows with it.
	SpaceDeleteAction::from_input(SpaceDeleteInput { id: project.id })
		.map_err(anyhow::Error::msg)?
		.execute(harness.library.clone(), harness.core.context.clone())
		.await?;
	let db = harness
		.core
		.context
		.volume_index()
		.read_store(project.source_id)
		.await
		.expect("store");
	assert!(!db.has_provenance(project.id).await?);
	Ok(())
}
