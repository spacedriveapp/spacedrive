//! Query to list directory contents for file browser
//!
//! This query is optimized for directory browsing in the file explorer UI.
//! It returns direct children of a directory without recursive search.

use crate::infra::query::{QueryError, QueryResult};
use crate::{
	context::CoreContext,
	domain::{
		addressing::SdPath, content_identity::ContentIdentity, file::File, tag::Tag, ImageMediaData,
	},
	infra::query::LibraryQuery,
	ops::files::plan::{ChangeKind, FsPlan, SkipReason},
	ops::indexing::reconcile::READ_BOUND,
	ops::indexing::{arena::Arena, state::EntryKind as ArenaKind, EntryId, SourceStore},
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sea_orm::{
	ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, JoinType, QueryFilter,
	QueryOrder, QuerySelect, RelationTrait,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
	collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
	path::{Path, PathBuf},
	sync::{Arc, LazyLock},
	time::{Duration, Instant},
};
use tokio::sync::RwLock;
use tracing;
use uuid::Uuid;

/// Input for directory listing
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DirectoryListingInput {
	/// The directory path to list contents for
	pub path: SdPath,
	/// Optional limit on number of results (default: 1000)
	pub limit: Option<u32>,
	/// Whether to include hidden files (default: false)
	pub include_hidden: Option<bool>,
	/// Sort order for results
	pub sort_by: DirectorySortBy,
	/// Whether to show folders before files (default: false)
	pub folders_first: Option<bool>,
	/// The handle of a previewed plan. Through it the listing is the
	/// directory as it would look after that operation
	#[serde(default)]
	pub overlay: Option<Uuid>,
	/// Rows to skip before the page starts, counted after `after` when both
	/// are given. Absent is no skip.
	#[serde(default)]
	pub offset: Option<u32>,
	/// The `next` cursor of the page before this one: the page starts at
	/// the first row after the one it names, in the same order. A cursor
	/// keeps its place while the directory changes underneath it.
	#[serde(default)]
	pub after: Option<String>,
}

/// Sort options for directory listing
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum DirectorySortBy {
	/// Sort by name (alphabetical)
	Name,
	/// Sort by modification date (newest first)
	Modified,
	/// Sort by size (largest first)
	Size,
	/// Sort by type (directories first, then files)
	Type,
	/// Sort by capture time (newest first), from the image facet. Files
	/// without one come last.
	DateTaken,
}

/// Output containing directory contents
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DirectoryListingOutput {
	/// Direct children of the directory as File objects
	pub files: Vec<File>,
	/// Total count of direct children
	pub total_count: u32,
	/// Whether this directory has more children than returned
	pub has_more: bool,
	/// What the overlaid plan does to rows of this directory, by the row's
	/// full name. Empty without an overlay
	#[serde(default)]
	pub overlay: Vec<OverlaidRow>,
	/// The directory did not answer its open within the walk's bound, which
	/// on macOS is a privacy prompt nobody has answered. The listing is
	/// empty because nothing could be read, not because the folder is, and
	/// it fills in once access is granted.
	#[serde(default)]
	pub awaiting_permission: bool,
	/// Where the next page starts, to pass back as `after`. Absent on the
	/// last page.
	#[serde(default)]
	pub next: Option<String>,
}

impl DirectoryListingOutput {
	fn empty() -> Self {
		Self {
			files: Vec::new(),
			total_count: 0,
			has_more: false,
			overlay: Vec::new(),
			awaiting_permission: false,
			next: None,
		}
	}

	fn awaiting_permission() -> Self {
		Self {
			awaiting_permission: true,
			..Self::empty()
		}
	}
}

/// One row of a listing as the overlaid plan changes it.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct OverlaidRow {
	pub name: String,
	pub change: ChangeKind,
}

/// Query to list directory contents
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DirectoryListingQuery {
	pub input: DirectoryListingInput,
}

impl DirectoryListingQuery {
	pub fn new(path: SdPath) -> Self {
		Self {
			input: DirectoryListingInput {
				path,
				limit: Some(1000),
				include_hidden: Some(false),
				sort_by: DirectorySortBy::Type,
				folders_first: Some(false),
				overlay: None,
				offset: None,
				after: None,
			},
		}
	}

	pub fn with_options(
		path: SdPath,
		limit: Option<u32>,
		include_hidden: Option<bool>,
		sort_by: DirectorySortBy,
	) -> Self {
		Self {
			input: DirectoryListingInput {
				path,
				limit,
				include_hidden,
				sort_by,
				folders_first: Some(false),
				overlay: None,
				offset: None,
				after: None,
			},
		}
	}
}

impl LibraryQuery for DirectoryListingQuery {
	type Input = DirectoryListingInput;
	type Output = DirectoryListingOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		tracing::info!(
			"DirectoryListingQuery::from_input called with input: {:?}",
			input
		);
		Ok(Self { input })
	}

	async fn execute(
		mut self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		tracing::debug!("DirectoryListingQuery path={:?}", self.input.path);

		// A path that names this device by any of its spellings (the
		// "local" placeholder, its slug, its uuid) is spelled with the
		// canonical slug from here on, so the files it yields carry the
		// slug every other local listing does.
		if self.input.path.is_local() {
			if let SdPath::Physical { device_slug, .. } = &mut self.input.path {
				*device_slug = crate::device::get_current_device_slug();
			}
		}

		let library_id = session
			.current_library_id
			.ok_or_else(|| QueryError::Internal("No library in session".to_string()))?;

		let library = context
			.libraries()
			.await
			.get_library(library_id)
			.await
			.ok_or_else(|| QueryError::Internal("Library not found".to_string()))?;

		// A cursor names a row in one order; read against another it would
		// land anywhere, so it is refused rather than reinterpreted.
		let after = match &self.input.after {
			Some(cursor) => Some(decode_cursor(cursor, &self.input)?),
			None => None,
		};
		// An overlay adds rows the plan would create and sorts them in after
		// the page is cut, so there is no page boundary to resume from.
		if self.input.overlay.is_some() && (after.is_some() || self.input.offset.is_some()) {
			return Err(QueryError::InvalidInput(
				"an overlaid listing is not paged; drop offset and after".to_string(),
			));
		}

		let mut listing = self
			.query_arena_directory_impl(context.clone(), library_id, after.as_ref())
			.await?;
		if let Some(handle) = self.input.overlay {
			let plan = context.plans.get(handle).ok_or_else(|| {
				QueryError::InvalidInput(
					"the plan under that handle has lapsed; preview again".to_string(),
				)
			})?;
			self.overlay(&context, &plan, &mut listing).await;
		}
		Ok(listing)
	}
}

