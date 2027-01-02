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
	sync::Arc,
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
	// A row that leaves the directory while its page is built sends the
	// listing back once for a fresh order; if the directory changes again
	// in that window the count is the order's less the rows the page lost,
	// and the page may hold fewer than `limit` rows.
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
		use crate::ops::indexing::{
			volume_index::BrowseClaim, IndexScope, IndexerJob, IndexerJobConfig,
		};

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
		let local_path = context
			.volume_index()
			.spelled_path(&context.volume_manager, &local_path)
			.await;

		let cache = context.volume_index();

		// A registered source that hasn't been touched this session restores
		// from its snapshot here — including detached drives, whose indexes
		// serve read-only.
		cache.ensure_restored(&local_path).await;

		// Read before the arena, so a walk that finishes while this looks is told
		// apart from one that finished and left nothing to serve.
		let was_walked = cache.is_indexed(&local_path);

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
			if let Some(listing) = self.list_from_store(&context, &local_path, after).await? {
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
		// does; a browse dispatched into that tree would only race the fill.
		if cache.is_filling_from_store(&local_path) {
			if let Some(listing) = self.list_from_store(&context, &local_path, after).await? {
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

		// A folder a new partition is still taking over resolves to scratch,
		// and a walk dispatched there would be dropped with the scratch copy.
		// The partition may answer for the folder once the handoff is over, so
		// the listing starts again. The same goes for a store refill about to
		// clear the copy: a walk started before it would be cleared too.
		if cache.handed_over(&local_path).await {
			return Box::pin(self.query_arena_directory_impl(context.clone(), library_id, after))
				.await;
		}

		#[cfg(test)]
		crate::ops::indexing::job::held::wait(
			&local_path,
			crate::ops::indexing::job::held::Stage::Claim,
		)
		.await;

		// Get library to dispatch indexer job
		if let Some(library) = context.get_library(library_id).await {
			// Claim the walk, unless another browse got here first: its walk
			// either still delivers the folder or has just finished it.
			let walk = match cache.claim_browse(&local_path, was_walked) {
				BrowseClaim::Walk(walk) => walk,
				BrowseClaim::Walking => return Ok(DirectoryListingOutput::empty()),
				BrowseClaim::Walked => {
					return Box::pin(self.query_arena_directory_impl(
						context.clone(),
						library_id,
						after,
					))
					.await;
				}
			};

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

			// Nothing is cleared first: this walk reads one level at a time
			// and would not put back what lies below. It drops what its reads
			// find gone instead.
			indexer_job.set_walk(walk, false);
			indexer_job.refresh_held_folders();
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
					// The claim went with the job, so the next browse tries again.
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
	) -> QueryResult<Option<DirectoryListingOutput>> {
		let Some((db, root, children)) = self.store_rows(context, local_path).await else {
			return Ok(None);
		};
		// The store's rows carry their image facet, so a capture order keys
		// on the dates the rows already hold.
		let mut listing = self.page_store(local_path, root, children, after).await?;
		crate::ops::tags::decorate::decorate_from_store(&db, &mut listing.files).await;
		crate::ops::search::capture::decorate_store_files(&db, &mut listing.files).await;
		crate::ops::indexing::kinds::decorate_content_from_store(&db, &mut listing.files).await;
		Ok(Some(listing))
	}

	/// Every row the source's store holds for `local_path`, as the store
	/// reads them, with the store they came from and the source's root.
	async fn store_rows(
		&self,
		context: &Arc<CoreContext>,
		local_path: &std::path::Path,
	) -> Option<(Arc<sd_store::SourceDb>, PathBuf, Vec<sd_store::FsEntry>)> {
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
		Some((db, source.root.clone(), children))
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
		// A page that lost rows to a change after its order was read asks
		// once more, so its count and its rows agree.
		let mut recounted = false;
		for _ in 0..4 {
			let order = match self.order_of(index, dir, store.clone()).await {
				Ok(Some(order)) => order,
				Ok(None) => return Ok(None),
				Err(OrderMiss::Moved) => {
					#[cfg(test)]
					probe::bump(dir, |counts| counts.moved += 1);
					continue;
				}
				Err(OrderMiss::Failed(error)) => return Err(error),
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
				#[cfg(test)]
				probe::bump(dir, |counts| counts.moved += 1);
				continue;
			};
			let lost = (end - start) - files.len();
			if lost > 0 && !recounted {
				recounted = true;
				#[cfg(test)]
				probe::bump(dir, |counts| counts.recounts += 1);
				continue;
			}
			let last = (end > start).then(|| &order.rows[end - 1].0);
			let mut listing = self.page_output(files, order.rows.len(), end, last);
			listing.total_count -= lost as u32;
			return Ok(Some(listing));
		}
		Err(QueryError::Internal(
			"the directory's index was compacted under every attempt to list it".to_string(),
		))
	}

	/// The directory's rows in listing order, as keys and slots. Reused
	/// while the directory's own children have not changed, so pages after
	/// the first cost the page rather than the directory, even while the
	/// rest of the partition is being written.
	async fn order_of(
		&self,
		index: &Arc<RwLock<Arena>>,
		dir: &Path,
		store: Option<Arc<SourceStore>>,
	) -> Result<Option<Order>, OrderMiss> {
		let sort = self.input.sort_by;
		let folders_first = self.input.folders_first.unwrap_or(false);
		let include_hidden = self.input.include_hidden.unwrap_or(false);

		let (dir_id, ids, stamp, layout) = {
			let guard = index.read().await;
			let Some((dir_id, ids)) = guard.child_ids(dir) else {
				return Ok(None);
			};
			let stamp = guard.children_stamp(dir_id).unwrap_or_default();
			(dir_id, ids, stamp, guard.layout())
		};
		let shape = OrderShape {
			stamp,
			layout,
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

		// Only the raw facts are copied out under the lock and on this
		// worker; the keys are built from them where the sort runs. The
		// directory's stamp is read again under each piece's lock, so the
		// last piece's value says whether its children changed during the
		// read.
		let mut facts = Vec::with_capacity(ids.len());
		let mut settled = Some(stamp);
		for chunk in ids.chunks(READ_CHUNK) {
			{
				let guard = index.read().await;
				if guard.layout() != layout {
					return Err(OrderMiss::Moved);
				}
				settled = guard.children_stamp(dir_id);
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
						exact: child.name.to_string(),
						size: child.size,
						modified: child.modified_secs.map(i64::from),
						uuid: child.uuid,
					});
				}
			}
			#[cfg(test)]
			probe::bump(dir, |counts| counts.order_pieces += 1);
			// Let a writer queued on the lock, and other requests on this
			// worker, run between pieces.
			tokio::task::yield_now().await;
			#[cfg(test)]
			probe::between_pieces(index, dir, probe::Stage::Order).await;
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
				capture_dates(store.db(), &records).await
			}
			_ => HashMap::new(),
		};

		// Keys are a total order, so an unstable sort is deterministic. A
		// large directory's keys take a while to build and sort, so both
		// run off the async workers.
		let build = move || build_order(facts, &taken, sort, folders_first);
		let (rows, bytes) = if ids.len() > READ_CHUNK {
			#[cfg(test)]
			probe::bump(dir, |counts| counts.blocking_builds += 1);
			tokio::task::spawn_blocking(build)
				.await
				.map_err(|error| OrderMiss::Failed(join_failed(error)))?
		} else {
			build()
		};
		let rows = Arc::new(rows);
		// An order read across a change mixes the arena's states, so it is
		// not cached under the stamp it started from. Paging is keyed
		// on rows, not positions, so it still serves this request.
		if settled == Some(stamp) {
			remember_order(
				shape,
				rows.clone(),
				bytes,
				sort == DirectorySortBy::DateTaken,
			);
		} else {
			#[cfg(test)]
			probe::bump(dir, |counts| counts.unsettled_orders += 1);
		}
		Ok(Some(Order { rows, layout }))
	}

	/// Key, sort and cut the page out of the rows a store read, and build
	/// only the page's rows as `File`s. A large directory does all of it
	/// off the async workers.
	async fn page_store(
		&self,
		#[cfg_attr(not(test), allow(unused_variables))] dir: &Path,
		root: PathBuf,
		children: Vec<sd_store::FsEntry>,
		after: Option<&RowKey>,
	) -> QueryResult<DirectoryListingOutput> {
		let sort = self.input.sort_by;
		let folders_first = self.input.folders_first.unwrap_or(false);
		let include_hidden = self.input.include_hidden.unwrap_or(false);
		let (offset, limit) = (self.input.offset, self.input.limit);
		let after = after.cloned();
		let device_slug = crate::device::get_current_device_slug();
		let large = children.len() > READ_CHUNK;
		#[cfg(test)]
		let probed = dir.to_path_buf();
		let build = move || {
			let mut rows: Vec<(RowKey, PathBuf, sd_store::FsEntry)> = children
				.into_iter()
				.filter_map(|entry| {
					let absolute = root.join(&entry.relative_path);
					// Bundle internals are lensed out with hidden files,
					// exactly as the arena path lenses them.
					if !include_hidden && crate::ops::indexing::lens::is_bundle_internal(&absolute)
					{
						return None;
					}
					let key = key_of_entry(sort, folders_first, &entry, &absolute);
					Some((key, absolute, entry))
				})
				.collect();
			rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
			let total = rows.len();
			let resume = after.map_or(0, |after| rows.partition_point(|row| row.0 <= after));
			let (start, end) = page_bounds(total, resume, offset, limit);
			let last = (end > start).then(|| rows[end - 1].0.clone());
			let files: Vec<File> = rows
				.drain(start..end)
				.map(|(_, path, entry)| {
					let sd_path = SdPath::Physical {
						device_slug: device_slug.clone(),
						path,
					};
					File::from_store_entry(&entry, sd_path)
				})
				.collect();
			#[cfg(test)]
			probe::bump(&probed, |counts| {
				if probe::in_blocking() {
					counts.files_built_blocking += files.len();
				} else {
					counts.files_built_inline += files.len();
				}
			});
			(files, total, end, last)
		};
		let (files, total, end, last) = if large {
			#[cfg(test)]
			probe::bump(dir, |counts| counts.blocking_builds += 1);
			tokio::task::spawn_blocking(move || {
				#[cfg(test)]
				let _blocking = probe::Blocking::enter();
				build()
			})
			.await
			.map_err(join_failed)?
		} else {
			build()
		};
		Ok(self.page_output(files, total, end, last.as_ref()))
	}

	/// Where a page starts and ends among `len` rows: from `resume` (the
	/// first row after the cursor), past `offset`, for at most `limit` rows.
	fn page_bounds(&self, len: usize, resume: usize) -> (usize, usize) {
		page_bounds(len, resume, self.input.offset, self.input.limit)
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
		let spelled = context
			.volume_index()
			.spelled_path(&context.volume_manager, here)
			.await;
		if spelled != here {
			spellings.push(spelled);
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

/// Children read per hold of the partition's read lock, and the size above
/// which a listing builds and sorts its keys off the async workers. Tests
/// run with a small piece so fixtures of a few hundred rows take the
/// multi-piece reads, the yields and the blocking sort a large directory
/// takes.
#[cfg(not(test))]
const READ_CHUNK: usize = 4_096;
#[cfg(test)]
const READ_CHUNK: usize = 32;
/// Estimated bytes the order cache keeps across every directory it
/// remembers; see [`order_bytes`] for how an order is weighed. At about a
/// hundred bytes a row this holds a directory of a million entries.
const ORDER_CACHE_BYTES: usize = 128 * 1024 * 1024;
/// How long an order nobody reads stays cached.
const ORDER_IDLE_FOR: Duration = Duration::from_secs(60);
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

/// The order key of a built row, the same key an arena row with those
/// facts gets. Tests check a listing's order against it.
#[cfg(test)]
fn key_of_file(sort: DirectorySortBy, folders_first: bool, file: &File) -> RowKey {
	use crate::domain::file::EntryKind;
	let exact = file
		.sd_path
		.path()
		.and_then(|path| path.file_name())
		.map(|name| name.to_string_lossy().into_owned())
		.unwrap_or_else(|| file.name.clone());
	row_key(
		sort,
		folders_first,
		file.kind == EntryKind::Directory,
		&file.name,
		file.size,
		Some(file.modified_at.timestamp()),
		file.captured_at().map(|taken| taken.timestamp_millis()),
		exact,
	)
}

/// The order key of a row a store read, before it is built as a `File`:
/// the key [`key_of_file`] gives the `File` it builds, read from the
/// store's own columns. The capture date is the one the row's image facet
/// holds, as `File::from_store_entry` reads it. The modification time is
/// the one an arena filled from this row would rank it by, so a row
/// without one sorts as the arena sorts it, newest.
fn key_of_entry(
	sort: DirectorySortBy,
	folders_first: bool,
	entry: &sd_store::FsEntry,
	absolute: &Path,
) -> RowKey {
	let is_file = entry.kind == sd_store::FileKind::File;
	let exact = absolute
		.file_name()
		.map(|name| name.to_string_lossy().into_owned())
		.unwrap_or_else(|| entry.name.clone());
	let modified = store_modified_secs(entry.mtime_ms);
	let taken = entry
		.image
		.as_ref()
		.and_then(|facet| ImageMediaData::from_facet(entry.uuid, facet))
		.and_then(|image| image.date_taken)
		.map(|taken| taken.timestamp_millis());
	row_key(
		sort,
		folders_first,
		entry.kind == sd_store::FileKind::Directory,
		&shown_name(&entry.name, is_file),
		entry.size.unwrap_or(0).max(0) as u64,
		modified,
		taken,
		exact,
	)
}

/// The seconds an arena ranks a stored modification time by: the time
/// `fill_arena_from_store` reads from the store's milliseconds, packed as
/// the arena packs it (`pack_stored_millis`). The store writes 0 for an
/// entry without a time, `None` here. A negative time, before 1970, ranks
/// as the pre-epoch marker, oldest of all dated rows; a time in the epoch's
/// first two seconds ranks as its first dated second. Rows written before
/// negatives were kept hold 0 for a pre-1970 file and stay undated until a
/// walk stats it again.
pub(crate) fn store_modified_secs(mtime_ms: Option<i64>) -> Option<i64> {
	// Worked on the integer: a `SystemTime` cannot hold every stored value
	// on every platform (Windows' ends in 30828), and a listing must not
	// panic on one row.
	match crate::ops::indexing::types::pack_stored_millis(mtime_ms) {
		0 => None,
		secs => Some(i64::from(secs)),
	}
}

/// Where a page starts and ends among `len` rows: from `resume` (the first
/// row after the cursor), past `offset`, for at most `limit` rows.
fn page_bounds(
	len: usize,
	resume: usize,
	offset: Option<u32>,
	limit: Option<u32>,
) -> (usize, usize) {
	let start = resume.saturating_add(offset.unwrap_or(0) as usize).min(len);
	let end = match limit {
		Some(limit) => start.saturating_add(limit as usize).min(len),
		None => len,
	};
	(start, end)
}

/// What a listing reads of one child under the partition's lock.
struct Fact {
	id: EntryId,
	kind: ArenaKind,
	/// The entry's own name, unique in its directory.
	exact: String,
	size: u64,
	modified: Option<i64>,
	uuid: Option<Uuid>,
}

/// Key and sort a directory's facts, with the order's estimated weight.
/// Runs off the async workers for a large directory.
fn build_order(
	facts: Vec<Fact>,
	taken: &HashMap<Uuid, i64>,
	sort: DirectorySortBy,
	folders_first: bool,
) -> (Vec<(RowKey, EntryId)>, usize) {
	let mut rows: Vec<(RowKey, EntryId)> = facts
		.into_iter()
		.map(|fact| {
			let is_file = fact.kind == ArenaKind::File;
			let key = row_key(
				sort,
				folders_first,
				fact.kind == ArenaKind::Directory,
				&shown_name(&fact.exact, is_file),
				fact.size,
				fact.modified,
				fact.uuid.and_then(|id| taken.get(&id).copied()),
				fact.exact,
			);
			(key, fact.id)
		})
		.collect();
	rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
	let bytes = order_bytes(&rows);
	(rows, bytes)
}

/// An order's estimated weight in memory: every slot of the vector at the
/// inline size of a row (the key's tier, rank and two `String` headers,
/// and the slot number), plus the heap each key's two names own, counted
/// by capacity. Allocator overhead and the `Arc` are left out.
fn order_bytes(rows: &Vec<(RowKey, EntryId)>) -> usize {
	let inline = rows.capacity() * std::mem::size_of::<(RowKey, EntryId)>();
	let heap: usize = rows
		.iter()
		.map(|(key, _)| key.name.capacity() + key.exact.capacity())
		.sum();
	inline + heap
}

/// A `spawn_blocking` that did not return, as the query's error.
fn join_failed(error: tokio::task::JoinError) -> QueryError {
	QueryError::Internal(format!("the listing order could not be built: {error}"))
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

/// Which listing a cursor belongs to beyond its sort: the directory, as
/// the request names it, and whether hidden rows are in it. A short hash,
/// so the cursor carries no path.
fn cursor_scope(input: &DirectoryListingInput) -> String {
	let mut hasher = blake3::Hasher::new();
	match &input.path {
		SdPath::Physical { device_slug, path } => {
			hasher.update(b"physical\0");
			hasher.update(device_slug.as_bytes());
			hasher.update(b"\0");
			hasher.update(path.as_os_str().as_encoded_bytes());
		}
		other => {
			hasher.update(b"other\0");
			hasher.update(serde_json::to_string(other).unwrap_or_default().as_bytes());
		}
	}
	hasher.update(&[0, u8::from(input.include_hidden.unwrap_or(false))]);
	hasher.finalize().to_hex()[..16].to_string()
}

/// A cursor: the last row's key, with the listing and order it belongs
/// to. Opaque to clients.
fn encode_cursor(key: &RowKey, input: &DirectoryListingInput) -> String {
	// Both names may hold the separator, so the first is length-prefixed
	// and the second runs to the end.
	let raw = format!(
		"3|{}|{}|{}|{}|{}|{}|{}|{}{}",
		cursor_scope(input),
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
	let parts: Vec<&str> = raw.splitn(9, '|').collect();
	let [version, scope, sort, folders_first, folder, tier, rank, name_len, names] = parts[..]
	else {
		return Err(invalid());
	};
	// A cursor from another directory, or from the same one with hidden
	// rows shown differently, names a row of another order.
	if version != "3" || scope != cursor_scope(input) {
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

/// Why a directory's order could not be read.
enum OrderMiss {
	/// The arena renumbered its slots while a listing read it in pieces;
	/// the listing starts over.
	Moved,
	/// Building the order failed outright.
	Failed(QueryError),
}

/// What a computed order depends on. The directory's stamp moves when a
/// direct child is added, removed, renamed or restatted, or its byte rollup
/// moves; nothing elsewhere in the partition touches it. The layout is
/// process-unique, so it names the arena and its slot numbering, which the
/// cached slots are read under.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OrderShape {
	stamp: u32,
	layout: u64,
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
	/// The order's weight, as [`order_bytes`] estimates it.
	bytes: usize,
	/// When the order was built.
	built: Instant,
	/// When a listing last read it.
	used: Instant,
	/// Built from data the directory's stamp does not cover.
	volatile: bool,
}

/// Recently computed orders, most recent first, bounded by their estimated
/// bytes. An order nobody reads for [`ORDER_IDLE_FOR`] is dropped. The
/// clock is passed in, so the bounds are tested without waiting on them.
struct OrderCache {
	orders: VecDeque<CachedOrder>,
	/// The sum of every cached order's `bytes`.
	bytes: usize,
	cap: usize,
	idle_for: Duration,
	/// A sweep is scheduled to drop idle orders when no listing comes.
	sweeping: bool,
}

impl OrderCache {
	const fn new(cap: usize, idle_for: Duration) -> Self {
		Self {
			orders: VecDeque::new(),
			bytes: 0,
			cap,
			idle_for,
			sweeping: false,
		}
	}

	/// Drop every order idle past the bound.
	fn expire(&mut self, now: Instant) {
		let idle_for = self.idle_for;
		let mut freed = 0;
		self.orders.retain(|cached| {
			let keep = now.saturating_duration_since(cached.used) <= idle_for;
			if !keep {
				freed += cached.bytes;
			}
			keep
		});
		self.bytes -= freed;
	}

	fn get(&mut self, shape: &OrderShape, now: Instant) -> Option<Arc<Vec<(RowKey, EntryId)>>> {
		self.expire(now);
		let at = self
			.orders
			.iter()
			.position(|cached| cached.shape == *shape)?;
		let mut cached = self.orders.remove(at)?;
		if cached.volatile && now.saturating_duration_since(cached.built) > VOLATILE_ORDER_FOR {
			self.bytes -= cached.bytes;
			return None;
		}
		cached.used = now;
		let rows = cached.rows.clone();
		self.orders.push_front(cached);
		Some(rows)
	}

	/// Keep `rows` as the order of `shape`. An order heavier than the
	/// whole cache is not kept: its listing is served and it is dropped.
	fn put(
		&mut self,
		shape: OrderShape,
		rows: Arc<Vec<(RowKey, EntryId)>>,
		bytes: usize,
		volatile: bool,
		now: Instant,
	) {
		self.expire(now);
		// An order of the same listing under an older stamp or layout is
		// stale.
		let mut freed = 0;
		self.orders.retain(|cached| {
			let stale = cached.shape.same_listing(&shape);
			if stale {
				freed += cached.bytes;
			}
			!stale
		});
		self.bytes -= freed;
		if bytes > self.cap {
			return;
		}
		self.orders.push_front(CachedOrder {
			shape,
			rows,
			bytes,
			built: now,
			used: now,
			volatile,
		});
		self.bytes += bytes;
		while self.bytes > self.cap {
			let Some(evicted) = self.orders.pop_back() else {
				break;
			};
			self.bytes -= evicted.bytes;
		}
	}
}

static ORDERS: parking_lot::Mutex<OrderCache> =
	parking_lot::Mutex::new(OrderCache::new(ORDER_CACHE_BYTES, ORDER_IDLE_FOR));

fn cached_order(shape: &OrderShape) -> Option<Arc<Vec<(RowKey, EntryId)>>> {
	ORDERS.lock().get(shape, Instant::now())
}

fn remember_order(
	shape: OrderShape,
	rows: Arc<Vec<(RowKey, EntryId)>>,
	bytes: usize,
	volatile: bool,
) {
	let mut orders = ORDERS.lock();
	orders.put(shape, rows, bytes, volatile, Instant::now());
	// Idle orders are dropped on the next listing, and by a sweep when no
	// listing comes, so a cache left alone gives its memory back.
	if orders.orders.is_empty() || orders.sweeping {
		return;
	}
	let Ok(runtime) = tokio::runtime::Handle::try_current() else {
		return;
	};
	orders.sweeping = true;
	// The guard's drop takes this lock, and a runtime shutting down drops
	// the spawned future inside `spawn`, so the lock is let go first.
	drop(orders);
	/// Clears the flag when the sweep is dropped unfinished, as by its
	/// runtime shutting down, so a later order schedules another.
	struct Sweep {
		armed: bool,
	}
	impl Drop for Sweep {
		fn drop(&mut self) {
			if self.armed {
				ORDERS.lock().sweeping = false;
			}
		}
	}
	// Built here and moved in, so a future dropped before its first poll
	// still clears the flag.
	let mut sweep = Sweep { armed: true };
	runtime.spawn(async move {
		loop {
			tokio::time::sleep(ORDER_IDLE_FOR).await;
			let mut orders = ORDERS.lock();
			orders.expire(Instant::now());
			if orders.orders.is_empty() {
				orders.sweeping = false;
				sweep.armed = false;
				return;
			}
		}
	});
}

/// The capture time of each record the store has one for, in milliseconds.
async fn capture_dates(db: &sd_store::SourceDb, records: &[Uuid]) -> HashMap<Uuid, i64> {
	match sd_store::image_facets_for_records(db.pool(), records).await {
		Ok(facets) => facets
			.into_iter()
			.filter_map(|(record, facet)| {
				let taken = ImageMediaData::from_facet(record, &facet)?.date_taken?;
				Some((record, taken.timestamp_millis()))
			})
			.collect(),
		Err(error) => {
			tracing::warn!(%error, "capture dates unavailable for listing");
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
		#[cfg(test)]
		probe::bump(dir, |counts| counts.hydrate_pieces += 1);
		tokio::task::yield_now().await;
		#[cfg(test)]
		probe::between_pieces(index, dir, probe::Stage::Hydrate).await;
	}
	Some(files)
}

/// What the listing paths did, per directory, for tests to assert that a
/// large directory took the multi-piece reads and the blocking sort, and a
/// hook that compacts the arena between two pieces of a read.
#[cfg(test)]
mod probe {
	use super::*;
	use std::sync::LazyLock;

	#[derive(Debug, Default, Clone, Copy)]
	pub(super) struct Counts {
		/// Pieces of children read while building an order.
		pub order_pieces: usize,
		/// Pieces of a page built into `File`s.
		pub hydrate_pieces: usize,
		/// Orders keyed and sorted on the blocking pool.
		pub blocking_builds: usize,
		/// Reads started over because the arena renumbered its slots.
		pub moved: usize,
		/// Store rows built as `File`s inside the blocking closure.
		pub files_built_blocking: usize,
		/// Store rows built as `File`s on the calling worker.
		pub files_built_inline: usize,
		/// Orders built while the arena changed, served but not cached.
		pub unsettled_orders: usize,
		/// Pages that lost rows while built and asked for a fresh order.
		pub recounts: usize,
	}

	#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
	pub(super) enum Stage {
		Order,
		Hydrate,
	}

	static COUNTS: LazyLock<parking_lot::Mutex<HashMap<PathBuf, Counts>>> =
		LazyLock::new(Default::default);
	static COMPACT: LazyLock<parking_lot::Mutex<HashSet<(PathBuf, Stage)>>> =
		LazyLock::new(Default::default);
	static REMOVE: LazyLock<parking_lot::Mutex<HashMap<(PathBuf, Stage), PathBuf>>> =
		LazyLock::new(Default::default);

	thread_local! {
		static IN_BLOCKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
	}

	/// Marks the current thread as running a listing's `spawn_blocking`
	/// closure until dropped.
	pub(super) struct Blocking;

	impl Blocking {
		pub(super) fn enter() -> Self {
			IN_BLOCKING.with(|flag| flag.set(true));
			Blocking
		}
	}

	impl Drop for Blocking {
		fn drop(&mut self) {
			IN_BLOCKING.with(|flag| flag.set(false));
		}
	}

	/// Whether this thread is inside a listing's `spawn_blocking` closure.
	pub(super) fn in_blocking() -> bool {
		IN_BLOCKING.with(|flag| flag.get())
	}

	pub(super) fn bump(dir: &Path, f: impl FnOnce(&mut Counts)) {
		f(COUNTS.lock().entry(dir.to_path_buf()).or_default());
	}

	pub(super) fn counts(dir: &Path) -> Counts {
		COUNTS.lock().get(dir).copied().unwrap_or_default()
	}

	/// Compact the arena once, after the next piece `stage` reads of `dir`.
	pub(super) fn compact_after_next_piece(dir: &Path, stage: Stage) {
		COMPACT.lock().insert((dir.to_path_buf(), stage));
	}

	/// Remove `entry` from the arena once, after the next piece `stage`
	/// reads of `dir`: a change that moves the directory's stamp, not the
	/// layout.
	pub(super) fn remove_after_next_piece(dir: &Path, stage: Stage, entry: PathBuf) {
		REMOVE.lock().insert((dir.to_path_buf(), stage), entry);
	}

	pub(super) async fn between_pieces(index: &Arc<RwLock<Arena>>, dir: &Path, stage: Stage) {
		let armed = COMPACT.lock().remove(&(dir.to_path_buf(), stage));
		if armed {
			index.write().await.compact().expect("compacted");
		}
		let removed = REMOVE.lock().remove(&(dir.to_path_buf(), stage));
		if let Some(entry) = removed {
			assert!(
				index.write().await.remove_entry(&entry),
				"{entry:?} was in the arena"
			);
		}
	}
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
		walk(fixture, &dir, (files + 3) as u32).await;
		dir
	}

	/// What `walk`'s polls saw of the walks they dispatched, kept so a
	/// timeout can say why nothing arrived. The same `(0, 0, false)` listing
	/// is what a walk that never settles, a walk that fails and is dispatched
	/// again on every poll, and a browse path no source owns all look like.
	#[derive(Default)]
	struct WalkTrace {
		polls: u32,
		/// Polls that found the directory's walk in progress, after the look.
		indexing_polls: u32,
		/// Looks that dispatched a walk, and looks whose dispatch joined a
		/// walk already live.
		dispatched: u32,
		deduplicated: u32,
		/// The error of every dispatch the job manager refused.
		refused: Vec<String>,
		/// Each dispatched job, with the handle when it could be taken before
		/// the job finished and left the manager.
		jobs: Vec<(
			crate::infra::job::types::JobId,
			Option<crate::infra::job::handle::JobHandle>,
		)>,
	}

	/// A tracing layer that keeps the messages of the events a dispatch
	/// logs, so the walk helper can count what a look dispatched.
	struct DispatchLog(Arc<std::sync::Mutex<Vec<String>>>);

	impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for DispatchLog {
		fn on_event(
			&self,
			event: &tracing::Event<'_>,
			_: tracing_subscriber::layer::Context<'_, S>,
		) {
			struct Message(String);
			impl tracing::field::Visit for Message {
				fn record_debug(
					&mut self,
					field: &tracing::field::Field,
					value: &dyn std::fmt::Debug,
				) {
					if field.name() == "message" {
						self.0 = format!("{value:?}");
					}
				}
			}
			if *event.metadata().level() > tracing::Level::INFO {
				return;
			}
			let mut message = Message(String::new());
			event.record(&mut message);
			let message = message.0;
			if [
				"Dispatching job ",
				"Dispatched a browse walk",
				"Failed to dispatch a browse walk",
				"dispatch deduplicated",
			]
			.iter()
			.any(|prefix| message.starts_with(prefix))
			{
				self.0.lock().unwrap().push(message);
			}
		}
	}

	impl WalkTrace {
		/// Fold in what the dispatches of the look just made logged, and
		/// hold the handle of each job they started while it is still live.
		async fn record(&mut self, fixture: &Fixture, log: &std::sync::Mutex<Vec<String>>) {
			let messages = std::mem::take(&mut *log.lock().unwrap());
			for message in messages {
				if let Some(rest) = message.strip_prefix("Dispatching job ") {
					let id = rest.split(':').next().unwrap_or_default();
					if let Ok(id) = id.parse::<Uuid>() {
						let id = crate::infra::job::types::JobId(id);
						let handle = fixture.library.jobs().get_job(id).await;
						self.jobs.push((id, handle));
					}
				} else if message.starts_with("Dispatched a browse walk") {
					self.dispatched += 1;
				} else if message.starts_with("dispatch deduplicated") {
					self.deduplicated += 1;
				} else {
					self.refused.push(message);
				}
			}
		}

		/// The dispatched jobs grouped by how they ended, with an example id
		/// of each. A job whose handle was not taken finished and left the
		/// manager before the poll could look.
		async fn describe_jobs(&self) -> String {
			let mut outcomes: std::collections::BTreeMap<String, (u32, String)> =
				std::collections::BTreeMap::new();
			for (id, handle) in &self.jobs {
				let outcome = match handle {
					Some(handle) => {
						let status = handle.status();
						match handle.output.lock().await.clone() {
							Some(Err(error)) => format!("{status:?}, error: {error}"),
							Some(Ok(_)) => format!("{status:?}, returned an output"),
							None => format!("{status:?}, no result yet"),
						}
					}
					None => "finished before it could be observed".to_string(),
				};
				outcomes.entry(outcome).or_insert((0, id.to_string())).0 += 1;
			}
			if outcomes.is_empty() {
				return "none".to_string();
			}
			outcomes
				.into_iter()
				.map(|(outcome, (count, example))| format!("{count} x {outcome} (e.g. {example})"))
				.collect::<Vec<_>>()
				.join("; ")
		}
	}

	/// List `dir` until the walk its first look dispatches has placed
	/// `expected` rows in the arena.
	///
	/// A timeout names its cause: the directory's flags, the walks the looks
	/// dispatched and how each ended, and the browse path next to the path
	/// the volume and the registered source spell for it.
	async fn walk(fixture: &Fixture, dir: &std::path::Path, expected: u32) {
		use tracing::instrument::WithSubscriber;
		use tracing_subscriber::layer::SubscriberExt;

		const BUDGET: std::time::Duration = std::time::Duration::from_secs(60);

		let seen = std::sync::Mutex::new((0u32, 0usize, false));
		let mut trace = WalkTrace::default();
		let log = Arc::new(std::sync::Mutex::new(Vec::new()));
		let dispatch =
			tracing::Dispatch::new(tracing_subscriber::registry().with(DispatchLog(log.clone())));
		let index = fixture.core.context.volume_index();
		// The path the query looks the directory up under is the volume's
		// spelling of the browse path, so the flags are read there.
		let spelled = match fixture.core.context.volume_manager.locate_path(dir).await {
			Some((_, spelled)) => spelled,
			None => dir.to_path_buf(),
		};
		let walked = tokio::time::timeout(
			BUDGET,
			async {
				loop {
					let listing = page(
						fixture,
						dir,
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
					trace.polls += 1;
					trace.record(fixture, &log).await;
					if index.is_indexing(&spelled) {
						trace.indexing_polls += 1;
					}
					if listing.total_count == expected {
						return;
					}
					tokio::time::sleep(std::time::Duration::from_millis(100)).await;
				}
			}
			.with_subscriber(dispatch),
		)
		.await;
		if walked.is_ok() {
			return;
		}

		let source_root = |path: &std::path::Path| {
			index
				.source_root_for(path)
				.map_or("no registered source".to_string(), |root| {
					root.display().to_string()
				})
		};
		panic!(
			"the folder was not walked in {BUDGET:?}; expected {expected} rows\n\
			 polls: {polls}, last (total, rows, awaiting) = {last:?}\n\
			 flags of {spelled:?} now: in progress = {indexing}, indexed = {indexed}; \
			 in progress right after the look on {indexing_polls} of {polls} polls\n\
			 paths: browse = {dir:?}, spelled by its volume = {spelled:?}, \
			 source of the browse path = {browse_source}, source of the spelled path = {spelled_source}, \
			 fixture source = {fixture_source:?}\n\
			 dispatches: {dispatched} walks dispatched, {deduplicated} joined a live walk, \
			 {refused_count} refused {refused:?}\n\
			 jobs: {jobs}",
			polls = trace.polls,
			last = seen.lock().unwrap(),
			indexing = index.is_indexing(&spelled),
			indexed = index.is_indexed(&spelled),
			indexing_polls = trace.indexing_polls,
			browse_source = source_root(dir),
			spelled_source = source_root(&spelled),
			fixture_source = fixture.source,
			dispatched = trace.dispatched,
			deduplicated = trace.deduplicated,
			refused_count = trace.refused.len(),
			refused = trace.refused,
			jobs = trace.describe_jobs().await,
		);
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

	/// A cursor belongs to its directory and to whether hidden rows are
	/// shown: read against another directory, or the same one with hidden
	/// rows shown otherwise, it is refused with the cursor error.
	#[test]
	fn a_cursor_from_another_directory_is_refused() {
		let a = DirectoryListingQuery::new(SdPath::local("/tmp/a")).input;
		let key = row_key(a.sort_by, false, false, "x", 0, None, None, "x.txt".into());
		let cursor = encode_cursor(&key, &a);
		assert_eq!(decode_cursor(&cursor, &a).expect("its own"), key);

		let b = DirectoryListingQuery::new(SdPath::local("/tmp/b")).input;
		let mut hidden = a.clone();
		hidden.include_hidden = Some(true);
		let mut elsewhere = a.clone();
		elsewhere.path = SdPath::Physical {
			device_slug: "another-device".into(),
			path: "/tmp/a".into(),
		};
		for other in [b, hidden, elsewhere] {
			let refused = decode_cursor(&cursor, &other);
			assert!(
				matches!(&refused, Err(QueryError::InvalidInput(message)) if message.contains("not one this listing gave")),
				"{:?}: {refused:?}",
				other.path
			);
		}
	}

	/// Rows that leave the directory after the order is read and before
	/// the page is built send the listing back once: the page still holds
	/// `limit` rows and its count is the directory's.
	#[tokio::test(flavor = "multi_thread")]
	async fn rows_lost_while_a_page_is_built_are_recounted() {
		let fixture = Fixture::new().await;
		let dir = walked_folder(&fixture, 120).await;
		let sort = DirectorySortBy::Name;
		let full = page(&fixture, &dir, sort, false, None, None, None)
			.await
			.expect("full");
		assert_eq!(full.total_count, 123);

		// Past the first piece of the page, so it goes after that piece is
		// built and before its own piece is read.
		let gone = path_of(&full.files[READ_CHUNK * 2]);
		let before = probe::counts(&dir);
		probe::remove_after_next_piece(&dir, probe::Stage::Hydrate, gone.clone());
		let listing = page(&fixture, &dir, sort, false, Some(100), None, None)
			.await
			.expect("listed across the removal");
		let after = probe::counts(&dir);
		assert_eq!(
			after.recounts - before.recounts,
			1,
			"{before:?} -> {after:?}"
		);

		let expected: Vec<Uuid> = full
			.files
			.iter()
			.filter(|file| path_of(file) != gone)
			.map(|file| file.id)
			.collect();
		assert_eq!(listing.files.len(), 100, "the page is full");
		assert_eq!(listing.total_count, 122, "the count is the directory's");
		assert!(listing.has_more && listing.next.is_some());
		assert_eq!(ids(&listing), expected[..100]);

		let rest = rest_by_cursor(&fixture, &dir, sort, 100, listing.next.clone()).await;
		assert_eq!(rest, expected[100..]);
	}

	/// The same directory served from the store and from an arena filled
	/// from it gives the same order, rows without a modification time and
	/// rows from before 1970 included, so a cursor carried from one to
	/// the other skips and repeats nothing.
	#[tokio::test(flavor = "multi_thread")]
	async fn store_and_arena_serve_one_order() {
		let fixture = Fixture::new().await;
		let rows: Vec<Row> = (0..READ_CHUNK * 2)
			.map(|i| {
				let mtime = match i % 4 {
					// No time: the store holds 0.
					0 => 0,
					// Before 1970.
					1 => -86_400_000 * (1 + (i % 3) as i64),
					// Within one second of each other, so names break ties.
					2 => T + (i % 3) as i64 * 300,
					_ => T + (i % 5) as i64 * 1_000,
				};
				(
					format!("mixed/f_{i:03}.bin"),
					FileKind::File,
					(i % 7) as i64,
					mtime,
					format!("m{i}"),
				)
			})
			.collect();
		fixture.index(&fixture.source, &store_entries(&rows)).await;
		let dir = fixture.source.join("mixed");

		let store = fixture
			.core
			.context
			.volume_index()
			.store_for(&fixture.source)
			.await
			.expect("store");
		let arena = Arc::new(RwLock::new(Arena::new().expect("arena")));
		crate::ops::indexing::volume_index::fill_arena_from_store(
			&arena,
			store.db(),
			&fixture.source,
		)
		.await
		.expect("filled");

		for sort in [DirectorySortBy::Modified, DirectorySortBy::Name] {
			let from_store = store_page(&fixture, &dir, sort, false, None, None, None).await;
			let mut query = DirectoryListingQuery::new(SdPath::local(&dir));
			query.input.sort_by = sort;
			query.input.limit = None;
			let from_arena = query
				.list_arena(&arena, &dir, "here", None, None)
				.await
				.expect("listed")
				.expect("the arena holds the directory");
			assert_eq!(from_store.files.len(), rows.len());
			assert_eq!(ids(&from_arena), ids(&from_store), "{sort:?}");

			// A cursor from a store-served page resumes on the arena.
			let first = store_page(&fixture, &dir, sort, false, Some(13), None, None).await;
			let mut paged = ids(&first);
			let mut after = first.next.clone();
			while let Some(cursor) = after {
				let mut query = DirectoryListingQuery::new(SdPath::local(&dir));
				query.input.sort_by = sort;
				query.input.limit = Some(13);
				let key = decode_cursor(&cursor, &query.input).expect("cursor");
				query.input.after = Some(cursor);
				let listing = query
					.list_arena(&arena, &dir, "here", None, Some(&key))
					.await
					.expect("listed")
					.expect("held");
				paged.extend(ids(&listing));
				after = listing.next;
			}
			assert_eq!(paged, ids(&from_store), "{sort:?}: across the switch");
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
			// Equal size, time and capture date, so only the name decides;
			// a capture order sees the same real date on every row, so the
			// rows share the dated tier rather than the undated one.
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
						Some(1_600_000_000_000),
						name.to_string(),
					)
				})
				.collect();
			keys.sort();
			assert!(keys.iter().all(|key| key.tier == 0), "sort {sort:?}");
			let order: Vec<&str> = keys.iter().map(|key| key.exact.as_str()).collect();
			assert_eq!(order, ["A.txt", "a.txt", "B.txt", "b.txt"], "sort {sort:?}");
		}
	}

	/// A record to index: `(relative path, kind, size, mtime, sampled hash)`.
	type Row = (String, FileKind, i64, i64, String);

	fn shape_of(dir: &str, stamp: u32) -> OrderShape {
		OrderShape {
			stamp,
			layout: 1,
			dir: PathBuf::from(dir),
			sort: DirectorySortBy::Name,
			folders_first: false,
			include_hidden: false,
		}
	}

	/// An order of `n` rows whose names are `name_len` bytes, with its weight.
	fn cached_rows(n: usize, name_len: usize) -> (Arc<Vec<(RowKey, EntryId)>>, usize) {
		let rows: Vec<(RowKey, EntryId)> = (0..n)
			.map(|i| {
				let exact = format!("{i:0name_len$}");
				let key = row_key(
					DirectorySortBy::Name,
					false,
					false,
					&exact,
					0,
					None,
					None,
					exact.clone(),
				);
				(key, EntryId::from_usize(i))
			})
			.collect();
		let bytes = order_bytes(&rows);
		(Arc::new(rows), bytes)
	}

	/// The weight of an order is its rows inline plus their names' heap.
	#[test]
	fn an_orders_weight_is_its_rows_and_their_names() {
		let (rows, bytes) = cached_rows(10, 8);
		let inline = rows.capacity() * std::mem::size_of::<(RowKey, EntryId)>();
		assert!(bytes >= inline + 10 * 16, "{bytes} < {inline} + names");
		let (_, longer) = cached_rows(10, 64);
		assert!(longer >= bytes + 10 * 2 * 56, "longer names weigh more");
	}

	/// An order heavier than the whole cache is not kept, and does not
	/// leave the stale order of its listing behind; one that fits is.
	#[test]
	fn an_order_heavier_than_the_cache_is_not_kept() {
		let now = Instant::now();
		let (rows, bytes) = cached_rows(100, 8);
		let (small, small_bytes) = cached_rows(3, 8);

		let mut cache = OrderCache::new(bytes - 1, ORDER_IDLE_FOR);
		cache.put(shape_of("/a", 1), small, small_bytes, false, now);
		assert!(cache.get(&shape_of("/a", 1), now).is_some());
		cache.put(shape_of("/a", 2), rows.clone(), bytes, false, now);
		assert!(cache.get(&shape_of("/a", 2), now).is_none());
		assert!(
			cache.get(&shape_of("/a", 1), now).is_none(),
			"the stale order stayed"
		);
		assert!(cache.orders.is_empty());
		assert_eq!(cache.bytes, 0);

		let mut cache = OrderCache::new(bytes, ORDER_IDLE_FOR);
		cache.put(shape_of("/a", 2), rows, bytes, false, now);
		assert!(cache.get(&shape_of("/a", 2), now).is_some());
		assert_eq!(cache.bytes, bytes);
	}

	/// Eviction drops the least recently read orders until the total fits,
	/// and the running total always equals the sum of what is kept.
	#[test]
	fn eviction_keeps_the_cache_under_its_byte_cap() {
		let now = Instant::now();
		let (rows, bytes) = cached_rows(50, 8);
		let cap = bytes * 3 + bytes / 2;
		let mut cache = OrderCache::new(cap, ORDER_IDLE_FOR);
		for stamp in 0..10 {
			let dir = format!("/d{stamp}");
			cache.put(shape_of(&dir, stamp), rows.clone(), bytes, false, now);
			assert!(cache.bytes <= cap, "{} over {cap}", cache.bytes);
			let kept: usize = cache.orders.iter().map(|cached| cached.bytes).sum();
			assert_eq!(cache.bytes, kept);
		}
		assert_eq!(cache.orders.len(), 3);
		assert!(cache.get(&shape_of("/d0", 0), now).is_none());
		assert!(cache.get(&shape_of("/d9", 9), now).is_some());
		// A read keeps an order ahead of one that was not read.
		assert!(cache.get(&shape_of("/d7", 7), now).is_some());
		cache.put(shape_of("/d10", 10), rows, bytes, false, now);
		assert!(cache.get(&shape_of("/d8", 8), now).is_none());
		assert!(cache.get(&shape_of("/d7", 7), now).is_some());
		assert!(cache.bytes <= cap);
	}

	/// An order nobody reads for the idle bound is dropped, on a read or a
	/// write; a read restarts the bound. An order built from capture dates
	/// lapses sooner even while it is read.
	#[test]
	fn an_order_idle_past_its_bound_is_dropped() {
		let t0 = Instant::now();
		let at = |secs: u64| t0 + Duration::from_secs(secs);
		let (rows, bytes) = cached_rows(5, 8);
		let mut cache = OrderCache::new(usize::MAX, Duration::from_secs(60));
		cache.put(shape_of("/a", 1), rows.clone(), bytes, false, t0);
		cache.put(shape_of("/b", 1), rows.clone(), bytes, false, t0);

		assert!(cache.get(&shape_of("/a", 1), at(59)).is_some());
		assert!(
			cache.get(&shape_of("/b", 1), at(61)).is_none(),
			"b sat idle"
		);
		assert!(
			cache.get(&shape_of("/a", 1), at(61)).is_some(),
			"a was read"
		);
		assert_eq!(cache.bytes, bytes);

		cache.put(shape_of("/c", 1), rows.clone(), bytes, false, at(200));
		assert_eq!(cache.orders.len(), 1, "a write sweeps idle orders too");
		assert_eq!(cache.bytes, bytes);

		cache.put(shape_of("/v", 1), rows, bytes, true, at(200));
		assert!(cache.get(&shape_of("/v", 1), at(203)).is_some());
		assert!(cache.get(&shape_of("/v", 1), at(206)).is_none());
		assert_eq!(cache.bytes, bytes);
	}

	fn arena_of(fixture: &Fixture, dir: &std::path::Path) -> Arc<RwLock<Arena>> {
		fixture
			.core
			.context
			.volume_index()
			.get_for_search(dir)
			.expect("arena")
	}

	fn path_of(file: &File) -> PathBuf {
		file.sd_path.path().expect("physical").to_path_buf()
	}

	/// Every page from `after` on, by cursor.
	async fn rest_by_cursor(
		fixture: &Fixture,
		dir: &std::path::Path,
		sort: DirectorySortBy,
		limit: u32,
		mut after: Option<String>,
	) -> Vec<Uuid> {
		let mut listed = Vec::new();
		loop {
			let listing = page(fixture, dir, sort, false, Some(limit), None, after)
				.await
				.expect("page");
			listed.extend(ids(&listing));
			match listing.next {
				Some(next) => after = Some(next),
				None => return listed,
			}
		}
	}

	/// A directory larger than one piece is read in pieces, with yields
	/// between them, has its keys built and sorted on the blocking pool,
	/// and builds a large page in pieces, and still lists every row once in
	/// the order of the small-path sort.
	#[tokio::test(flavor = "multi_thread")]
	async fn a_large_directory_reads_in_pieces_and_sorts_off_the_workers() {
		let fixture = Fixture::new().await;
		let dir = walked_folder(&fixture, READ_CHUNK * 9).await;
		let total = READ_CHUNK * 9 + 3;

		for sort in [DirectorySortBy::Modified, DirectorySortBy::Size] {
			let before = probe::counts(&dir);
			let full = page(&fixture, &dir, sort, true, None, None, None)
				.await
				.expect("full");
			let after = probe::counts(&dir);
			assert_eq!(full.files.len(), total);
			assert!(
				after.order_pieces - before.order_pieces >= total / READ_CHUNK,
				"{sort:?}: {before:?} -> {after:?}"
			);
			assert!(after.hydrate_pieces - before.hydrate_pieces >= total / READ_CHUNK);
			assert_eq!(after.blocking_builds - before.blocking_builds, 1);

			let unique: HashSet<Uuid> = ids(&full).into_iter().collect();
			assert_eq!(unique.len(), total, "{sort:?}: a row listed twice");
			// The order the blocking build gave is the one the keys define.
			// Files only: a directory's row shows its subtree's bytes, not
			// the size the arena orders it by.
			let mut keys: Vec<RowKey> = full
				.files
				.iter()
				.filter(|file| file.kind == crate::domain::file::EntryKind::File)
				.map(|file| key_of_file(sort, true, file))
				.collect();
			let listed = keys.clone();
			keys.sort();
			assert_eq!(listed, keys, "{sort:?}: rows out of key order");
		}
	}

	/// Deleting the row a cursor names, and the row after it, between two
	/// pages skips none of the rows that remain and repeats none.
	#[tokio::test(flavor = "multi_thread")]
	async fn deleting_the_cursor_row_and_the_next_between_pages_loses_nothing() {
		let fixture = Fixture::new().await;
		let dir = walked_folder(&fixture, 120).await;
		let sort = DirectorySortBy::Name;
		let full = page(&fixture, &dir, sort, false, None, None, None)
			.await
			.expect("full");

		let first = page(&fixture, &dir, sort, false, Some(10), None, None)
			.await
			.expect("first");
		assert_eq!(ids(&first), ids(&full)[..10]);
		{
			let index = arena_of(&fixture, &dir);
			let mut index = index.write().await;
			for file in &full.files[9..11] {
				let path = path_of(file);
				assert!(index.remove_entry(&path), "{path:?} was in the arena");
				let _ = std::fs::remove_file(&path);
			}
		}
		let rest = rest_by_cursor(&fixture, &dir, sort, 10, first.next.clone()).await;
		assert_eq!(rest, ids(&full)[11..], "survivors after the cursor");
		let mut seen: HashSet<Uuid> = ids(&first).into_iter().collect();
		for id in &rest {
			assert!(seen.insert(*id), "{id} listed twice");
		}
	}

	/// A compaction between two pages renumbers every slot; the next page
	/// still starts after the cursor's row, and offsets still count rows.
	#[tokio::test(flavor = "multi_thread")]
	async fn compaction_between_pages_keeps_the_cursor_place() {
		let fixture = Fixture::new().await;
		let dir = walked_folder(&fixture, 120).await;
		let sort = DirectorySortBy::Name;
		let full = page(&fixture, &dir, sort, false, None, None, None)
			.await
			.expect("full");
		let first = page(&fixture, &dir, sort, false, Some(10), None, None)
			.await
			.expect("first");
		let gone = path_of(&full.files[50]);
		{
			let index = arena_of(&fixture, &dir);
			let mut index = index.write().await;
			let layout = index.layout();
			// A freed slot ahead of the rest, so compaction moves them.
			assert!(index.remove_entry(&gone));
			index.compact().expect("compacted");
			assert_ne!(index.layout(), layout, "the slots were renumbered");
		}
		let _ = std::fs::remove_file(&gone);
		let mut expected = ids(&full);
		expected.remove(50);

		let rest = rest_by_cursor(&fixture, &dir, sort, 10, first.next.clone()).await;
		assert_eq!(rest, expected[10..]);
		let by_offset = page(&fixture, &dir, sort, false, Some(30), Some(40), None)
			.await
			.expect("offset");
		assert_eq!(ids(&by_offset), expected[40..70]);
	}

	/// An entry removed between two pieces of an order's read moves the
	/// arena's generation mid-read: the listing is served without the
	/// removed row, but its order is not cached under the generation the
	/// read started from, and the next listing builds the order again and
	/// caches that one.
	#[tokio::test(flavor = "multi_thread")]
	async fn an_order_read_across_a_change_is_served_but_not_cached() {
		let fixture = Fixture::new().await;
		let dir = walked_folder(&fixture, 120).await;
		let sizes = page(
			&fixture,
			&dir,
			DirectorySortBy::Size,
			false,
			None,
			None,
			None,
		)
		.await
		.expect("by size");
		// A file from the last piece the order reads, so removing it after
		// the first piece leaves it out of the read altogether. One the
		// read already took would be dropped by the page instead, and the
		// listing would recount on a settled order and cache that. Which
		// file that is follows the walk's order, which is the platform's.
		let gone = {
			let index = arena_of(&fixture, &dir);
			let index = index.read().await;
			let (_, children) = index.child_ids(&dir).expect("held");
			assert!(children.len() > READ_CHUNK * 2, "several pieces");
			children
				.iter()
				.rev()
				.filter_map(|id| index.entry_at(*id))
				.find(|entry| entry.metadata.kind == ArenaKind::File)
				.expect("a file in the last piece")
				.path
		};
		// The walk above polls by name, so another sort starts uncached.
		let sort = DirectorySortBy::Modified;
		let cached = || {
			ORDERS
				.lock()
				.orders
				.iter()
				.any(|cached| cached.shape.dir == dir && cached.shape.sort == sort)
		};
		assert!(!cached(), "no modified order of this directory yet");

		let before = probe::counts(&dir);
		probe::remove_after_next_piece(&dir, probe::Stage::Order, gone.clone());
		let first = page(&fixture, &dir, sort, false, None, None, None)
			.await
			.expect("listed across the change");
		let after = probe::counts(&dir);
		assert!(
			after.order_pieces - before.order_pieces >= 2,
			"the read took several pieces, so the removal landed mid-read"
		);
		assert_eq!(after.unsettled_orders - before.unsettled_orders, 1);
		assert_eq!(after.recounts, before.recounts, "the page lost nothing");
		assert!(!cached(), "an order read across a change was cached");
		assert!(first.files.iter().all(|file| path_of(file) != gone));
		assert_eq!(first.files.len(), sizes.files.len() - 1);

		let second = page(&fixture, &dir, sort, false, None, None, None)
			.await
			.expect("listed again");
		let again = probe::counts(&dir);
		assert!(
			again.order_pieces > after.order_pieces,
			"the order was rebuilt"
		);
		assert_eq!(again.unsettled_orders, after.unsettled_orders);
		assert!(cached(), "a settled order is cached");
		assert_eq!(ids(&second), ids(&first));
	}

	fn file_meta(
		path: &std::path::Path,
		size: u64,
		modified: Option<std::time::SystemTime>,
	) -> crate::ops::indexing::metadata::EntryMetadata {
		crate::ops::indexing::metadata::EntryMetadata {
			path: path.to_path_buf(),
			kind: ArenaKind::File,
			size,
			modified,
			accessed: None,
			created: None,
			inode: None,
			permissions: None,
			uid: None,
			gid: None,
			link_target: None,
			is_hidden: false,
		}
	}

	/// Whether listing `dir` by name builds its order again, after `change`
	/// is made to the arena it lives in.
	async fn rebuilt_after(
		fixture: &Fixture,
		dir: &std::path::Path,
		change: impl FnOnce(&mut Arena),
	) -> bool {
		let sort = DirectorySortBy::Name;
		page(fixture, dir, sort, false, Some(10), None, None)
			.await
			.expect("cached");
		{
			let index = arena_of(fixture, dir);
			let mut index = index.write().await;
			change(&mut index);
		}
		let before = probe::counts(dir);
		page(fixture, dir, sort, false, Some(10), None, None)
			.await
			.expect("listed");
		probe::counts(dir).order_pieces > before.order_pieces
	}

	/// Writes anywhere else in the partition, as an indexing walk of a
	/// sibling tree makes them, leave a folder's cached order in place,
	/// though each moves the arena's generation.
	#[tokio::test(flavor = "multi_thread")]
	async fn a_sibling_directorys_changes_keep_a_folders_order() {
		let fixture = Fixture::new().await;
		let dir = walked_folder(&fixture, 120).await;
		let sibling = fixture.source.join("sibling");
		let generation = arena_of(&fixture, &dir).read().await.generation();

		let rebuilt = rebuilt_after(&fixture, &dir, |index| {
			for i in 0..50u64 {
				let path = sibling.join(format!("deep/{}/f{i}.bin", i % 5));
				index
					.add_entry(path.clone(), Uuid::now_v7(), file_meta(&path, i, None))
					.expect("added");
			}
			let moved = sibling.join("deep/0/f0.bin");
			index.rename(
				&moved,
				file_meta(&sibling.join("renamed.bin"), 0, None),
				Uuid::now_v7(),
			);
			assert!(index.remove_entry(&sibling.join("deep/1/f1.bin")));
			let restat = sibling.join("deep/2/f2.bin");
			index
				.add_entry(restat.clone(), Uuid::now_v7(), file_meta(&restat, 99, None))
				.expect("restatted");
		})
		.await;

		assert_ne!(
			arena_of(&fixture, &dir).read().await.generation(),
			generation,
			"the generation still moves"
		);
		assert!(!rebuilt, "a sibling's change rebuilt the folder's order");
	}

	/// A direct child's add, remove, rename and restat each send the next
	/// listing back to build the folder's order.
	#[tokio::test(flavor = "multi_thread")]
	async fn a_direct_childs_change_rebuilds_a_folders_order() {
		let fixture = Fixture::new().await;
		let dir = walked_folder(&fixture, 120).await;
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
		let files: Vec<PathBuf> = full
			.files
			.iter()
			.filter(|file| file.kind == crate::domain::file::EntryKind::File)
			.map(path_of)
			.collect();
		let added = dir.join("aaa_added.txt");
		let renamed = dir.join("zzz_renamed.txt");

		let add = rebuilt_after(&fixture, &dir, |index| {
			index
				.add_entry(added.clone(), Uuid::now_v7(), file_meta(&added, 1, None))
				.expect("added");
		})
		.await;
		assert!(add, "add");

		let restat = rebuilt_after(&fixture, &dir, |index| {
			let later = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(4_000_000_000);
			index
				.add_entry(
					files[0].clone(),
					Uuid::now_v7(),
					file_meta(&files[0], 3, Some(later)),
				)
				.expect("restatted");
		})
		.await;
		assert!(restat, "restat");

		let rename = rebuilt_after(&fixture, &dir, |index| {
			index
				.rename(&added, file_meta(&renamed, 1, None), Uuid::now_v7())
				.expect("renamed");
		})
		.await;
		assert!(rename, "rename");

		let remove = rebuilt_after(&fixture, &dir, |index| {
			assert!(index.remove_entry(&renamed));
		})
		.await;
		assert!(remove, "remove");
	}

	/// A compaction in the middle of a read, after one piece of the order
	/// or one piece of the page, sends the listing back to the start; the
	/// rows it gives are still the directory's, once each, in order.
	#[tokio::test(flavor = "multi_thread")]
	async fn compaction_mid_read_starts_the_listing_over() {
		let fixture = Fixture::new().await;
		let dir = walked_folder(&fixture, 120).await;
		let sort = DirectorySortBy::Size;
		let expected = ids(&page(&fixture, &dir, sort, true, None, None, None)
			.await
			.expect("expected"));

		for stage in [probe::Stage::Order, probe::Stage::Hydrate] {
			// Another order, so the first read builds it rather than
			// finding it cached.
			let sort = match stage {
				probe::Stage::Order => DirectorySortBy::Modified,
				probe::Stage::Hydrate => sort,
			};
			let wanted = match stage {
				probe::Stage::Order => None,
				probe::Stage::Hydrate => Some(expected.clone()),
			};
			let before = probe::counts(&dir);
			probe::compact_after_next_piece(&dir, stage);
			let listing = page(&fixture, &dir, sort, true, None, None, None)
				.await
				.expect("listed");
			let after = probe::counts(&dir);
			assert_eq!(
				after.moved - before.moved,
				1,
				"{stage:?}: {before:?} -> {after:?}"
			);
			assert_eq!(listing.files.len(), 123);
			let again = page(&fixture, &dir, sort, true, None, None, None)
				.await
				.expect("again");
			assert_eq!(ids(&listing), ids(&again), "{stage:?}");
			if let Some(wanted) = wanted {
				assert_eq!(ids(&listing), wanted, "{stage:?}");
			}
		}
	}

	/// An overlaid listing has no page boundary, so paging fields with an
	/// overlay are refused, whether by offset or by cursor.
	#[tokio::test]
	async fn an_overlaid_listing_refuses_paging() {
		let fixture = Fixture::new().await;
		let mut query = DirectoryListingQuery::new(SdPath::local(&fixture.source));
		query.input.overlay = Some(Uuid::new_v4());
		let key = row_key(
			query.input.sort_by,
			false,
			false,
			"a",
			0,
			None,
			None,
			"a.txt".into(),
		);
		let cursor = encode_cursor(&key, &query.input);
		for (offset, after) in [
			(Some(1), None),
			(None, Some(cursor.clone())),
			(Some(2), Some(cursor)),
		] {
			let mut paged = query.clone();
			paged.input.offset = offset;
			paged.input.after = after;
			let listing = paged
				.execute(fixture.core.context.clone(), fixture.session())
				.await;
			assert!(
				matches!(&listing, Err(QueryError::InvalidInput(message)) if message.contains("not paged")),
				"{listing:?}"
			);
		}
	}

	/// One page of a directory the store serves.
	async fn store_page(
		fixture: &Fixture,
		dir: &std::path::Path,
		sort_by: DirectorySortBy,
		folders_first: bool,
		limit: Option<u32>,
		offset: Option<u32>,
		after: Option<String>,
	) -> DirectoryListingOutput {
		let mut query = DirectoryListingQuery::new(SdPath::local(dir));
		query.input.sort_by = sort_by;
		query.input.folders_first = Some(folders_first);
		query.input.limit = limit;
		query.input.offset = offset;
		let key = after
			.as_deref()
			.map(|cursor| decode_cursor(cursor, &query.input).expect("cursor"));
		query.input.after = after;
		query
			.list_from_store(&fixture.core.context, dir, key.as_ref())
			.await
			.expect("listed")
			.expect("the store holds the directory")
	}

	/// Records to index: `(relative path, kind, size, mtime, sampled hash)`.
	fn store_entries(rows: &[Row]) -> Vec<crate::ops::files::fixture::Entry<'_>> {
		rows.iter()
			.map(|(path, kind, size, mtime, sampled)| {
				let sampled = (*kind == FileKind::File).then_some(sampled.as_str());
				(path.as_str(), *kind, *size, *mtime, sampled, None, None)
			})
			.collect()
	}

	/// The store path pages like the arena path: by cursor and by offset
	/// it gives the full listing's rows, in its order, once each, with
	/// the keys sorted on the blocking pool for a large directory.
	#[tokio::test(flavor = "multi_thread")]
	async fn store_served_pages_cover_the_full_listing() {
		let fixture = Fixture::new().await;
		let mut rows: Vec<Row> = (0..READ_CHUNK * 3)
			.map(|i| {
				let name = match i % 3 {
					0 => format!("stored/File_{:03}.txt", i / 3),
					1 => format!("stored/file_{:03}.DAT", i / 3),
					_ => format!("stored/other-{i}.bin"),
				};
				(
					name,
					FileKind::File,
					(i % 7) as i64,
					T + (i % 5) as i64 * 1_000,
					format!("s{i}"),
				)
			})
			.collect();
		for name in ["Zeta", "alpha", "mid"] {
			rows.push((
				format!("stored/{name}"),
				FileKind::Directory,
				0,
				T,
				String::new(),
			));
		}
		fixture.index(&fixture.source, &store_entries(&rows)).await;
		let dir = fixture.source.join("stored");
		let total = rows.len() as u32;

		for sort in [
			DirectorySortBy::Name,
			DirectorySortBy::Modified,
			DirectorySortBy::Size,
			DirectorySortBy::Type,
		] {
			for folders_first in [false, true] {
				let before = probe::counts(&dir);
				let full = store_page(&fixture, &dir, sort, folders_first, None, None, None).await;
				let built = probe::counts(&dir);
				assert!(built.blocking_builds > before.blocking_builds);
				// Keying, sorting and building the rows all ran inside the
				// blocking closure; nothing was built on the worker.
				assert_eq!(
					built.files_built_blocking - before.files_built_blocking,
					total as usize
				);
				assert_eq!(built.files_built_inline, before.files_built_inline);
				assert_eq!(full.total_count, total);
				assert_eq!(full.files.len(), total as usize);
				let full = ids(&full);
				let unique: HashSet<Uuid> = full.iter().copied().collect();
				assert_eq!(unique.len(), full.len(), "{sort:?}: an id listed twice");

				let mut by_cursor = Vec::new();
				let mut after = None;
				loop {
					let before = probe::counts(&dir);
					let listing =
						store_page(&fixture, &dir, sort, folders_first, Some(17), None, after)
							.await;
					// Only the page's rows are built as `File`s.
					let built = probe::counts(&dir);
					assert_eq!(
						built.files_built_blocking - before.files_built_blocking,
						listing.files.len()
					);
					assert_eq!(built.files_built_inline, before.files_built_inline);
					assert_eq!(listing.total_count, total);
					assert_eq!(listing.has_more, listing.next.is_some());
					by_cursor.extend(ids(&listing));
					match listing.next {
						Some(next) => after = Some(next),
						None => break,
					}
				}
				assert_eq!(
					by_cursor, full,
					"{sort:?} folders_first={folders_first}: cursor"
				);

				let mut by_offset = Vec::new();
				for start in (0..total).step_by(25) {
					let listing = store_page(
						&fixture,
						&dir,
						sort,
						folders_first,
						Some(25),
						Some(start),
						None,
					)
					.await;
					assert_eq!(listing.has_more, start + 25 < total);
					by_offset.extend(ids(&listing));
				}
				assert_eq!(
					by_offset, full,
					"{sort:?} folders_first={folders_first}: offset"
				);
			}
		}
	}

	/// Photos under `prefix`: every third has no capture date, and the
	/// dated ones repeat ten capture times, so names break ties among
	/// equal dates. `(relative path, kind, size, mtime, sampled hash)` and
	/// each one's date.
	fn photos(prefix: &str, n: usize) -> (Vec<Row>, Vec<Option<String>>) {
		let rows = (0..n)
			.map(|i| {
				(
					format!("{prefix}/IMG_{i:03}.jpg"),
					FileKind::File,
					1 + i as i64,
					T,
					format!("photo-{prefix}-{i}"),
				)
			})
			.collect();
		let dates = (0..n)
			.map(|i| (i % 3 != 0).then(|| format!("2021-01-01T{:02}:00:00Z", i % 10)))
			.collect();
		(rows, dates)
	}

	/// Write each dated photo's capture date into the store's facet rows.
	async fn date_photos(fixture: &Fixture, rows: &[Row], dates: &[Option<String>]) {
		let store = fixture
			.core
			.context
			.volume_index()
			.store_for(&fixture.source)
			.await
			.expect("store");
		let facets: Vec<(String, sd_store::ImageFacet)> = rows
			.iter()
			.zip(dates)
			.filter_map(|((_, _, _, _, sampled), date)| {
				let facet = sd_store::ImageFacet {
					date_taken: Some(date.clone()?),
					..Default::default()
				};
				Some((sampled.clone(), facet))
			})
			.collect();
		let written = sd_store::set_image_facets(store.db().pool(), &facets)
			.await
			.expect("facets");
		assert_eq!(written as usize, facets.len());
	}

	/// The shown names in capture order: dated rows newest first, ties by
	/// name, then the undated rows by name.
	fn capture_order(rows: &[Row], dates: &[Option<String>]) -> Vec<String> {
		let mut keyed: Vec<(u8, std::cmp::Reverse<String>, String)> = rows
			.iter()
			.zip(dates)
			.map(|((path, ..), date)| {
				let stem = shown_name(path.rsplit('/').next().unwrap(), true);
				match date {
					Some(date) => (0, std::cmp::Reverse(date.clone()), stem),
					None => (1, std::cmp::Reverse(String::new()), stem),
				}
			})
			.collect();
		keyed.sort_by(|a, b| (a.0, &a.1, a.2.to_lowercase()).cmp(&(b.0, &b.1, b.2.to_lowercase())));
		keyed.into_iter().map(|(_, _, stem)| stem).collect()
	}

	fn shown(listing: &DirectoryListingOutput) -> Vec<String> {
		listing.files.iter().map(|file| file.name.clone()).collect()
	}

	/// A capture order of an arena-served directory reads real capture
	/// dates from the store: dated rows lead, newest first with names
	/// breaking ties, then the undated rows by name, and pages across the
	/// tier boundary give the same order.
	#[tokio::test(flavor = "multi_thread")]
	async fn a_capture_order_puts_dated_rows_first_newest_first() {
		let fixture = Fixture::new().await;
		let (rows, dates) = photos("photos", READ_CHUNK + 8);
		let dir = fixture.source.join("photos");
		std::fs::create_dir(&dir).expect("mkdir");
		for (path, _, size, ..) in &rows {
			std::fs::write(fixture.source.join(path), vec![b'x'; *size as usize]).expect("write");
		}
		walk(&fixture, &dir, rows.len() as u32).await;
		fixture.index(&fixture.source, &store_entries(&rows)).await;
		date_photos(&fixture, &rows, &dates).await;

		// The arena names each photo by its store record, as an index the
		// store fills does, so the dates are found by the arena's uuids.
		let store = fixture
			.core
			.context
			.volume_index()
			.store_for(&fixture.source)
			.await
			.expect("store");
		let mut records = Vec::new();
		for (path, ..) in &rows {
			let record = sd_store::read::entry_by_path(store.db().pool(), path)
				.await
				.expect("lookup")
				.expect("indexed")
				.uuid;
			records.push((fixture.source.join(path), record));
		}
		{
			let index = arena_of(&fixture, &dir);
			let mut index = index.write().await;
			for (path, record) in records {
				if index.get_entry_uuid(&path) == Some(record) {
					continue;
				}
				let size = std::fs::metadata(&path).expect("stat").len();
				assert!(index.remove_entry(&path));
				let metadata = crate::ops::indexing::metadata::EntryMetadata {
					path: path.clone(),
					kind: ArenaKind::File,
					size,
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
					.add_entries_batch(vec![(path, Some(record), metadata)])
					.expect("added");
			}
		}

		let sort = DirectorySortBy::DateTaken;
		let full = page(&fixture, &dir, sort, false, None, None, None)
			.await
			.expect("full");
		assert_eq!(shown(&full), capture_order(&rows, &dates));
		assert!(
			full.files[0].captured_at().is_some(),
			"the page carries the dates"
		);
		assert!(full.files.last().unwrap().captured_at().is_none());

		let paged = rest_by_cursor(&fixture, &dir, sort, 7, None).await;
		assert_eq!(paged, ids(&full));
	}

	/// A capture order of a store-served directory sorts on the dates the
	/// rows' image facets carry, the order the arena path gives. A guard:
	/// the store's rows hold their facet, so nothing but the rows is read.
	#[tokio::test(flavor = "multi_thread")]
	async fn a_store_served_capture_order_sorts_on_its_dates() {
		let fixture = Fixture::new().await;
		let (rows, dates) = photos("shots", READ_CHUNK + 8);
		fixture.index(&fixture.source, &store_entries(&rows)).await;
		date_photos(&fixture, &rows, &dates).await;
		let dir = fixture.source.join("shots");
		let sort = DirectorySortBy::DateTaken;
		// No arena holds the directory: the listing below is the store's.
		assert!(fixture
			.core
			.context
			.volume_index()
			.get_for_search(&dir)
			.is_none());

		let before = probe::counts(&dir);
		let full = store_page(&fixture, &dir, sort, false, None, None, None).await;
		let built = probe::counts(&dir);
		assert_eq!(
			built.files_built_blocking - before.files_built_blocking,
			rows.len(),
			"the store path built every row"
		);
		assert_eq!(shown(&full), capture_order(&rows, &dates));
		assert!(full.files[0].captured_at().is_some());
		let dated = full
			.files
			.iter()
			.filter(|file| file.captured_at().is_some())
			.count();
		assert_eq!(dated, dates.iter().flatten().count());

		let mut paged = Vec::new();
		let mut after = None;
		loop {
			let listing = store_page(&fixture, &dir, sort, false, Some(7), None, after).await;
			paged.extend(shown(&listing));
			match listing.next {
				Some(next) => after = Some(next),
				None => break,
			}
		}
		assert_eq!(paged, shown(&full));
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

	/// With no source on a drive, opening a folder walks it into scratch. The
	/// first source on the drive creates the drive's partition, and the folder
	/// resolves to it from then on. A listing straight after must still hold
	/// the folder (it read as `total_count` 0 until a fresh walk landed, about
	/// 47s at a million entries), and must not dispatch that walk at all.
	#[tokio::test(flavor = "multi_thread")]
	async fn a_listing_right_after_the_first_source_on_a_drive_is_not_empty() {
		use crate::ops::indexing::{volume_index::tests::tracked_volume, VolumeAnchor};

		const FILES: usize = 40;
		let fixture = Fixture::new().await;
		let drive = fixture.source.parent().expect("a root").to_path_buf();
		let browsed = drive.join("browsed");
		let sibling = drive.join("sibling");
		std::fs::create_dir(&browsed).expect("mkdir");
		std::fs::create_dir(&sibling).expect("mkdir");
		for i in 0..FILES {
			std::fs::write(browsed.join(format!("file-{i}.txt")), "x").expect("write");
		}

		// Browsed with nothing tracked over its drive: the walk lands in scratch.
		walk(&fixture, &browsed, FILES as u32).await;
		let index = fixture.core.context.volume_index();
		assert_eq!(
			index.resolve(&browsed).volume,
			crate::ops::indexing::sources::VolumeKey::Scratch
		);

		// The first source on the drive, as `sources.track` makes it: the drive
		// is mapped, then the source registered over it.
		let anchor = tracked_volume(fixture.library.db(), &drive).await;
		index.track_volume(anchor.uuid, drive.clone());
		index
			.register_source_in(
				Some(fixture.library.id()),
				&sibling,
				Some(VolumeAnchor {
					uuid: anchor.uuid,
					mount_point: drive.clone(),
				}),
			)
			.await
			.expect("registered");
		assert_ne!(
			index.resolve(&browsed).volume,
			crate::ops::indexing::sources::VolumeKey::Scratch,
			"the drive has a partition of its own now"
		);

		// Straight away, on the first look, with nothing waited for.
		let listing = page(
			&fixture,
			&browsed,
			DirectorySortBy::Name,
			false,
			Some(10),
			None,
			None,
		)
		.await
		.expect("listed");
		assert_eq!(listing.total_count, FILES as u32);
		assert_eq!(listing.files.len(), 10);
		assert!(
			!index.is_indexing(&browsed),
			"the folder was served, not walked over again"
		);
	}

	/// A folder opened while the drive's new partition is still taking over the
	/// folder around it is walked into the partition, never into the scratch
	/// copy that is about to be dropped.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_folder_opened_during_a_handoff_is_walked_into_the_partition() {
		use crate::ops::indexing::{
			sources::VolumeKey,
			volume_index::{held_handoff as held, tests::tracked_volume},
		};

		let fixture = Fixture::new().await;
		let drive = fixture.source.parent().expect("a root").to_path_buf();
		let browsed = drive.join("browsed");
		let sub = browsed.join("sub");
		std::fs::create_dir_all(&sub).expect("mkdir");
		for name in ["a.txt", "b.txt", "c.txt"] {
			std::fs::write(sub.join(name), "x").expect("write");
		}
		walk(&fixture, &browsed, 1).await;
		let index = fixture.core.context.volume_index();
		assert_eq!(index.resolve(&browsed).volume, VolumeKey::Scratch);

		held::hold(&drive);
		let anchor = tracked_volume(fixture.library.db(), &drive).await;
		index.track_volume(anchor.uuid, drive.clone());
		assert_eq!(index.resolve(&sub).volume, VolumeKey::Scratch);
		held::reached(&drive).await;

		let listing = page(
			&fixture,
			&sub,
			DirectorySortBy::Name,
			false,
			None,
			None,
			None,
		);
		let settled = async {
			while index.handoff_waiters(&sub) == 0 && !index.is_indexing(&sub) {
				tokio::task::yield_now().await;
			}
			let walked_into_scratch = index.is_indexing(&sub);
			held::release(&drive);
			walked_into_scratch
		};
		let (listing, walked_into_scratch) = tokio::join!(listing, settled);
		listing.expect("listed");
		assert!(!walked_into_scratch, "the walk waits for the handoff");
		assert_ne!(index.resolve(&sub).volume, VolumeKey::Scratch);
		walk(&fixture, &sub, 3).await;
	}

	/// A folder of three files under the fixture's source, not yet walked.
	fn unwalked_folder(fixture: &Fixture) -> std::path::PathBuf {
		let dir = fixture.source.join("raced");
		three_files(&dir);
		dir
	}

	fn three_files(dir: &std::path::Path) {
		std::fs::create_dir_all(dir).expect("mkdir");
		for name in ["a.txt", "b.txt", "c.txt"] {
			std::fs::write(dir.join(name), "x").expect("write");
		}
	}

	async fn look(fixture: &Fixture, dir: &std::path::Path) -> u32 {
		page(fixture, dir, DirectorySortBy::Name, false, None, None, None)
			.await
			.expect("listed")
			.total_count
	}

	/// How many rows the arena holds under `dir`. A listing serves them only
	/// once the walk has settled, so a test looks here while one is running.
	async fn delivered(fixture: &Fixture, dir: &std::path::Path) -> Option<usize> {
		let arena = fixture.core.context.volume_index().resolve_index(dir);
		let arena = arena.read().await;
		arena.child_count(dir)
	}

	/// SD-257: a browse that found the folder unwalked goes on to dispatch
	/// after another browse's walk has settled its flags, while that walk's
	/// job is still live. It used to clear the rows, mark the folder in
	/// progress and join the settled walk, which left the folder empty and in
	/// progress for good.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_browse_racing_a_finishing_walk_lists_what_it_found() {
		use crate::ops::indexing::job::held::{self, Stage};

		let fixture = Fixture::new().await;
		let dir = unwalked_folder(&fixture);
		let late = held::hold(&dir, Stage::Claim);
		let finishing = held::hold(&dir, Stage::Settled);

		let (listed, ()) = tokio::join!(look(&fixture, &dir), async {
			late.reached().await;
			assert_eq!(look(&fixture, &dir).await, 0, "the walk has only begun");
			finishing.reached().await;
			late.release();
		});
		let index = fixture.core.context.volume_index();
		assert!(
			!index.is_indexing(&dir),
			"no walk is left to settle the folder"
		);
		assert_eq!(listed, 3, "the late browse serves what the walk found");
		assert_eq!(look(&fixture, &dir).await, 3);
		assert_eq!(held::walks(&dir), 1);
		finishing.release();
	}

	/// SD-276: a browse that found a source empty goes on to dispatch after the
	/// startup reconcile has filled it. Its walk reads one level, so clearing
	/// first dropped every file below that and nothing read them again.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_browse_racing_a_reconcile_keeps_what_it_found_below() {
		use crate::ops::indexing::{
			job::held::{self, Stage},
			reconcile::reconcile_source,
		};

		let fixture = Fixture::new().await;
		let root = fixture.other.clone();
		let nested = root.join("tango/uniform.txt");
		let index = fixture.core.context.volume_index();
		let late = held::hold(&root, Stage::Claim);
		let settled = held::hold(&root, Stage::Settled);

		tokio::join!(look(&fixture, &root), async {
			late.reached().await;
			std::fs::write(root.join("sierra.txt"), "x").expect("write");
			std::fs::create_dir(root.join("tango")).expect("mkdir");
			std::fs::write(&nested, "x").expect("write");
			reconcile_source(
				&fixture.core.context,
				Some(fixture.library.id()),
				&root,
				true,
			)
			.await
			.expect("reconciled");
			assert!(
				index.resolve_index(&root).read().await.has_entry(&nested),
				"the reconcile reached the nested file"
			);
			late.release();
		});
		settled.reached().await;
		assert_eq!(held::walks(&root), 1, "the late browse walked the root");
		assert!(
			index.resolve_index(&root).read().await.has_entry(&nested),
			"the browse walk keeps what the reconcile found below the root"
		);
		assert_eq!(look(&fixture, &root).await, 2);
		assert_eq!(look(&fixture, &root.join("tango")).await, 1);
		settled.release();
	}

	/// Look at an empty source, fill it through the startup reconcile before
	/// that look claims its walk, make `change` on disk, and let the walk go.
	/// The walk is held once it has settled.
	async fn fill_then_change(
		fixture: &Fixture,
		change: impl FnOnce(&std::path::Path),
	) -> crate::ops::indexing::job::held::Hold {
		use crate::ops::indexing::{
			job::held::{self, Stage},
			reconcile::reconcile_source,
		};

		let root = fixture.other.clone();
		let late = held::hold(&root, Stage::Claim);
		let settled = held::hold(&root, Stage::Settled);
		tokio::join!(look(fixture, &root), async {
			late.reached().await;
			std::fs::write(root.join("sierra.txt"), "x").expect("write");
			for folder in ["tango", "victor"] {
				std::fs::create_dir(root.join(folder)).expect("mkdir");
				std::fs::write(root.join(folder).join("uniform.txt"), "x").expect("write");
			}
			reconcile_source(
				&fixture.core.context,
				Some(fixture.library.id()),
				&root,
				true,
			)
			.await
			.expect("reconciled");
			assert_eq!(
				held_rows(fixture, &root).await,
				[
					"sierra.txt",
					"tango",
					"tango/uniform.txt",
					"victor",
					"victor/uniform.txt"
				]
			);
			change(&root);
			late.release();
		});
		settled
	}

	/// Which of the paths these tests use the map holds under `root`.
	async fn held_rows(fixture: &Fixture, root: &std::path::Path) -> Vec<&'static str> {
		let arena = fixture.core.context.volume_index().resolve_index(root);
		let arena = arena.read().await;
		[
			"late.txt",
			"sierra.txt",
			"tango",
			"tango/uniform.txt",
			"victor",
			"victor/uniform.txt",
		]
		.into_iter()
		.filter(|path| arena.has_entry(&root.join(path)))
		.collect()
	}

	/// A walk that keeps what the reconcile found still drops a file and a
	/// folder deleted since, and keeps the folder that is still there.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_browse_that_skips_the_clear_drops_what_was_deleted() {
		let fixture = Fixture::new().await;
		let root = fixture.other.clone();
		let settled = fill_then_change(&fixture, |root| {
			std::fs::remove_file(root.join("sierra.txt")).expect("remove");
			std::fs::remove_dir_all(root.join("tango")).expect("remove");
		})
		.await;
		settled.reached().await;
		assert_eq!(
			held_rows(&fixture, &root).await,
			["victor", "victor/uniform.txt"]
		);
		assert_eq!(look(&fixture, &root).await, 1);
		settled.release();
	}

	/// A folder replaced by a file takes what was beneath it along.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_browse_that_skips_the_clear_drops_what_a_replaced_folder_held() {
		let fixture = Fixture::new().await;
		let root = fixture.other.clone();
		let settled = fill_then_change(&fixture, |root| {
			std::fs::remove_dir_all(root.join("tango")).expect("remove");
			std::fs::write(root.join("tango"), "x").expect("write");
		})
		.await;
		settled.reached().await;
		assert_eq!(
			held_rows(&fixture, &root).await,
			["sierra.txt", "tango", "victor", "victor/uniform.txt"]
		);
		assert_eq!(look(&fixture, &root).await, 3);
		settled.release();
	}

	/// A dropped folder stops counting as walked with everything beneath it,
	/// or one that comes back is served as empty and never walked. Folders
	/// that are still there, and those on another drive, keep their marks.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_browse_that_skips_the_clear_forgets_a_dropped_folder_was_walked() {
		use crate::ops::indexing::{
			change_detection::handler::ChangeHandler,
			job::held::{self, Stage},
			sources::VolumeAnchor,
			ArenaWriter,
		};

		let fixture = Fixture::new().await;
		let root = fixture.other.clone();
		let index = fixture.core.context.volume_index();
		let tango = root.join("tango");
		let drive = tango.join("drive");
		index
			.register_source_in(
				Some(fixture.library.id()),
				&drive,
				Some(VolumeAnchor {
					uuid: Uuid::now_v7(),
					mount_point: drive.clone(),
				}),
			)
			.await
			.expect("registered");
		assert!(!Arc::ptr_eq(
			&index.resolve_index(&drive),
			&index.resolve_index(&root)
		));
		// Held while the root is still in progress, which keeps a startup
		// reconcile from filling the folder that returns.
		let root_landed = held::hold(&root, Stage::Landed);
		let settled = fill_then_change(&fixture, |root| {
			std::fs::create_dir(root.join("tango two")).expect("mkdir");
			std::fs::create_dir(root.join("whiskey")).expect("mkdir");
			for walked in [
				"tango",
				"tango/deep",
				"tango/drive",
				"tango two",
				"victor",
				"whiskey",
			] {
				index.mark_indexing_complete(&root.join(walked));
			}
			std::fs::remove_dir_all(root.join("tango")).expect("remove");
			std::fs::remove_dir_all(root.join("victor")).expect("remove");
			std::fs::write(root.join("victor"), "x").expect("write");
		})
		.await;
		root_landed.reached().await;

		// The folder returns with a file, and its own row lands first, as the
		// watcher would write it.
		std::fs::create_dir(&tango).expect("mkdir");
		std::fs::write(tango.join("uniform.txt"), "x").expect("write");
		ArenaWriter::new(
			index.resolve_index(&root),
			fixture.core.context.events.clone(),
			index.store_for(&root).await,
		)
		.handle_new_entries(&[tango.clone()])
		.await
		.expect("written");
		assert_eq!(delivered(&fixture, &tango).await, Some(0));

		let landed = held::hold(&tango, Stage::Landed);
		let walked = held::hold(&tango, Stage::Settled);
		assert_eq!(look(&fixture, &tango).await, 0);
		assert!(
			index.is_indexing(&tango),
			"the first listing of the returned folder starts a walk"
		);
		landed.release();
		walked.reached().await;
		assert_eq!(held::walks(&tango), 1);
		assert_eq!(look(&fixture, &tango).await, 1);

		assert!(
			!index.is_indexed(&tango.join("deep")),
			"beneath a dropped folder"
		);
		assert!(
			!index.is_indexed(&root.join("victor")),
			"replaced by a file"
		);
		assert!(
			index.is_indexed(&root.join("tango two")),
			"shares a name prefix"
		);
		assert!(index.is_indexed(&root.join("whiskey")), "still there");
		assert!(index.is_indexed(&drive), "in another partition");
		walked.release();
		root_landed.release();
		settled.release();
	}

	/// A case-only rename leaves one row, also where the old spelling still
	/// opens the file.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_browse_that_skips_the_clear_drops_an_old_spelling() {
		let fixture = Fixture::new().await;
		let root = fixture.other.clone();
		let settled = fill_then_change(&fixture, |root| {
			std::fs::rename(root.join("sierra.txt"), root.join("Sierra.txt")).expect("rename");
		})
		.await;
		settled.reached().await;
		assert_eq!(
			held_rows(&fixture, &root).await,
			["tango", "tango/uniform.txt", "victor", "victor/uniform.txt"]
		);
		assert_eq!(look(&fixture, &root).await, 3);
		settled.release();
	}

	/// Rows that arrive after the walk read the folder are newer than its
	/// listing and stay: a new file, and one deleted before the read and put
	/// back after it.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_browse_keeps_rows_that_arrive_after_it_read_the_folder() {
		use crate::ops::indexing::{
			change_detection::handler::ChangeHandler,
			job::held::{self, Stage},
			ArenaWriter,
		};

		let fixture = Fixture::new().await;
		let root = fixture.other.clone();
		let listed = held::hold(&root, Stage::Listed);
		// The rows are checked while the root is still in progress. Once it has
		// settled, a startup reconcile may put back a row the walk dropped.
		let landed = held::hold(&root, Stage::Landed);
		let settled = fill_then_change(&fixture, |root| {
			std::fs::remove_file(root.join("sierra.txt")).expect("remove");
		})
		.await;
		listed.reached().await;
		let arrived = [root.join("late.txt"), root.join("sierra.txt")];
		for path in &arrived {
			std::fs::write(path, "x").expect("write");
		}
		let index = fixture.core.context.volume_index();
		ArenaWriter::new(
			index.resolve_index(&root),
			fixture.core.context.events.clone(),
			index.store_for(&root).await,
		)
		.handle_new_entries(&arrived)
		.await
		.expect("written");
		listed.release();
		landed.reached().await;
		assert_eq!(
			held_rows(&fixture, &root).await,
			[
				"late.txt",
				"sierra.txt",
				"tango",
				"tango/uniform.txt",
				"victor",
				"victor/uniform.txt"
			]
		);
		landed.release();
		settled.release();
	}

	/// A folder that could not be read says nothing about what is gone.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_browse_that_cannot_read_the_folder_drops_nothing() {
		let fixture = Fixture::new().await;
		let root = fixture.other.clone();
		let settled = fill_then_change(&fixture, |root| {
			std::fs::rename(root, root.with_extension("aside")).expect("rename");
		})
		.await;
		settled.reached().await;
		assert_eq!(held_rows(&fixture, &root).await.len(), 5);
		assert!(!fixture.core.context.volume_index().is_indexed(&root));
		settled.release();
	}

	/// Rows a failed walk left are still cleared by the browse that walks the
	/// folder again, or a file deleted in between would stay listed.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_browse_after_a_failed_walk_drops_what_is_gone() {
		use crate::ops::indexing::job::held::{self, Stage};

		let fixture = Fixture::new().await;
		let dir = unwalked_folder(&fixture);
		held::fail(&dir);
		let failing = held::hold(&dir, Stage::Settled);
		assert_eq!(look(&fixture, &dir).await, 0);
		failing.reached().await;
		assert_eq!(delivered(&fixture, &dir).await, Some(3));

		std::fs::remove_file(dir.join("a.txt")).expect("remove");
		walk(&fixture, &dir, 2).await;
		failing.release();
	}

	/// Two browses that both found the folder unwalked start one walk.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn two_browses_at_once_start_one_walk() {
		use crate::ops::indexing::job::held::{self, Stage};

		let fixture = Fixture::new().await;
		let dir = unwalked_folder(&fixture);
		let first = held::hold(&dir, Stage::Claim);
		let second = held::hold(&dir, Stage::Claim);
		let landed = held::hold(&dir, Stage::Landed);

		tokio::join!(look(&fixture, &dir), look(&fixture, &dir), async {
			first.reached().await;
			second.reached().await;
			first.release();
			second.release();
		});
		landed.reached().await;
		assert_eq!(delivered(&fixture, &dir).await, Some(3));
		assert_eq!(look(&fixture, &dir).await, 0, "not served until it settles");
		assert_eq!(
			delivered(&fixture, &dir).await,
			Some(3),
			"a look keeps them"
		);
		landed.release();
		walk(&fixture, &dir, 3).await;
		assert_eq!(held::walks(&dir), 1);
	}

	/// A walk that failed can be tried again at once, even while its job is
	/// still on its way out.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_failed_walk_is_retried_while_its_job_is_still_live() {
		use crate::ops::indexing::job::held::{self, Stage};

		let fixture = Fixture::new().await;
		let dir = fixture.source.join("empty-then-filled");
		std::fs::create_dir(&dir).expect("mkdir");
		held::fail(&dir);
		let failing = held::hold(&dir, Stage::Settled);
		assert_eq!(look(&fixture, &dir).await, 0);
		failing.reached().await;
		let index = fixture.core.context.volume_index();
		assert!(!index.is_indexing(&dir) && !index.is_indexed(&dir));

		three_files(&dir);
		walk(&fixture, &dir, 3).await;
		assert_eq!(held::walks(&dir), 2, "the retry is a walk of its own");
		failing.release();
	}

	/// The source at `root`, walked the way tracking it does.
	async fn walk_source(
		fixture: &Fixture,
		root: &std::path::Path,
	) -> crate::infra::job::types::JobId {
		let context = &fixture.core.context;
		let id = context
			.volume_index()
			.sources_of(fixture.library.id())
			.into_iter()
			.find(|source| source.root == root)
			.expect("registered")
			.id;
		let job = crate::ops::sources::track::action::dispatch_source_walk(
			&fixture.library,
			context,
			id,
			root.to_path_buf(),
			false,
			false,
		)
		.await
		.expect("dispatched");
		crate::infra::job::types::JobId(job)
	}

	/// A dispatch that joins a walk still running takes nothing away from it:
	/// the rows it has delivered stay, and it settles the folder.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn joining_a_running_walk_keeps_the_rows_it_delivered() {
		use crate::ops::indexing::job::held::{self, Stage};

		let fixture = Fixture::new().await;
		let root = fixture.other.clone();
		three_files(&root);
		let landed = held::hold(&root, Stage::Landed);
		let settled = held::hold(&root, Stage::Settled);
		let running = walk_source(&fixture, &root).await;
		landed.reached().await;
		assert_eq!(delivered(&fixture, &root).await, Some(3));

		assert_eq!(walk_source(&fixture, &root).await, running, "joined");
		let index = fixture.core.context.volume_index();
		assert!(index.is_indexing(&root));
		assert_eq!(delivered(&fixture, &root).await, Some(3), "its rows stay");

		landed.release();
		settled.reached().await;
		assert!(index.is_indexed(&root) && !index.is_indexing(&root));
		assert_eq!(look(&fixture, &root).await, 3);
		assert_eq!(held::walks(&root), 1);
		settled.release();
	}

	/// Indexing a folder by hand while it is being walked joins that walk.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn indexing_by_hand_joins_a_running_walk() {
		use crate::infra::action::LibraryAction;
		use crate::ops::indexing::{
			job::held::{self, Stage},
			IndexInput, IndexingAction,
		};

		let fixture = Fixture::new().await;
		let root = fixture.other.clone();
		three_files(&root);
		let landed = held::hold(&root, Stage::Landed);
		let settled = held::hold(&root, Stage::Settled);
		let running = walk_source(&fixture, &root).await;
		landed.reached().await;

		let input = IndexInput::single(fixture.library.id(), root.clone());
		let by_hand = IndexingAction::from_input(input)
			.expect("input")
			.execute(fixture.library.clone(), fixture.core.context.clone())
			.await
			.expect("dispatched");
		assert_eq!(by_hand.id, running, "joined");
		assert_eq!(delivered(&fixture, &root).await, Some(3), "its rows stay");

		landed.release();
		settled.reached().await;
		assert_eq!(look(&fixture, &root).await, 3);
		assert_eq!(held::walks(&root), 1);
		settled.release();
	}

	/// A source walked again while its last walk is on its way out gets a walk
	/// of its own. A bucket's rescan waits for the flag and dispatches right
	/// then, and used to leave the source in progress for good.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_source_walked_again_as_its_walk_finishes_is_settled() {
		use crate::ops::indexing::job::held::{self, Stage};

		let fixture = Fixture::new().await;
		let root = fixture.other.clone();
		three_files(&root);
		let first = held::hold(&root, Stage::Settled);
		let finishing = walk_source(&fixture, &root).await;
		first.reached().await;

		std::fs::write(root.join("d.txt"), "x").expect("write");
		let second = held::hold(&root, Stage::Settled);
		let again = walk_source(&fixture, &root).await;
		assert_ne!(again, finishing, "a settled walk is not joined");
		second.reached().await;
		let index = fixture.core.context.volume_index();
		assert!(index.is_indexed(&root) && !index.is_indexing(&root));
		assert_eq!(look(&fixture, &root).await, 4);
		first.release();
		second.release();
	}

	/// A folder whose walk into scratch is still running when its drive gets a
	/// partition is walked into the partition. Joining the scratch walk would
	/// leave the partition's flag with nothing to settle it.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_partition_does_not_join_a_walk_into_scratch() {
		use crate::ops::indexing::{
			job::held::{self, Stage},
			sources::VolumeKey,
			volume_index::tests::tracked_volume,
		};

		let fixture = Fixture::new().await;
		let drive = fixture.source.parent().expect("a root").to_path_buf();
		let browsed = drive.join("browsed");
		three_files(&browsed);
		let scratch = held::hold(&browsed, Stage::Landed);
		// The partition's walk settles first, while the one into scratch is held.
		let partitioned = held::hold(&browsed, Stage::Settled);
		let orphaned = held::hold(&browsed, Stage::Settled);
		assert_eq!(look(&fixture, &browsed).await, 0);
		scratch.reached().await;
		let index = fixture.core.context.volume_index();
		assert_eq!(index.resolve(&browsed).volume, VolumeKey::Scratch);

		let anchor = tracked_volume(fixture.library.db(), &drive).await;
		index.track_volume(anchor.uuid, drive.clone());
		index.handed_over(&browsed).await;
		assert_ne!(index.resolve(&browsed).volume, VolumeKey::Scratch);

		walk(&fixture, &browsed, 3).await;
		partitioned.reached().await;
		assert_eq!(held::walks(&browsed), 2);
		assert!(index.is_indexed(&browsed) && !index.is_indexing(&browsed));
		partitioned.release();

		scratch.release();
		orphaned.reached().await;
		index.handoffs_settled().await;
		assert!(index.is_indexed(&browsed) && !index.is_indexing(&browsed));
		assert_eq!(look(&fixture, &browsed).await, 3);
		orphaned.release();
	}
}

