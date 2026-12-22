//! Acceptance for what the file queries report about indexed images: after a
//! folder of photos is tracked, hashed and thumbnailed, `files.directory_listing`,
//! `files.by_path` and `files.by_id` carry each file's content identity from
//! its source store, and `files.sidecars` names the thumbnail the generation
//! job made. The CLI's `file list`, `file info` and `file sidecars` print these
//! queries as they come, and the desktop inspector reads `files.by_id`.
//!
//! The same identity rides on every other path that hands out a `File`:
//! `search.files` and `search.media` hits, `files.alternate_instances`, and a
//! listing served from a paired device's replica.
//!
//! A generated thumbnail is a tile in its volume's hot cache with a WebP copy
//! in the source's sidecars, never a file of its own, so `File.thumbnail_path`
//! stays empty for these photos: it only carries a catalog's own derivative.

mod helpers;

use std::{
	path::{Path, PathBuf},
	sync::Arc,
	time::Duration,
};

use helpers::*;
use sd_core::{
	domain::{File, SdPath},
	infra::{action::LibraryAction, api::SessionContext, query::LibraryQuery},
	ops::{
		files::query::{
			sidecars::{FileSidecarsInput, FileSidecarsQuery, SidecarAddress},
			AlternateInstancesQuery, DirectoryListingInput, DirectoryListingQuery, DirectorySortBy,
			FileByIdQuery, FileByPathQuery,
		},
		indexing::SourceStore,
		search::{
			media::{MediaSearchInput, MediaSearchQuery},
			FileSearchInput, FileSearchQuery, SearchFilters, SearchScope,
		},
		thumbs::generate::{ThumbnailGenerateAction, ThumbnailGenerateInput},
	},
	service::thumbs::ThumbnailGenerationMode,
};

fn session(harness: &IndexingHarness) -> SessionContext {
	let mut session = SessionContext::device_session(
		sd_core::device::get_current_device_id(),
		sd_core::device::get_current_device_slug(),
	);
	session.current_library_id = Some(harness.library.id());
	session
}

/// A small PNG whose pixels depend on `seed`, so each photo has bytes of its
/// own and the decoder has a real image to thumbnail.
fn png(seed: u8) -> Vec<u8> {
	let image = image::RgbImage::from_fn(64, 48, |x, y| {
		image::Rgb([seed, (x * 4) as u8, (y * 5) as u8])
	});
	let mut bytes = std::io::Cursor::new(Vec::new());
	image
		.write_to(&mut bytes, image::ImageFormat::Png)
		.expect("encode png");
	bytes.into_inner()
}

fn assert_identified(file: &File, query: &str) {
	let identity = file
		.content_identity
		.as_ref()
		.unwrap_or_else(|| panic!("{query} gave {} no content identity", file.name));
	assert!(
		!identity.content_hash.is_empty(),
		"{query} gave {} an empty content hash",
		file.name
	);
	assert_eq!(
		identity.total_size as u64, file.size,
		"{query}: {}",
		file.name
	);
}

/// Write `photos` as PNGs into a new folder, track it, and wait until every
/// file in it is hashed. Each photo is a name and the seed of its pixels, so
/// two photos with one seed are copies.
async fn identified_photos(
	harness: &IndexingHarness,
	folder: &str,
	photos: &[(&str, u8)],
) -> anyhow::Result<(PathBuf, Arc<SourceStore>)> {
	let dir = harness.create_test_dir(folder).await?;
	for (name, seed) in photos {
		tokio::fs::write(dir.path().join(name), png(*seed)).await?;
	}
	let tracked = dir.track().await?;
	let store = harness
		.core
		.context
		.volume_index()
		.store_for(&tracked.root)
		.await
		.expect("the tracked source has a store");
	let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
	while store.files_needing_content_count().await? != 0 {
		assert!(
			tokio::time::Instant::now() < deadline,
			"content identification did not finish"
		);
		tokio::time::sleep(Duration::from_millis(50)).await;
	}
	Ok((dir.path().to_path_buf(), store))
}