impl DirectoryListingQuery {
	/// List a directory from the volume index, walking it on demand when no partition covers it yet
	async fn query_arena_directory_impl(
		&self,
		context: Arc<CoreContext>,
		library_id: Uuid,
		after: Option<&RowKey>,
	) -> QueryResult<DirectoryListingOutput> {
		use crate::ops::indexing::{IndexScope, IndexerJob, IndexerJobConfig};

		// A path on another device is served from its replica, kept current
		// by the peer-mount plane. Indexing happens on the owner, so there is
		// no dispatch fall-through: what the replica holds is the answer.
		//
		// A replica that does not cover the path is an error, not an empty
		// directory: an empty listing is what a directory with nothing in
		// it looks like, and the two must not read alike. A request that
		// names this device (by any spelling) never takes this branch.
		if let SdPath::Physical { device_slug, path } = &self.input.path {
			if !self.input.path.is_local() {
				if let Some(output) = self
					.list_remote_replica(&context, library_id, device_slug, path, after)
					.await?
				{
					return Ok(output);
				}
				return Err(QueryError::InvalidInput(format!(
					"no replica of device '{device_slug}' covers {}; the device is unknown, \
					 not paired, or does not share this path",
					path.display()
				)));
			}
		}

		// Get the local path for cache lookup
		let local_path = match &self.input.path {
			SdPath::Physical { path, .. } => path.clone(),
			_ => {
				tracing::warn!(
					"Browsing is only supported for physical paths: {:?}",
					self.input.path
				);
				return Ok(DirectoryListingOutput::empty());
			}
		};

		// The volume decides how the path is written. A folder browsed as
		// /Users/me is the same directory as /System/Volumes/Data/Users/me,
		// and only the volume's spelling lands in the partition the volume
		// map owns; taking the caller's spelling would grow a second tree of
		// files the map already holds.
		let local_path = match context.volume_manager.locate_path(&local_path).await {
			Some((_, spelled)) => spelled,
			None => local_path,
		};

		let cache = context.volume_index();

		// A registered source that hasn't been touched this session restores
		// from its snapshot here — including detached drives, whose indexes
		// serve read-only.
		cache.ensure_restored(&local_path).await;

		// Check if we have a cached index that covers this path (or a parent path)
		if let Some(index) = cache.get_for_search(&local_path) {
			tracing::debug!("Found an arena covering path: {}", local_path.display());

			// How many children the arena holds, read without building them
			let children = { index.read().await.child_count(&local_path) };

			// Check if the index actually has entries for this directory
			if let Some(children) = children {
				// A parent directory's shallow index may contain this path as an entry
				// but have no children indexed under it. In that case, fall through
				// to trigger a new indexer job for this specific directory.
				if children == 0 && !cache.is_indexed(&local_path) {
					tracing::debug!(
						"Subdirectory has no indexed children, will trigger indexing: {}",
						local_path.display()
					);
					// Fall through to indexer dispatch below
				} else {
					tracing::debug!(
						"Cached index has {} children for {}",
						children,
						local_path.display()
					);

					let device_slug = match &self.input.path {
						SdPath::Physical { device_slug, .. } => device_slug.clone(),
						_ => String::new(),
					};
					// Only a capture order needs the store ahead of the
					// page, for the dates it sorts by, at the directory's
					// cost rather than the page's.
					let store = if self.input.sort_by == DirectorySortBy::DateTaken {
						cache.store_for(&local_path).await
					} else {
						None
					};
					if let Some(mut listing) = self
						.list_arena(&index, &local_path, &device_slug, store, after)
						.await?
					{
						// Decorate the page: assertions and facets live only
						// in SQLite, so the arena's page still reads the store.
						crate::ops::search::capture::decorate_files(&cache, &mut listing.files)
							.await;
						crate::ops::tags::decorate::decorate_files(&cache, &mut listing.files)
							.await;
						crate::ops::indexing::kinds::decorate_content(&cache, &mut listing.files)
							.await;
						return Ok(listing);
					}
				}
			} else {
				// Index exists but doesn't have this directory yet
				tracing::debug!(
					"Cached index doesn't contain directory: {}",
					local_path.display()
				);
			}
		}

		// A detached source has no filesystem underneath it, and dispatching
		// an indexer at a missing mount would only produce errors or, worse,
		// an empty rescan. Its records are still true, though: when the
		// snapshot did not cover this directory, the store answers.
		if cache.is_detached(&local_path) {
			if let Some(listing) = self.list_from_store(&context, &local_path, after).await {
				tracing::debug!(
					"Source for {} is detached; serving its store",
					local_path.display()
				);
				return Ok(listing);
			}
			tracing::debug!(
				"Source for {} is detached; serving snapshot contents only",
				local_path.display()
			);
			return Ok(DirectoryListingOutput::empty());
		}

		// A source whose map is being filled from its store is in that state
		// for the length of the fill, and its records are already true, so
		// the store answers for anything beneath the root until the arena
		// does; a browse dispatched into that tree would clear the subtree
		// the fill has already placed.
		if cache.is_filling_from_store(&local_path) {
			if let Some(listing) = self.list_from_store(&context, &local_path, after).await {
				tracing::debug!(
					"Map of {} is being filled from its store; serving the store",
					local_path.display()
				);
				return Ok(listing);
			}
		}

		// No cached index or index doesn't cover this path
		// Check if indexing is already in progress
		if cache.is_indexing(&local_path) {
			tracing::debug!("Indexing already in progress for {}", local_path.display());
			return Ok(DirectoryListingOutput::empty());
		}

		// A folder behind a privacy prompt nobody answered blocks its open
		// until someone does. The open is tried with the walk's bound before
		// a walk is dispatched, so the explorer can say the folder waits on
		// permission, and no second open starts while one is still blocked.
		let opens = cache
			.opens_in_time(&local_path, READ_BOUND, || {
				let dir = local_path.clone();
				tokio::spawn(async move {
					#[cfg(test)]
					crate::ops::indexing::phases::discovery::held::wait(&dir).await;
					tokio::fs::read_dir(&dir).await.map(drop)
				})
			})
			.await;
		if !opens {
			tracing::debug!(
				path = %local_path.display(),
				"a browsed folder did not open in time; it waits on permission"
			);
			return Ok(DirectoryListingOutput::awaiting_permission());
		}

		tracing::debug!("DirectoryListingQuery path={:?}", self.input.path);

		// Get library to dispatch indexer job
		if let Some(library) = context.get_library(library_id).await {
			// Create cache entry and get the index to share with the job
			let arena = cache.create_for_indexing(local_path.clone());

			// Clear any stale entries from previous indexing (prevents ghost files)
			let cleared = cache.clear_for_reindex(&local_path).await;
			if cleared > 0 {
				tracing::debug!(
					"Cleared {} stale entries for re-indexing: {}",
					cleared,
					local_path.display()
				);
			}

			// Walk this directory (current scope only). The job walks the
			// volume's spelling of the path so every entry it inserts lands in
			// the partition resolved above.
			let mut config = IndexerJobConfig::new(
				SdPath::Physical {
					device_slug: crate::device::get_current_device_slug(),
					path: local_path.clone(),
				},
				IndexScope::Current, // Only current directory, not recursive
				false,               // Directory browsing, not volume indexing
			);
			// The listing reaches the UI through ResourceChanged events as
			// files are discovered; the walk itself is background work. A
			// persisted job row and a completion event per directory visited
			// would announce every navigation as a finished job.
			config.run_in_background = true;

			let mut indexer_job = IndexerJob::new(config);

			// Share the cached index with the job
			indexer_job.set_arena(arena);
			if let Some(store) = cache.store_for(&local_path).await {
				indexer_job.set_source_store(store);
			}

			// Dispatch job asynchronously
			// The job will emit ResourceChanged events as files are discovered
			match library.jobs().dispatch(indexer_job).await {
				Ok(_) => {
					tracing::info!("Dispatched a browse walk for {:?}", self.input.path);
				}
				Err(e) => {
					tracing::warn!(
						"Failed to dispatch a browse walk for {:?}: {}",
						self.input.path,
						e
					);
					// Dispatch failed, so nothing was indexed — clear the flag
					// without claiming a result.
					cache.mark_indexing_failed(&local_path);
				}
			}
		}

		// Return empty result immediately
		// UI will receive ResourceChanged events and populate incrementally
		Ok(DirectoryListingOutput::empty())
	}

