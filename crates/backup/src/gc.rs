//! # Garbage collection
//!
//! [`collect`] deletes objects on a plain bucket that no retained root
//! reaches any more. It is the only code in the engine that deletes
//! objects, so every rule here fails closed: when in doubt, an object stays.
//!
//! A run marks, lists, fences and deletes, in that order.
//!
//! 1. It verifies the head root the way a writer does, and refuses while the
//!    device list is forked or its head has no verdict. It then walks the
//!    roots back through `prior_root_hash`. The head and the roots after it
//!    that the [`RetentionPolicy`] keeps are retained, and everything they
//!    reach is marked. A retained root that reaches an object that is gone
//!    or that this device cannot open stops the run, since the marks would
//!    be incomplete. Older roots are walked too, and the objects only they
//!    reach become candidates.
//! 2. It lists the store. Only candidates can be deleted. An object no
//!    walked root reaches, such as an upload that was never committed or a
//!    device list version, is never deleted, because nothing proves it is
//!    garbage. Root records are never deleted either: they are small, and a
//!    reader whose last verified root is older than the retention window
//!    still has to link the head back to it. The walk stops at the first
//!    root an earlier run already collected, so the records below it are
//!    reported as unclassified.
//! 3. It takes a collector lease and lists the other leases. A live upload
//!    or restore lease defers the whole run (see [`crate::lease`]). It then
//!    reads both heads again and starts over if either moved.
//! 4. It deletes candidates whose service-recorded age, measured against
//!    the lease's own service time, is at least the grace window, which is
//!    never below 24 hours. A candidate spared for its age keeps every
//!    candidate it reaches. Parents go before children: root directory
//!    nodes, then directories by depth, manifests, segments and chunks, and
//!    each kind finishes before the next starts. A present object therefore
//!    never names a deleted one, even after a failure or a crash, so a
//!    writer that reuses an old manifest it can still read gets all of it.
//!    Before each batch the run checks its lease and both heads again.
//!
//! The objects a run set out to delete are written to a local journal
//! first. A run cut short leaves children whose parents are gone, which no
//! root reaches any more, and the next run deletes the journaled ones that
//! are still unreachable.
//!
//! A store that collects its own garbage, such as Spacedrive Cloud, refuses
//! client-side collection outright.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures::{StreamExt, TryStreamExt};
use tracing::{info, warn};

use sd_backup_format::{
	canonical::parse,
	ids::{DriveId, ObjectName, Version},
	keys::{derive_file, Keyring},
	model::{ChunkListSegment, DirEntry, DirectoryNode, FileManifest, RootRecord},
	object::{
		open_chunk_list, open_file_manifest, open_index, IndexAad, DEFAULT_DECOMPRESSION_CAP,
	},
};

use crate::{
	commit::{open_root_at, prior_position},
	devices::chain::Pin,
	drive::{Drive, ListCheckpoint},
	error::{BackupError, Result},
	lease::{Lease, LeaseKind, LeaseTiming},
	store::{memory::Clock, BackupStore, Head, HeadTag, ObjectMeta, StoreError, StoreKind},
};

/// The shortest grace window the collector accepts.
pub const MIN_GRACE: Duration = Duration::from_secs(24 * 60 * 60);

/// Deletes between two checks of the lease and the heads.
pub const DELETE_BATCH: usize = 500;

/// Deletes in flight at once inside a batch.
const DELETE_CONCURRENCY: usize = 16;

/// Times a run starts over because a head moved under it.
const MAX_RESTARTS: u32 = 3;

/// Which roots stay restorable. A root is retained while it is one of the
/// newest `keep_last` or was created within `keep_days`; the first root
/// that is neither ends retention, and every root below it is history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
	/// At least 1, so the head is always kept.
	pub keep_last: u32,
	pub keep_days: u32,
}

impl Default for RetentionPolicy {
	fn default() -> Self {
		Self {
			keep_last: 30,
			keep_days: 7,
		}
	}
}

#[derive(Debug, Clone)]
pub struct GcOptions {
	pub grace: Duration,
	pub retain: RetentionPolicy,
	/// Mark, list and fence, but delete nothing.
	pub dry_run: bool,
	pub lease: LeaseTiming,
	/// Where the head search starts, as for [`Drive::read_head`].
	pub hint: Version,
	/// The highest root version this device has seen. A lower head is a
	/// rollback, and marking from it would miss newer roots.
	pub seen: Version,
	pub checkpoint: Option<ListCheckpoint>,
	/// Where a run records what it is about to delete, so the next run can
	/// finish an interrupted one. Without it an interrupted run can leave
	/// objects behind for good.
	pub journal: Option<PathBuf>,
}