#[tokio::test(flavor = "multi_thread")]
async fn listed_and_inspected_photos_carry_content_identity_and_thumbnails() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("file_content_listing")
		.disable_watcher()
		.build()
		.await?;
	let photos = harness.create_test_dir("photos").await?;
	let names = ["a.png", "b.png", "c.png"];
	for (seed, name) in names.iter().enumerate() {
		tokio::fs::write(photos.path().join(name), png(seed as u8 * 60)).await?;
	}
	let tracked = photos.track().await?;
	let store = harness
		.core
		.context
		.volume_index()
		.store_for(&tracked.root)
		.await
		.expect("the tracked source has a store");

	let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
	while store.files_needing_content_count().await? != 0 {
		assert!(
			tokio::time::Instant::now() < deadline,
			"content identification did not finish"
		);
		tokio::time::sleep(Duration::from_millis(50)).await;
	}

	let receipt = ThumbnailGenerateAction::from_input(ThumbnailGenerateInput {
		scope: SdPath::local(photos.path().to_path_buf()),
		recursive: true,
		mode: ThumbnailGenerationMode::Stale,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?;
	if let Some(job) = harness.library.jobs().get_job(receipt.id).await {
		job.wait().await?;
	}

	let listing = DirectoryListingQuery::from_input(DirectoryListingInput {
		path: SdPath::local(photos.path().to_path_buf()),
		limit: None,
		include_hidden: Some(false),
		sort_by: DirectorySortBy::Name,
		folders_first: None,
		overlay: None,
		offset: None,
		after: None,
	})?
	.execute(harness.core.context.clone(), session(&harness))
	.await?;
	let listed: Vec<&str> = listing
		.files
		.iter()
		.map(|file| file.name.as_str())
		.collect();
	assert_eq!(listed, ["a", "b", "c"]);
	for file in &listing.files {
		assert_identified(file, "files.directory_listing");
	}

	for name in names {
		let path = photos.path().join(name);
		let by_path = FileByPathQuery::new(path.clone())
			.execute(harness.core.context.clone(), session(&harness))
			.await?
			.unwrap_or_else(|| panic!("files.by_path found no {name}"));
		assert_identified(&by_path, "files.by_path");
		let listed = listing
			.files
			.iter()
			.find(|file| file.id == by_path.id)
			.expect("the listing and the lookup agree on identity");
		assert_eq!(
			listed.content_identity.as_ref().map(|c| c.uuid),
			by_path.content_identity.as_ref().map(|c| c.uuid)
		);

		let by_id = FileByIdQuery::new(by_path.id)
			.execute(harness.core.context.clone(), session(&harness))
			.await?
			.unwrap_or_else(|| panic!("files.by_id found no {name}"));
		assert_identified(&by_id, "files.by_id");

		let sidecars = FileSidecarsQuery::from_input(FileSidecarsInput {
			path: SdPath::local(path.clone()),
		})?
		.execute(harness.core.context.clone(), session(&harness))
		.await?
		.unwrap_or_else(|| panic!("files.sidecars has no answer for {name}"));
		let thumb = sidecars
			.sidecars
			.iter()
			.find(|sidecar| sidecar.kind == "thumb")
			.unwrap_or_else(|| panic!("no thumbnail listed for {name}: {sidecars:?}"));
		assert!(
			matches!(thumb.address, SidecarAddress::Thumbnail { tile } if tile.uuid == by_path.id),
			"{name}'s thumbnail is addressed by its record: {thumb:?}"
		);
		assert!(thumb.path.exists(), "{}", thumb.path.display());
	}

	harness.shutdown().await
}

/// A request aimed at a paired device reaches it with the path spelled
/// `"local"`, which that device reads as itself. It answers what the
/// device's own slug, or its uuid, answers. Another device's slug (what the
/// caller's own `SdPath::local` is on the peer) is an explicit error, not
/// `null`, and is not served from this disk even though the file is here.
#[tokio::test(flavor = "multi_thread")]
async fn sidecars_answer_to_every_spelling_of_this_device_and_refuse_another() -> anyhow::Result<()>
{
	let harness = IndexingHarnessBuilder::new("file_sidecars_spellings")
		.disable_watcher()
		.build()
		.await?;
	let (folder, _store) = identified_photos(&harness, "photos", &[("a.png", 10)]).await?;
	let file = folder.join("a.png");

	let ask = |device: String| {
		let harness = &harness;
		let file = file.clone();
		async move {
			FileSidecarsQuery::from_input(FileSidecarsInput {
				path: SdPath::physical(device, file),
			})?
			.execute(harness.core.context.clone(), session(harness))
			.await
			.map_err(anyhow::Error::from)
		}
	};

	let slug = sd_core::device::get_current_device_slug();
	let by_slug = ask(slug.clone())
		.await?
		.expect("the file is on this device");
	assert!(by_slug.content_uuid.is_some(), "the photo was identified");
	let placeholder = ask("local".to_string()).await?;
	let by_uuid = ask(sd_core::device::get_current_device_id().to_string()).await?;
	for (spelling, answer) in [("local", placeholder), ("uuid", by_uuid)] {
		let answer = answer.unwrap_or_else(|| panic!("{spelling} answered null"));
		assert_eq!(answer.content_uuid, by_slug.content_uuid, "{spelling}");
		assert_eq!(answer.sidecars, by_slug.sidecars, "{spelling}");
	}

	let other = format!("not-{slug}");
	let refused = ask(other.clone()).await;
	let message = refused
		.expect_err("another device is an error, not null")
		.to_string();
	assert!(message.contains(&other), "{message}");

	harness.shutdown().await
}

#[tokio::test(flavor = "multi_thread")]
async fn search_hits_carry_content_identity() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("file_content_search")
		.disable_watcher()
		.build()
		.await?;
	let (photos, _store) =
		identified_photos(&harness, "photos", &[("beach.png", 10), ("summit.png", 90)]).await?;
	let scope = SearchScope::Path {
		path: SdPath::local(photos.clone()),
	};

	let found = FileSearchQuery::from_input(FileSearchInput {
		scope: scope.clone(),
		..FileSearchInput::simple("summit".to_string())
	})?
	.execute(harness.core.context.clone(), session(&harness))
	.await?;
	assert_eq!(
		found
			.files
			.iter()
			.map(|file| file.name.as_str())
			.collect::<Vec<_>>(),
		["summit"]
	);
	assert_identified(&found.files[0], "search.files");
	assert_identified(&found.results[0].file, "search.files results");

	let media = MediaSearchQuery::from_input(MediaSearchInput {
		query: String::new(),
		scope,
		filters: SearchFilters::default(),
		after: None,
		limit: 100,
	})?
	.execute(harness.core.context.clone(), session(&harness))
	.await?;
	let mut names: Vec<&str> = media.files.iter().map(|file| file.name.as_str()).collect();
	names.sort();
	assert_eq!(names, ["beach", "summit"]);
	for file in &media.files {
		assert_identified(file, "search.media");
	}

	harness.shutdown().await
}