/// SD-182: rows the writer stores, served straight from the store and
/// from an arena filled from it: one order, with every pre-1970 row
/// oldest and every 1970-01-01T00:00:01.xxx row after them, dated.
#[cfg(test)]
mod pre_epoch_times {
	use sd_store::file::FileKind;

	use super::*;
	use crate::ops::files::fixture::Fixture;
	use crate::ops::indexing::types::{
		pack_stored_millis, unpack_secs, FIRST_DATED_SECS, PRE_EPOCH_SECS,
	};

	/// `(name, ms stored by the writer, packed)`, newest first.
	const ROWS: [(&str, i64, u32); 10] = [
		("beyond.bin", (u32::MAX as i64 + 1) * 1_000, u32::MAX),
		("modern.bin", 1_700_000_000_123, 1_700_000_000),
		("at_2000ms.bin", 2_000, 2),
		("at_1999ms.bin", 1_999, FIRST_DATED_SECS),
		("at_1500ms.bin", 1_500, FIRST_DATED_SECS),
		("at_1000ms.bin", 1_000, FIRST_DATED_SECS),
		("at_999ms.bin", 999, FIRST_DATED_SECS),
		("epoch_and_1ms.bin", 1, FIRST_DATED_SECS),
		("minus_1ms.bin", -1, PRE_EPOCH_SECS),
		("minus_1s.bin", -1_000, PRE_EPOCH_SECS),
	];