impl Default for GcOptions {
	fn default() -> Self {
		Self {
			grace: MIN_GRACE,
			retain: RetentionPolicy::default(),
			dry_run: false,
			lease: LeaseTiming::default(),
			hint: Version(1),
			seen: Version(0),
			checkpoint: None,
			journal: None,
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GcOutcome {
	#[default]
	Collected,
	/// Nothing was deleted because `dry_run` was set.
	DryRun,
	/// Nothing was deleted because another device was uploading, restoring
	/// or collecting.
	Deferred,
}

/// What one run found and did.
#[derive(Debug, Clone, Default)]
pub struct GcReport {
	pub outcome: GcOutcome,
	pub head_version: u32,
	/// The oldest retained root version.
	pub oldest_retained: u32,
	pub retained_roots: u32,
	/// Objects listed.
	pub scanned: u64,
	/// Listed objects a retained root reaches, every root record and every
	/// device list object.
	pub kept: u64,
	/// Listed objects only roots past retention reach.
	pub candidates: u64,
	/// Candidates younger than the grace window, and the candidates they
	/// reach.
	pub skipped_young: u64,
	/// Listed objects no walked root reaches. They are never deleted.
	pub unclassified: u64,
	pub unclassified_bytes: u64,
	pub deleted: u64,
	pub bytes_freed: u64,
	pub restarts: u32,
	/// The leases that deferred the run.
	pub deferred_by: Vec<String>,
}

/// What a candidate is, which sets the delete order: parents first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
	RootDirectory,
	/// A directory node or page this many levels below a root directory.
	Directory(u32),
	Manifest,
	Segment,
	Chunk,
}

impl Kind {
	fn order(self) -> (u8, u32) {
		match self {
			Kind::RootDirectory => (0, 0),
			Kind::Directory(depth) => (1, depth),
			Kind::Manifest => (2, 0),
			Kind::Segment => (3, 0),
			Kind::Chunk => (4, 0),
		}
	}

	fn code(self) -> String {
		match self {
			Kind::RootDirectory => "r".into(),
			Kind::Directory(depth) => format!("d{depth}"),
			Kind::Manifest => "m".into(),
			Kind::Segment => "s".into(),
			Kind::Chunk => "c".into(),
		}
	}

	fn parse(code: &str) -> Option<Self> {
		Some(match code {
			"r" => Kind::RootDirectory,
			"m" => Kind::Manifest,
			"s" => Kind::Segment,
			"c" => Kind::Chunk,
			_ => Kind::Directory(code.strip_prefix('d')?.parse().ok()?),
		})
	}
}

struct Marks {
	head_tag: HeadTag,
	list_tag: Option<HeadTag>,
	head_version: u32,
	oldest_retained: u32,
	retained_roots: u32,
	kept: HashSet<ObjectName>,
	candidates: HashMap<ObjectName, Kind>,
	/// What each candidate directory and manifest reaches, so a candidate
	/// spared for its age keeps everything below it.
	edges: HashMap<ObjectName, Vec<ObjectName>>,
}

/// Runs one collection over `drive`. Refuses a store that collects its own
/// garbage, a store without listing or leases, and a grace window below
/// [`MIN_GRACE`].
pub async fn collect(
	drive: &Drive,
	options: &GcOptions,
	clock: Arc<dyn Clock>,
) -> Result<GcReport> {
	if options.grace < MIN_GRACE {
		return Err(BackupError::GcRefused(
			"the grace window must be at least 24 hours".into(),
		));
	}
	let info = drive.store.info();
	if info.kind != StoreKind::Bucket || info.runs_gc_server_side {
		return Err(BackupError::GcRefused(
			"this store collects its own garbage".into(),
		));
	}
	if !info.supports_listing {
		return Err(BackupError::GcRefused(
			"this store cannot list its objects".into(),
		));
	}
	let keyring = drive.keyring().await?;
	let store = drive.store.clone();
	let mut restarts = 0;
	loop {
		let marks = mark(drive, &keyring, options, clock.as_ref()).await?;
		let mut report = GcReport {
			head_version: marks.head_version,
			oldest_retained: marks.oldest_retained,
			retained_roots: marks.retained_roots,
			restarts,
			..GcReport::default()
		};

		let journaled = match &options.journal {
			Some(path) => read_journal(path).await?,
			None => HashMap::new(),
		};
		let listed: Vec<_> = store.list_objects().try_collect().await?;
		let mut candidates = Vec::new();
		for meta in listed {
			report.scanned += 1;
			if marks.kept.contains(&meta.name) {
				report.kept += 1;
			} else if let Some(kind) = marks
				.candidates
				.get(&meta.name)
				.or_else(|| journaled.get(&meta.name))
			{
				report.candidates += 1;
				candidates.push((meta, *kind));
			} else {
				report.unclassified += 1;
				report.unclassified_bytes += meta.size;
			}
		}

		let Some(mut lease) = Lease::take(
			store.clone(),
			LeaseKind::Collect,
			options.lease,
			clock.clone(),
		)
		.await?
		else {
			return Err(BackupError::GcRefused(
				"this store keeps no leases, so a collector cannot fence writers".into(),
			));
		};
		lease.keep_renewed();
		let (now, holders) = match lease.others().await {
			Ok(seen) => seen,
			Err(e) => {
				lease.release().await;
				return Err(e);
			}
		};
		if !holders.is_empty() {
			lease.release().await;
			info!(
				holders = holders.len(),
				"garbage collection deferred to other lease holders"
			);
			report.outcome = GcOutcome::Deferred;
			report.deferred_by = holders.into_iter().map(|h| h.id).collect();
			return Ok(report);
		}
		match heads_unchanged(store.as_ref(), &marks).await {
			Ok(true) => {}
			Ok(false) => {
				lease.release().await;
				restarts += 1;
				if restarts > MAX_RESTARTS {
					return Err(BackupError::GcRefused(
						"the drive kept changing while it was marked".into(),
					));
				}
				continue;
			}
			Err(e) => {
				lease.release().await;
				return Err(e);
			}
		}

		let mut doomed = Vec::new();
		let mut young = Vec::new();
		for (meta, kind) in candidates {
			let old_enough = meta
				.created
				.checked_add(options.grace)
				.is_some_and(|ripe| ripe <= now);
			if old_enough {
				doomed.push((meta, kind));
			} else {
				young.push(meta.name);
			}
		}
		// A young candidate may reach old ones, such as chunks a new file
		// version reused under its file key. They stay with it, or the young
		// manifest would outlive its chunks.
		let mut spared = HashSet::new();
		while let Some(name) = young.pop() {
			if spared.insert(name) {
				young.extend(marks.edges.get(&name).into_iter().flatten().copied());
			}
		}
		doomed.retain(|(meta, _)| !spared.contains(&meta.name));
		report.skipped_young = report.candidates - doomed.len() as u64;
		if options.dry_run {
			lease.release().await;
			report.outcome = GcOutcome::DryRun;
			return Ok(report);
		}
		doomed.sort_by_key(|(_, kind)| kind.order());
		if let Some(path) = &options.journal {
			if let Err(e) = write_journal(path, &doomed).await {
				lease.release().await;
				return Err(e);
			}
		}

		// Each kind finishes before the next starts, so a failed delete
		// never leaves a parent standing over a deleted child.
		let mut moved = false;
		let levels = doomed.chunk_by(|(_, a), (_, b)| a.order() == b.order());
		for batch in levels.flat_map(|level| level.chunks(DELETE_BATCH)) {
			if !lease.intact() {
				lease.release().await;
				return Err(BackupError::LeaseLapsed);
			}
			match heads_unchanged(store.as_ref(), &marks).await {
				Ok(true) => {}
				Ok(false) => {
					moved = true;
					break;
				}
				Err(e) => {
					lease.release().await;
					return Err(e);
				}
			}
			let deletes = batch.iter().map(|(meta, _)| {
				let store = store.clone();
				let (name, size) = (meta.name, meta.size);
				async move {
					match store.delete_object(&name).await {
						Ok(()) | Err(StoreError::NotFound) => Ok(size),
						Err(e) => Err(e),
					}
				}
			});
			let mut results = futures::stream::iter(deletes.collect::<Vec<_>>())
				.buffer_unordered(DELETE_CONCURRENCY);
			let mut failed = None;
			while let Some(result) = results.next().await {
				match result {
					Ok(size) => {
						report.deleted += 1;
						report.bytes_freed += size;
					}
					Err(e) => failed = failed.or(Some(e)),
				}
			}
			if let Some(e) = failed {
				lease.release().await;
				return Err(e.into());
			}
		}
		lease.release().await;
		if !moved {
			if let Some(path) = &options.journal {
				match tokio::fs::remove_file(path).await {
					Ok(()) => {}
					Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
					Err(e) => return Err(e.into()),
				}
			}
		}
		if moved {
			restarts += 1;
			if restarts > MAX_RESTARTS {
				return Err(BackupError::GcRefused(
					"the drive kept changing while it was collected".into(),
				));
			}
			warn!("a head moved during collection; marking again");
			continue;
		}
		info!(
			deleted = report.deleted,
			bytes = report.bytes_freed,
			unclassified = report.unclassified,
			"garbage collection finished"
		);
		return Ok(report);
	}
}

async fn read_journal(path: &Path) -> Result<HashMap<ObjectName, Kind>> {
	let text = match tokio::fs::read_to_string(path).await {
		Ok(text) => text,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
		Err(e) => return Err(e.into()),
	};
	let mut out = HashMap::new();
	for line in text.lines() {
		let parsed = line
			.split_once(' ')
			.and_then(|(code, name)| Some((ObjectName::parse(name).ok()?, Kind::parse(code)?)));
		match parsed {
			Some((name, kind)) => {
				out.insert(name, kind);
			}
			None => warn!("skipping an unreadable garbage collection journal line"),
		}
	}
	Ok(out)
}

async fn write_journal(path: &Path, doomed: &[(ObjectMeta, Kind)]) -> Result<()> {
	let mut text = String::with_capacity(doomed.len() * 68);
	for (meta, kind) in doomed {
		text.push_str(&kind.code());
		text.push(' ');
		text.push_str(&meta.name.to_string());
		text.push('\n');
	}
	let path = path.to_path_buf();
	tokio::task::spawn_blocking(move || -> std::io::Result<()> {
		use std::io::Write;
		if let Some(dir) = path.parent() {
			std::fs::create_dir_all(dir)?;
		}
		let tmp = path.with_extension("part");
		let mut file = std::fs::File::create(&tmp)?;
		file.write_all(text.as_bytes())?;
		file.sync_all()?;
		std::fs::rename(&tmp, &path)
	})
	.await
	.map_err(|e| BackupError::Io(std::io::Error::other(e)))??;
	Ok(())
}

async fn heads_unchanged(store: &dyn BackupStore, marks: &Marks) -> Result<bool> {
	let root = store.read_head(Head::Root).await?.map(|h| h.tag);
	let list = store.read_head(Head::DeviceList).await?.map(|h| h.tag);
	Ok(root.as_ref() == Some(&marks.head_tag) && list == marks.list_tag)
}

async fn mark(
	drive: &Drive,
	keyring: &Keyring,
	options: &GcOptions,
	clock: &dyn Clock,
) -> Result<Marks> {
	let head = drive
		.read_head(keyring, options.hint, options.checkpoint.as_ref())
		.await?
		.ok_or(BackupError::NoDrive)?;
	if head.record.version < options.seen {
		return Err(BackupError::GcRefused(format!(
			"the head is at version {} but this device saw {}",
			head.record.version.0, options.seen.0
		)));
	}
	let keep_last = options.retain.keep_last.max(1);
	let cutoff = clock.now().checked_sub(Duration::from_secs(
		u64::from(options.retain.keep_days) * 86_400,
	));
	let walker = Walker {
		store: drive.store.as_ref(),
		keyring,
		drive: drive.drive,
	};

	let mut kept: HashMap<ObjectName, Kind> = HashMap::new();
	let mut history: HashMap<ObjectName, Kind> = HashMap::new();
	let mut edges: HashMap<ObjectName, Vec<ObjectName>> = HashMap::new();
	let mut roots: HashSet<ObjectName> = HashSet::new();
	let mut retained: Vec<(ObjectName, RootRecord)> = Vec::new();
	let mut name = head.name;
	let mut record = head.record.clone();
	let mut retaining = true;
	let mut index: u32 = 0;
	loop {
		retaining = retaining && (index < keep_last || created_after(&record, cutoff));
		roots.insert(name);
		if retaining {
			walker.walk(&record, true, &mut kept, None, None).await?;
			retained.push((name, record.clone()));
		} else if !walker
			.walk(&record, false, &mut history, Some(&kept), Some(&mut edges))
			.await?
		{
			// An earlier run already collected this root's tree, and every
			// older one went before it.
			break;
		}
		// A repair root's prior is the invalid head it superseded, which stays
		// reachable, with its tree, until retention passes it.
		let Some((prior, version)) = prior_position(&record) else {
			break;
		};
		let bytes = match drive.store.get_object(&prior, None).await {
			Ok(bytes) => bytes,
			Err(StoreError::NotFound) => break,
			Err(e) => return Err(e.into()),
		};
		match open_root_at(
			keyring,
			drive.drive,
			drive.incarnation,
			&prior,
			&bytes,
			version,
		) {
			Ok(parent) => {
				name = prior;
				record = parent;
			}
			Err(e) if retaining => {
				return Err(BackupError::GcRefused(format!(
					"a retained root's parent does not open: {e}"
				)))
			}
			Err(e) => {
				warn!(error = %e, version = version.0, "stopping at a root past retention that does not open");
				break;
			}
		}
		index += 1;
	}

	let oldest_retained = retained.last().map_or(0, |(_, r)| r.version.0);
	let retained_roots = retained.len() as u32;
	// A repair over a swapped removal basis builds on the pinned root, which
	// is on none of its prior links, so it is marked here as the repair's
	// parent. A pinned parent that is itself such a repair keeps its own
	// pinned parent too, so history stays whole behind successive repairs.
	let mut pending: Vec<RootRecord> = retained
		.iter()
		.filter(|(_, r)| r.supersedes.is_some())
		.map(|(_, r)| r.clone())
		.collect();
	let mut parents = Vec::new();
	while let Some(repair) = pending.pop() {
		let Some(version) = repair.parent_version else {
			continue;
		};
		let pinned = match drive.pinned_root(version).await? {
			Pin::Absent => continue,
			Pin::Root(name) => name,
			Pin::Conflict => {
				return Err(BackupError::GcRefused(format!(
					"device removals pin different roots at version {}",
					version.0
				)))
			}
		};
		if parents.iter().any(|(n, _)| *n == pinned) {
			continue;
		}
		let bytes = drive.store.get_object(&pinned, None).await?;
		let parent = open_root_at(
			keyring,
			drive.drive,
			drive.incarnation,
			&pinned,
			&bytes,
			version,
		)
		.map_err(|e| {
			BackupError::GcRefused(format!("a retained repair's parent does not open: {e}"))
		})?;
		walker.walk(&parent, true, &mut kept, None, None).await?;
		roots.insert(pinned);
		if parent.supersedes.is_some() {
			pending.push(parent.clone());
		}
		parents.push((pinned, parent));
	}
	retained.extend(parents);
	let (lists, list_tag) = drive.device_list_objects(retained).await?;
	let mut keep: HashSet<ObjectName> = kept.into_keys().collect();
	keep.extend(roots);
	keep.extend(lists);
	history.retain(|name, _| !keep.contains(name));
	Ok(Marks {
		head_tag: head.tag,
		list_tag,
		head_version: head.record.version.0,
		oldest_retained,
		retained_roots,
		kept: keep,
		candidates: history,
		edges,
	})
}

fn created_after(record: &RootRecord, cutoff: Option<SystemTime>) -> bool {
	let Some(cutoff) = cutoff else {
		return true;
	};
	match chrono::DateTime::parse_from_rfc3339(record.created_at.as_str()) {
		Ok(at) => SystemTime::from(at) >= cutoff,
		// An unreadable time keeps the root, which costs space and nothing
		// else.
		Err(_) => true,
	}
}

struct Walker<'a> {
	store: &'a dyn BackupStore,
	keyring: &'a Keyring,
	drive: DriveId,
}

enum Step {
	Directory(ObjectName, Kind),
	Manifest(ObjectName),
}

fn below(kind: Kind) -> Kind {
	match kind {
		Kind::Directory(depth) => Kind::Directory(depth + 1),
		_ => Kind::Directory(1),
	}
}

impl Walker<'_> {
	/// Marks everything `root` reaches into `into`, skipping what `skip`
	/// already holds. With `strict`, an object that is gone or does not
	/// open fails the run; without it, the object's subtree is left
	/// unmarked, which keeps it. Answers false when the root's own directory
	/// node is gone.
	async fn walk(
		&self,
		root: &RootRecord,
		strict: bool,
		into: &mut HashMap<ObjectName, Kind>,
		skip: Option<&HashMap<ObjectName, Kind>>,
		mut edges: Option<&mut HashMap<ObjectName, Vec<ObjectName>>>,
	) -> Result<bool> {
		let known = |name: &ObjectName, into: &HashMap<ObjectName, Kind>| {
			into.contains_key(name) || skip.is_some_and(|s| s.contains_key(name))
		};
		if known(&root.root, into) {
			return Ok(true);
		}
		let mut stack = vec![Step::Directory(root.root, Kind::RootDirectory)];
		let mut first = true;
		while let Some(step) = stack.pop() {
			let result = match step {
				Step::Directory(name, kind) => {
					if known(&name, into) {
						continue;
					}
					match self.directory(&name).await {
						Ok(node) => {
							into.insert(name, kind);
							let mut children = Vec::new();
							for page in node.pages.iter().flatten() {
								children.push(*page);
								stack.push(Step::Directory(*page, below(kind)));
							}
							for entry in node.entries.iter().flatten() {
								match entry {
									DirEntry::File { file_manifest, .. } => {
										children.push(*file_manifest);
										stack.push(Step::Manifest(*file_manifest))
									}
									DirEntry::Tombstone {
										last_file_manifest, ..
									} => {
										children.push(*last_file_manifest);
										stack.push(Step::Manifest(*last_file_manifest))
									}
									DirEntry::Directory { directory, .. } => {
										children.push(*directory);
										stack.push(Step::Directory(*directory, below(kind)))
									}
									DirEntry::Symlink { .. } => {}
								}
							}
							if let Some(edges) = edges.as_deref_mut() {
								edges.insert(name, children);
							}
							Ok(())
						}
						Err(e) => {
							if first
								&& !strict && matches!(e, BackupError::Store(StoreError::NotFound))
							{
								return Ok(false);
							}
							Err(e)
						}
					}
				}
				Step::Manifest(name) => {
					if known(&name, into) {
						continue;
					}
					match self.manifest(&name).await {
						Ok((chunks, segments, related)) => {
							into.insert(name, Kind::Manifest);
							if let Some(edges) = edges.as_deref_mut() {
								edges.insert(
									name,
									chunks
										.iter()
										.chain(&segments)
										.chain(&related)
										.copied()
										.collect(),
								);
							}
							for segment in segments {
								if !known(&segment, into) {
									into.insert(segment, Kind::Segment);
								}
							}
							for chunk in chunks {
								if !known(&chunk, into) {
									into.insert(chunk, Kind::Chunk);
								}
							}
							for manifest in related {
								stack.push(Step::Manifest(manifest));
							}
							Ok(())
						}
						Err(e) => Err(e),
					}
				}
			};
			first = false;
			if let Err(e) = result {
				if strict {
					return Err(BackupError::GcRefused(format!(
						"a retained root reaches an object that is missing or does not open: {e}"
					)));
				}
				warn!(error = %e, "leaving part of a root past retention unmarked");
			}
		}
		Ok(true)
	}