#[tokio::test(flavor = "multi_thread")]
async fn every_copy_carries_the_identity_they_share() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("file_content_copies")
		.disable_watcher()
		.build()
		.await?;
	let (photos, _store) = identified_photos(
		&harness,
		"photos",
		&[("a.png", 40), ("a-copy.png", 40), ("other.png", 200)],
	)
	.await?;

	let original = FileByPathQuery::new(photos.join("a.png"))
		.execute(harness.core.context.clone(), session(&harness))
		.await?
		.expect("files.by_path found a.png");
	let content = original
		.content_identity
		.clone()
		.expect("a.png has a content identity");
	assert_eq!(content.entry_count, 2, "the store holds two copies");

	let copies = AlternateInstancesQuery::new(original.id)
		.execute(harness.core.context.clone(), session(&harness))
		.await?;
	assert_eq!(
		copies
			.instances
			.iter()
			.map(|file| file.name.as_str())
			.collect::<Vec<_>>(),
		["a", "a-copy"]
	);
	for file in &copies.instances {
		assert_identified(file, "files.alternate_instances");
		assert_eq!(
			file.content_identity.as_ref().map(|c| c.uuid),
			Some(content.uuid),
			"{} is a copy of a.png",
			file.name
		);
	}

	harness.shutdown().await
}

/// Install `store` as a replica a paired device named `device_slug` serves
/// at `root`, the way a sync leaves it on disk: the delivered database and
/// the manifest naming it, under this daemon's `mounts-remote`.
async fn install_replica(
	harness: &IndexingHarness,
	store: &SourceStore,
	device_slug: &str,
	root: &Path,
) -> anyhow::Result<()> {
	let context = &harness.core.context;
	let device_id = uuid::Uuid::now_v7();
	let source_id = uuid::Uuid::now_v7();
	context
		.device_manager
		.cache_paired_device(device_slug.to_string(), device_id)?;

	let replica_dir = context
		.data_dir
		.join("mounts-remote")
		.join(device_id.simple().to_string());
	tokio::fs::create_dir_all(&replica_dir).await?;
	let db_path = replica_dir.join(format!("{}.db", source_id.simple()));
	sqlx::query("VACUUM INTO ?")
		.bind(db_path.to_string_lossy().to_string())
		.execute(store.db().pool())
		.await?;
	let manifest = serde_json::json!({
		"device_id": device_id,
		"device_label": device_slug,
		"sources": [{
			"info": {
				"id": source_id,
				"root": root,
				"volume_uuid": null,
				"attached": true,
				"entry_count": null,
				"total_bytes": null,
				"generation": 1,
				"nested": true,
			},
			"generation": 1,
			"synced_at_secs": 0,
		}],
	});
	tokio::fs::write(
		replica_dir.join("manifest.json"),
		serde_json::to_vec(&manifest)?,
	)
	.await?;

	let (known, loaded) = sd_core::service::mounts::peer::restore_known_replicas(context).await;
	assert!(known >= 1 && loaded >= 1, "the replica restored");
	Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replica_listing_carries_the_owners_content_identity() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("file_content_replica")
		.disable_watcher()
		.build()
		.await?;
	let (_photos, store) =
		identified_photos(&harness, "photos", &[("a.png", 15), ("b.png", 150)]).await?;
	let root = PathBuf::from("/peer/photos");
	install_replica(&harness, &store, "peer-studio", &root).await?;

	let listing = DirectoryListingQuery::from_input(DirectoryListingInput {
		path: SdPath::Physical {
			device_slug: "peer-studio".to_string(),
			path: root,
		},
		limit: None,
		include_hidden: Some(false),
		sort_by: DirectorySortBy::Name,
		folders_first: None,
		overlay: None,
		offset: None,
		after: None,
	})?
	.execute(harness.core.context.clone(), session(&harness))
	.await?;
	assert_eq!(
		listing
			.files
			.iter()
			.map(|file| file.name.as_str())
			.collect::<Vec<_>>(),
		["a", "b"],
		"the replica lists the owner's files"
	);
	for file in &listing.files {
		assert_identified(file, "a replica's files.directory_listing");
	}

	harness.shutdown().await
}
