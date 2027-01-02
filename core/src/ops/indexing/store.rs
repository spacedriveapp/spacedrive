//! The durable half of a filesystem source.
//!
//! The arena answers reads and the store keeps identity; this is the seam
//! between them. [`MemoryAdapter`](super::MemoryAdapter) writes to both: the
//! arena inline, because a browse is waiting on it, and the store through a
//! channel, because SQLite is not on that path and must not become part of it.
//!
//! One writer task per source owns the [`Ledger`] and the [`SourceDb`]. Owning
//! them rather than sharing them is what keeps resolution lock-free — `resolve`
//! needs `&mut`, and a single consumer means nothing else can be halfway
//! through a rebind while it runs.
//!
//! The queue applies backpressure rather than dropping. A walk that outruns
//! SQLite waits; a store that quietly skipped observations would claim a
//! completeness it does not have, and the sweep would then read the gap as
//! deletion.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use sd_store::{
	filesystem_schema, ContentIdentity, FileKind, FileWrite, ImageFacet, Ledger, Observation,
	PendingFacet, SourceDb, SourceManager, SubtreeRename, VideoFacet,
};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::ops::indexing::metadata::EntryMetadata;
use crate::ops::indexing::state::EntryKind;

/// Resolved observations held before a batch commits. Large enough that a walk
/// commits in units of work rather than per file, small enough that losing the
/// uncommitted tail costs a fraction of a second of walking.
const BATCH_SIZE: usize = 512;

/// How long a partial batch waits for company before committing anyway. The
/// watcher delivers in ones and twos and should not sit in the queue.
const BATCH_LINGER: Duration = Duration::from_millis(250);

/// Depth of the queue between the arena and the writer.
const QUEUE_DEPTH: usize = 8192;

/// `_sync_state` key present while a walk of the whole source is unfinished.
const WALK_UNFINISHED: &str = "walk_unfinished";

/// What the arena tells the store it saw.
enum Ingest {
	/// Paths the walk or the watcher found. The reply carries the record uuid
	/// each one resolved to, which is the identity the arena then writes.
	Observe {
		observations: Vec<Observation>,
		identities: oneshot::Sender<Vec<Uuid>>,
	},
	/// A rename the watcher watched happen, so identity needs no guessing.
	Rename {
		from: String,
		observation: Observation,
	},
	/// A delete the watcher watched happen.
	Lost { external_id: String, subtree: bool },
	/// A complete walk of the whole source is starting; everything the store
	/// holds is presumed gone until this walk sees it.
	BeginSweep,
	/// That walk finished. What it never saw is deleted, except under the
	/// subtrees it could not read.
	FinishSweep { unreachable: Vec<String> },
	/// The bytes behind some records have been identified.
	Identified(Vec<(Uuid, ContentIdentity)>),
	/// The bytes behind some records could not be read, and why.
	Unreadable(Vec<(Uuid, String)>),
	/// What an EXIF read of some bytes said, keyed by content hash.
	ImageFacets(Vec<(String, ImageFacet)>),
	/// What a container header read of some bytes said, keyed by content hash.
	VideoFacets(Vec<(String, VideoFacet)>),
	/// Commit what is pending and answer with what has failed to land since
	/// the previous flush barrier. Nothing is the only success.
	Flush(oneshot::Sender<Failures>),
}

/// Writes that failed to land since the last flush barrier, and why the last
/// of them did.
#[derive(Debug, Default)]
struct Failures {
	count: u64,
	last: Option<String>,
}

impl Failures {
	fn add(&mut self, count: u64, reason: String) {
		self.count += count;
		self.last = Some(reason);
	}
}

/// The store's record of running out of disk space. A walk reads it after
/// every batch, so it stops at the batch that hit a full volume instead of
/// finishing over writes that went nowhere.
type DiskFull = Arc<parking_lot::Mutex<DiskFullState>>;

#[derive(Debug, Default)]
struct DiskFullState {
	/// How many times a write has failed for lack of space, ever. A walk
	/// compares it with the count when it started, so a failure from before
	/// it, which nothing has written over yet, is not its own.
	raised: u64,
	/// Why the last write failed for lack of space, until a later commit
	/// lands.
	reason: Option<String>,
}

/// What a source's store holds, as the store counts it.
///
/// Directories are records like any other, so a count of files is `records`
/// less `directories`. `contents` is distinct sets of bytes, which is fewer
/// than `records` wherever the source holds the same file twice.
#[derive(Debug, Clone, Copy, Default)]
pub struct SourceCounts {
	pub records: u64,
	pub directories: u64,
	/// Bytes of everything `records` counts but directories, whose size is
	/// the filesystem's bookkeeping rather than anything a person stored.
	pub bytes: u64,
	pub contents: u64,
	/// Bytes that remain if every within-source duplicate collapsed to one
	/// copy: each distinct content counted once, plus every file that has no
	/// content identity yet, which is unique until proven otherwise.
	pub unique_bytes: u64,
}

/// One copy of some bytes inside a source.
#[derive(Debug, Clone)]
pub struct DuplicateCopy {
	pub content_uuid: Uuid,
	pub size: u64,
	pub record_uuid: Uuid,
	pub path: PathBuf,
}

/// A filesystem source's durable store, and the task that writes it.
pub struct SourceStore {
	id: Uuid,
	root: PathBuf,
	db: Arc<SourceDb>,
	/// Dropping this ends the writer loop, which commits what it holds before
	/// it returns.
	tx: mpsc::Sender<Ingest>,
	/// The store's database file, which a disk-full failure names.
	path: PathBuf,
	disk_full: DiskFull,
	/// The content text index beside the store, opened on first use.
	text: std::sync::OnceLock<Arc<sd_store::ContentTextIndex>>,
	/// The semantic vector index beside the text index, opened on first use.
	vectors: std::sync::OnceLock<Arc<sd_store::VectorIndex>>,
	/// What decision models said about this source's files, opened on first
	/// use.
	decisions: std::sync::OnceLock<Arc<sd_store::DecisionIndex>>,
}

impl std::fmt::Debug for SourceStore {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("SourceStore")
			.field("id", &self.id)
			.field("root", &self.root)
			.finish()
	}
}

impl SourceStore {
	/// Open a source's store, creating it on first attach, and start its
	/// writer with the ledger already loaded.
	///
	/// `stores_dir` is the directory the store's own directory sits in, as
	/// the source layer resolved it from the source's placement: the data
	/// directory's `sources/` for an in-library store, the root's
	/// `.spacedrive/sources/` for one placed on the source.
	pub async fn open(stores_dir: &Path, id: Uuid, root: PathBuf) -> Result<Arc<Self>> {
		let manager = SourceManager::new(stores_dir.to_path_buf());
		let path = manager.source_dir(&id.simple().to_string()).join("data.db");
		let db = manager
			.ensure(&id.simple().to_string(), &filesystem_schema())
			.await
			.with_context(|| format!("open source store for {id}"))?;
		let db = Arc::new(db);

		let ledger = Ledger::load(db.pool())
			.await
			.with_context(|| format!("load ledger for {id}"))?;
		tracing::debug!(source = %id, records = ledger.len(), "source store attached");

		// Rows identified before the loaded extensions existed take their
		// kinds now, so a store opened after startup is never behind them.
		match super::kinds::name_kinds_in_store(&db, &crate::filetype::FileTypeRegistry::current())
			.await
		{
			Ok(0) => {}
			Ok(named) => {
				tracing::info!(source = %id, named, "named content rows after extension kinds")
			}
			Err(error) => {
				tracing::warn!(source = %id, %error, "could not name content rows after extension kinds")
			}
		}

		let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
		let disk_full = DiskFull::default();
		tokio::spawn(write_loop(
			db.clone(),
			path.clone(),
			ledger,
			rx,
			disk_full.clone(),
		));

		Ok(Arc::new(Self {
			id,
			root,
			db,
			tx,
			path,
			disk_full,
			text: std::sync::OnceLock::new(),
			vectors: std::sync::OnceLock::new(),
			decisions: std::sync::OnceLock::new(),
		}))
	}

	/// Why the last commit failed for lack of disk space, while no commit
	/// has landed since. The reason names the store's file.
	pub fn disk_full(&self) -> Option<String> {
		self.disk_full.lock().reason.clone()
	}

	/// A mark to pass to [`Self::disk_full_since`] later.
	pub fn disk_full_mark(&self) -> u64 {
		self.disk_full.lock().raised
	}

	/// Why a write failed for lack of disk space after `mark` was taken,
	/// unless a commit has landed since.
	pub fn disk_full_since(&self, mark: u64) -> Option<String> {
		let state = self.disk_full.lock();
		if state.raised > mark {
			state.reason.clone()
		} else {
			None
		}
	}

	/// Record that a walk of the whole source has started.
	///
	/// The mark lives in the store, so it outlasts the process: a walk that
	/// fails, or a daemon that dies under it, leaves a store holding part of
	/// the source and a mark that sends the next coverage heal back to walk
	/// it. Only [`Self::finish_walk`] after a clean flush removes it.
	pub async fn begin_walk(&self) -> Result<()> {
		self.db
			.set_cursor(WALK_UNFINISHED, &chrono::Utc::now().to_rfc3339())
			.await
			.map_err(|error| self.write_failed(error, "mark its walk unfinished"))
	}

	/// Clear the mark [`Self::begin_walk`] set, once every write of the walk
	/// has landed. Also rebinds orphaned tag assertions and overlays that
	/// survived a sweep and found new records during this walk.
	pub async fn finish_walk(&self) -> Result<()> {
		sqlx::query("DELETE FROM _sync_state WHERE key = ?")
			.bind(WALK_UNFINISHED)
			.execute(self.db.pool())
			.await
			.map_err(|error| self.write_failed(error.into(), "mark its walk finished"))?;
		if let Err(error) = self.db.rebind_tag_assertions().await {
			tracing::warn!(%error, "tag assertion rebind at walk end failed");
		}
		if let Err(error) = self.db.rebind_overlays().await {
			tracing::warn!(%error, "overlay rebind at walk end failed");
		}
		Ok(())
	}

	/// A write this store refused, named as a full disk when that is why,
	/// because a full disk is what someone has to act on.
	fn write_failed(&self, error: sd_store::Error, doing: &str) -> anyhow::Error {
		if error.is_disk_full() {
			anyhow::anyhow!(
				"disk full: source store {} could not {doing} ({error})",
				self.path.display()
			)
		} else {
			anyhow::anyhow!(
				"source store {} could not {doing}: {error}",
				self.path.display()
			)
		}
	}

	/// Whether a walk of the whole source started and never finished.
	pub async fn walk_unfinished(&self) -> bool {
		match self.db.get_cursor(WALK_UNFINISHED).await {
			Ok(mark) => mark.is_some(),
			Err(error) => {
				tracing::warn!(source = %self.id, %error, "could not read the walk mark");
				false
			}
		}
	}

	pub fn id(&self) -> Uuid {
		self.id
	}

	/// The absolute root the store's relative paths resolve against.
	pub fn root(&self) -> &Path {
		&self.root
	}

	/// The content text index kept beside this store.
	///
	/// It has its own file and its own writer, so the pass that fills it
	/// never holds the lock this store's queue commits through.
	pub async fn text_index(&self) -> Result<Arc<sd_store::ContentTextIndex>> {
		if let Some(index) = self.text.get() {
			return Ok(index.clone());
		}
		let dir = self
			.path
			.parent()
			.with_context(|| format!("store {} has no directory", self.path.display()))?
			.to_path_buf();
		let id = self.id;
		let opened = sd_store::ContentTextIndex::open(&dir)
			.await
			.with_context(|| format!("open the content text index for source {id}"))?;
		// Two first callers may both open it; the second pool is dropped.
		Ok(self.text.get_or_init(|| Arc::new(opened)).clone())
	}

	/// The decision index kept beside this store.
	pub async fn decision_index(&self) -> Result<Arc<sd_store::DecisionIndex>> {
		if let Some(index) = self.decisions.get() {
			return Ok(index.clone());
		}
		let dir = self
			.path
			.parent()
			.with_context(|| format!("store {} has no directory", self.path.display()))?
			.to_path_buf();
		let id = self.id;
		let opened = sd_store::DecisionIndex::open(&dir)
			.await
			.with_context(|| format!("open the decision index for source {id}"))?;
		Ok(self.decisions.get_or_init(|| Arc::new(opened)).clone())
	}

	/// The semantic vector index kept beside the text index.
	///
	/// It reads the text index's rows, so that index is opened first.
	pub async fn vector_index(&self) -> Result<Arc<sd_store::VectorIndex>> {
		if let Some(index) = self.vectors.get() {
			return Ok(index.clone());
		}
		let text = self.text_index().await?;
		let dir = text
			.path()
			.parent()
			.with_context(|| format!("text index {} has no directory", text.path().display()))?
			.to_path_buf();
		let id = self.id;
		let opened = sd_store::VectorIndex::open(&dir)
			.await
			.with_context(|| format!("open the vector index for source {id}"))?;
		Ok(self.vectors.get_or_init(|| Arc::new(opened)).clone())
	}

	/// The store, for readers. Writers go through the queue.
	pub fn db(&self) -> &SourceDb {
		&self.db
	}

	/// Whether this source has committed records for a path it owns.
	///
	/// The source root is the boundary rather than a record, so it is covered
	/// by definition. Descendants must resolve through the durable store. This
	/// deliberately does not flush the writer: a status read must not turn UI
	/// polling into write-path backpressure, and a queued record will appear on
	/// the next read after its batch commits.
	pub async fn contains_path(&self, path: &Path) -> bool {
		if path == self.root {
			return true;
		}
		let Some(external_id) = self.external_id(path) else {
			return false;
		};

		match self.db.resolve_path(&external_id).await {
			Ok(record) => record.is_some(),
			Err(error) => {
				tracing::warn!(source = %self.id, %error, path = %path.display(), "could not resolve path in source store");
				false
			}
		}
	}

	/// Resolve what was seen to record identities, and take it in.
	///
	/// The ledger assigns identity, so this is where a file's uuid comes from:
	/// the arena writes what the store resolved rather than minting its own.
	/// Anything else gives one file two identities, and the tags on one of them
	/// never meet the assertions on the other.
	///
	/// Answers in input order. `None` for a path outside the source root, which
	/// the store has no key for.
	///
	/// Batched because a walk is: one round trip per batch rather than per
	/// file. Resolution itself is a hash lookup and the reply is sent before
	/// anything is committed, so the cost is the queue rather than a
	/// transaction. A commit already in flight does delay the next batch, which
	/// is the backpressure working rather than a stall.
	pub async fn identify(
		&self,
		metadata: &[EntryMetadata],
		known: &[Option<Uuid>],
	) -> Vec<Option<Uuid>> {
		let mut slots: Vec<Option<usize>> = Vec::with_capacity(metadata.len());
		let mut observations = Vec::with_capacity(metadata.len());

		for (index, entry) in metadata.iter().enumerate() {
			match self.observe(entry, known.get(index).copied().flatten()) {
				Some(observation) => {
					slots.push(Some(observations.len()));
					observations.push(observation);
				}
				None => slots.push(None),
			}
		}

		if observations.is_empty() {
			return vec![None; metadata.len()];
		}

		let (identities, resolved) = oneshot::channel();
		self.send(Ingest::Observe {
			observations,
			identities,
		})
		.await;

		let Ok(resolved) = resolved.await else {
			tracing::warn!(source = %self.id, "source store writer is gone; identities unresolved");
			return vec![None; metadata.len()];
		};

		slots
			.into_iter()
			.map(|slot| slot.and_then(|index| resolved.get(index).copied()))
			.collect()
	}

