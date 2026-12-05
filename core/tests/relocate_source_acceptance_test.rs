//! Acceptance for `sources.relocate`: a source whose folder moved is pointed
//! at the new folder and keeps its identity. The records it already had answer
//! under the new root with the uuids they had, nothing answers under the old
//! one, the library row is rewritten so the move survives a restart, and a
//! relocation onto another source, onto something that is not a folder, or of
//! a source with another nested in it is refused.
//!
//! One `Core` over temporary directories. The temporary root sits on a
//! detected volume, so the move stays on one drive and the source stays
//! anchored to it.

mod helpers;

use std::path::{Path, PathBuf};

use helpers::*;
use sd_core::{
	infra::action::LibraryAction,
	ops::sources::{
		registry,
		relocate::action::{RelocateSourceAction, RelocateSourceInput, RelocateSourceOutput},
	},
};
use uuid::Uuid;

async fn relocate(
	harness: &IndexingHarness,
	id: Uuid,
	root: &Path,
) -> anyhow::Result<RelocateSourceOutput> {
	Ok(RelocateSourceAction::from_input(RelocateSourceInput {
		source_id: id.to_string(),
		root: root.to_path_buf(),
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?)
}

/// The path as the index spells it, which on macOS is the data volume's.
async fn spelled(harness: &IndexingHarness, path: &Path) -> PathBuf {
	match harness.core.context.volume_manager.locate_path(path).await {
		Some((_, spelled)) => spelled,
		None => path.to_path_buf(),
	}
}

async fn entry_uuid(harness: &IndexingHarness, path: &Path) -> Option<Uuid> {
	let index = harness.core.context.volume_index().resolve_index(path);
	let index = index.read().await;
	index.get_entry_uuid(&path.to_path_buf())
}

#[tokio::test]
async fn a_moved_source_keeps_its_records_under_the_new_root() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("relocate_source_acceptance")
		.disable_watcher()
		.build()
		.await?;
	let context = harness.core.context.clone();
	let index = context.volume_index();

	let original = harness.create_test_dir("Original").await?;
	original.write_file("a.txt", "alpha").await?;
	original.write_file("nested/b.txt", "bravo").await?;
	let tracked = original.track().await?;
	let other = harness.create_test_dir("Other").await?;
	other.write_file("c.txt", "charlie").await?;
	let other_tracked = other.track().await?;

	let old_root = tracked.root.clone();
	let old_a = old_root.join("a.txt");
	let a_uuid = entry_uuid(&harness, &old_a)
		.await
		.expect("the walk mapped a.txt");
	let b_uuid = entry_uuid(&harness, &old_root.join("nested/b.txt"))
		.await
		.expect("the walk mapped nested/b.txt");

	let moved = harness.temp_path().join("Moved");
	tokio::fs::rename(original.path(), &moved).await?;
	let new_root = spelled(&harness, &moved).await;

	// Refusals change nothing.
	assert!(relocate(&harness, tracked.id, &moved.join("a.txt"))
		.await
		.is_err());
	assert!(
		relocate(&harness, tracked.id, other.path()).await.is_err(),
		"two sources at one root would be one source answering twice"
	);
	assert_eq!(index.source_root(tracked.id), Some(old_root.clone()));

	let out = relocate(&harness, tracked.id, &moved).await?;
	assert_eq!(out.id, tracked.id);
	assert_eq!(out.root, new_root);
	assert_eq!(out.previous_root.as_deref(), Some(old_root.as_path()));
	assert_eq!(out.volume_uuid, tracked.volume_uuid);

	// The registration answers for the new folder and not the old one.
	assert_eq!(
		index.source_id_for(&new_root.join("a.txt")),
		Some(tracked.id)
	);
	assert_eq!(index.source_id_for(&old_a), None);
	assert_eq!(
		index.source_id_for(&other_tracked.root.join("c.txt")),
		Some(other_tracked.id)
	);

	// The records came from the store under the new root, with the
	// identities they had; the old folder's entries are gone from the map.
	assert_eq!(
		entry_uuid(&harness, &new_root.join("a.txt")).await,
		Some(a_uuid)
	);
	assert_eq!(
		entry_uuid(&harness, &new_root.join("nested/b.txt")).await,
		Some(b_uuid)
	);
	assert_eq!(entry_uuid(&harness, &old_a).await, None);

	// The row holds the new anchor, so the next start resolves it.
	let row = registry::get(harness.library.db().conn(), tracked.id).await?;
	assert_eq!(row.volume_uuid, tracked.volume_uuid);
	assert!(
		row.root
			.as_deref()
			.is_some_and(|root| root.ends_with("Moved")),
		"row root {:?}",
		row.root
	);
	assert!(index
		.store_dir(tracked.id)
		.is_some_and(|dir| dir.join("data.db").exists()));

	// A source with another inside it shares the drive's map with it, so
	// moving the outer one is refused rather than clearing the inner one.
	let outer = harness.create_test_dir("Outer").await?;
	outer.write_file("Inner/d.txt", "delta").await?;
	let outer_tracked = outer.track().await?;
	let inner = harness.create_test_dir("Outer/Inner").await?;
	inner.track().await?;
	let copy = harness.create_test_dir("OuterCopy").await?;
	copy.write_file("Inner/d.txt", "delta").await?;
	assert!(relocate(&harness, outer_tracked.id, copy.path())
		.await
		.is_err());
	assert_eq!(
		index.source_root(outer_tracked.id),
		Some(outer_tracked.root.clone())
	);
	// Nor can the inner one move out from under the outer one.
	let inner_id = index
		.source_id_for(&outer_tracked.root.join("Inner/d.txt"))
		.expect("the inner source answers for its files");
	assert!(relocate(&harness, inner_id, &copy.path().join("Inner"))
		.await
		.is_err());
	assert!(index
		.source_root(inner_id)
		.is_some_and(|root| root.ends_with("Outer/Inner")));

	harness.shutdown().await
}