	/// Serve a listing from the source's store when no arena can answer: a
	/// detached drive whose snapshot did not cover this directory still lists
	/// what it retains. `None` when no registered source covers the path or
	/// the store holds no row for it, which falls back to the empty listing.
	async fn list_from_store(
		&self,
		context: &Arc<CoreContext>,
		local_path: &std::path::Path,
		after: Option<&RowKey>,
	) -> Option<DirectoryListingOutput> {
		let cache = context.volume_index();
		let source = cache
			.sources()
			.into_iter()
			.filter(|source| local_path.starts_with(&source.root))
			.max_by_key(|source| source.root.as_os_str().len())?;
		let db = cache.read_store(source.id).await?;

		// Store paths are source-relative with forward slashes whatever the
		// host writes; the strip below has to speak the same dialect.
		let relative = local_path
			.strip_prefix(&source.root)
			.ok()?
			.to_str()?
			.replace(std::path::MAIN_SEPARATOR, "/");
		let parent = if relative.is_empty() {
			None
		} else {
			Some(
				sd_store::read::resolve_path(db.pool(), &relative)
					.await
					.ok()??,
			)
		};

		let include_hidden = self.input.include_hidden.unwrap_or(false);
		let children = sd_store::read::children_of(db.pool(), parent, include_hidden)
			.await
			.ok()?;

		let device_slug = crate::device::get_current_device_slug();
		let files = children
			.into_iter()
			.filter_map(|entry| {
				let absolute = source.root.join(&entry.relative_path);
				// Bundle internals are lensed out with hidden files, exactly
				// as the arena path lenses them.
				if !include_hidden && crate::ops::indexing::lens::is_bundle_internal(&absolute) {
					return None;
				}
				let sd_path = SdPath::Physical {
					device_slug: device_slug.clone(),
					path: absolute,
				};
				Some(File::from_store_entry(&entry, sd_path))
			})
			.collect();
		let mut listing = self.page_built(files, after);
		crate::ops::tags::decorate::decorate_from_store(&db, &mut listing.files).await;
		crate::ops::search::capture::decorate_store_files(&db, &mut listing.files).await;
		crate::ops::indexing::kinds::decorate_content_from_store(&db, &mut listing.files).await;
		Some(listing)
	}

	/// Serve a listing from a paired device's replicated index. `None` when
	/// no replica covers the path, which the caller reports as an error:
	/// the owner may not share it, or the device may not be known here.
	async fn list_remote_replica(
		&self,
		context: &Arc<CoreContext>,
		library_id: Uuid,
		device_slug: &str,
		path: &std::path::Path,
		after: Option<&RowKey>,
	) -> QueryResult<Option<DirectoryListingOutput>> {
		let Some(share) = crate::service::mounts::peer::share_for(context, device_slug, path).await
		else {
			return Ok(None);
		};

		let Some(mut listing) = self
			.list_arena(&share.index, path, device_slug, None, after)
			.await?
		else {
			return Ok(None);
		};
		crate::ops::tags::decorate::decorate_replica(
			context,
			library_id,
			&share,
			&mut listing.files,
		)
		.await;
		Ok(Some(listing))
	}

	/// One page of a directory an arena holds. The order is computed on
	/// small keys and only the page's rows are built as `File`s. The arena
	/// is read in short pieces under its read lock, and the uuids a listing
	/// mints are minted in short pieces under its write lock, so a large
	/// directory never holds the partition against other users for the
	/// length of the listing. `None` when the arena does not hold the
	/// directory.
	async fn list_arena(
		&self,
		index: &Arc<RwLock<Arena>>,
		dir: &Path,
		device_slug: &str,
		store: Option<Arc<SourceStore>>,
		after: Option<&RowKey>,
	) -> QueryResult<Option<DirectoryListingOutput>> {
		// Slots are renumbered only by compaction; a listing that sees one
		// mid-read starts over rather than reading other entries' slots.
		for _ in 0..4 {
			let order = match self.order_of(index, dir, store.clone()).await {
				Ok(Some(order)) => order,
				Ok(None) => return Ok(None),
				Err(Moved) => continue,
			};
			let resume = after.map_or(0, |after| order.rows.partition_point(|row| row.0 <= *after));
			let (start, end) = self.page_bounds(order.rows.len(), resume);
			let Some(files) = hydrate(
				index,
				dir,
				&order.rows[start..end],
				order.layout,
				device_slug,
			)
			.await
			else {
				continue;
			};
			let last = (end > start).then(|| &order.rows[end - 1].0);
			return Ok(Some(self.page_output(files, order.rows.len(), end, last)));
		}
		Err(QueryError::Internal(
			"the directory's index was compacted under every attempt to list it".to_string(),
		))
	}

	/// The directory's rows in listing order, as keys and slots. Reused
	/// while the arena has not changed, so pages after the first cost the
	/// page rather than the directory.
	async fn order_of(
		&self,
		index: &Arc<RwLock<Arena>>,
		dir: &Path,
		store: Option<Arc<SourceStore>>,
	) -> Result<Option<Order>, Moved> {
		let sort = self.input.sort_by;
		let folders_first = self.input.folders_first.unwrap_or(false);
		let include_hidden = self.input.include_hidden.unwrap_or(false);

		let (dir_id, ids, generation, layout) = {
			let guard = index.read().await;
			let Some((dir_id, ids)) = guard.child_ids(dir) else {
				return Ok(None);
			};
			(dir_id, ids, guard.generation(), guard.layout())
		};
		let shape = OrderShape {
			generation,
			dir: dir.to_path_buf(),
			sort,
			folders_first,
			include_hidden,
		};
		if let Some(rows) = cached_order(&shape) {
			return Ok(Some(Order { rows, layout }));
		}

		// Bundle internals are lensed out with hidden files: the package
		// browses as one opaque item. The lens reads only the parent, so
		// it answers for every child of this directory at once.
		if !include_hidden && crate::ops::indexing::lens::is_bundle_internal(&dir.join("_")) {
			return Ok(Some(Order {
				rows: Arc::new(Vec::new()),
				layout,
			}));
		}

		struct Fact {
			id: EntryId,
			kind: ArenaKind,
			/// The name the row shows, as `File::from_arena` splits it.
			name: String,
			/// The entry's own name, unique in its directory.
			exact: String,
			size: u64,
			modified: Option<i64>,
			uuid: Option<Uuid>,
		}
		let mut facts = Vec::with_capacity(ids.len());
		for chunk in ids.chunks(READ_CHUNK) {
			{
				let guard = index.read().await;
				if guard.layout() != layout {
					return Err(Moved);
				}
				for &id in chunk {
					let Some(child) = guard.child_facts(id) else {
						continue;
					};
					// A slot freed and reused between pieces may now hold an
					// entry from another directory.
					if child.parent != Some(dir_id) || (!include_hidden && child.is_hidden) {
						continue;
					}
					facts.push(Fact {
						id,
						kind: child.kind,
						name: shown_name(child.name, child.kind == ArenaKind::File),
						exact: child.name.to_string(),
						size: child.size,
						modified: child.modified_secs.map(i64::from),
						uuid: child.uuid,
					});
				}
			}
			// Let a writer queued on the lock, and other requests on this
			// worker, run between pieces.
			tokio::task::yield_now().await;
		}

		// Only a record the store knows has a capture date, and a record's
		// uuid is the one the arena already holds; an entry without one has
		// no record, so it is undated without minting it a uuid here.
		let taken = match (sort, store) {
			(DirectorySortBy::DateTaken, Some(store)) => {
				let records: Vec<Uuid> = facts
					.iter()
					.filter(|fact| fact.kind == ArenaKind::File)
					.filter_map(|fact| fact.uuid)
					.collect();
				capture_dates(&store, &records).await
			}
			_ => HashMap::new(),
		};

		let mut rows: Vec<(RowKey, EntryId)> = facts
			.into_iter()
			.map(|fact| {
				let key = row_key(
					sort,
					folders_first,
					fact.kind == ArenaKind::Directory,
					&fact.name,
					fact.size,
					fact.modified,
					fact.uuid.and_then(|id| taken.get(&id).copied()),
					fact.exact,
				);
				(key, fact.id)
			})
			.collect();
		// Keys are a total order, so an unstable sort is deterministic. A
		// million keys take a while, so the sort runs off the async workers.
		let rows = if rows.len() > READ_CHUNK {
			tokio::task::spawn_blocking(move || {
				rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
				rows
			})
			.await
			.expect("the listing sort does not panic")
		} else {
			rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
			rows
		};
		let rows = Arc::new(rows);
		remember_order(shape, rows.clone(), sort == DirectorySortBy::DateTaken);
		Ok(Some(Order { rows, layout }))
	}