	/// Resolve one path's identity. The watcher's shape.
	pub async fn identify_one(
		&self,
		metadata: &EntryMetadata,
		known: Option<Uuid>,
	) -> Option<Uuid> {
		self.identify(std::slice::from_ref(metadata), &[known])
			.await
			.into_iter()
			.next()
			.flatten()
	}

	/// Record a rename the watcher saw both ends of.
	pub async fn renamed(&self, from: &Path, metadata: &EntryMetadata) {
		let (Some(from), Some(observation)) =
			(self.external_id(from), self.observe(metadata, None))
		else {
			return;
		};
		self.send(Ingest::Rename { from, observation }).await;
	}

	/// Record a delete the watcher saw. A directory takes its subtree with it,
	/// which is one event on the way in and any number of records on the way
	/// out.
	pub async fn lost(&self, path: &Path, is_directory: bool) {
		let Some(external_id) = self.external_id(path) else {
			return;
		};
		self.send(Ingest::Lost {
			external_id,
			subtree: is_directory,
		})
		.await;
	}

	/// Open a sweep, so that what this walk does not see is deleted when it
	/// closes.
	///
	/// Only a complete, unfiltered enumeration of the whole source may open
	/// one. A walk that applied rules, stopped at a depth, or covered a single
	/// directory sees less than the source holds, and absence under it says
	/// nothing about what is on disk. `IndexerJobConfig::enumerates_whole_source`
	/// is that test.
	pub async fn begin_sweep(&self) {
		self.send(Ingest::BeginSweep).await;
	}

	/// Close a sweep, deleting what the walk never saw outside `unreachable`.
	///
	/// `unreachable` carries the directories the walk failed to open. A locked
	/// folder is a walk that did not look, so it costs its own subtree rather
	/// than the walk.
	pub async fn finish_sweep(&self, unreachable: &[PathBuf]) {
		let unreachable = unreachable
			.iter()
			.filter_map(|path| self.external_id(path))
			.collect();
		self.send(Ingest::FinishSweep { unreachable }).await;
	}

	/// What this source reads the contents of.
	pub async fn deep_scope(&self) -> Result<sd_store::DeepScope> {
		super::deep_scope::deep_scope(&self.db, &self.root)
			.await
			.with_context(|| format!("read the deep scope of source {}", self.id))
	}

	/// Files in the deep scope whose bytes have not been identified yet.
	///
	/// Absolute paths, because the caller is going to open them. The store
	/// addresses everything relative to the root so that a drive remounting
	/// somewhere else does not invalidate the queue.
	pub async fn files_needing_content(
		&self,
		batch_size: usize,
	) -> Result<Vec<(Uuid, PathBuf, u64)>> {
		// A failed read is an error, never an empty vector: a hashing job
		// reads emptiness as a drained queue and reports success.
		let scope = self.deep_scope().await?;
		let pending = sd_store::files_needing_content(self.db.pool(), batch_size, &scope)
			.await
			.with_context(|| format!("list files needing content in source {}", self.id))?;
		Ok(pending
			.into_iter()
			.map(|file| {
				(
					file.uuid,
					self.root.join(&file.external_id),
					file.size.max(0) as u64,
				)
			})
			.collect())
	}

	/// Files this source holds more than one copy of, largest first.
	///
	/// Absolute paths, since a caller is going to show them to someone or open
	/// them.
	pub async fn duplicates(&self, min_size: u64, group_limit: usize) -> Vec<DuplicateCopy> {
		match sd_store::duplicate_copies(self.db.pool(), min_size as i64, group_limit).await {
			Ok(copies) => copies
				.into_iter()
				.map(|copy| DuplicateCopy {
					content_uuid: copy.content_uuid,
					size: copy.size.unwrap_or(0).max(0) as u64,
					record_uuid: copy.record_uuid,
					path: self.root.join(&copy.external_id),
				})
				.collect(),
			Err(error) => {
				tracing::warn!(source = %self.id, %error, "could not list duplicates");
				Vec::new()
			}
		}
	}

	/// The identity of the bytes behind one of this source's records.
	pub async fn content_of(&self, record_uuid: Uuid) -> Option<Uuid> {
		sd_store::content_of(self.db.pool(), record_uuid)
			.await
			.unwrap_or_default()
	}

	/// Every copy of the given bytes that this source holds.
	///
	/// Absolute paths, for the same reason [`Self::duplicates`] gives them:
	/// a caller is going to show them to someone or open them.
	pub async fn copies_of_content(&self, content_uuid: Uuid) -> Vec<DuplicateCopy> {
		match sd_store::copies_of_content(&self.db, content_uuid).await {
			Ok(copies) => copies
				.into_iter()
				.map(|copy| DuplicateCopy {
					content_uuid: copy.content_uuid,
					size: copy.size.unwrap_or(0).max(0) as u64,
					record_uuid: copy.record_uuid,
					path: self.root.join(&copy.external_id),
				})
				.collect(),
			Err(error) => {
				tracing::warn!(source = %self.id, %error, "could not list copies");
				Vec::new()
			}
		}
	}

	/// Shared-content copies whose bytes have not been read in full, as
	/// absolute paths, with the sampled hash the verdict must land against.
	pub async fn files_needing_verification(
		&self,
		batch_size: usize,
	) -> Result<Vec<(Uuid, PathBuf, u64, Option<String>)>> {
		// A failed read is an error, never an empty vector: a verification
		// job reads emptiness as a drained queue and reports success.
		let pending = sd_store::files_needing_verification(self.db.pool(), batch_size)
			.await
			.with_context(|| format!("list files needing verification in source {}", self.id))?;
		Ok(pending
			.into_iter()
			.map(|file| {
				(
					file.uuid,
					self.root.join(&file.external_id),
					file.size.max(0) as u64,
					file.sampled_hash,
				)
			})
			.collect())
	}

	/// How many shared-content copies still carry only a sampled hash.
	pub async fn files_needing_verification_count(&self) -> Result<u64> {
		let count = sd_store::count_files_needing_verification(self.db.pool())
			.await
			.with_context(|| format!("count files needing verification in source {}", self.id))?;
		Ok(count.max(0) as u64)
	}

	/// How many files in the deep scope are still waiting to be identified.
	pub async fn files_needing_content_count(&self) -> Result<u64> {
		let scope = self.deep_scope().await?;
		let count = sd_store::count_files_needing_content(self.db.pool(), &scope)
			.await
			.with_context(|| format!("count files needing content in source {}", self.id))?;
		Ok(count.max(0) as u64)
	}

	/// Put every file whose identification failed back in the pending set,
	/// for a volume that came back: the failures were the volume's, not the
	/// files'. Returns how many files are pending again.
	pub async fn retry_failed_identifications(&self) -> Result<u64> {
		sd_store::clear_content_errors(self.db.pool())
			.await
			.with_context(|| format!("clear content errors in source {}", self.id))
	}

	/// Record what the bytes behind these records turned out to be.
	pub async fn identified(&self, identities: Vec<(Uuid, ContentIdentity)>) {
		if identities.is_empty() {
			return;
		}
		self.send(Ingest::Identified(identities)).await;
	}

	/// Record why these files' bytes could not be read, so the pending set
	/// shrinks instead of handing them back on every pass.
	pub async fn content_unreadable(&self, failures: Vec<(Uuid, String)>) {
		if failures.is_empty() {
			return;
		}
		self.send(Ingest::Unreadable(failures)).await;
	}

	/// Image or video records whose facet row is missing or describes other
	/// bytes, past the `after` row id. Absolute paths, because the caller
	/// opens them. Any other kind has no facet and nothing pending.
	pub async fn files_needing_facets(
		&self,
		kind: crate::domain::ContentKind,
		after: i64,
		batch_size: usize,
	) -> Result<Vec<(PendingFacet, PathBuf)>> {
		let pool = self.db.pool();
		let pending = match kind {
			crate::domain::ContentKind::Image => {
				sd_store::files_needing_image_facets(pool, kind as i64, after, batch_size).await
			}
			crate::domain::ContentKind::Video => {
				sd_store::files_needing_video_facets(pool, kind as i64, after, batch_size).await
			}
			_ => Ok(Vec::new()),
		}
		.with_context(|| format!("list {kind:?} records needing facets in source {}", self.id))?;
		Ok(pending
			.into_iter()
			.map(|image| {
				let path = self.root.join(&image.external_id);
				(image, path)
			})
			.collect())
	}

	/// How many image or video records are still waiting for a facet row.
	pub async fn files_needing_facets_count(
		&self,
		kind: crate::domain::ContentKind,
	) -> Result<u64> {
		let pool = self.db.pool();
		let count = match kind {
			crate::domain::ContentKind::Image => {
				sd_store::count_files_needing_image_facets(pool, kind as i64).await
			}
			crate::domain::ContentKind::Video => {
				sd_store::count_files_needing_video_facets(pool, kind as i64).await
			}
			_ => Ok(0),
		}
		.with_context(|| {
			format!(
				"count {kind:?} records needing facets in source {}",
				self.id
			)
		})?;
		Ok(count.max(0) as u64)
	}

	/// Record what an EXIF read of these bytes said. Each row lands on every
	/// record holding the hash.
	pub async fn image_facets(&self, facets: Vec<(String, ImageFacet)>) {
		if facets.is_empty() {
			return;
		}
		self.send(Ingest::ImageFacets(facets)).await;
	}

	/// Record what a container header read of these bytes said. Each row
	/// lands on every record holding the hash.
	pub async fn video_facets(&self, facets: Vec<(String, VideoFacet)>) {
		if facets.is_empty() {
			return;
		}
		self.send(Ingest::VideoFacets(facets)).await;
	}

	/// Write a dated, self-contained copy of this source's store.
	///
	/// `VACUUM INTO` runs against the live database without stopping the
	/// writer: the copy is a consistent snapshot as of its transaction, and
	/// everything queued behind it lands in the live store as usual. The
	/// flush first means the copy holds what the caller has already seen
	/// committed, not a state from before their last write.
	///
	/// This is what preserves a filesystem's indexed state before it gets
	/// reorganised: the live store follows the disk, and the next sweep
	/// forgets whatever a cleanup deleted. The frozen copy does not.
	pub async fn freeze_into(&self, dir: &Path) -> Result<PathBuf> {
		// A freeze that proceeds past a failed flush certifies a store that
		// silently lost writes; the archival copy must refuse instead.
		self.flush()
			.await
			.context("source store did not commit cleanly; refusing to freeze")?;

		std::fs::create_dir_all(dir)
			.with_context(|| format!("create freeze directory {}", dir.display()))?;
		let stamp = chrono::Utc::now().format("%Y-%m-%dT%H%M%SZ");
		let path = dir.join(format!("{stamp}.db"));
		if path.exists() {
			anyhow::bail!("a freeze already exists at {}", path.display());
		}

		sqlx::query("VACUUM INTO ?")
			.bind(
				path.to_str().with_context(|| {
					format!("freeze path is not valid UTF-8: {}", path.display())
				})?,
			)
			.execute(self.db.pool())
			.await
			.with_context(|| format!("vacuum into {}", path.display()))?;

		tracing::info!(source = %self.id, path = %path.display(), "source frozen");
		Ok(path)
	}

	/// What this source actually persists: records, and the bytes behind them.
	///
	/// Read from the store rather than counted off the arena, because the arena
	/// maps the whole drive and a source is a scope over part of it. Asking the
	/// partition would report a nested source as owning everything around it.
	pub async fn counts(&self) -> Option<SourceCounts> {
		// Committed rows still answer honestly when the writer is unhealthy;
		// the failure is logged rather than hiding the counts that did land.
		if let Err(error) = self.flush().await {
			tracing::warn!(source = %self.id, %error, "counts read without a clean flush");
		}
		let row: (i64, i64, Option<i64>, i64, Option<i64>, Option<i64>) = sqlx::query_as(
			"SELECT (SELECT COUNT(*) FROM record),
			        (SELECT COUNT(*) FROM record WHERE type = 'directory'),
			        (SELECT SUM(f.size) FROM facet_file f
			          JOIN record r ON r.uuid = f.record_uuid
			         WHERE r.type <> 'directory'),
			        (SELECT COUNT(*) FROM content),
			        (SELECT SUM(c.size) FROM content c
			          JOIN (SELECT DISTINCT content_id FROM record
			                 WHERE content_id IS NOT NULL) r ON r.content_id = c.id),
			        (SELECT SUM(f.size) FROM facet_file f
			          JOIN record r ON r.uuid = f.record_uuid
			         WHERE r.type = 'file' AND r.content_id IS NULL)",
		)
		.fetch_one(self.db.pool())
		.await
		.ok()?;
		Some(SourceCounts {
			records: row.0.max(0) as u64,
			directories: row.1.max(0) as u64,
			bytes: row.2.unwrap_or(0).max(0) as u64,
			contents: row.3.max(0) as u64,
			unique_bytes: (row.4.unwrap_or(0).max(0) + row.5.unwrap_or(0).max(0)) as u64,
		})
	}

	/// Commit everything queued so far and wait for it to land.
	///
	/// This is the durability barrier: success means every write accepted
	/// before it committed. A dead writer or a failed commit is an error,
	/// never silence, because a job that flushes and hears nothing would
	/// report queue drainage as durable success.
	pub async fn flush(&self) -> Result<()> {
		let (done, wait) = oneshot::channel();
		self.send(Ingest::Flush(done)).await;
		match wait.await {
			Ok(Failures { count: 0, .. }) => Ok(()),
			Ok(Failures { count, last }) => anyhow::bail!(
				"{count} write(s) failed to commit in source store {}: {}",
				self.id,
				last.unwrap_or_default()
			),
			Err(_) => anyhow::bail!(
				"source store {} writer is gone; queued writes are not durable",
				self.id
			),
		}
	}

	async fn send(&self, ingest: Ingest) {
		if self.tx.send(ingest).await.is_err() {
			tracing::warn!(source = %self.id, "source store writer is gone; observation dropped");
		}
	}

	/// A path's key in this source: relative to the root, so a drive that
	/// remounts elsewhere does not invalidate every row, and separated by `/`
	/// whatever wrote it, so a drive indexed on one platform reads on another.
	pub(crate) fn external_id(&self, path: &Path) -> Option<String> {
		let relative = path.strip_prefix(&self.root).ok()?;
		let key = relative.to_string_lossy();
		if key.is_empty() {
			return None;
		}
		Some(match std::path::MAIN_SEPARATOR {
			'/' => key.into_owned(),
			separator => key.replace(separator, "/"),
		})
	}