	async fn directory(&self, name: &ObjectName) -> Result<DirectoryNode> {
		let bytes = self.store.get_object(name, None).await?;
		let json = open_index(
			self.keyring,
			name,
			&bytes,
			IndexAad::Directory { drive: self.drive },
			DEFAULT_DECOMPRESSION_CAP,
		)?;
		let node: DirectoryNode = parse(&json)?;
		node.validate()?;
		Ok(node)
	}

	/// The chunks, segments and related manifests a file manifest reaches.
	async fn manifest(
		&self,
		name: &ObjectName,
	) -> Result<(Vec<ObjectName>, Vec<ObjectName>, Vec<ObjectName>)> {
		let bytes = self.store.get_object(name, None).await?;
		let (file_key, json) = open_file_manifest(
			self.keyring,
			&self.drive,
			name,
			&bytes,
			DEFAULT_DECOMPRESSION_CAP,
		)?;
		let body: FileManifest = parse(&json)?;
		body.validate()?;
		let mut chunks: Vec<ObjectName> = body.chunks.iter().flatten().map(|c| c.name).collect();
		let mut segments = Vec::new();
		let fsub = derive_file(&file_key);
		for segment in body.segments.iter().flatten() {
			let raw = self.store.get_object(&segment.name, None).await?;
			let json = open_chunk_list(&fsub, &segment.name, &raw, DEFAULT_DECOMPRESSION_CAP)?;
			let list: ChunkListSegment = parse(&json)?;
			chunks.extend(list.chunks.iter().map(|c| c.name));
			segments.push(segment.name);
		}
		let related = body.related.iter().map(|r| r.file_manifest).collect();
		Ok((chunks, segments, related))
	}
}