	/// Sort, then cut the page out of, rows a store already built.
	fn page_built(&self, files: Vec<File>, after: Option<&RowKey>) -> DirectoryListingOutput {
		let mut rows: Vec<(RowKey, File)> = files
			.into_iter()
			.map(|file| (self.key_of_file(&file), file))
			.collect();
		rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
		let resume = after.map_or(0, |after| rows.partition_point(|row| row.0 <= *after));
		let (start, end) = self.page_bounds(rows.len(), resume);
		let total = rows.len();
		let last = (end > start).then(|| rows[end - 1].0.clone());
		let files = rows.drain(start..end).map(|(_, file)| file).collect();
		self.page_output(files, total, end, last.as_ref())
	}

	/// Where a page starts and ends among `len` rows: from `resume` (the
	/// first row after the cursor), past `offset`, for at most `limit` rows.
	fn page_bounds(&self, len: usize, resume: usize) -> (usize, usize) {
		let start = resume
			.saturating_add(self.input.offset.unwrap_or(0) as usize)
			.min(len);
		let end = match self.input.limit {
			Some(limit) => start.saturating_add(limit as usize).min(len),
			None => len,
		};
		(start, end)
	}

	fn page_output(
		&self,
		files: Vec<File>,
		total: usize,
		end: usize,
		last: Option<&RowKey>,
	) -> DirectoryListingOutput {
		let has_more = end < total;
		DirectoryListingOutput {
			files,
			total_count: total as u32,
			has_more,
			next: if has_more {
				last.map(|key| encode_cursor(key, &self.input))
			} else {
				None
			},
			..DirectoryListingOutput::empty()
		}
	}

	/// The order key of a row a store built, the same key an arena row with
	/// those facts gets.
	fn key_of_file(&self, file: &File) -> RowKey {
		use crate::domain::file::EntryKind;
		let exact = file
			.sd_path
			.path()
			.and_then(|path| path.file_name())
			.map(|name| name.to_string_lossy().into_owned())
			.unwrap_or_else(|| file.name.clone());
		row_key(
			self.input.sort_by,
			self.input.folders_first.unwrap_or(false),
			file.kind == EntryKind::Directory,
			&file.name,
			file.size,
			Some(file.modified_at.timestamp()),
			file.captured_at().map(|taken| taken.timestamp_millis()),
			exact,
		)
	}

	/// The listing as it would look after `plan`: what the plan creates
	/// appears as a row, every row it touches is named with its change, and
	/// a folder it changes inside is marked as merged into. Beneath a source
	/// the plan consumes, what the operation settles is marked as removed and
	/// what it does not stays with its reason. A plan carries paths as its
	/// caller spelled them, so the listed directory matches under both of
	/// its spellings.
	async fn overlay(
		&self,
		context: &CoreContext,
		plan: &FsPlan,
		listing: &mut DirectoryListingOutput,
	) {
		let Some(here) = self.input.path.as_local_path() else {
			return;
		};
		let mut spellings = vec![here.to_path_buf()];
		if let Some((_, spelled)) = context.volume_manager.locate_path(here).await {
			if spelled != here {
				spellings.push(spelled);
			}
		}
		let device_slug = match &self.input.path {
			SdPath::Physical { device_slug, .. } => device_slug.clone(),
			_ => String::new(),
		};

		let mut rows: BTreeMap<String, ChangeKind> = BTreeMap::new();
		let mut inside: BTreeSet<String> = BTreeSet::new();
		for planned in &plan.changes {
			if let Some((name, direct)) = planned
				.path
				.as_local_path()
				.and_then(|path| beneath(&spellings, path))
			{
				if direct {
					rows.insert(name, planned.change.clone());
				} else {
					inside.insert(name);
				}
			}
			if let ChangeKind::Move { from } = &planned.change {
				if let Some((name, direct)) = from
					.as_local_path()
					.and_then(|path| beneath(&spellings, path))
				{
					if direct {
						rows.insert(name, ChangeKind::Delete { last_copy: false });
					} else {
						inside.insert(name);
					}
				}
			}
		}
		for root in plan.roots.iter().filter(|root| root.consumes) {
			let (Some(source), Some(destination)) = (
				root.source.as_local_path(),
				root.destination.as_local_path(),
			) else {
				continue;
			};
			let Some(relative) = spellings
				.iter()
				.find_map(|dir| dir.strip_prefix(source).ok())
			else {
				continue;
			};
			let counterpart = [destination.join(relative)];
			for planned in &plan.changes {
				let Some((name, direct)) = planned
					.path
					.as_local_path()
					.and_then(|path| beneath(&counterpart, path))
				else {
					continue;
				};
				if !direct {
					inside.insert(name);
					continue;
				}
				let after = match &planned.change {
					ChangeKind::Create { .. }
					| ChangeKind::Replace { .. }
					| ChangeKind::Move { .. }
					| ChangeKind::Skip {
						reason:
							SkipReason::DuplicateCandidate
							| SkipReason::DuplicateConfirmed
							| SkipReason::Junk,
					} => ChangeKind::Delete { last_copy: false },
					ChangeKind::CreateDirectory | ChangeKind::MergeInto => ChangeKind::MergeInto,
					stays => stays.clone(),
				};
				rows.insert(name, after);
			}
		}
		for name in inside {
			rows.entry(name).or_insert(ChangeKind::MergeInto);
		}

		let present: HashSet<String> = listing
			.files
			.iter()
			.map(|file| match &file.extension {
				Some(extension) => format!("{}.{extension}", file.name).to_lowercase(),
				None => file.name.to_lowercase(),
			})
			.collect();
		let ghosts: Vec<File> = rows
			.iter()
			.filter_map(|(name, change)| {
				let (size, directory) = match change {
					ChangeKind::Create { size } => (*size, false),
					ChangeKind::CreateDirectory => (0, true),
					ChangeKind::Move { .. } => (0, false),
					_ => return None,
				};
				if present.contains(&name.to_lowercase()) {
					return None;
				}
				let sd_path = SdPath::Physical {
					device_slug: device_slug.clone(),
					path: here.join(name),
				};
				Some(File::planned(sd_path, size, directory))
			})
			.collect();
		if !ghosts.is_empty() {
			listing.total_count += ghosts.len() as u32;
			listing.files.extend(ghosts);
			self.sort_files(&mut listing.files);
		}
		listing.overlay = rows
			.into_iter()
			.map(|(name, change)| OverlaidRow { name, change })
			.collect();
	}

	fn sort_files(&self, files: &mut Vec<File>) {
		use crate::domain::file::EntryKind;

		let folders_first = self.input.folders_first.unwrap_or(false);

		files.sort_by(|a, b| {
			// Folders first if enabled
			if folders_first {
				let a_is_dir = matches!(a.kind, EntryKind::Directory);
				let b_is_dir = matches!(b.kind, EntryKind::Directory);
				if a_is_dir != b_is_dir {
					return b_is_dir.cmp(&a_is_dir); // Directories first
				}
			}

			// Then apply sort order
			match self.input.sort_by {
				DirectorySortBy::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
				DirectorySortBy::Modified => b.modified_at.cmp(&a.modified_at),
				DirectorySortBy::Size => b.size.cmp(&a.size),
				// Dated files newest first, then the undated ones by name.
				DirectorySortBy::DateTaken => match (a.captured_at(), b.captured_at()) {
					(Some(a), Some(b)) => b.cmp(&a),
					(Some(_), None) => std::cmp::Ordering::Less,
					(None, Some(_)) => std::cmp::Ordering::Greater,
					(None, None) => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
				},
				DirectorySortBy::Type => {
					// Sort by kind (directories first), then name
					if !folders_first {
						let a_is_dir = matches!(a.kind, EntryKind::Directory);
						let b_is_dir = matches!(b.kind, EntryKind::Directory);
						if a_is_dir != b_is_dir {
							return b_is_dir.cmp(&a_is_dir);
						}
					}
					a.name.to_lowercase().cmp(&b.name.to_lowercase())
				}
			}
		});
	}
}

