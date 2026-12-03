//! Acceptance for what the file queries report about indexed images: after a
//! folder of photos is tracked, hashed and thumbnailed, `files.directory_listing`,
//! `files.by_path` and `files.by_id` carry each file's content identity from
//! its source store, and `files.sidecars` names the thumbnail the generation
//! job made. The CLI's `file list`, `file info` and `file sidecars` print these
//! queries as they come, and the desktop inspector reads `files.by_id`.
//!
//! A generated thumbnail is a tile in its volume's hot cache with a WebP copy
//! in the source's sidecars, never a file of its own, so `File.thumbnail_path`
//! stays empty for these photos: it only carries a catalog's own derivative.

mod helpers;

use std::time::Duration;

use helpers::*;
use sd_core::{
	domain::{File, SdPath},
	infra::{action::LibraryAction, api::SessionContext, query::LibraryQuery},
	ops::{
		files::query::{
			sidecars::{FileSidecarsInput, FileSidecarsQuery, SidecarAddress},
			DirectoryListingInput, DirectoryListingQuery, DirectorySortBy, FileByIdQuery,
			FileByPathQuery,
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