	#[tokio::test(flavor = "multi_thread")]
	async fn the_store_listing_ranks_every_time_as_the_arena_does() {
		let fixture = Fixture::new().await;
		let mut entries: Vec<crate::ops::files::fixture::Entry<'_>> = ROWS
			.iter()
			.map(|(name, ms, _)| (*name, FileKind::File, 1, *ms, None, None, None))
			.collect();
		// A row with no time, which a newest-first order puts first.
		entries.push(("undated.bin", FileKind::File, 1, 0, None, None, None));
		let paths: Vec<String> = entries.iter().map(|e| format!("t/{}", e.0)).collect();
		for (entry, path) in entries.iter_mut().zip(&paths) {
			entry.0 = path.as_str();
		}
		fixture.index(&fixture.source, &entries).await;
		let dir = fixture.source.join("t");

		for (name, ms, packed) in ROWS {
			assert_eq!(
				store_modified_secs(Some(ms)),
				Some(i64::from(packed)),
				"{name}"
			);
			let shown = unpack_secs(pack_stored_millis(Some(ms)));
			assert_eq!(shown.is_none(), packed == PRE_EPOCH_SECS, "{name}");
		}
		assert_eq!(store_modified_secs(Some(0)), None);

		let mut query = DirectoryListingQuery::new(SdPath::local(&dir));
		query.input.sort_by = DirectorySortBy::Modified;
		query.input.limit = None;
		let from_store = query
			.list_from_store(&fixture.core.context, &dir, None)
			.await
			.expect("listed")
			.expect("the store holds the directory");
		let names = |listing: &DirectoryListingOutput| -> Vec<String> {
			listing
				.files
				.iter()
				.map(|file| {
					file.sd_path
						.path()
						.and_then(|path| path.file_name())
						.map(|name| name.to_string_lossy().into_owned())
						.unwrap_or_default()
				})
				.collect()
		};
		let listed = names(&from_store);
		let pre: Vec<usize> = ["minus_1ms.bin", "minus_1s.bin"]
			.iter()
			.map(|n| listed.iter().position(|l| l == n).expect("listed"))
			.collect();
		for name in [
			"at_1000ms.bin",
			"at_1500ms.bin",
			"at_1999ms.bin",
			"epoch_and_1ms.bin",
		] {
			let at = listed.iter().position(|l| l == name).expect("listed");
			assert!(
				pre.iter().all(|&p| at < p),
				"{name} lists newer than pre-1970: {listed:?}"
			);
		}
		assert_eq!(listed.first().map(String::as_str), Some("undated.bin"));
		assert_eq!(&listed[1..3], ["beyond.bin", "modern.bin"]);

		let store = fixture
			.core
			.context
			.volume_index()
			.store_for(&fixture.source)
			.await
			.expect("store");
		let arena = Arc::new(RwLock::new(Arena::new().expect("arena")));
		crate::ops::indexing::volume_index::fill_arena_from_store(
			&arena,
			store.db(),
			&fixture.source,
		)
		.await
		.expect("filled");
		let from_arena = query
			.list_arena(&arena, &dir, "here", None, None)
			.await
			.expect("listed")
			.expect("held");
		assert_eq!(names(&from_arena), listed, "one order on both paths");
	}
}