crate::register_library_query!(DirectoryListingQuery, "files.directory_listing");

/// Children read per hold of the partition's read lock.
const READ_CHUNK: usize = 4_096;
/// Rows the order cache keeps across every directory it remembers.
const ORDER_CACHE_ROWS: usize = 2_000_000;
/// How long an order built from store data the arena does not track
/// (capture dates) is trusted.
const VOLATILE_ORDER_FOR: Duration = Duration::from_secs(5);

/// A row's place in a listing: every sort's key, then the shown name, then
/// the entry's exact name, which is unique in its directory and exists
/// without minting anything. Every pair of rows compares unequal, so a page
/// boundary is one point in the order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RowKey {
	/// 0 for a directory when directories lead, 1 otherwise.
	folder: u8,
	/// 1 for a row without the date a capture order sorts by.
	tier: u8,
	/// The sort's own value, arranged so ascending is the listing order.
	rank: i128,
	/// The shown name, lowercased.
	name: String,
	/// The entry's own name, as the walk read it.
	exact: String,
}

/// The key of a row with these facts, for `sort`.
#[allow(clippy::too_many_arguments)]
fn row_key(
	sort: DirectorySortBy,
	folders_first: bool,
	is_directory: bool,
	name: &str,
	size: u64,
	modified_secs: Option<i64>,
	taken_ms: Option<i64>,
	exact: String,
) -> RowKey {
	let directories_lead = folders_first || sort == DirectorySortBy::Type;
	let folder = u8::from(directories_lead && !is_directory);
	let (tier, rank) = match sort {
		DirectorySortBy::Name | DirectorySortBy::Type => (0, 0),
		// Newest first. A row without a time reads as the current time, as
		// its `File` does.
		DirectorySortBy::Modified => (0, -i128::from(modified_secs.unwrap_or(i64::MAX))),
		DirectorySortBy::Size => (0, -i128::from(size)),
		// Dated rows newest first, then the undated ones by name.
		DirectorySortBy::DateTaken => match taken_ms {
			Some(taken) => (0, -i128::from(taken)),
			None => (1, 0),
		},
	};
	RowKey {
		folder,
		tier,
		rank,
		name: name.to_lowercase(),
		exact,
	}
}

/// The name a row shows: a file's stem, anything else's whole name, as
/// `File::from_arena` splits it.
fn shown_name(name: &str, is_file: bool) -> String {
	if is_file {
		Path::new(name)
			.file_stem()
			.and_then(|stem| stem.to_str())
			.unwrap_or(name)
			.to_string()
	} else {
		name.to_string()
	}
}

fn sort_tag(sort: DirectorySortBy) -> u8 {
	match sort {
		DirectorySortBy::Name => 0,
		DirectorySortBy::Modified => 1,
		DirectorySortBy::Size => 2,
		DirectorySortBy::Type => 3,
		DirectorySortBy::DateTaken => 4,
	}
}

/// A cursor: the last row's key, with the order it belongs to. Opaque to
/// clients.
fn encode_cursor(key: &RowKey, input: &DirectoryListingInput) -> String {
	// Both names may hold the separator, so the first is length-prefixed
	// and the second runs to the end.
	let raw = format!(
		"2|{}|{}|{}|{}|{}|{}|{}{}",
		sort_tag(input.sort_by),
		u8::from(input.folders_first.unwrap_or(false)),
		key.folder,
		key.tier,
		key.rank,
		key.name.len(),
		key.name,
		key.exact,
	);
	URL_SAFE_NO_PAD.encode(raw)
}

fn decode_cursor(cursor: &str, input: &DirectoryListingInput) -> QueryResult<RowKey> {
	let invalid =
		|| QueryError::InvalidInput("the after cursor is not one this listing gave".to_string());
	let raw = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| invalid())?;
	let raw = String::from_utf8(raw).map_err(|_| invalid())?;
	let parts: Vec<&str> = raw.splitn(8, '|').collect();
	let [version, sort, folders_first, folder, tier, rank, name_len, names] = parts[..] else {
		return Err(invalid());
	};
	if version != "2" {
		return Err(invalid());
	}
	if sort != sort_tag(input.sort_by).to_string()
		|| folders_first != u8::from(input.folders_first.unwrap_or(false)).to_string()
	{
		return Err(QueryError::InvalidInput(
			"the after cursor belongs to another sort; start from the first page".to_string(),
		));
	}
	let name_len: usize = name_len.parse().map_err(|_| invalid())?;
	if !names.is_char_boundary(name_len) {
		return Err(invalid());
	}
	let (name, exact) = names.split_at(name_len);
	Ok(RowKey {
		folder: folder.parse().map_err(|_| invalid())?,
		tier: tier.parse().map_err(|_| invalid())?,
		rank: rank.parse().map_err(|_| invalid())?,
		name: name.to_string(),
		exact: exact.to_string(),
	})
}

/// A directory's rows in listing order, with the slot numbering they were
/// read under.
struct Order {
	rows: Arc<Vec<(RowKey, EntryId)>>,
	layout: u64,
}

/// The arena renumbered its slots while a listing read it in pieces.
struct Moved;

/// What a computed order depends on. The generation is process-unique, so
/// it also names the arena.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OrderShape {
	generation: u64,
	dir: PathBuf,
	sort: DirectorySortBy,
	folders_first: bool,
	include_hidden: bool,
}

impl OrderShape {
	fn same_listing(&self, other: &Self) -> bool {
		self.dir == other.dir
			&& self.sort == other.sort
			&& self.folders_first == other.folders_first
			&& self.include_hidden == other.include_hidden
	}
}

struct CachedOrder {
	shape: OrderShape,
	rows: Arc<Vec<(RowKey, EntryId)>>,
	at: Instant,
	/// Built from data the arena's generation does not cover.
	volatile: bool,
}

/// Recently computed orders, most recent first, bounded by total rows.
static ORDERS: LazyLock<parking_lot::Mutex<VecDeque<CachedOrder>>> =
	LazyLock::new(|| parking_lot::Mutex::new(VecDeque::new()));

fn cached_order(shape: &OrderShape) -> Option<Arc<Vec<(RowKey, EntryId)>>> {
	let mut orders = ORDERS.lock();
	let at = orders.iter().position(|cached| cached.shape == *shape)?;
	let cached = orders.remove(at)?;
	if cached.volatile && cached.at.elapsed() > VOLATILE_ORDER_FOR {
		return None;
	}
	let rows = cached.rows.clone();
	orders.push_front(cached);
	Some(rows)
}

fn remember_order(shape: OrderShape, rows: Arc<Vec<(RowKey, EntryId)>>, volatile: bool) {
	let mut orders = ORDERS.lock();
	// An order of the same listing under an older generation is stale.
	orders.retain(|cached| !cached.shape.same_listing(&shape));
	orders.push_front(CachedOrder {
		shape,
		rows,
		at: Instant::now(),
		volatile,
	});
	let mut total: usize = orders.iter().map(|cached| cached.rows.len()).sum();
	while total > ORDER_CACHE_ROWS && orders.len() > 1 {
		if let Some(evicted) = orders.pop_back() {
			total -= evicted.rows.len();
		}
	}
}

/// The capture time of each record the store has one for, in milliseconds.
async fn capture_dates(store: &SourceStore, records: &[Uuid]) -> HashMap<Uuid, i64> {
	match sd_store::image_facets_for_records(store.db().pool(), records).await {
		Ok(facets) => facets
			.into_iter()
			.filter_map(|(record, facet)| {
				let taken = ImageMediaData::from_facet(record, &facet)?.date_taken?;
				Some((record, taken.timestamp_millis()))
			})
			.collect(),
		Err(error) => {
			tracing::warn!(source = %store.id(), %error, "capture dates unavailable for listing");
			HashMap::new()
		}
	}
}