	fn observe(&self, metadata: &EntryMetadata, known: Option<Uuid>) -> Option<Observation> {
		let external_id = self.external_id(&metadata.path)?;
		let name = metadata
			.path
			.file_name()
			.map(|n| n.to_string_lossy().into_owned())
			.unwrap_or_else(|| external_id.clone());

		Some(Observation {
			external_id,
			kind: match metadata.kind {
				EntryKind::File => FileKind::File,
				EntryKind::Directory => FileKind::Directory,
				EntryKind::Symlink => FileKind::Symlink,
			},
			name,
			size: metadata.size as i64,
			mtime: metadata.modified.map(unix_millis).unwrap_or(0),
			created: metadata.created.map(unix_millis),
			accessed: metadata.accessed.map(unix_millis),
			inode: metadata.inode.map(|i| i as i64),
			mode: metadata.permissions.map(|p| p as i64),
			uid: metadata.uid.map(|u| u as i64),
			gid: metadata.gid.map(|g| g as i64),
			link_target: metadata.link_target.clone(),
			extension: metadata
				.path
				.extension()
				.map(|e| e.to_string_lossy().into_owned()),
			is_hidden: metadata.is_hidden,
			identity: known,
		})
	}
}

/// The order to resolve a batch in: shallower paths first.
///
/// A record's parent is looked up through the ledger, so a directory has to be
/// bound before anything under it or the child is written with no parent and
/// the tree never forms. Discovery reads a directory before it reads what is
/// inside, but it reads many directories at once and a batch is filled from all
/// of them, so arrival order guarantees nothing. Depth does: a child is always
/// deeper than its parent, whatever order they were seen in.
fn shallowest_first(observations: &[Observation]) -> Vec<usize> {
	let mut order: Vec<usize> = (0..observations.len()).collect();
	order.sort_by_key(|&index| {
		observations[index]
			.external_id
			.bytes()
			.filter(|b| *b == b'/')
			.count()
	});
	order
}

/// A time as the store keeps it: signed milliseconds, negative before the
/// epoch, never the `mtime` column's 0 for a real time. See
/// [`crate::ops::indexing::types::stored_millis`].
fn unix_millis(time: std::time::SystemTime) -> i64 {
	crate::ops::indexing::types::stored_millis(time)
}

/// The containing directory's key, or `None` at the source root.
fn parent_of(external_id: &str) -> Option<&str> {
	external_id.rsplit_once('/').map(|(parent, _)| parent)
}

/// Commit every missing ancestor of `external_id` before its own write, so
/// `parent_uuid = NULL` keeps meaning "child of the source root" and never
/// "parent had not arrived yet".
///
/// Discovery hands a directory to another worker before sending that
/// directory's own observation, so a child can reach the writer a batch
/// ahead of its parent. The child's path is filesystem evidence the
/// ancestors exist: they are synthesized as directory records here, and the
/// real observation later resolves to the same uuid through the path binding
/// and repairs the timestamps. A synthesized directory mints its identity,
/// so a directory the arena already mapped can end up with a second uuid in
/// the store until the volume remaps; the trade is deliberate, since a
/// misparented file is a permanent ledger hole while a split directory
/// identity converges.
fn ensure_ancestors(ledger: &mut Ledger, external_id: &str, writes: &mut Vec<FileWrite>) {
	let mut missing: Vec<&str> = Vec::new();
	let mut cursor = external_id;
	while let Some(ancestor) = parent_of(cursor) {
		if ledger.uuid_of(ancestor).is_some() {
			break;
		}
		missing.push(ancestor);
		cursor = ancestor;
	}

	for ancestor in missing.into_iter().rev() {
		let name = ancestor.rsplit('/').next().unwrap_or(ancestor).to_string();
		let observation = Observation {
			external_id: ancestor.to_string(),
			kind: FileKind::Directory,
			is_hidden: name.starts_with('.'),
			name,
			size: 0,
			mtime: 0,
			created: None,
			accessed: None,
			inode: None,
			mode: None,
			uid: None,
			gid: None,
			link_target: None,
			extension: None,
			identity: None,
		};
		let parent_uuid = parent_of(ancestor).and_then(|parent| ledger.uuid_of(parent));
		let resolution = ledger.resolve(&observation);
		if resolution.is_dirty() {
			writes.push(FileWrite {
				resolution,
				parent_uuid,
				observation,
			});
		}
	}
}

/// Resolve, batch and commit, until the last sender goes away.
async fn write_loop(
	db: Arc<SourceDb>,
	path: PathBuf,
	mut ledger: Ledger,
	mut rx: mpsc::Receiver<Ingest>,
	disk_full: DiskFull,
) {
	let store = Committer {
		db,
		path,
		disk_full,
	};
	let db = &store.db;
	let mut writes: Vec<FileWrite> = Vec::with_capacity(BATCH_SIZE);
	let mut removals: Vec<Uuid> = Vec::new();
	let mut renames: Vec<SubtreeRename> = Vec::new();
	// Writes that failed to land since the last flush barrier. The next
	// flush reports them so no job can mistake drainage for durability.
	let mut failures = Failures::default();

	loop {
		// A partial batch waits out the linger; an empty one waits forever, so
		// an idle source costs nothing.
		let next = if writes.is_empty() && removals.is_empty() && renames.is_empty() {
			rx.recv().await
		} else {
			match tokio::time::timeout(BATCH_LINGER, rx.recv()).await {
				Ok(next) => next,
				Err(_) => {
					store
						.commit(
							&mut ledger,
							&mut writes,
							&mut removals,
							&mut renames,
							&mut failures,
						)
						.await;
					continue;
				}
			}
		};

		let Some(ingest) = next else {
			store
				.commit(
					&mut ledger,
					&mut writes,
					&mut removals,
					&mut renames,
					&mut failures,
				)
				.await;
			if failures.count > 0 {
				tracing::error!(
					failed = failures.count,
					"source store writer exited with writes that never landed"
				);
			}
			return;
		};

		match ingest {
			Ingest::Observe {
				observations,
				identities,
			} => {
				let mut resolved: Vec<Option<Uuid>> = vec![None; observations.len()];

				for index in shallowest_first(&observations) {
					let observation = observations[index].clone();
					ensure_ancestors(&mut ledger, &observation.external_id, &mut writes);
					let resolution = ledger.resolve(&observation);
					resolved[index] = Some(resolution.uuid());
					if resolution.is_dirty() {
						writes.push(FileWrite {
							resolution,
							parent_uuid: parent_of(&observation.external_id)
								.and_then(|parent| ledger.uuid_of(parent)),
							observation,
						});
					}
				}

				let resolved: Vec<Uuid> = resolved.into_iter().flatten().collect();

				// A caller that stopped waiting is not an error: it already has
				// the arena's answer and the batch is staged either way.
				let _ = identities.send(resolved);
			}
			Ingest::Rename { from, observation } => {
				// A rename over an existing entry replaces it. The overwritten
				// record, and anything still bound under it, goes in the same
				// batch, where removals land ahead of the move and win over
				// any write staged for them, or the moved row collides on
				// `(parent_uuid, title)` or `directory_path.path`. Content
				// rows stay: the bytes may still sit behind another record,
				// and a hash is evidence worth keeping either way.
				if from != observation.external_id && ledger.uuid_of(&from).is_some() {
					removals.extend(ledger.forget_tree(&observation.external_id));
				}

				// The mover rebinds first, at its old key: a directory's
				// subtree is re-keyed next and would take that key with it,
				// leaving the record to resolve as unchanged under its old
				// title.
				ensure_ancestors(&mut ledger, &observation.external_id, &mut writes);
				let resolution = ledger
					.rebind(&from, &observation)
					.unwrap_or_else(|| ledger.resolve(&observation));

				// A directory takes its subtree's addresses with it. Its own
				// record moves; everything under it keeps its parent and its
				// name and is simply reached a different way.
				if matches!(observation.kind, FileKind::Directory)
					&& from != observation.external_id
				{
					ledger.rename_tree(&from, &observation.external_id);
					renames.push(SubtreeRename {
						from: from.clone(),
						to: observation.external_id.clone(),
					});
				}

				if resolution.is_dirty() {
					writes.push(FileWrite {
						resolution,
						parent_uuid: parent_of(&observation.external_id)
							.and_then(|parent| ledger.uuid_of(parent)),
						observation,
					});
				}
			}
			Ingest::Lost {
				external_id,
				subtree,
			} => {
				if subtree {
					removals.extend(ledger.forget_tree(&external_id));
				} else if let Some(uuid) = ledger.forget(&external_id) {
					removals.push(uuid);
				}
			}
			Ingest::BeginSweep => {
				// A sweep's verdict is "everything this walk did not see", so
				// anything still pending has to count as seen before it opens.
				store
					.commit(
						&mut ledger,
						&mut writes,
						&mut removals,
						&mut renames,
						&mut failures,
					)
					.await;
				ledger.begin_sweep();
			}
			Ingest::FinishSweep { unreachable } => {
				removals.extend(ledger.finish_sweep(&unreachable));
				store
					.commit(
						&mut ledger,
						&mut writes,
						&mut removals,
						&mut renames,
						&mut failures,
					)
					.await;
				if let Err(error) = db.rebind_tag_assertions().await {
					tracing::warn!(%error, "tag assertion rebind after sweep failed");
				}
				if let Err(error) = db.rebind_overlays().await {
					tracing::warn!(%error, "overlay rebind after sweep failed");
				}
			}
			Ingest::Identified(identities) => {
				// Ordered behind whatever is staged: a record has to exist
				// before its content can point at it, and the batch that
				// created it may still be sitting here.
				store
					.commit(
						&mut ledger,
						&mut writes,
						&mut removals,
						&mut renames,
						&mut failures,
					)
					.await;
				if let Err(error) = db.set_content_identities(&identities).await {
					tracing::error!(%error, "content identities failed to land");
					store.failed(&mut failures, identities.len(), &error);
				} else {
					// A tag applied before hashing reached the file is
					// record-keyed only; the content key is what reaches the
					// other copies, so it binds as soon as the hash lands.
					if let Err(error) = db.bind_assertion_content().await {
						tracing::warn!(%error, "assertion content binding failed");
					}
				}
			}
			Ingest::Unreadable(unreadable) => {
				store
					.commit(
						&mut ledger,
						&mut writes,
						&mut removals,
						&mut renames,
						&mut failures,
					)
					.await;
				if let Err(error) = sd_store::mark_content_unreadable(db.pool(), &unreadable).await
				{
					tracing::error!(%error, "content errors failed to land");
					store.failed(&mut failures, unreadable.len(), &error);
				}
			}
			Ingest::ImageFacets(facets) => {
				store
					.commit(
						&mut ledger,
						&mut writes,
						&mut removals,
						&mut renames,
						&mut failures,
					)
					.await;
				if let Err(error) = sd_store::set_image_facets(db.pool(), &facets).await {
					tracing::error!(%error, "image facets failed to land");
					store.failed(&mut failures, facets.len(), &error);
				}
			}
			Ingest::VideoFacets(facets) => {
				store
					.commit(
						&mut ledger,
						&mut writes,
						&mut removals,
						&mut renames,
						&mut failures,
					)
					.await;
				if let Err(error) = sd_store::set_video_facets(db.pool(), &facets).await {
					tracing::error!(%error, "video facets failed to land");
					store.failed(&mut failures, facets.len(), &error);
				}
			}
			Ingest::Flush(done) => {
				store
					.commit(
						&mut ledger,
						&mut writes,
						&mut removals,
						&mut renames,
						&mut failures,
					)
					.await;
				let _ = done.send(std::mem::take(&mut failures));
			}
		}

		if writes.len() >= BATCH_SIZE {
			store
				.commit(
					&mut ledger,
					&mut writes,
					&mut removals,
					&mut renames,
					&mut failures,
				)
				.await;
		}
	}
}

/// The writer's handle on its store, and where it reports a full disk.
struct Committer {
	db: Arc<SourceDb>,
	/// The store's file, which a disk-full report names.
	path: PathBuf,
	disk_full: DiskFull,
}

impl Committer {
	/// Commit a batch, and drain it either way. What failed to land is added
	/// to `failures`, so the flush barrier can refuse to call the pass
	/// durable.
	///
	/// A failed batch is dropped rather than retried. Each row it loses is
	/// unsettled in the ledger, which keeps the identity the arena may already
	/// hold but makes the next observation of that path resolve `Changed`, so a
	/// later walk repairs the hole once the storage recovers.
	///
	/// A full disk drops the batch whole. Every row would fail the same way,
	/// and the transaction that failed has already rolled back, so the store
	/// holds exactly what it held before the batch.
	async fn commit(
		&self,
		ledger: &mut Ledger,
		writes: &mut Vec<FileWrite>,
		removals: &mut Vec<Uuid>,
		renames: &mut Vec<SubtreeRename>,
		failures: &mut Failures,
	) {
		if writes.is_empty() && removals.is_empty() && renames.is_empty() {
			return;
		}

		match self.db.apply_files(writes, removals, renames, None).await {
			Ok(applied) => {
				tracing::trace!(applied, removed = removals.len(), "source store batch");
				self.disk_full.lock().reason = None;
			}
			Err(error) if error.is_disk_full() => {
				tracing::error!(
					%error,
					store = %self.path.display(),
					rows = writes.len(),
					"source store is out of disk space; batch dropped"
				);
				for write in writes.iter() {
					ledger.unsettle(write.uuid());
				}
				self.failed(
					failures,
					writes.len() + removals.len() + renames.len(),
					&error,
				);
			}
			Err(error) => {
				// One bad row must not take the batch with it. Salvage row by
				// row, and name the row that actually failed, because a
				// batch-sized error message hides the bug.
				tracing::error!(%error, rows = writes.len(), "source store batch failed; salvaging row by row");
				if let Err(error) = self.db.apply_files(&[], removals, renames, None).await {
					tracing::error!(%error, "removals and renames failed to land");
					self.failed(failures, removals.len() + renames.len(), &error);
				}
				// A removal wins over a write staged for the same record, here
				// as in the whole batch, or the salvage resurrects the row.
				let mut salvage = writes
					.iter()
					.filter(|write| !removals.contains(&write.uuid()));
				while let Some(write) = salvage.next() {
					let Err(error) = self
						.db
						.apply_files(std::slice::from_ref(write), &[], &[], None)
						.await
					else {
						continue;
					};
					tracing::error!(
						external_id = %write.observation.external_id,
						kind = write.observation.kind.as_str(),
						resolution = ?write.resolution,
						parent = ?write.parent_uuid,
						%error,
						"row failed to land"
					);
					ledger.unsettle(write.uuid());
					self.failed(failures, 1, &error);
					// The volume filled up under the salvage. The rest would
					// fail the same way, so they wait for the next walk.
					if error.is_disk_full() {
						for write in salvage.by_ref() {
							ledger.unsettle(write.uuid());
							failures.count += 1;
						}
					}
				}
			}
		}

		writes.clear();
		removals.clear();
		renames.clear();
	}

	/// Count writes that did not land, and raise the disk-full report when
	/// that is why.
	fn failed(&self, failures: &mut Failures, count: usize, error: &sd_store::Error) {
		let reason = if error.is_disk_full() {
			let reason = format!(
				"disk full: source store {} could not commit ({error})",
				self.path.display()
			);
			let mut state = self.disk_full.lock();
			state.raised += 1;
			state.reason = Some(reason.clone());
			reason
		} else {
			error.to_string()
		};
		failures.add(count as u64, reason);
	}
}

/// Whether an error, or anything in its chain, is a write that failed because
/// the volume is full.
pub(crate) fn is_disk_full(error: &anyhow::Error) -> bool {
	error.chain().any(|cause| {
		cause
			.downcast_ref::<sd_store::Error>()
			.is_some_and(sd_store::Error::is_disk_full)
			|| cause
				.downcast_ref::<sqlx::Error>()
				.is_some_and(sd_store::error::sqlx_disk_full)
			|| cause
				.downcast_ref::<std::io::Error>()
				.is_some_and(sd_store::error::io_disk_full)
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::infra::event::EventBus;
	use crate::infra::source_dirs::SourceDirs;
	use crate::ops::indexing::change_detection::handler::ChangeHandler;
	use crate::ops::indexing::state::DirEntry;
	use crate::ops::indexing::{Arena, ArenaWriter};
	use tempfile::TempDir;
	use tokio::sync::RwLock;

	/// A source rooted in a temp directory, with the arena and the store both
	/// wired to an `ArenaWriter` exactly as the watcher wires them.
	struct Fixture {
		_data: TempDir,
		root: TempDir,
		store: Arc<SourceStore>,
		index: Arc<RwLock<Arena>>,
		adapter: ArenaWriter,
	}

	impl Fixture {
		async fn new() -> Self {
			let data = TempDir::new().expect("data dir");
			let root = TempDir::new().expect("source root");
			let dirs = SourceDirs::new(data.path().join("sources")).expect("layout");

			let store = SourceStore::open(dirs.root(), Uuid::now_v7(), root.path().to_path_buf())
				.await
				.expect("store opens");

			let index = Arc::new(RwLock::new(Arena::new().expect("arena")));
			let adapter = ArenaWriter::new(
				index.clone(),
				Arc::new(EventBus::new(1024)),
				Some(store.clone()),
			);

			Self {
				_data: data,
				root,
				store,
				index,
				adapter,
			}
		}

		fn adapter_index(&self) -> &Arc<RwLock<Arena>> {
			&self.index
		}

		/// Create a real file and hand it to the adapter as the watcher would,
		/// along with any directory above it that a walk would already have
		/// indexed. A file is addressed through its parent, so a parent that
		/// was never recorded leaves it reachable only by its bare name.
		async fn create(&mut self, relative: &str, contents: &[u8]) -> PathBuf {
			let path = self.root.path().join(relative);
			if let Some(parent) = path.parent() {
				std::fs::create_dir_all(parent).expect("parent");
			}

			let mut ancestors: Vec<PathBuf> = path
				.ancestors()
				.skip(1)
				.take_while(|a| *a != self.root.path())
				.map(|a| a.to_path_buf())
				.collect();
			ancestors.reverse();
			// Re-observed every time, as a walk does. A directory that is
			// already known resolves unchanged and writes nothing, and during a
			// sweep being observed is what keeps it from being condemned.
			for directory in ancestors {
				self.adapter
					.create(&dir_entry(&directory), self.root.path())
					.await
					.expect("create directory");
			}

			std::fs::write(&path, contents).expect("write");
			self.adapter
				.create(&dir_entry(&path), self.root.path())
				.await
				.expect("create");
			path
		}

		/// Rewrite a file the store already holds and re-observe it, the way
		/// a later walk would.
		async fn change(&mut self, relative: &str, contents: &[u8]) {
			let path = self.root.path().join(relative);
			std::fs::write(&path, contents).expect("rewrite");
			self.adapter
				.create(&dir_entry(&path), self.root.path())
				.await
				.expect("re-observe");
		}

		/// Every record's path. Only directories store one, so a file's is
		/// rebuilt from its parent's the way anything reading this store has to.
		async fn paths(&self) -> Vec<String> {
			self.store.flush().await.expect("flush");
			sqlx::query_scalar(&format!("SELECT {PATH_OF_RECORD} ORDER BY 1"))
				.fetch_all(self.store.db().pool())
				.await
				.expect("records")
		}

		async fn uuid_at(&self, path: &str) -> Option<Uuid> {
			self.store.flush().await.expect("flush");
			self.store.db().resolve_path(path).await.expect("query")
		}
	}

	const PATH_OF_RECORD: &str = "\
COALESCE(own.path, parent.path || '/' || r.title, r.title)
   FROM record r
   LEFT JOIN directory_path own ON own.record_uuid = r.uuid
   LEFT JOIN directory_path parent ON parent.record_uuid = r.parent_uuid";

	fn dir_entry(path: &Path) -> DirEntry {
		use std::hash::{Hash, Hasher};

		let metadata = std::fs::metadata(path).expect("metadata");
		// Distinct per path, and stable across a rename of the file behind it,
		// which is the only property the ledger reads an inode for.
		let mut hasher = std::collections::hash_map::DefaultHasher::new();
		metadata.len().hash(&mut hasher);
		path.file_name().hash(&mut hasher);

		#[cfg(unix)]
		let permissions = {
			use std::os::unix::fs::MetadataExt;
			Some(metadata.mode())
		};
		#[cfg(not(unix))]
		let permissions = None;

		DirEntry {
			path: path.to_path_buf(),
			kind: if metadata.is_dir() {
				EntryKind::Directory
			} else {
				EntryKind::File
			},
			size: metadata.len(),
			modified: metadata.modified().ok(),
			created: metadata.created().ok(),
			accessed: metadata.accessed().ok(),
			inode: Some(hasher.finish()),
			permissions,
			uid: None,
			gid: None,
			link_target: None,
		}
	}

	/// A source created over an already-mapped drive keeps the identities the
	/// map handed out.
	///
	/// The arena maps a whole drive whether or not anything is persisted off
	/// it, so by the time someone registers a source the files under it already
	/// have uuids. A store starting empty resolves every one of them as new,
	/// and minting there would leave one file with two identities: the one the
	/// UI has been using and the one the record table now claims.
	#[tokio::test]
	async fn a_source_over_a_mapped_drive_adopts_its_identities() {
		let fixture = Fixture::new().await;
		let root = fixture.root.path();
		std::fs::write(root.join("mapped.txt"), b"hello").expect("file");

		// The map got there first, as it does for any drive that was browsed
		// or indexed before anything was kept off it.
		let metadata = EntryMetadata::from(dir_entry(&root.join("mapped.txt")));
		let mapped = Uuid::now_v7();
		{
			let mut index = fixture.index.write().await;
			index
				.add_entry(root.join("mapped.txt"), mapped, metadata.clone())
				.expect("map it");
		}

		let identified = fixture
			.store
			.identify_one(&metadata, Some(mapped))
			.await
			.expect("identified");
		assert_eq!(identified, mapped, "the store minted a second identity");

		fixture.store.flush().await.expect("flush");
		let stored = fixture
			.store
			.db()
			.resolve_path("mapped.txt")
			.await
			.expect("query")
			.expect("record");
		assert_eq!(stored, mapped, "the record and the map name it differently");
	}

	/// The flush barrier is only a barrier if it can say no. A commit that
	/// fails after the ledger already bound its rows must surface at the next
	/// flush, or a hashing job reads the drained queue as durable success.
	#[tokio::test]
	async fn a_failed_commit_surfaces_at_the_flush_barrier() {
		let mut fixture = Fixture::new().await;
		fixture.create("fine.txt", b"lands").await;
		fixture.store.flush().await.expect("healthy flush");

		// The storage gives out from under the writer.
		sqlx::raw_sql("DROP TABLE facet_file; DROP TABLE record;")
			.execute(fixture.store.db().pool())
			.await
			.expect("break the store");

		fixture.create("lost.txt", b"cannot land").await;
		assert!(
			fixture.store.flush().await.is_err(),
			"a flush over a failed commit must not report success"
		);

		// The barrier resets: a flush with nothing new pending is clean again,
		// so one historical failure does not poison every later job.
		assert!(fixture.store.flush().await.is_ok());

		// And the pending queries refuse rather than answering with emptiness.
		assert!(fixture.store.files_needing_content(10).await.is_err());
		assert!(fixture.store.files_needing_content_count().await.is_err());
	}

	#[tokio::test]
	async fn source_coverage_requires_a_committed_record() {
		let mut fixture = Fixture::new().await;
		let recorded = fixture.create("docs/recorded.txt", b"known").await;
		fixture.store.flush().await.expect("flush");

		assert!(fixture.store.contains_path(fixture.root.path()).await);
		assert!(fixture.store.contains_path(&recorded).await);
		assert!(
			!fixture
				.store
				.contains_path(&fixture.root.path().join("missing.txt"))
				.await
		);
	}

	/// A child can reach the writer a whole batch ahead of its parent, not
	/// just out of order within one: discovery queues a directory for another
	/// worker before sending the directory's own observation. The child's
	/// ancestors must be synthesized and the child parented under them, never
	/// filed at the root.
	#[tokio::test]
	async fn a_child_arriving_before_its_parent_batch_gets_real_ancestry() {
		let fixture = Fixture::new().await;
		let root = fixture.root.path();

		std::fs::create_dir_all(root.join("docs/nested")).expect("dirs");
		std::fs::write(root.join("docs/nested/orphan.txt"), b"early").expect("file");

		// One batch holding only the file; its directories are still queued
		// on another worker.
		let metadata = EntryMetadata::from(dir_entry(&root.join("docs/nested/orphan.txt")));
		let file_uuid = fixture
			.store
			.identify_one(&metadata, None)
			.await
			.expect("identified");
		fixture.store.flush().await.expect("flush");

		let db = fixture.store.db();
		let docs = db.resolve_path("docs").await.expect("query").expect("docs");
		let nested = db
			.resolve_path("docs/nested")
			.await
			.expect("query")
			.expect("docs/nested");

		let stored_parent: Option<Uuid> =
			sqlx::query_scalar("SELECT parent_uuid FROM record WHERE uuid = ?")
				.bind(file_uuid)
				.fetch_one(db.pool())
				.await
				.expect("query");
		assert_eq!(
			stored_parent,
			Some(nested),
			"the child sits under its synthesized parent, not at the root"
		);
		assert!(
			fixture
				.paths()
				.await
				.contains(&"docs/nested/orphan.txt".to_string()),
			"the file's full address reconstructs through the synthesized chain"
		);

		// The directory's own observation arrives later, carrying real
		// timestamps and the arena's identity for it. The path binding wins,
		// so the synthesized uuid holds and the metadata is repaired.
		let dir_metadata = EntryMetadata::from(dir_entry(&root.join("docs")));
		let resolved = fixture
			.store
			.identify_one(&dir_metadata, Some(Uuid::now_v7()))
			.await
			.expect("identified");
		fixture.store.flush().await.expect("flush");
		assert_eq!(
			resolved, docs,
			"the real observation converges on the synthesized record"
		);
	}

	/// A walk hands a batch over in whatever order discovery produced it, and
	/// the tree has to form anyway.
	///
	/// This is what a live index got wrong. 2,123,008 records walked and 1,349
	/// of them parented, because a child resolved before its own directory
	/// found nothing to link to and nothing ever looked again. The batch here
	/// is deliberately deepest-first, which is what consuming discovery's
	/// batches back to front produced.
	#[tokio::test]
	async fn a_batch_builds_the_tree_whatever_order_it_arrives_in() {
		let fixture = Fixture::new().await;
		let root = fixture.root.path();

		std::fs::create_dir_all(root.join("a/b/c")).expect("dirs");
		std::fs::write(root.join("a/b/c/deep.txt"), b"deep").expect("file");
		std::fs::write(root.join("a/b/sibling.txt"), b"sibling").expect("file");

		let relative = ["a/b/c/deep.txt", "a/b/sibling.txt", "a/b/c", "a/b", "a"];
		let metadata: Vec<EntryMetadata> = relative
			.iter()
			.map(|r| EntryMetadata::from(dir_entry(&root.join(r))))
			.collect();

		let identities = fixture.store.identify(&metadata, &[]).await;
		assert!(
			identities.iter().all(Option::is_some),
			"every observation resolves to a record"
		);
		fixture.store.flush().await.expect("flush");

		let db = fixture.store.db();
		let pool = db.pool();
		for (child, parent) in [
			("a/b", "a"),
			("a/b/c", "a/b"),
			("a/b/c/deep.txt", "a/b/c"),
			("a/b/sibling.txt", "a/b"),
		] {
			let child_uuid = db.resolve_path(child).await.expect("query").expect(child);
			let found: Option<Uuid> =
				sqlx::query_scalar("SELECT parent_uuid FROM record WHERE uuid = ?")
					.bind(child_uuid)
					.fetch_one(pool)
					.await
					.expect("query");
			let expected = db.resolve_path(parent).await.expect("query").expect(parent);
			assert_eq!(found, Some(expected), "{child} should sit under {parent}");
		}

		let top = db.resolve_path("a").await.expect("query").expect("a");
		let unparented: i64 = sqlx::query_scalar(
			"SELECT COUNT(*) FROM record WHERE parent_uuid IS NULL AND uuid <> ?",
		)
		.bind(top)
		.fetch_one(pool)
		.await
		.expect("count");
		assert_eq!(unparented, 0, "only the top level has no parent");
	}

	/// A file created and deleted inside one batch leaves no row: the
	/// removal wins over the write staged ahead of it, in the file and the
	/// subtree forms both, and the flush reports nothing failed.
	#[tokio::test]
	async fn a_removal_wins_over_a_write_staged_in_the_same_batch() {
		let mut fixture = Fixture::new().await;
		fixture.create("keep.txt", b"k").await;
		let gone = fixture.create("gone.txt", b"g").await;
		std::fs::remove_file(&gone).expect("remove");
		fixture.store.lost(&gone, false).await;

		let inner = fixture.create("dir/inner.txt", b"i").await;
		let dir = fixture.root.path().join("dir");
		std::fs::remove_dir_all(&dir).expect("remove dir");
		fixture.store.lost(&dir, true).await;
		let _ = inner;

		fixture.store.flush().await.expect("nothing failed to land");
		assert_eq!(fixture.paths().await, vec!["keep.txt"]);
	}

	#[tokio::test]
	async fn what_the_arena_takes_in_reaches_the_store() {
		let mut fixture = Fixture::new().await;
		fixture.create("notes.txt", b"hello").await;
		fixture.create("photo.jpg", b"jpeg").await;

		assert_eq!(fixture.paths().await, vec!["notes.txt", "photo.jpg"]);
	}

	/// A file is addressed by its parent and its name, so the queue of things
	/// left to hash has to rebuild the path from the join rather than read it
	/// out of a column. Storing it twice is what P2.6 removed.
	#[tokio::test]
	async fn the_hashing_queue_rebuilds_paths_from_parents() {
		let mut fixture = Fixture::new().await;
		let deep = fixture.create("photos/holiday/one.jpg", b"jpeg").await;
		let shallow = fixture.create("notes.txt", b"hello").await;
		fixture.store.flush().await.expect("flush");

		let mut pending = fixture
			.store
			.files_needing_content(10)
			.await
			.expect("pending");
		pending.sort_by(|a, b| a.1.cmp(&b.1));

		// Directories have no bytes to identify, so only the two files are
		// waiting.
		assert_eq!(
			pending
				.iter()
				.map(|file| file.1.clone())
				.collect::<Vec<_>>(),
			vec![shallow, deep]
		);
		assert_eq!(
			fixture
				.store
				.files_needing_content_count()
				.await
				.expect("count"),
			2
		);
	}

	#[tokio::test]
	async fn an_identified_file_leaves_the_queue() {
		let mut fixture = Fixture::new().await;
		fixture.create("notes.txt", b"hello").await;
		fixture.store.flush().await.expect("flush");

		let pending = fixture
			.store
			.files_needing_content(10)
			.await
			.expect("pending");
		assert_eq!(pending.len(), 1);

		fixture
			.store
			.identified(vec![(
				pending[0].0,
				ContentIdentity {
					sampled_hash: Some("0123456789abcdef".to_string()),
					integrity_hash: None,
					size: Some(5),
					kind: None,
					kind_name: None,
				},
			)])
			.await;
		fixture.store.flush().await.expect("flush");

		assert!(fixture
			.store
			.files_needing_content(10)
			.await
			.expect("pending")
			.is_empty());
		assert_eq!(
			fixture
				.store
				.files_needing_content_count()
				.await
				.expect("count"),
			0
		);
	}

	/// An unreadable file leaves the queue with its reason recorded, so a
	/// permission-denied directory cannot fill every batch and starve the
	/// files behind it.
	#[tokio::test]
	async fn an_unreadable_file_leaves_the_queue_with_its_reason() {
		let mut fixture = Fixture::new().await;
		fixture.create("locked.bin", b"secret").await;
		fixture.create("open.bin", b"public").await;
		fixture.store.flush().await.expect("flush");

		let pending = fixture
			.store
			.files_needing_content(10)
			.await
			.expect("pending");
		assert_eq!(pending.len(), 2);
		let locked = pending
			.iter()
			.find(|(_, path, _)| path.ends_with("locked.bin"))
			.expect("locked pending")
			.0;

		fixture
			.store
			.content_unreadable(vec![(locked, "permission denied".to_string())])
			.await;
		fixture.store.flush().await.expect("flush");

		let pending = fixture
			.store
			.files_needing_content(10)
			.await
			.expect("pending");
		assert_eq!(pending.len(), 1, "the readable file is still waiting");
		assert!(pending[0].1.ends_with("open.bin"));
		assert_eq!(
			fixture
				.store
				.files_needing_content_count()
				.await
				.expect("count"),
			1
		);

		let error: Option<String> = sqlx::query_scalar(
			"SELECT content_error FROM facet_file f
			  JOIN record r ON r.uuid = f.record_uuid
			 WHERE r.title = 'locked.bin'",
		)
		.fetch_one(fixture.store.db().pool())
		.await
		.expect("content_error");
		assert_eq!(error.as_deref(), Some("permission denied"));
	}

	/// A cloud placeholder's bytes are never read. Hashing records it as a
	/// placeholder, takes it out of the queue, and leaves the size and
	/// modification time the walk recorded.
	#[tokio::test]
	async fn a_dataless_file_leaves_the_queue_unread_with_its_metadata() {
		let mut fixture = Fixture::new().await;
		let cloud = fixture.create("cloud.bin", &[7u8; 4096]).await;
		fixture.create("local.bin", &[8u8; 4096]).await;
		fixture.store.flush().await.expect("flush");
		let before: (i64, i64) = sqlx::query_as(
			"SELECT f.size, f.mtime FROM facet_file f
			  JOIN record r ON r.uuid = f.record_uuid
			 WHERE r.title = 'cloud.bin'",
		)
		.fetch_one(fixture.store.db().pool())
		.await
		.expect("walked metadata");

		let pending = fixture
			.store
			.files_needing_content(10)
			.await
			.expect("pending");
		assert_eq!(pending.len(), 2);
		crate::ops::indexing::metadata::dataless_for_tests::mark(
			&pending
				.iter()
				.find(|(_, path, _)| path.ends_with("cloud.bin"))
				.expect("cloud pending")
				.1,
		);
		std::fs::remove_file(&cloud).expect("remove");

		let (identities, failures) = crate::ops::indexing::content_identity::hash_batch(
			pending,
			crate::filetype::FileTypeRegistry::current(),
		)
		.await;
		assert_eq!(identities.len(), 1, "the local file is hashed");
		assert_eq!(
			failures
				.iter()
				.map(|(_, reason)| reason.as_str())
				.collect::<Vec<_>>(),
			vec![crate::ops::indexing::metadata::DATALESS_REASON],
			"the placeholder was refused before any open, which would have found it gone"
		);
		fixture.store.identified(identities).await;
		fixture.store.content_unreadable(failures).await;
		fixture.store.flush().await.expect("flush");

		assert_eq!(
			fixture
				.store
				.files_needing_content_count()
				.await
				.expect("count"),
			0
		);
		let after: (i64, i64, Option<String>, Option<i64>) = sqlx::query_as(
			"SELECT f.size, f.mtime, f.content_error, r.content_id FROM facet_file f
			  JOIN record r ON r.uuid = f.record_uuid
			 WHERE r.title = 'cloud.bin'",
		)
		.fetch_one(fixture.store.db().pool())
		.await
		.expect("placeholder row");
		assert_eq!((after.0, after.1), before, "the walk's metadata stays");
		assert_eq!(
			after.2.as_deref(),
			Some(crate::ops::indexing::metadata::DATALESS_REASON)
		);
		assert_eq!(after.3, None, "no content identity from unread bytes");
	}

	/// A changed file gets a fresh attempt: the facet rewrite clears the
	/// error the way it clears the content link.
	#[tokio::test]
	async fn a_changed_file_returns_to_the_queue_after_being_unreadable() {
		let mut fixture = Fixture::new().await;
		fixture.create("flaky.bin", b"v1").await;
		fixture.store.flush().await.expect("flush");

		let pending = fixture
			.store
			.files_needing_content(10)
			.await
			.expect("pending");
		fixture
			.store
			.content_unreadable(vec![(pending[0].0, "io error".to_string())])
			.await;
		fixture.store.flush().await.expect("flush");
		assert_eq!(
			fixture
				.store
				.files_needing_content_count()
				.await
				.expect("count"),
			0
		);

		fixture.change("flaky.bin", b"v2 with more bytes").await;
		fixture.store.flush().await.expect("flush");

		assert_eq!(
			fixture
				.store
				.files_needing_content_count()
				.await
				.expect("count"),
			1,
			"new bytes deserve a fresh attempt at reading them"
		);
	}

	/// The hashing job's loop against a real store: claim, identify, flush,
	/// repeat. The flush is what makes each claim see the last batch landed;
	/// without it the query outraces the writer and hands back the same
	/// files forever, which is a loop this test caught running against a
	/// real drive.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn the_hashing_loop_terminates_against_a_live_writer() {
		let mut fixture = Fixture::new().await;
		for i in 0..700 {
			fixture
				.create(&format!("files/f{i:04}.bin"), format!("{i}").as_bytes())
				.await;
		}
		fixture.store.flush().await.expect("flush");

		let outstanding = fixture
			.store
			.files_needing_content_count()
			.await
			.expect("count");
		assert_eq!(outstanding, 700);

		let mut passes = 0;
		loop {
			let batch = fixture
				.store
				.files_needing_content(256)
				.await
				.expect("pending");
			if batch.is_empty() {
				break;
			}
			passes += 1;
			assert!(
				passes < 100,
				"the loop is spinning: the pending set is not shrinking"
			);
			let identities = batch
				.iter()
				.map(|(uuid, _, size)| {
					(
						*uuid,
						ContentIdentity {
							sampled_hash: Some(format!("hash-{uuid}")),
							integrity_hash: None,
							size: Some(*size as i64),
							kind: None,
							kind_name: None,
						},
					)
				})
				.collect();
			fixture.store.identified(identities).await;
			fixture.store.flush().await.expect("flush");
		}

		assert!(passes <= 4, "700 files at 256 a batch is three claims");
		assert_eq!(
			fixture
				.store
				.files_needing_content_count()
				.await
				.expect("count"),
			0
		);
	}

	/// Verification claims exactly the shared-content files, and landing an
	/// integrity hash upgrades the content row's uuid from the candidate id
	/// to the confirmed one. Unique files are never claimed: a full read of
	/// a file with no duplicate answers no question anyone asked.
	#[tokio::test]
	async fn verification_claims_shared_content_and_upgrades_its_identity() {
		let mut fixture = Fixture::new().await;
		fixture.create("a/copy1.bin", b"same bytes").await;
		fixture.create("b/copy2.bin", b"same bytes").await;
		fixture.create("unique.bin", b"one of a kind").await;
		fixture.store.flush().await.expect("flush");

		// The sampled tier lands first, as indexing would leave it.
		let pending = fixture
			.store
			.files_needing_content(10)
			.await
			.expect("pending");
		let identified = pending
			.iter()
			.map(|(uuid, path, size)| {
				let hash = if path.ends_with("unique.bin") {
					"unique-hash"
				} else {
					"shared-hash"
				};
				(
					*uuid,
					ContentIdentity {
						sampled_hash: Some(hash.to_string()),
						integrity_hash: None,
						size: Some(*size as i64),
						kind: None,
						kind_name: None,
					},
				)
			})
			.collect();
		fixture.store.identified(identified).await;
		fixture.store.flush().await.expect("flush");

		let candidate_uuid: Uuid =
			sqlx::query_scalar("SELECT uuid FROM content WHERE sampled_hash = 'shared-hash'")
				.fetch_one(fixture.store.db().pool())
				.await
				.expect("candidate row");
		assert_eq!(candidate_uuid, sd_store::uuid_for("shared-hash"));

		// Only the two copies are claimed; the unique file is not.
		let claims = fixture
			.store
			.files_needing_verification(10)
			.await
			.expect("pending");
		assert_eq!(
			fixture
				.store
				.files_needing_verification_count()
				.await
				.expect("count"),
			2
		);
		assert_eq!(claims.len(), 2);
		assert!(claims.iter().all(|(_, path, _, sampled)| {
			!path.ends_with("unique.bin") && sampled.as_deref() == Some("shared-hash")
		}));

		// The verdict lands on the same row and upgrades its identity.
		let verdicts = claims
			.iter()
			.map(|(uuid, _, size, sampled)| {
				(
					*uuid,
					ContentIdentity {
						sampled_hash: sampled.clone(),
						integrity_hash: Some("integrity-hash".to_string()),
						size: Some(*size as i64),
						kind: None,
						kind_name: None,
					},
				)
			})
			.collect();
		fixture.store.identified(verdicts).await;
		fixture.store.flush().await.expect("flush");

		assert_eq!(
			fixture
				.store
				.files_needing_verification_count()
				.await
				.expect("count"),
			0
		);
		let (confirmed_uuid, kept_candidate, rows): (Uuid, Uuid, i64) = sqlx::query_as(
			"SELECT uuid, candidate_uuid, (SELECT COUNT(*) FROM content)
			 FROM content WHERE sampled_hash = 'shared-hash'",
		)
		.fetch_one(fixture.store.db().pool())
		.await
		.expect("confirmed row");
		assert_eq!(
			rows, 2,
			"both verdicts landed on one confirmed row and the empty candidate row went"
		);
		assert_eq!(confirmed_uuid, sd_store::uuid_for("integrity-hash"));
		assert_ne!(confirmed_uuid, candidate_uuid);
		assert_eq!(
			kept_candidate, candidate_uuid,
			"the confirmed row keeps the candidate uuid the copies were known by"
		);
	}

	/// A freeze survives what happens to the live store afterwards. That is
	/// its entire job: the live store mirrors the disk, and the frozen copy
	/// is the record of what the disk was.
	#[tokio::test]
	async fn a_freeze_keeps_what_the_live_store_later_forgets() {
		let mut fixture = Fixture::new().await;
		fixture.create("docs/before.txt", b"original state").await;
		fixture.create("keep.txt", b"stays").await;

		let freeze_dir = TempDir::new().expect("freeze dir");
		let frozen = fixture
			.store
			.freeze_into(freeze_dir.path())
			.await
			.expect("freeze");

		// The cleanup this feature exists to survive.
		let entry = fixture
			.adapter
			.find_by_path(&fixture.root.path().join("docs/before.txt"))
			.await
			.expect("lookup")
			.expect("known");
		fixture.adapter.delete(&entry).await.expect("delete");
		assert_eq!(fixture.paths().await, vec!["docs", "keep.txt"]);

		let pool = sqlx::sqlite::SqlitePoolOptions::new()
			.max_connections(1)
			.connect_with(
				sqlx::sqlite::SqliteConnectOptions::new()
					.filename(&frozen)
					.read_only(true)
					.immutable(true),
			)
			.await
			.expect("open frozen copy");
		let titles: Vec<String> =
			sqlx::query_scalar("SELECT title FROM record WHERE type = 'file' ORDER BY title")
				.fetch_all(&pool)
				.await
				.expect("frozen records");
		assert_eq!(
			titles,
			vec!["before.txt", "keep.txt"],
			"the deleted file is still in the freeze"
		);
	}

	/// Two copies of the same bytes are one row in `content`, pointed at by
	/// both records, and the duplicate query is what reads that back.
	#[tokio::test]
	async fn duplicates_are_grouped_by_bytes_not_by_name() {
		let mut fixture = Fixture::new().await;
		let one = fixture.create("photos/holiday.jpg", b"same").await;
		let two = fixture.create("backup/renamed.jpg", b"same").await;
		fixture.create("notes.txt", b"different").await;
		fixture.store.flush().await.expect("flush");

		let pending = fixture
			.store
			.files_needing_content(10)
			.await
			.expect("pending");
		let identity = |hash: &str, size| ContentIdentity {
			sampled_hash: Some(hash.to_string()),
			integrity_hash: None,
			size: Some(size),
			kind: None,
			kind_name: None,
		};
		let identified = pending
			.iter()
			.map(|(uuid, path, size)| {
				let hash = if path == &one || path == &two {
					"aaaaaaaaaaaaaaaa"
				} else {
					"bbbbbbbbbbbbbbbb"
				};
				(*uuid, identity(hash, *size as i64))
			})
			.collect();
		fixture.store.identified(identified).await;
		fixture.store.flush().await.expect("flush");

		let duplicates = fixture.store.duplicates(0, 10).await;
		let mut paths: Vec<_> = duplicates.iter().map(|copy| copy.path.clone()).collect();
		paths.sort();

		assert_eq!(paths, vec![two, one], "renaming a copy does not hide it");
		assert_eq!(
			duplicates[0].content_uuid, duplicates[1].content_uuid,
			"one identity for one set of bytes"
		);
	}

	/// Two copies of the same bytes are one row in `content`, pointed at by
	/// both records. That is the whole point of identifying them.
	#[tokio::test]
	async fn identical_bytes_share_one_content_row() {
		let mut fixture = Fixture::new().await;
		fixture.create("one.bin", b"same").await;
		fixture.create("two.bin", b"same").await;
		fixture.store.flush().await.expect("flush");

		let pending = fixture
			.store
			.files_needing_content(10)
			.await
			.expect("pending");
		assert_eq!(pending.len(), 2);

		let identity = |uuid| {
			(
				uuid,
				ContentIdentity {
					sampled_hash: Some("deadbeefdeadbeef".to_string()),
					integrity_hash: None,
					size: Some(4),
					kind: None,
					kind_name: None,
				},
			)
		};
		fixture
			.store
			.identified(vec![identity(pending[0].0), identity(pending[1].0)])
			.await;
		fixture.store.flush().await.expect("flush");

		let rows: (i64, i64) = sqlx::query_as(
			"SELECT (SELECT COUNT(*) FROM content),
					(SELECT COUNT(DISTINCT content_id) FROM record WHERE content_id IS NOT NULL)",
		)
		.fetch_one(fixture.store.db().pool())
		.await
		.expect("counts");

		assert_eq!(rows, (1, 1));
	}

	#[tokio::test]
	async fn keys_are_relative_to_the_source_root() {
		let mut fixture = Fixture::new().await;
		fixture.create("docs/deep/notes.txt", b"hello").await;

		// Absolute paths would tie every row to where the drive happened to
		// mount, which is the thing a source id exists to avoid.
		assert_eq!(
			fixture.paths().await,
			vec!["docs", "docs/deep", "docs/deep/notes.txt"]
		);
	}

	#[tokio::test]
	async fn a_rename_keeps_one_record() {
		let mut fixture = Fixture::new().await;
		let old = fixture.create("draft.txt", b"hello").await;
		let uuid: Uuid = {
			fixture.store.flush().await.expect("flush");
			sqlx::query_scalar("SELECT uuid FROM record")
				.fetch_one(fixture.store.db().pool())
				.await
				.expect("record")
		};

		let new = fixture.root.path().join("final.txt");
		std::fs::rename(&old, &new).expect("rename");

		let entry = fixture
			.adapter
			.find_by_path(&old)
			.await
			.expect("lookup")
			.expect("known");
		fixture
			.adapter
			.move_entry(&entry, &old, &new, fixture.root.path())
			.await
			.expect("move");

		assert_eq!(fixture.paths().await, vec!["final.txt"]);

		let after: Uuid = sqlx::query_scalar("SELECT uuid FROM record")
			.fetch_one(fixture.store.db().pool())
			.await
			.expect("record");
		assert_eq!(after, uuid, "a rename is one row updated, not two rows");
	}

	#[tokio::test]
	async fn deleting_a_directory_takes_its_subtree() {
		let mut fixture = Fixture::new().await;
		let dir = fixture.root.path().join("docs");
		std::fs::create_dir_all(&dir).expect("dir");
		fixture
			.adapter
			.create(&dir_entry(&dir), fixture.root.path())
			.await
			.expect("create dir");
		fixture.create("docs/a.txt", b"a").await;
		fixture.create("docs/b.txt", b"b").await;
		fixture.create("keep.txt", b"keep").await;
		assert_eq!(fixture.paths().await.len(), 4);

		let parents: Vec<Option<Uuid>> = sqlx::query_scalar(&format!(
			"SELECT r.parent_uuid FROM record r
				   JOIN directory_path parent ON parent.record_uuid = r.parent_uuid
				  WHERE parent.path = 'docs'"
		))
		.fetch_all(fixture.store.db().pool())
		.await
		.expect("children");
		let directory = fixture.uuid_at("docs").await.expect("directory");
		assert!(parents.iter().all(|parent| *parent == Some(directory)));

		let entry = fixture
			.adapter
			.find_by_path(&dir)
			.await
			.expect("lookup")
			.expect("known");
		fixture.adapter.delete(&entry).await.expect("delete");

		assert_eq!(fixture.paths().await, vec!["keep.txt"]);
	}

	/// The whole point of the exercise. Tags hang off the arena's uuid and
	/// assertions hang off the record's; if those differ, nothing a person said
	/// about a file can ever be found from the file.
	#[tokio::test]
	async fn the_arena_and_the_record_name_a_file_the_same_way() {
		let mut fixture = Fixture::new().await;
		let path = fixture.create("notes.txt", b"hello").await;

		let in_arena = {
			let index = fixture.adapter_index().read().await;
			index
				.get_entry_uuid(&path)
				.expect("the arena identified it")
		};

		fixture.store.flush().await.expect("flush");
		let in_store: Uuid = sqlx::query_scalar(&format!(
			"SELECT r.uuid FROM record r
			   LEFT JOIN directory_path parent ON parent.record_uuid = r.parent_uuid
			  WHERE COALESCE(parent.path || '/' || r.title, r.title) = ?"
		))
		.bind("notes.txt")
		.fetch_one(fixture.store.db().pool())
		.await
		.expect("the store identified it");

		assert_eq!(in_arena, in_store);
	}

	/// A second sighting resolves to the record that already exists rather than
	/// minting beside it, which is what makes a re-walk free.
	#[tokio::test]
	async fn re_identifying_a_known_path_returns_the_same_record() {
		let fixture = Fixture::new().await;
		let path = fixture.root.path().join("notes.txt");
		std::fs::write(&path, b"hello").expect("write");
		let metadata = EntryMetadata::from(dir_entry(&path));

		let first = fixture
			.store
			.identify_one(&metadata, None)
			.await
			.expect("first");
		let again = fixture
			.store
			.identify_one(&metadata, None)
			.await
			.expect("again");

		assert_eq!(first, again);
	}

	/// A path outside the source has no key in this store, and answering with
	/// an invented uuid would bind it to a record that cannot exist.
	#[tokio::test]
	async fn a_path_outside_the_source_gets_no_identity() {
		let fixture = Fixture::new().await;
		let outside = TempDir::new().expect("elsewhere");
		let path = outside.path().join("stray.txt");
		std::fs::write(&path, b"hello").expect("write");

		let metadata = EntryMetadata::from(dir_entry(&path));
		assert!(fixture.store.identify_one(&metadata, None).await.is_none());
	}

	#[tokio::test]
	async fn a_sweep_deletes_what_the_walk_did_not_see() {
		let mut fixture = Fixture::new().await;
		fixture.create("keep.txt", b"keep").await;
		let gone = fixture.create("gone.txt", b"gone").await;
		assert_eq!(fixture.paths().await.len(), 2);

		// The file leaves while nothing is watching, so the next walk learns
		// of it only by not finding it.
		std::fs::remove_file(&gone).expect("remove");
		fixture.store.begin_sweep().await;
		fixture.create("keep.txt", b"keep").await;
		fixture.store.finish_sweep(&[]).await;

		assert_eq!(fixture.paths().await, vec!["keep.txt"]);
	}

	#[tokio::test]
	async fn a_locked_folder_costs_its_subtree_not_the_walk() {
		let mut fixture = Fixture::new().await;
		fixture.create("open/a.txt", b"a").await;
		fixture.create("locked/b.txt", b"b").await;
		let gone = fixture.create("open/gone.txt", b"gone").await;
		// Three files and the two directories they are addressed through.
		assert_eq!(fixture.paths().await.len(), 5);

		// The walk cannot open `locked`, and reports nothing under it. That is
		// a walk that did not look, so its records stand; `open` was read, so
		// what is missing there really is gone.
		std::fs::remove_file(&gone).expect("remove");
		let locked = fixture.root.path().join("locked");
		fixture.store.begin_sweep().await;
		fixture.create("open/a.txt", b"a").await;
		fixture.store.finish_sweep(&[locked]).await;

		assert_eq!(
			fixture.paths().await,
			vec!["locked", "locked/b.txt", "open", "open/a.txt"]
		);
	}

	/// R8 "Shallow browse inside an empty retained source".
	///
	/// A browse of one directory deep inside a source whose store has never
	/// seen a record must persist the ancestry it implies, so the records it
	/// writes are addressable and nothing lands at the root by accident.
	#[tokio::test]
	async fn a_shallow_browse_in_an_empty_store_persists_its_ancestry() {
		let fixture = Fixture::new().await;
		let root = fixture.root.path();
		std::fs::create_dir_all(root.join("a/b/c")).expect("dirs");
		std::fs::write(root.join("a/b/c/leaf.txt"), b"leaf").expect("file");
		std::fs::write(root.join("a/b/c/twig.txt"), b"twig").expect("file");

		// The browse observes only the directory's immediate children.
		let batch: Vec<EntryMetadata> = ["a/b/c/leaf.txt", "a/b/c/twig.txt"]
			.iter()
			.map(|r| EntryMetadata::from(dir_entry(&root.join(r))))
			.collect();
		let identities = fixture.store.identify(&batch, &[None, None]).await;
		assert!(identities.iter().all(Option::is_some));
		fixture.store.flush().await.expect("flush");

		assert_eq!(
			fixture.paths().await,
			vec!["a", "a/b", "a/b/c", "a/b/c/leaf.txt", "a/b/c/twig.txt"]
		);
		let db = fixture.store.db();
		let top = db.resolve_path("a").await.expect("query").expect("a");
		let unparented: i64 = sqlx::query_scalar(
			"SELECT COUNT(*) FROM record WHERE parent_uuid IS NULL AND uuid <> ?",
		)
		.bind(top)
		.fetch_one(db.pool())
		.await
		.expect("count");
		assert_eq!(unparented, 0, "nothing but the top level sits at the root");
	}

	/// Reject one named row at the database so a batch fails partway, the
	/// way a constraint or a corrupt page does for a real store.
	async fn reject_title(db: &SourceDb, title: &str) {
		sqlx::raw_sql(&format!(
			"CREATE TRIGGER reject_row BEFORE INSERT ON record \
			 WHEN NEW.title = '{title}' BEGIN SELECT RAISE(ABORT, 'rejected row'); END;"
		))
		.execute(db.pool())
		.await
		.expect("trigger");
	}

	async fn accept_everything(db: &SourceDb) {
		sqlx::raw_sql("DROP TRIGGER reject_row")
			.execute(db.pool())
			.await
			.expect("drop trigger");
	}

	/// Cap every connection the store's pool holds at `pages`, the page count
	/// `PRAGMA max_page_count` enforces, or at what the file already holds.
	/// SQLite then reports `SQLITE_FULL` as a full volume would.
	async fn cap_pages(db: &SourceDb, pages: Option<i64>) {
		let pool = db.pool();
		while pool.num_idle() as u32 != pool.size() {
			tokio::time::sleep(Duration::from_millis(10)).await;
		}
		let mut held = Vec::new();
		for _ in 0..pool.size() {
			held.push(pool.acquire().await.expect("connection"));
		}
		for conn in &mut held {
			let pages = match pages {
				Some(pages) => pages,
				None => sqlx::query_scalar("PRAGMA page_count")
					.fetch_one(&mut **conn)
					.await
					.expect("page count"),
			};
			sqlx::query(&format!("PRAGMA max_page_count = {pages}"))
				.execute(&mut **conn)
				.await
				.expect("cap");
		}
	}

	async fn committed_paths(db: &SourceDb) -> Vec<String> {
		sqlx::query_scalar(&format!("SELECT {PATH_OF_RECORD} ORDER BY 1"))
			.fetch_all(db.pool())
			.await
			.expect("records")
	}

	/// A full disk fails the batch whole and says so. Nothing of the batch
	/// lands, the store stays intact, the flush names the store's file, and
	/// once there is room again the next walk's observations land it all.
	#[tokio::test]
	async fn a_full_disk_drops_the_batch_whole_and_says_so() {
		let mut fixture = Fixture::new().await;
		fixture.create("docs/before.txt", b"before").await;
		fixture.store.flush().await.expect("the first batch lands");

		cap_pages(fixture.store.db(), None).await;
		let mut created = Vec::new();
		for index in 0..200 {
			created.push(
				fixture
					.create(&format!("docs/file_{index:03}.txt"), b"x")
					.await,
			);
		}

		let error = fixture
			.store
			.flush()
			.await
			.expect_err("a full disk cannot be a clean flush");
		assert!(
			error.to_string().contains("disk full") && error.to_string().contains("data.db"),
			"the failure says disk full and names the store: {error}"
		);
		assert!(fixture.store.disk_full().is_some());
		assert_eq!(
			committed_paths(fixture.store.db()).await,
			vec!["docs", "docs/before.txt"],
			"nothing of the failed batch is half-written"
		);
		let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
			.fetch_one(fixture.store.db().pool())
			.await
			.expect("integrity check");
		assert_eq!(integrity, "ok");

		cap_pages(fixture.store.db(), Some(1_073_741_823)).await;
		for path in &created {
			fixture
				.adapter
				.create(&dir_entry(path), fixture.root.path())
				.await
				.expect("re-observe");
		}
		fixture.store.flush().await.expect("the repeat walk lands");
		assert!(fixture.store.disk_full().is_none());
		assert_eq!(fixture.paths().await.len(), 202);
	}

	/// The mark a whole-source walk leaves until it finishes is durable, so a
	/// walk stopped by a full disk or a dead daemon is found again.
	#[tokio::test]
	async fn an_unfinished_walk_is_marked_until_it_finishes() {
		let fixture = Fixture::new().await;
		assert!(!fixture.store.walk_unfinished().await);
		fixture.store.begin_walk().await.expect("mark");
		assert!(fixture.store.walk_unfinished().await);

		let reopened = SourceStore::open(
			&fixture._data.path().join("sources"),
			fixture.store.id(),
			fixture.root.path().to_path_buf(),
		)
		.await
		.expect("reopen");
		assert!(reopened.walk_unfinished().await, "the mark is in the store");

		fixture.store.finish_walk().await.expect("clear");
		assert!(!reopened.walk_unfinished().await);
	}

	/// R8 "One failed row and successful siblings".
	///
	/// A batch with one bad row is salvaged row by row: the siblings land,
	/// and the flush barrier refuses so no job can call the pass complete.
	#[tokio::test]
	async fn one_failed_row_keeps_its_siblings_and_fails_the_flush() {
		let mut fixture = Fixture::new().await;
		reject_title(fixture.store.db(), "bad.txt").await;

		fixture.create("docs/good.txt", b"good").await;
		fixture.create("docs/bad.txt", b"bad").await;
		fixture.create("docs/fine.txt", b"fine").await;

		let flush = fixture.store.flush().await;
		let error = flush.expect_err("a lost row cannot be a clean flush");
		assert!(
			error.to_string().contains("1 write(s) failed"),
			"the failure names how many rows did not land: {error}"
		);
		assert_eq!(
			fixture.paths().await,
			vec!["docs", "docs/fine.txt", "docs/good.txt"],
			"the siblings survive the bad row"
		);
	}

	/// A batch salvaged row by row keeps the removals-win rule: a record
	/// created and lost in the batch that a bad sibling broke is not
	/// re-inserted by the salvage.
	#[tokio::test]
	async fn a_salvaged_batch_does_not_resurrect_a_removed_record() {
		let mut fixture = Fixture::new().await;
		reject_title(fixture.store.db(), "bad.txt").await;

		fixture.create("docs/good.txt", b"good").await;
		fixture.create("docs/bad.txt", b"bad").await;
		let gone = fixture.create("docs/gone.txt", b"gone").await;
		std::fs::remove_file(&gone).expect("remove");
		fixture.store.lost(&gone, false).await;

		let error = fixture
			.store
			.flush()
			.await
			.expect_err("the bad row still fails the flush");
		assert!(
			error.to_string().contains("1 write(s) failed"),
			"only the bad row is counted: {error}"
		);
		assert_eq!(fixture.paths().await, vec!["docs", "docs/good.txt"]);
	}

	/// R1 proof, R8 "One failed row and successful siblings" continued: an
	/// unchanged second observation must repair the write that failed, so the
	/// store converges once the storage recovers.
	#[tokio::test]
	async fn a_repeat_observation_repairs_a_failed_write() {
		let mut fixture = Fixture::new().await;
		reject_title(fixture.store.db(), "bad.txt").await;
		fixture.create("docs/bad.txt", b"bad").await;
		assert!(fixture.store.flush().await.is_err());

		// The storage recovers and the next walk sees the same file again,
		// byte for byte and stamp for stamp.
		accept_everything(fixture.store.db()).await;
		let path = fixture.root.path().join("docs/bad.txt");
		fixture
			.adapter
			.create(&dir_entry(&path), fixture.root.path())
			.await
			.expect("re-observe");
		fixture.store.flush().await.expect("a clean flush");

		assert_eq!(
			fixture.paths().await,
			vec!["docs", "docs/bad.txt"],
			"the repeat observation lands the row the first pass lost"
		);
	}

	/// R8 "Writer dies or pending query fails", writer half.
	///
	/// With the writer gone, identification cannot resolve and the flush
	/// barrier must say so; the pending-query half is
	/// `a_failed_commit_surfaces_at_the_flush_barrier`.
	#[tokio::test]
	async fn a_dead_writer_is_a_typed_failure_not_an_empty_queue() {
		let fixture = Fixture::new().await;
		let root = fixture.root.path();
		std::fs::write(root.join("late.txt"), b"late").expect("file");

		// A store whose writer task has already exited.
		let (tx, rx) = mpsc::channel(1);
		drop(rx);
		let orphaned = SourceStore {
			id: fixture.store.id(),
			root: root.to_path_buf(),
			db: Arc::new(
				SourceManager::new(fixture._data.path().join("sources"))
					.open(&fixture.store.id().simple().to_string())
					.await
					.expect("open"),
			),
			tx,
			path: PathBuf::new(),
			disk_full: DiskFull::default(),
			text: std::sync::OnceLock::new(),
			vectors: std::sync::OnceLock::new(),
			decisions: std::sync::OnceLock::new(),
		};

		let metadata = EntryMetadata::from(dir_entry(&root.join("late.txt")));
		assert_eq!(
			orphaned.identify_one(&metadata, None).await,
			None,
			"no identity is handed out for a write that can never land"
		);
		let error = orphaned
			.flush()
			.await
			.expect_err("a flush with no writer is not durable");
		assert!(
			error.to_string().contains("writer is gone"),
			"the failure says what is wrong: {error}"
		);
	}

	/// R8 "Restart between identity assignment and commit".
	///
	/// The arena hands out the identity the store assigned before the commit
	/// failed; after the daemon comes back the same observation, carrying
	/// that identity, must land under it rather than minting a second one.
	#[tokio::test]
	async fn a_restart_after_assignment_keeps_the_identity_and_lands_the_write() {
		let fixture = Fixture::new().await;
		let root = fixture.root.path();
		let data = fixture._data.path().join("sources");
		let dirs = SourceDirs::new(data).expect("layout");
		std::fs::create_dir_all(root.join("docs")).expect("dirs");
		std::fs::write(root.join("docs/held.txt"), b"held").expect("file");
		let metadata = EntryMetadata::from(dir_entry(&root.join("docs/held.txt")));

		reject_title(fixture.store.db(), "held.txt").await;
		let assigned = fixture
			.store
			.identify_one(&metadata, None)
			.await
			.expect("assigned");
		assert!(fixture.store.flush().await.is_err(), "the commit failed");
		assert_eq!(
			fixture
				.store
				.db()
				.resolve_path("docs/held.txt")
				.await
				.expect("query"),
			None,
			"nothing landed before the restart"
		);
		accept_everything(fixture.store.db()).await;
		let id = fixture.store.id();
		drop(fixture.store);

		// The daemon restarts: a fresh writer over the same store, and the
		// walk re-observes the file with the identity the arena kept.
		let store = SourceStore::open(dirs.root(), id, root.to_path_buf())
			.await
			.expect("reopen");
		let recovered = store
			.identify_one(&metadata, Some(assigned))
			.await
			.expect("resolved");
		assert_eq!(recovered, assigned, "the identity survives the restart");
		store.flush().await.expect("the missing write lands");
		assert_eq!(
			store
				.db()
				.resolve_path("docs/held.txt")
				.await
				.expect("query"),
			Some(assigned),
			"the record carries the identity assigned before the crash"
		);
	}

	#[tokio::test]
	async fn a_partition_with_no_store_still_browses() {
		let root = TempDir::new().expect("root");
		let path = root.path().join("notes.txt");
		std::fs::write(&path, b"hello").expect("write");

		let mut adapter = ArenaWriter::new(
			Arc::new(RwLock::new(Arena::new().expect("arena"))),
			Arc::new(EventBus::new(1024)),
			None,
		);

		adapter
			.create(&dir_entry(&path), root.path())
			.await
			.expect("scratch keeps working without anywhere durable to write");
		assert!(adapter.find_by_path(&path).await.expect("lookup").is_some());
	}

	/// After a daemon restart with no arena snapshot the arena holds no known
	/// uuids (and Ledger::load reads the records table, which the sweep
	/// deleted). The rewalk mints fresh uuids; the rebind that fires at
	/// FinishSweep/finish_walk must reunite the tag assertion and overlay
	/// with those new records.
	///
	/// The rewalk goes through `ArenaWriter::apply`, so `known` comes from the
	/// writer's own `get_entry_uuid` lookup on a fresh, empty arena, as in
	/// production, rather than from `identify_one(.., None)`.
	///
	/// The restart path: `SourceStore::open` calls `Ledger::load(db.pool())`
	/// which reads `facet_file JOIN record`. After a sweep cleared every record
	/// the ledger comes up empty, so every path resolves `Fresh` and gets a
	/// new uuid — exactly the bug this fix closes.
	#[tokio::test]
	async fn rebind_after_restart_restores_tags_and_overlays() {
		use sd_store::{
			normalize_tag_path, slug_for_path, OverlayEvidence, Stamp, TagAssertion, TagDefinition,
		};

		let data = TempDir::new().expect("data dir");
		let root = TempDir::new().expect("source root");
		let dirs = SourceDirs::new(data.path().join("sources")).expect("layout");
		let id = Uuid::now_v7();

		// --- initial walk ---
		let store = SourceStore::open(dirs.root(), id, root.path().to_path_buf())
			.await
			.expect("store opens");
		std::fs::write(root.path().join("a.txt"), b"alpha").expect("write");
		let meta_a = EntryMetadata::from(dir_entry(&root.path().join("a.txt")));
		let old_a = store.identify_one(&meta_a, None).await.expect("identified");
		store.flush().await.expect("flush");

		let db = store.db().clone();
		let device = Uuid::new_v4();

		// Apply a tag assertion with no content_uuid (before hashing).
		let tag_path = normalize_tag_path("Keep").expect("tag path");
		let tag = TagDefinition {
			uuid: Uuid::new_v4(),
			slug_id: slug_for_path(&tag_path),
			path: tag_path,
			color: None,
			icon: None,
			updated_hlc: format!("{:016x}-{:016x}-{device}", 100u64, 0u64),
			origin_device: device,
		};
		db.upsert_tag_definitions(std::slice::from_ref(&tag))
			.await
			.expect("definition");
		db.append_tag_assertions(&[TagAssertion {
			tag_uuid: tag.uuid,
			record_uuid: old_a,
			external_id: Some("a.txt".to_string()),
			content_uuid: None,
			asserted: true,
			stamp: Stamp {
				hlc: format!("{:016x}-{:016x}-{device}", 110u64, 0u64),
				device_uuid: device,
			},
		}])
		.await
		.expect("assert tag");

		// Apply an overlay with the external_id evidence for path fallback.
		db.set_overlay(
			old_a,
			&OverlayEvidence {
				type_: "file".to_string(),
				external_id: "a.txt".to_string(),
				content_uuid: None,
			},
			&Stamp {
				hlc: format!("{:016x}-{:016x}-{device}", 110u64, 0u64),
				device_uuid: device,
			},
			&serde_json::json!({ "starred": true }),
		)
		.await
		.expect("overlay");

		assert_eq!(
			db.records_with_tag(tag.uuid).await.expect("tagged").len(),
			1,
			"tag attached before sweep"
		);
		assert!(
			db.get_overlay(old_a)
				.await
				.expect("overlay")
				.get("starred")
				.is_some(),
			"overlay written before sweep"
		);

		// --- sweep wipes all records (simulates unmounted root) ---
		store.begin_sweep().await;
		store.finish_sweep(&[]).await;
		store.flush().await.expect("post-sweep flush");
		assert!(
			db.resolve_path("a.txt").await.expect("query").is_none(),
			"record gone after sweep"
		);
		assert_ne!(
			db.records_with_tag(tag.uuid).await.expect("tagged").len(),
			1,
			"tag orphaned: old record is gone"
		);

		// --- daemon restart: new SourceStore::open loads a fresh empty ledger ---
		let store_id = store.id();
		drop(store);
		let store2 = SourceStore::open(dirs.root(), store_id, root.path().to_path_buf())
			.await
			.expect("reopen");

		// A full walk: begin_walk, begin_sweep, then observe files through the
		// writer, then finish_sweep. The observation after begin_sweep marks
		// the record as "seen" so the sweep does not delete it. The arena is
		// fresh and empty (a restart with no snapshot), so the writer's
		// `get_entry_uuid` lookup yields no known uuid and the ledger mints.
		let index = Arc::new(RwLock::new(Arena::new().expect("arena")));
		assert!(
			index.read().await.get_entry_uuid(&meta_a.path).is_none(),
			"fresh arena knows nothing of a.txt"
		);
		let writer = ArenaWriter::new(
			index.clone(),
			Arc::new(EventBus::new(1024)),
			Some(store2.clone()),
		);
		store2.begin_walk().await.expect("begin_walk");
		store2.begin_sweep().await;
		writer
			.apply(crate::ops::indexing::writer::Seen::Entries(vec![
				meta_a.clone()
			]))
			.await;
		let new_a = index
			.read()
			.await
			.get_entry_uuid(&meta_a.path)
			.expect("writer assigned a uuid after restart");
		assert_ne!(new_a, old_a, "restart path mints a new uuid");
		store2.finish_sweep(&[]).await;
		store2.flush().await.expect("flush after rewalk");
		store2.finish_walk().await.expect("finish_walk");

		let db2 = store2.db();
		let stored_a = db2
			.resolve_path("a.txt")
			.await
			.expect("query")
			.expect("record");
		assert_eq!(stored_a, new_a, "new record landed");

		let tagged = db2.records_with_tag(tag.uuid).await.expect("tagged");
		assert_eq!(tagged, vec![new_a], "tag rebound to new uuid after restart");

		let overlay = db2.get_overlay(new_a).await.expect("overlay");
		assert!(
			overlay.get("starred").is_some(),
			"overlay rebound to new uuid after restart"
		);
	}

	/// A second call to rebind returns 0 and creates no duplicate rows.
	#[tokio::test]
	async fn rebind_is_idempotent() {
		use sd_store::{
			normalize_tag_path, slug_for_path, OverlayEvidence, Stamp, TagAssertion, TagDefinition,
		};

		let mut fixture = Fixture::new().await;
		fixture.create("b.txt", b"beta").await;
		fixture.store.flush().await.expect("flush");

		let old_b = fixture.uuid_at("b.txt").await.expect("record");
		let device = Uuid::new_v4();
		let tag_uuid;

		// Setup tag and overlay, then drop the db borrow before the mutable
		// fixture.create call below.
		{
			let db = fixture.store.db();
			let tag_path = normalize_tag_path("Idempotent").expect("tag path");
			let tag = TagDefinition {
				uuid: Uuid::new_v4(),
				slug_id: slug_for_path(&tag_path),
				path: tag_path,
				color: None,
				icon: None,
				updated_hlc: format!("{:016x}-{:016x}-{device}", 100u64, 0u64),
				origin_device: device,
			};
			tag_uuid = tag.uuid;
			db.upsert_tag_definitions(std::slice::from_ref(&tag))
				.await
				.expect("definition");
			db.append_tag_assertions(&[TagAssertion {
				tag_uuid: tag.uuid,
				record_uuid: old_b,
				external_id: Some("b.txt".to_string()),
				content_uuid: None,
				asserted: true,
				stamp: Stamp {
					hlc: format!("{:016x}-{:016x}-{device}", 110u64, 0u64),
					device_uuid: device,
				},
			}])
			.await
			.expect("assert");
			db.set_overlay(
				old_b,
				&OverlayEvidence {
					type_: "file".to_string(),
					external_id: "b.txt".to_string(),
					content_uuid: None,
				},
				&Stamp {
					hlc: format!("{:016x}-{:016x}-{device}", 110u64, 0u64),
					device_uuid: device,
				},
				&serde_json::json!({ "pinned": true }),
			)
			.await
			.expect("overlay");
		}

		// Sweep clears all records; assertion and overlay orphaned.
		fixture.store.begin_sweep().await;
		fixture.store.finish_sweep(&[]).await;
		fixture.store.flush().await.expect("flush");

		// Rewalk re-creates the file. begin_sweep first so the observe
		// lands AFTER the sweep opens; then the record is marked seen and
		// finish_sweep leaves it standing.
		fixture.store.begin_sweep().await;
		fixture.create("b.txt", b"beta").await;
		fixture.store.finish_sweep(&[]).await;
		fixture.store.flush().await.expect("flush after rewalk");

		// At this point finish_sweep already ran rebind automatically.
		let new_b = fixture.uuid_at("b.txt").await.expect("rewalked");

		{
			let db = fixture.store.db();
			let tagged_first = db.records_with_tag(tag_uuid).await.expect("tagged");
			assert_eq!(tagged_first, vec![new_b], "tag rebound after rewalk");

			let overlay_first = db.get_overlay(new_b).await.expect("overlay");
			assert!(
				overlay_first.get("pinned").is_some(),
				"overlay rebound after rewalk"
			);

			// Second rebind: must return 0, no duplicates.
			let rebound_tags = db.rebind_tag_assertions().await.expect("rebind tags");
			let rebound_overlays = db.rebind_overlays().await.expect("rebind overlays");
			assert_eq!(rebound_tags, 0, "second tag rebind is idempotent");
			assert_eq!(rebound_overlays, 0, "second overlay rebind is idempotent");

			// Row counts must not have grown.
			let assertion_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tag_assertion")
				.fetch_one(db.pool())
				.await
				.expect("count");
			let overlay_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM record_overlay")
				.fetch_one(db.pool())
				.await
				.expect("count");
			assert_eq!(assertion_count, 1, "no duplicate tag_assertion rows");
			assert_eq!(overlay_count, 1, "no duplicate record_overlay rows");
		}
	}

	/// When an assertion carries a content_uuid that disagrees with the
	/// content of the file now at the same path, the path fallback must NOT
	/// attach the tag to that different file.
	///
	/// If `content_uuid` is set and the content lookup fails (the old bytes
	/// are gone), falling back to path would silently tag a completely
	/// different file. The guard: skip the path fallback when a non-null
	/// `content_uuid` was stored with the assertion.
	///
	/// This test uses the restart path so the rewalk mints a genuinely fresh
	/// uuid, confirming the guard fires even when the same path reappears. It
	/// covers a restart with no arena snapshot. A snapshot-restored arena
	/// (`attempt_restore`) keeps the old uuids, so tags re-attach without a
	/// rebind and that case is out of scope here.
	#[tokio::test]
	async fn rebind_does_not_attach_tag_to_different_file_at_same_path() {
		use sd_store::{normalize_tag_path, slug_for_path, Stamp, TagAssertion, TagDefinition};

		let data = TempDir::new().expect("data dir");
		let root = TempDir::new().expect("source root");
		let dirs = SourceDirs::new(data.path().join("sources")).expect("layout");
		let id = Uuid::now_v7();

		// --- initial walk ---
		let store = SourceStore::open(dirs.root(), id, root.path().to_path_buf())
			.await
			.expect("store opens");
		std::fs::write(root.path().join("c.txt"), b"original").expect("write");
		let meta_c = EntryMetadata::from(dir_entry(&root.path().join("c.txt")));
		let old_c = store.identify_one(&meta_c, None).await.expect("identified");
		store.flush().await.expect("flush");

		let stale_content = Uuid::new_v4();
		let device = Uuid::new_v4();
		let tag_uuid;

		{
			let db = store.db();
			let tag_path = normalize_tag_path("WrongFile").expect("tag path");
			let tag = TagDefinition {
				uuid: Uuid::new_v4(),
				slug_id: slug_for_path(&tag_path),
				path: tag_path,
				color: None,
				icon: None,
				updated_hlc: format!("{:016x}-{:016x}-{device}", 100u64, 0u64),
				origin_device: device,
			};
			tag_uuid = tag.uuid;
			db.upsert_tag_definitions(std::slice::from_ref(&tag))
				.await
				.expect("definition");

			// Assert with a content_uuid that does not match what will be at the
			// path after the rewalk (we use a random uuid not present anywhere).
			db.append_tag_assertions(&[TagAssertion {
				tag_uuid: tag.uuid,
				record_uuid: old_c,
				external_id: Some("c.txt".to_string()),
				content_uuid: Some(stale_content),
				asserted: true,
				stamp: Stamp {
					hlc: format!("{:016x}-{:016x}-{device}", 110u64, 0u64),
					device_uuid: device,
				},
			}])
			.await
			.expect("assert with stale content uuid");
		}

		// Sweep wipes the record.
		store.begin_sweep().await;
		store.finish_sweep(&[]).await;
		store.flush().await.expect("flush");
		assert!(
			store
				.db()
				.resolve_path("c.txt")
				.await
				.expect("query")
				.is_none(),
			"record gone after sweep"
		);

		// --- daemon restart: new SourceStore::open loads a fresh empty ledger ---
		let store_id = store.id();
		drop(store);
		let store2 = SourceStore::open(dirs.root(), store_id, root.path().to_path_buf())
			.await
			.expect("reopen");

		// Rewalk: the file at c.txt now has completely different bytes.
		// The fresh ledger resolves c.txt as Fresh → new uuid.
		std::fs::write(root.path().join("c.txt"), b"totally different").expect("overwrite");
		let meta_c2 = EntryMetadata::from(dir_entry(&root.path().join("c.txt")));
		store2.begin_walk().await.expect("begin_walk");
		store2.begin_sweep().await;
		let new_c = store2
			.identify_one(&meta_c2, None)
			.await
			.expect("identified after restart");
		assert_ne!(new_c, old_c, "restart mints a new uuid for c.txt");
		store2.finish_sweep(&[]).await;
		store2.flush().await.expect("flush after rewalk");
		store2.finish_walk().await.expect("finish_walk");

		// The tag must NOT be attached: content_uuid disagreed (stale_content
		// is not in any content row) and the guard prevents the path fallback
		// when a non-null content_uuid was stored with the assertion.
		let tagged = store2
			.db()
			.records_with_tag(tag_uuid)
			.await
			.expect("tagged");
		assert!(
			tagged.is_empty(),
			"tag must not attach to a file whose content differs: \
			 stale_content={stale_content}, old_c={old_c}, new_c={new_c}, tagged={tagged:?}"
		);
	}

	/// SD-182: one on-disk modification time read every way the indexer
	/// reads it. The live walk packs it into the arena; the writer stores
	/// it; a rebuild from the store and the store-path listing read it
	/// back. All three agree on the packed value, the rank and the date
	/// shown, and a real time in 1970's second second is never the
	/// pre-epoch marker.
	mod pre_epoch_times {
		use super::*;
		use crate::ops::files::query::directory_listing::store_modified_secs;
		use crate::ops::indexing::types::{
			pack_secs, pack_stored_millis, unpack_secs, FIRST_DATED_SECS, PRE_EPOCH_SECS,
		};
		use std::time::{SystemTime, UNIX_EPOCH};

		/// One second past what 32 bits of seconds hold, in milliseconds.
		const BEYOND_MS: i64 = (u32::MAX as i64 + 1) * 1_000;
		const MODERN_MS: i64 = 1_700_000_000_123;

		/// `(file name, on-disk ms since the epoch, ms stored, packed)`.
		const CASES: [(&str, i64, i64, u32); 11] = [
			("minus_1s.bin", -1_000, -1_000, PRE_EPOCH_SECS),
			("minus_1ms.bin", -1, -1, PRE_EPOCH_SECS),
			("epoch.bin", 0, 1, FIRST_DATED_SECS),
			("at_1ms.bin", 1, 1, FIRST_DATED_SECS),
			("at_999ms.bin", 999, 999, FIRST_DATED_SECS),
			("at_1000ms.bin", 1_000, 1_000, FIRST_DATED_SECS),
			("at_1500ms.bin", 1_500, 1_500, FIRST_DATED_SECS),
			("at_1999ms.bin", 1_999, 1_999, FIRST_DATED_SECS),
			("at_2000ms.bin", 2_000, 2_000, 2),
			("modern.bin", MODERN_MS, MODERN_MS, 1_700_000_000),
			("beyond.bin", BEYOND_MS, BEYOND_MS, u32::MAX),
		];

		fn at_ms(ms: i64) -> SystemTime {
			if ms < 0 {
				UNIX_EPOCH - Duration::from_millis(ms.unsigned_abs())
			} else {
				UNIX_EPOCH + Duration::from_millis(ms as u64)
			}
		}

		/// What a walk hands the writer for a file with this time. No
		/// inode, so the ledger matches by path alone.
		fn walked(dir: &Path, name: &str, ms: i64) -> DirEntry {
			DirEntry {
				path: dir.join(name),
				kind: EntryKind::File,
				size: 1,
				modified: Some(at_ms(ms)),
				created: None,
				accessed: None,
				inode: None,
				permissions: None,
				uid: None,
				gid: None,
				link_target: None,
			}
		}

		/// The rank an arena lists a child by, and the date it shows.
		async fn arena_view(
			index: &RwLock<Arena>,
			dir: &Path,
			name: &str,
		) -> (Option<u32>, Option<SystemTime>) {
			let mut index = index.write().await;
			let (_, ids) = index.child_ids(dir).expect("directory held");
			let rank = ids
				.iter()
				.filter_map(|&id| index.child_facts(id))
				.find(|facts| facts.name == name)
				.expect("child")
				.modified_secs;
			let shown = index.get_entry(&dir.join(name)).expect("entry").modified;
			(rank, shown)
		}

		#[test]
		fn a_time_packs_and_stores_as_the_table_says() {
			for (name, ms, stored, packed) in CASES {
				let time = at_ms(ms);
				assert_eq!(pack_secs(Some(time)), packed, "{name}: live pack");
				assert_eq!(unix_millis(time), stored, "{name}: stored");
				assert_eq!(
					pack_stored_millis(Some(stored)),
					packed,
					"{name}: stored value packs as the time itself does"
				);
			}
			assert_eq!(pack_secs(None), 0);
			assert_eq!(pack_stored_millis(None), 0);
			assert_eq!(pack_stored_millis(Some(0)), 0, "0 stays no time");
			assert_eq!(pack_stored_millis(Some(i64::MIN)), PRE_EPOCH_SECS);
			assert_eq!(pack_stored_millis(Some(i64::MAX)), u32::MAX);
			// Half a millisecond either side of the epoch stores off 0 on
			// its own side, so it is never read back as no time.
			assert_eq!(unix_millis(UNIX_EPOCH - Duration::from_micros(500)), -1);
			assert_eq!(unix_millis(UNIX_EPOCH + Duration::from_micros(500)), 1);
		}

		/// Walked by the real writer into a live arena and a store, then
		/// rebuilt from the store and ranked as the store-path listing
		/// ranks it: one packed value, one rank and one shown date for
		/// every case.
		#[tokio::test]
		async fn live_walk_rebuild_and_store_listing_agree_on_every_time() {
			let mut fixture = Fixture::new().await;
			let root = fixture.root.path().to_path_buf();
			for (name, ms, _, _) in CASES {
				fixture
					.adapter
					.create(&walked(&root, name, ms), &root)
					.await
					.expect("walked");
			}
			fixture.store.flush().await.expect("flush");

			let stored: std::collections::HashMap<String, i64> =
				sqlx::query_as::<_, (String, i64)>(
					"SELECT r.title, f.mtime FROM facet_file f
					  JOIN record r ON r.uuid = f.record_uuid",
				)
				.fetch_all(fixture.store.db().pool())
				.await
				.expect("rows")
				.into_iter()
				.collect();

			let rebuilt = RwLock::new(Arena::new().expect("arena"));
			crate::ops::indexing::volume_index::fill_arena_from_store(
				&rebuilt,
				fixture.store.db(),
				&root,
			)
			.await
			.expect("rebuilt");

			for (name, _, expect_stored, packed) in CASES {
				let stored = stored[name];
				assert_eq!(stored, expect_stored, "{name}: persisted as itself");

				let shown = unpack_secs(packed);
				let (live_rank, live_shown) = arena_view(&fixture.index, &root, name).await;
				let (rebuilt_rank, rebuilt_shown) = arena_view(&rebuilt, &root, name).await;
				assert_eq!(live_rank, Some(packed), "{name}: live walk");
				assert_eq!(rebuilt_rank, Some(packed), "{name}: rebuild");
				assert_eq!(
					store_modified_secs(Some(stored)),
					Some(i64::from(packed)),
					"{name}: store listing"
				);
				assert_eq!(live_shown, shown, "{name}: live walk shows");
				assert_eq!(rebuilt_shown, shown, "{name}: rebuild shows");
				assert_eq!(
					unpack_secs(pack_stored_millis(Some(stored))),
					shown,
					"{name}: store row shows"
				);

				if packed == PRE_EPOCH_SECS {
					assert_eq!(shown, None, "{name}: before 1970 shows no date");
				} else {
					assert!(shown.is_some(), "{name}: after 1970 shows a date");
				}
			}

			// The collision reported on #3540: 1970-01-01T00:00:01.xxx ranks
			// after every pre-epoch row and shows as 00:00:02.
			for name in ["at_1000ms.bin", "at_1500ms.bin", "at_1999ms.bin"] {
				let (rank, shown) = arena_view(&rebuilt, &root, name).await;
				assert!(rank > Some(PRE_EPOCH_SECS), "{name}");
				assert_eq!(shown, Some(UNIX_EPOCH + Duration::from_secs(2)), "{name}");
			}
		}

		/// A file walked again with the time it already has writes
		/// nothing, so storing negatives costs no rewrite on later walks.
		#[tokio::test]
		async fn a_pre_epoch_file_walked_again_is_unchanged() {
			let mut fixture = Fixture::new().await;
			let root = fixture.root.path().to_path_buf();
			let entry = walked(&root, "old.bin", -86_400_000);
			fixture.adapter.create(&entry, &root).await.expect("walked");
			fixture.store.flush().await.expect("flush");
			let mut ledger = sd_store::file::Ledger::load(fixture.store.db().pool())
				.await
				.expect("ledger");
			let observation = sd_store::file::Observation {
				external_id: "old.bin".to_string(),
				kind: FileKind::File,
				name: "old.bin".to_string(),
				size: 1,
				mtime: unix_millis(at_ms(-86_400_000)),
				created: None,
				accessed: None,
				inode: None,
				mode: None,
				uid: None,
				gid: None,
				link_target: None,
				extension: Some("bin".to_string()),
				is_hidden: false,
				identity: None,
			};
			assert!(!ledger.resolve(&observation).is_dirty());
		}

		/// A store written before negatives were kept holds 0 for a
		/// pre-1970 file, exactly what it holds for a file with no time;
		/// nothing in the row recovers the real time. Rebuilt, the row is
		/// undated. The next normal walk stats the file, the ledger finds
		/// 0 differs from the negative it now reads and rewrites that one
		/// row with the fresh time; a file whose time really is unknown
		/// stays unchanged and is not rewritten, so the upgrade alone
		/// rereads nothing.
		#[tokio::test]
		async fn a_legacy_zero_row_stays_undated_until_a_walk_restats_it() {
			let mut fixture = Fixture::new().await;
			let root = fixture.root.path().to_path_buf();
			let mtime_of = |name: &'static str| {
				let pool = fixture.store.db().pool().clone();
				async move {
					sqlx::query_scalar::<_, i64>(
						"SELECT f.mtime FROM facet_file f
						  JOIN record r ON r.uuid = f.record_uuid WHERE r.title = ?",
					)
					.bind(name)
					.fetch_one(&pool)
					.await
					.expect("row")
				}
			};

			// The legacy shape: both rows hold 0.
			let mut legacy = walked(&root, "legacy.bin", 0);
			legacy.modified = None;
			let mut unknown = walked(&root, "unknown.bin", 0);
			unknown.modified = None;
			fixture
				.adapter
				.create(&legacy, &root)
				.await
				.expect("walked");
			fixture
				.adapter
				.create(&unknown, &root)
				.await
				.expect("walked");
			fixture.store.flush().await.expect("flush");
			assert_eq!(mtime_of("legacy.bin").await, 0);

			let rebuilt = RwLock::new(Arena::new().expect("arena"));
			crate::ops::indexing::volume_index::fill_arena_from_store(
				&rebuilt,
				fixture.store.db(),
				&root,
			)
			.await
			.expect("rebuilt");
			assert_eq!(
				arena_view(&rebuilt, &root, "legacy.bin").await,
				(None, None),
				"a legacy 0 row is undated, not pre-epoch"
			);
			assert_eq!(store_modified_secs(Some(0)), None);

			// The ledger's verdict on the next walk, read before applying it.
			let mut ledger = sd_store::file::Ledger::load(fixture.store.db().pool())
				.await
				.expect("ledger");
			let restat = |name: &str, mtime: i64| sd_store::file::Observation {
				external_id: name.to_string(),
				kind: FileKind::File,
				name: name.to_string(),
				size: 1,
				mtime,
				created: None,
				accessed: None,
				inode: None,
				mode: None,
				uid: None,
				gid: None,
				link_target: None,
				extension: Some("bin".to_string()),
				is_hidden: false,
				identity: None,
			};
			assert!(ledger
				.resolve(&restat("legacy.bin", unix_millis(at_ms(-86_400_000))))
				.is_dirty());
			assert!(!ledger.resolve(&restat("unknown.bin", 0)).is_dirty());

			// The walk itself: the stat'd time overwrites the 0, the
			// unknown one is left as it was.
			let fresh = walked(&root, "legacy.bin", -86_400_000);
			fixture
				.adapter
				.create(&fresh, &root)
				.await
				.expect("re-walked");
			fixture
				.adapter
				.create(&unknown, &root)
				.await
				.expect("re-walked");
			fixture.store.flush().await.expect("flush");
			assert_eq!(mtime_of("legacy.bin").await, -86_400_000);
			assert_eq!(mtime_of("unknown.bin").await, 0);
			assert_eq!(
				arena_view(&fixture.index, &root, "legacy.bin").await,
				(Some(PRE_EPOCH_SECS), None)
			);
			assert_eq!(
				store_modified_secs(Some(mtime_of("legacy.bin").await)),
				Some(i64::from(PRE_EPOCH_SECS))
			);
		}
	}
}