/// Build the `File`s of a page, reading the arena in short pieces. Only the
/// page's rows that never had a uuid get one, under a write lock held for
/// that piece alone. A row whose entry left in between is dropped. `None`
/// when the arena renumbered its slots since the order was read.
async fn hydrate(
	index: &Arc<RwLock<Arena>>,
	dir: &Path,
	rows: &[(RowKey, EntryId)],
	layout: u64,
	device_slug: &str,
) -> Option<Vec<File>> {
	// A slot freed and reused since the order was read holds another
	// entry; the path says whether it is still the row's.
	let same = |path: &Path, key: &RowKey| {
		path.parent() == Some(dir)
			&& path.file_name().map(|name| name.to_string_lossy())
				== Some(key.exact.as_str().into())
	};
	let mut files = Vec::with_capacity(rows.len());
	for chunk in rows.chunks(READ_CHUNK) {
		let mut held: Vec<(EntryId, _)> = {
			let guard = index.read().await;
			if guard.layout() != layout {
				return None;
			}
			chunk
				.iter()
				.filter_map(|(key, id)| {
					let entry = guard.entry_at(*id)?;
					same(&entry.path, key).then_some((*id, entry))
				})
				.collect()
		};
		let missing: Vec<EntryId> = held
			.iter()
			.filter(|(_, entry)| entry.uuid.is_none())
			.map(|(id, _)| *id)
			.collect();
		if !missing.is_empty() {
			let minted = {
				let mut guard = index.write().await;
				if guard.layout() != layout {
					return None;
				}
				guard.assign_uuids(&missing)
			};
			let minted: HashMap<EntryId, Option<Uuid>> = missing.into_iter().zip(minted).collect();
			for (id, entry) in &mut held {
				if entry.uuid.is_none() {
					entry.uuid = minted.get(id).copied().flatten();
				}
			}
		}
		for (_, entry) in held {
			let Some(uuid) = entry.uuid else {
				continue;
			};
			let sd_path = SdPath::Physical {
				device_slug: device_slug.to_string(),
				path: entry.path.clone(),
			};
			let mut file = File::from_arena(uuid, &entry.metadata, sd_path);
			file.content_kind = entry.content_kind;
			// Directories report their subtree rollup rather than the
			// directory entry's own on-disk size.
			if entry.metadata.kind == ArenaKind::Directory {
				file.size = entry.subtree_bytes;
			}
			files.push(file);
		}
		tokio::task::yield_now().await;
	}
	Some(files)
}

/// The first name of `path` beneath any of `dirs`, and whether that name is
/// all that remains of it.
fn beneath(dirs: &[PathBuf], path: &Path) -> Option<(String, bool)> {
	dirs.iter().find_map(|dir| {
		let mut parts = path.strip_prefix(dir).ok()?.components();
		let first = parts.next()?;
		Some((
			first.as_os_str().to_string_lossy().into_owned(),
			parts.next().is_none(),
		))
	})
}

#[cfg(test)]
mod tests {
	use sd_store::file::FileKind;

	use super::*;
	use crate::{
		domain::SdPathBatch,
		infra::action::preflight::PreviewableAction,
		ops::files::{
			fixture::{Fixture, T},
			merge::{action::FileMergeAction, FileMergeInput, MergeConflictPolicy},
			plan::SkipReason,
		},
	};

	async fn list(
		fixture: &Fixture,
		path: &std::path::Path,
		overlay: Uuid,
	) -> DirectoryListingOutput {
		let mut query = DirectoryListingQuery::new(SdPath::local(path));
		query.input.overlay = Some(overlay);
		query
			.execute(fixture.core.context.clone(), fixture.session())
			.await
			.expect("listed")
	}

	/// Opening a folder whose open never answers, as one behind a macOS
	/// privacy prompt nobody answers: the listing says it waits on
	/// permission instead of hanging or showing an empty folder, a second
	/// look starts no second open, and the folder lists once it answers.
	#[tokio::test(flavor = "multi_thread")]
	async fn a_folder_that_never_opens_lists_as_waiting_on_permission() {
		use crate::ops::indexing::phases::discovery::held;
		use crate::ops::indexing::reconcile::READ_BOUND;
		use std::time::{Duration, Instant};

		let fixture = Fixture::new().await;
		let desktop = fixture.source.join("Desktop");
		std::fs::create_dir(&desktop).expect("mkdir");
		std::fs::write(desktop.join("note.txt"), "note").expect("write");
		held::hold(&desktop);
		let listing = || async {
			tokio::time::timeout(
				READ_BOUND * 3,
				DirectoryListingQuery::new(SdPath::local(&desktop))
					.execute(fixture.core.context.clone(), fixture.session()),
			)
			.await
			.expect("the listing answered")
			.expect("listed")
		};

		let (first, alongside) = tokio::join!(listing(), listing());
		assert!(first.awaiting_permission, "the folder waits on permission");
		assert!(alongside.awaiting_permission);
		assert!(first.files.is_empty());

		let started = Instant::now();
		let second = listing().await;
		assert!(second.awaiting_permission);
		assert!(
			started.elapsed() < READ_BOUND / 2,
			"a second look waited {:?} on a second open",
			started.elapsed()
		);

		held::release(&desktop);
		tokio::time::timeout(READ_BOUND * 3, async {
			loop {
				let now = listing().await;
				if !now.awaiting_permission && now.files.iter().any(|file| file.name == "note") {
					break;
				}
				tokio::time::sleep(Duration::from_millis(200)).await;
			}
		})
		.await
		.expect("the folder lists once its open answers");
	}

	async fn run(fixture: &Fixture, path: SdPath) -> QueryResult<DirectoryListingOutput> {
		DirectoryListingQuery::new(path)
			.execute(fixture.core.context.clone(), fixture.session())
			.await
	}

	fn names(listing: &DirectoryListingOutput) -> Vec<String> {
		let mut names: Vec<String> = listing.files.iter().map(|file| file.name.clone()).collect();
		names.sort();
		names
	}

	/// A request aimed at a paired device reaches it with the path spelled
	/// `"local"`, the placeholder each device reads as itself. It lists the
	/// same items as the device's own slug does, and files come back
	/// carrying the device's canonical slug rather than the placeholder.
	#[tokio::test]
	async fn a_listing_naming_this_device_by_placeholder_lists_its_directory() {
		let fixture = Fixture::new().await;
		let file = FileKind::File;
		let entries = [
			("a.txt", file, 1, T, Some("a"), None, None),
			("b.txt", file, 2, T, Some("b"), None, None),
		];
		fixture.materialize(&fixture.source, &entries);

		// A folder no index covers is walked on demand, and the walk
		// answers shortly after the first look: poll until it has.
		let listed = |path: SdPath| {
			let fixture = &fixture;
			async move {
				tokio::time::timeout(std::time::Duration::from_secs(30), async {
					loop {
						let listing = run(fixture, path.clone()).await.expect("listed");
						if listing.files.len() == 2 {
							return listing;
						}
						tokio::time::sleep(std::time::Duration::from_millis(100)).await;
					}
				})
				.await
				.expect("the directory listed its two files")
			}
		};
		let by_slug = listed(SdPath::local(&fixture.source)).await;
		let by_placeholder = listed(SdPath::physical(
			"local".to_string(),
			fixture.source.clone(),
		))
		.await;

		assert_eq!(names(&by_slug), ["a", "b"]);
		assert_eq!(names(&by_placeholder), names(&by_slug));
		let slug = crate::device::get_current_device_slug();
		for file in &by_placeholder.files {
			assert!(
				matches!(&file.sd_path, SdPath::Physical { device_slug, .. } if *device_slug == slug),
				"{:?} is not spelled with the device's slug",
				file.sd_path
			);
		}
	}

	/// A directory with nothing in it lists as empty, without an error,
	/// however the request names the device it is on.
	#[tokio::test]
	async fn a_real_empty_directory_lists_empty_without_error() {
		let fixture = Fixture::new().await;
		let empty = fixture.source.join("empty");
		std::fs::create_dir(&empty).expect("mkdir");

		for path in [
			SdPath::local(&empty),
			SdPath::physical("local".to_string(), empty.clone()),
		] {
			let listing = run(&fixture, path)
				.await
				.expect("an empty directory is not an error");
			assert!(listing.files.is_empty());
			assert_eq!(listing.total_count, 0);
		}
	}

	/// A device with no replica here, because it is not paired or does not
	/// share the path, is an error that says so. It used to read as an
	/// empty directory, which a real empty directory also does.
	#[tokio::test]
	async fn an_unknown_device_lists_as_an_error_not_an_empty_directory() {
		let fixture = Fixture::new().await;
		std::fs::write(fixture.source.join("a.txt"), "a").expect("write");

		let listing = run(
			&fixture,
			SdPath::physical("no-such-device".to_string(), fixture.source.clone()),
		)
		.await;
		let Err(QueryError::InvalidInput(message)) = listing else {
			panic!("an unknown device must be an error, got {listing:?}");
		};
		assert!(message.contains("no-such-device"), "{message}");
	}

	/// The wrong-device request: a path stamped with another device's slug
	/// (what a caller's own `SdPath::local` is on the peer) is not served
	/// from this device's disk, and not answered with an empty listing. The
	/// directory exists here, so a silent fall-back would list it.
	#[tokio::test]
	async fn a_path_stamped_with_another_devices_slug_is_not_served_from_this_disk() {
		let fixture = Fixture::new().await;
		std::fs::write(fixture.source.join("a.txt"), "a").expect("write");
		let other = format!("not-{}", crate::device::get_current_device_slug());

		let listing = run(
			&fixture,
			SdPath::physical(other.clone(), fixture.source.clone()),
		)
		.await;
		assert!(
			matches!(&listing, Err(QueryError::InvalidInput(m)) if m.contains(&other)),
			"another device's path must be an explicit error, got {listing:?}"
		);
	}

	fn row<'a>(listing: &'a DirectoryListingOutput, name: &str) -> Option<&'a ChangeKind> {
		listing
			.overlay
			.iter()
			.find(|row| row.name == name)
			.map(|row| &row.change)
	}

	/// A listing of `dir` with the paging fields set.
	async fn page(
		fixture: &Fixture,
		dir: &std::path::Path,
		sort_by: DirectorySortBy,
		folders_first: bool,
		limit: Option<u32>,
		offset: Option<u32>,
		after: Option<String>,
	) -> QueryResult<DirectoryListingOutput> {
		let mut query = DirectoryListingQuery::new(SdPath::local(dir));
		query.input.sort_by = sort_by;
		query.input.folders_first = Some(folders_first);
		query.input.limit = limit;
		query.input.offset = offset;
		query.input.after = after;
		query
			.execute(fixture.core.context.clone(), fixture.session())
			.await
	}

	/// A folder of files with varied names, sizes and a few directories,
	/// walked into the arena.
	async fn walked_folder(fixture: &Fixture, files: usize) -> std::path::PathBuf {
		let dir = fixture.source.join("many");
		std::fs::create_dir(&dir).expect("mkdir");
		for i in 0..files {
			// Stems that differ only in case tie on the lowercased name; the
			// extensions differ so a case-insensitive volume keeps both.
			let name = match i % 3 {
				0 => format!("File_{:03}.txt", i / 3),
				1 => format!("file_{:03}.DAT", i / 3),
				_ => format!("other-{i}.bin"),
			};
			std::fs::write(dir.join(name), vec![b'x'; i % 7]).expect("write");
		}
		for name in ["Zeta", "alpha", "mid"] {
			std::fs::create_dir(dir.join(name)).expect("mkdir");
		}
		let expected = (files + 3) as u32;
		let seen = std::sync::Mutex::new((0u32, 0usize, false));
		let walked = tokio::time::timeout(std::time::Duration::from_secs(60), async {
			loop {
				let listing = page(
					fixture,
					&dir,
					DirectorySortBy::Name,
					false,
					Some(1),
					None,
					None,
				)
				.await
				.expect("listed");
				*seen.lock().unwrap() = (
					listing.total_count,
					listing.files.len(),
					listing.awaiting_permission,
				);
				if listing.total_count == expected {
					return;
				}
				tokio::time::sleep(std::time::Duration::from_millis(100)).await;
			}
		})
		.await;
		assert!(
			walked.is_ok(),
			"the folder was not walked; last (total, rows, awaiting) = {:?}, expected {expected}",
			seen.lock().unwrap()
		);
		dir
	}

	fn ids(listing: &DirectoryListingOutput) -> Vec<Uuid> {
		listing.files.iter().map(|file| file.id).collect()
	}

	/// Paging by cursor and by offset gives the full listing's rows, in its
	/// order, once each, with an exact total on every page, for every sort.
	#[tokio::test(flavor = "multi_thread")]
	async fn pages_cover_the_full_listing_in_its_order() {
		let fixture = Fixture::new().await;
		let dir = walked_folder(&fixture, 120).await;
		let total = 123u32;

		for sort in [
			DirectorySortBy::Name,
			DirectorySortBy::Modified,
			DirectorySortBy::Size,
			DirectorySortBy::Type,
			DirectorySortBy::DateTaken,
		] {
			for folders_first in [false, true] {
				let full = page(&fixture, &dir, sort, folders_first, None, None, None)
					.await
					.expect("full");
				assert_eq!(full.total_count, total);
				assert_eq!(full.files.len(), total as usize);
				assert!(!full.has_more && full.next.is_none());
				let full = ids(&full);
				let unique: HashSet<Uuid> = full.iter().copied().collect();
				assert_eq!(unique.len(), full.len(), "{sort:?}: an id listed twice");

				// The same call twice gives the same order.
				let again = page(&fixture, &dir, sort, folders_first, None, None, None)
					.await
					.expect("again");
				assert_eq!(ids(&again), full, "{sort:?}: the order is not stable");

				let mut by_cursor = Vec::new();
				let mut after = None;
				loop {
					let listing = page(&fixture, &dir, sort, folders_first, Some(17), None, after)
						.await
						.expect("page");
					assert_eq!(listing.total_count, total);
					by_cursor.extend(ids(&listing));
					assert_eq!(listing.has_more, listing.next.is_some());
					match listing.next {
						Some(next) => after = Some(next),
						None => break,
					}
				}
				assert_eq!(
					by_cursor, full,
					"{sort:?} folders_first={folders_first}: cursor pages"
				);

				let mut by_offset = Vec::new();
				for start in (0..total).step_by(25) {
					let listing = page(
						&fixture,
						&dir,
						sort,
						folders_first,
						Some(25),
						Some(start),
						None,
					)
					.await
					.expect("page");
					assert_eq!(listing.total_count, total);
					assert_eq!(listing.has_more, start + 25 < total);
					by_offset.extend(ids(&listing));
				}
				assert_eq!(
					by_offset, full,
					"{sort:?} folders_first={folders_first}: offset pages"
				);
			}
		}
	}

	/// A caller that sends neither field gets what it always did: the first
	/// `limit` rows of the sorted directory, the whole count, and whether
	/// more remain.
	#[tokio::test(flavor = "multi_thread")]
	async fn a_listing_without_paging_fields_is_the_first_rows() {
		let fixture = Fixture::new().await;
		let dir = walked_folder(&fixture, 30).await;

		let full = page(
			&fixture,
			&dir,
			DirectorySortBy::Type,
			false,
			None,
			None,
			None,
		)
		.await
		.expect("full");
		let capped = page(
			&fixture,
			&dir,
			DirectorySortBy::Type,
			false,
			Some(10),
			None,
			None,
		)
		.await
		.expect("capped");
		assert_eq!(capped.total_count, 33);
		assert!(capped.has_more);
		assert_eq!(ids(&capped), ids(&full)[..10]);
		// Directories lead a type order, by name.
		let leading: Vec<&str> = full.files[..3]
			.iter()
			.map(|file| file.name.as_str())
			.collect();
		assert_eq!(leading, ["alpha", "mid", "Zeta"]);
	}

	/// A cursor resumes after the row it names even when rows are added
	/// ahead of it, and is refused under another sort or when malformed.
	#[tokio::test(flavor = "multi_thread")]
	async fn a_cursor_keeps_its_place_and_belongs_to_its_sort() {
		let fixture = Fixture::new().await;
		let dir = walked_folder(&fixture, 30).await;

		let first = page(
			&fixture,
			&dir,
			DirectorySortBy::Name,
			false,
			Some(10),
			None,
			None,
		)
		.await
		.expect("first");
		let next = first.next.clone().expect("a cursor");
		let second = page(
			&fixture,
			&dir,
			DirectorySortBy::Name,
			false,
			Some(10),
			None,
			Some(next.clone()),
		)
		.await
		.expect("second");
		let full = page(
			&fixture,
			&dir,
			DirectorySortBy::Name,
			false,
			None,
			None,
			None,
		)
		.await
		.expect("full");
		assert_eq!(ids(&second), ids(&full)[10..20]);

		let other = page(
			&fixture,
			&dir,
			DirectorySortBy::Size,
			false,
			Some(10),
			None,
			Some(next.clone()),
		)
		.await;
		assert!(
			matches!(other, Err(QueryError::InvalidInput(_))),
			"{other:?}"
		);
		let other = page(
			&fixture,
			&dir,
			DirectorySortBy::Name,
			true,
			Some(10),
			None,
			Some(next.clone()),
		)
		.await;
		assert!(
			matches!(other, Err(QueryError::InvalidInput(_))),
			"{other:?}"
		);
		let garbage = page(
			&fixture,
			&dir,
			DirectorySortBy::Name,
			false,
			Some(10),
			None,
			Some("nope".into()),
		)
		.await;
		assert!(
			matches!(garbage, Err(QueryError::InvalidInput(_))),
			"{garbage:?}"
		);

		// Rows that sort before the cursor do not move the page.
		let mut changed = DirectoryListingQuery::new(SdPath::local(&dir));
		changed.input.sort_by = DirectorySortBy::Name;
		{
			let cache = fixture.core.context.volume_index();
			let index = cache.get_for_search(&dir).expect("arena");
			let mut index = index.write().await;
			let path = dir.join("aaa_new.txt");
			std::fs::write(&path, "n").expect("write");
			let metadata = crate::ops::indexing::metadata::EntryMetadata {
				path: path.clone(),
				kind: ArenaKind::File,
				size: 1,
				modified: None,
				accessed: None,
				created: None,
				inode: None,
				permissions: None,
				uid: None,
				gid: None,
				link_target: None,
				is_hidden: false,
			};
			index
				.add_entries_batch(vec![(path, None, metadata)])
				.expect("added");
		}
		let resumed = page(
			&fixture,
			&dir,
			DirectorySortBy::Name,
			false,
			Some(10),
			None,
			Some(next),
		)
		.await
		.expect("resumed");
		assert_eq!(resumed.total_count, 34);
		assert_eq!(ids(&resumed), ids(&second));
	}

	/// Names holding the cursor's separator survive the round trip.
	#[test]
	fn cursors_round_trip() {
		let input = DirectoryListingQuery::new(SdPath::local("/tmp")).input;
		for name in ["plain", "with|bar", "||", "", "ünïcødé|x"] {
			let key = row_key(
				input.sort_by,
				false,
				false,
				name,
				9,
				Some(-5),
				None,
				format!("{name}.Exact|"),
			);
			let back = decode_cursor(&encode_cursor(&key, &input), &input).expect("decodes");
			assert_eq!(back, key);
		}
	}

	/// Names that differ only in case order by lowercased name, then exact name,
	/// in every sort where the name breaks a tie. The order is fixed, never the
	/// arena's.
	#[test]
	fn names_differing_only_in_case_sort_lowercased_then_exact() {
		let exact = ["b.txt", "a.txt", "B.txt", "A.txt"];
		for sort in [
			DirectorySortBy::Name,
			DirectorySortBy::Type,
			DirectorySortBy::Modified,
			DirectorySortBy::Size,
			DirectorySortBy::DateTaken,
		] {
			// Equal size, time and capture date, so only the name decides.
			let mut keys: Vec<RowKey> = exact
				.iter()
				.map(|name| {
					let shown = shown_name(name, true);
					row_key(
						sort,
						false,
						false,
						&shown,
						7,
						Some(100),
						None,
						name.to_string(),
					)
				})
				.collect();
			keys.sort();
			let order: Vec<&str> = keys.iter().map(|key| key.exact.as_str()).collect();
			assert_eq!(order, ["A.txt", "a.txt", "B.txt", "b.txt"], "sort {sort:?}");
		}
	}

	/// Through a plan's handle a listing is the directory after the
	/// operation: the destination grows what the plan creates, a folder the
	/// plan continues into is marked, and a consumed source shows what
	/// leaves it and what stays with its reason.
	#[tokio::test]
	async fn an_overlaid_listing_is_the_directory_after_the_plan() {
		let fixture = Fixture::new().await;
		let file = FileKind::File;
		let source = [
			("new.txt", file, 7, T, Some("n"), None, None),
			("diff.txt", file, 3, T, Some("d1"), None, None),
			("sub/inner.txt", file, 2, T, Some("i"), None, None),
		];
		let destination = [
			("diff.txt", file, 5, T, Some("d2"), None, None),
			("sub", FileKind::Directory, 0, T, None, None, None),
		];
		fixture.materialize(&fixture.source, &source);
		fixture.index(&fixture.source, &source).await;
		fixture.materialize(&fixture.destination, &destination);
		fixture.index(&fixture.destination, &destination).await;

		let input = FileMergeInput {
			sources: SdPathBatch {
				paths: vec![SdPath::local(&fixture.source)],
			},
			destination: SdPath::local(&fixture.destination),
			on_conflict: MergeConflictPolicy::Skip,
			consume_sources: true,
			remove_extras: false,
		};
		let plan = FileMergeAction::preview(input, &fixture.preview())
			.await
			.expect("planned");
		let handle = plan.handle.expect("retained");

		let after = list(&fixture, &fixture.destination, handle).await;
		assert_eq!(
			row(&after, "new.txt"),
			Some(&ChangeKind::Create { size: 7 })
		);
		assert_eq!(
			row(&after, "diff.txt"),
			Some(&ChangeKind::Skip {
				reason: SkipReason::Policy
			})
		);
		assert_eq!(row(&after, "sub"), Some(&ChangeKind::MergeInto));
		let ghost = after
			.files
			.iter()
			.find(|file| file.name == "new" && file.extension.as_deref() == Some("txt"))
			.expect("a planned create is a row");
		assert_eq!(ghost.size, 7);
		assert_eq!(
			ghost.sd_path,
			SdPath::local(fixture.destination.join("new.txt"))
		);

		let source_after = list(&fixture, &fixture.source, handle).await;
		assert_eq!(
			row(&source_after, "new.txt"),
			Some(&ChangeKind::Delete { last_copy: false })
		);
		assert_eq!(
			row(&source_after, "diff.txt"),
			Some(&ChangeKind::Skip {
				reason: SkipReason::Policy
			})
		);
		assert_eq!(row(&source_after, "sub"), Some(&ChangeKind::MergeInto));

		let mut lapsed = DirectoryListingQuery::new(SdPath::local(&fixture.destination));
		lapsed.input.overlay = Some(Uuid::new_v4());
		let lapsed = lapsed
			.execute(fixture.core.context.clone(), fixture.session())
			.await;
		assert!(matches!(lapsed, Err(QueryError::InvalidInput(_))));
	}
}
