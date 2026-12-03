//! # Upload
//!
//! [`Uploader::run`] backs one space up into its drive: find what changed
//! since the last committed root, upload only new objects, and commit one
//! signed root on top of the head.
//!
//! Every step can be cut short and run again. Objects are named by their
//! bytes and a file keeps its file key across an interrupted upload, so a
//! rerun computes the same names and the store's existence check skips what
//! already landed. Local state advances only after the head commit, so a
//! crash between the two costs a rerun of the same changes and nothing
//! else.
//!
//! A run never moves the space's authority. It copies the head's authority
//! epoch into the new root and refuses to write at all when the epoch this
//! device holds differs from the head's. Moving authority is a separate
//! claim, not something an ordinary backup does on the side.
//!
//! Nothing is committed with pending chunks. A file appears in a root only
//! once every chunk of it is in the store, so a very large file is invisible
//! to other devices until its upload completes.

pub mod detect;
pub mod pipeline;
pub mod rebase;
pub mod source;
pub mod state;
pub mod tree;

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use sd_backup_format::{
	entropy::OsEntropy,
	ids::{ObjectName, Version},
	model::{DirEntry, RootKind, RootRecord},
	SPEC_VERSION,
};
use tracing::{debug, info, warn};

use crate::{
	commit::{commit_root_leased, verify_before_commit, VERIFY_AFTER},
	drive::{now, Drive, VerifiedHead},
	error::{BackupError, Result},
	lease::{Lease, LeaseKind, LeaseTiming},
	store::{
		memory::{Clock, SystemClock},
		CommitContext, CommitOutcome, HeadTag,
	},
};

use detect::{detect, Why};
use pipeline::{
	file_entry, prior_from_manifest, upload_file, Counters, FileCtx, FileOutcome, Prior,
};
use rebase::{apply, version_of, Applied, Op};
use source::{SpaceSource, StatKind};
use state::{Cursor, FileRow, State};
use tree::{Nodes, Tree};

/// How many times a run rebases onto a moved head before it gives up.
pub const MAX_COMMIT_ATTEMPTS: u32 = 10;

/// How many times a run starts over after its lease lapsed.
const MAX_LEASE_RESTARTS: u32 = 3;

/// How many times a file that changed while it was read is retried in one
/// run.
const UNSTABLE_RETRIES: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunMode {
	/// Follow the change log from the last run, reconciling only when the
	/// log cannot be trusted.
	#[default]
	Incremental,
	/// Walk the whole space.
	Reconcile,
	/// Return only once every change seen at the call is in a committed
	/// root, or fail. Never reports success for work it left behind.
	FlushBarrier,
}

/// What a run did.
#[derive(Debug, Clone, Default)]
pub struct RunReport {
	/// The head after the run, which is the run's own root when it
	/// committed one.
	pub root_version: u32,
	pub root_name: Option<ObjectName>,
	pub head_tag: Option<HeadTag>,
	pub committed: bool,
	/// Why the run walked the whole space, if it did.
	pub reconcile: Option<Why>,
	pub counters: Counters,
	pub files_changed: u64,
	pub files_deleted: u64,
	/// Paths written as conflict copies.
	pub conflicts: Vec<String>,
	/// Paths left out because they kept changing while being read.
	pub skipped_unstable: Vec<String>,
	pub commit_attempts: u32,
	pub stale_epoch_changes: u64,
	/// Objects the run uploaded again because they were gone at commit.
	pub reuploaded: u64,
}

/// The ordinary child of `head`: the next version, the same authority epoch
/// and holder, citing the latest device list this device verified.
pub fn next_root(
	head: &VerifiedHead,
	drive: &Drive,
	epoch: sd_backup_format::ids::Epoch,
	root_dir: ObjectName,
	created_at: sd_backup_format::ids::Timestamp,
) -> RootRecord {
	RootRecord {
		format: SPEC_VERSION,
		kind: RootKind,
		drive_id: drive.drive,
		incarnation: drive.incarnation,
		version: Version(head.record.version.0 + 1),
		parent_version: Some(head.record.version),
		prior_root_hash: Some(head.name),
		created_at,
		author_device_id: drive.device.clone(),
		key_epoch: epoch,
		authority_epoch: head.record.authority_epoch,
		authority_holder: head.record.authority_holder.clone(),
		device_list_version: head.list_version,
		device_list_hash: head.list_name,
		min_client_version: head.record.min_client_version.clone(),
		root: root_dir,
		supersedes: None,
		signature: None,
	}
}

/// Backs one space up into one drive.
pub struct Uploader {
	pub drive: Drive,
	pub source: Arc<dyn SpaceSource>,
	pub state: State,
	/// Where the run reads the time for its upload ages. Tests move it to
	/// cross the garbage collection grace window without waiting.
	pub clock: Arc<dyn Clock>,
	/// How the run's lease against garbage collection lives.
	pub lease_timing: LeaseTiming,
}

struct Plan {
	ops: Vec<Op>,
	rows: Vec<FileRow>,
	gone: Vec<String>,
	unstable: Vec<String>,
	/// Files to upload again if their objects are collected before commit.
	files: Vec<(source::FileStat, Option<Prior>)>,
}

impl Plan {
	fn replace(&mut self, path: &str, new_entry: DirEntry, new_row: FileRow) {
		for op in &mut self.ops {
			if let Op::Put { path: p, entry, .. } = op {
				if p == path {
					*entry = new_entry.clone();
				}
			}
		}
		for row in &mut self.rows {
			if row.path == path {
				*row = new_row.clone();
			}
		}
	}
}

impl Uploader {
	pub fn new(drive: Drive, source: Arc<dyn SpaceSource>, state: State) -> Self {
		Self {
			drive,
			source,
			state,
			clock: Arc::new(SystemClock),
			lease_timing: LeaseTiming::default(),
		}
	}

	fn now_ms(&self) -> i64 {
		self.clock
			.now()
			.duration_since(std::time::UNIX_EPOCH)
			.map_or(0, |d| d.as_millis() as i64)
	}

	/// The head as this device can verify it, or `None` before the drive
	/// has a root.
	pub async fn head(&self) -> Result<Option<VerifiedHead>> {
		let keyring = self.drive.keyring().await?;
		let cursor = self.state.cursor().await?;
		let checkpoint = self.state.list_checkpoint().await?;
		let head = self
			.drive
			.read_head(
				&keyring,
				Version(cursor.last_root_version),
				checkpoint.as_ref(),
			)
			.await?;
		if let Some(head) = &head {
			self.state.set_list_checkpoint(&head.checkpoint()).await?;
		}
		Ok(head)
	}

	/// Backs the space up once, holding a write lease from before the first
	/// look at the store until the commit.
	///
	/// The lease keeps garbage collection from deleting anything the run
	/// relies on, including old objects it found already stored and did not
	/// upload again. A run whose lease lapsed, for example across a sleep,
	/// cannot know what a collector deleted meanwhile, so it fences again
	/// and starts over.
	pub async fn run(&mut self, mode: RunMode) -> Result<RunReport> {
		let mut lease = Lease::take(
			self.drive.store.clone(),
			LeaseKind::Write,
			self.lease_timing,
			self.clock.clone(),
		)
		.await?;
		let mut restarts = 0;
		let result = loop {
			if let Some(lease) = &mut lease {
				if let Err(e) = lease.fence().await {
					break Err(e);
				}
				lease.keep_renewed();
			}
			match self.run_once(mode, lease.as_ref()).await {
				Err(BackupError::LeaseLapsed) if restarts < MAX_LEASE_RESTARTS => {
					restarts += 1;
					warn!(
						restarts,
						"lease lapsed before the commit; starting the run over"
					);
					if let Some(lease) = &lease {
						if let Err(e) = lease.renew().await {
							break Err(e);
						}
					}
				}
				other => break other,
			}
		};
		if let Some(lease) = lease {
			lease.release().await;
		}
		result
	}

	async fn run_once(&mut self, mode: RunMode, lease: Option<&Lease>) -> Result<RunReport> {
		let keyring = self.drive.keyring().await?;
		self.state.set_keyring(keyring.clone());
		let device_keys = self.drive.device_keys().await?;
		let (epoch, _) = keyring.current().ok_or(BackupError::NoKeyring)?;
		let cursor = self.state.cursor().await?;

		let mut head = self.head().await?.ok_or(BackupError::NoDrive)?;
		if head.record.version.0 < cursor.last_root_version {
			return Err(BackupError::BadHead(format!(
				"head is at version {} but this device saw {}",
				head.record.version.0, cursor.last_root_version
			)));
		}
		if head.record.version.0 == cursor.last_root_version
			&& cursor
				.last_root_name
				.as_ref()
				.is_some_and(|seen| *seen != head.name.to_string())
		{
			return Err(BackupError::BadHead(format!(
				"head root {} differs from the one this device saw at that version",
				head.record.version.0
			)));
		}
		let local_epoch = self.source.authority_epoch().await?;
		if local_epoch != head.record.authority_epoch {
			return Err(BackupError::AuthorityEpoch {
				local: local_epoch,
				drive: head.record.authority_epoch,
			});
		}

		let now_ms = self.now_ms();
		let detected = detect(
			self.source.as_ref(),
			&self.state,
			&cursor,
			mode == RunMode::Reconcile,
			now_ms,
		)
		.await?;
		let mut report = RunReport {
			reconcile: detected.reconcile,
			stale_epoch_changes: detected.stale_epoch_changes,
			..Default::default()
		};
		if detected.stale_epoch_changes > 0 {
			warn!(
				count = detected.stale_epoch_changes,
				"changes recorded under an older authority epoch"
			);
		}

		let store = self.drive.store.clone();
		let nodes = Nodes {
			store: store.as_ref(),
			keyring: &keyring,
			drive: self.drive.drive,
		};
		let ctx = FileCtx {
			store: store.as_ref(),
			keyring: &keyring,
			epoch,
			drive: self.drive.drive,
			device: &self.drive.device,
			source: &self.source,
			state: &self.state,
			now_ms,
		};

		let mut base = Tree::new(head.record.root);
		let mut touched = detected.touched.clone();
		if detected.reconcile.is_some() {
			// Files the drive has that the space no longer does, including
			// ones this device's state never knew about.
			for (path, _) in base.leaves(&nodes, "").await? {
				if !detected.walked.contains_key(&path) {
					touched.insert(path);
				}
			}
		}

		let mut plan = self
			.plan(&ctx, &nodes, &mut base, touched, &mut report.counters)
			.await?;
		report.skipped_unstable = plan.unstable.clone();
		if mode == RunMode::FlushBarrier && !plan.unstable.is_empty() {
			return Err(BackupError::Source(format!(
				"{} files kept changing while they were read",
				plan.unstable.len()
			)));
		}

		let mut next_cursor = Cursor {
			last_root_version: head.record.version.0,
			last_root_name: Some(head.name.to_string()),
			last_event_seq: detected.next_seq,
			authority_epoch_seen: head.record.authority_epoch,
			last_reconcile_ms: if detected.reconcile.is_some() && plan.unstable.is_empty() {
				now_ms
			} else {
				cursor.last_reconcile_ms
			},
		};

		if plan.ops.is_empty() {
			for row in &plan.rows {
				self.state.put_file(row).await?;
			}
			if plan.unstable.is_empty() {
				self.state.set_cursor(&next_cursor).await?;
			}
			report.root_version = head.record.version.0;
			report.root_name = Some(head.name);
			report.head_tag = Some(head.tag);
			return Ok(report);
		}

		let mut started = self.state.uploads().await?.1;
		loop {
			report.commit_attempts += 1;
			if report.commit_attempts > MAX_COMMIT_ATTEMPTS {
				return Err(BackupError::RetriesExhausted(MAX_COMMIT_ATTEMPTS));
			}
			let stamp = now();
			let mut tree = Tree::new(head.record.root);
			let Applied {
				conflicts,
				deleted,
				adopted,
			} = apply(&mut tree, &nodes, &plan.ops, &self.drive.device, &stamp).await?;
			let (root_dir, _) = tree.write(&nodes, epoch).await?;

			if started.is_some_and(|at| self.now_ms() - at >= VERIFY_AFTER.as_millis() as i64) {
				let (names, _) = self.state.uploads().await?;
				let missing = verify_before_commit(store.as_ref(), &names).await?;
				if !missing.is_empty() {
					warn!(
						count = missing.len(),
						"uploaded objects were collected before commit; uploading again"
					);
					report.reuploaded += missing.len() as u64;
					self.state.clear_uploads().await?;
					let files = plan.files.clone();
					for (stat, prior) in &files {
						let FileOutcome::Uploaded { entry, row } =
							upload_file(&ctx, stat, prior.as_ref(), &mut report.counters).await?
						else {
							return Err(BackupError::Source(
								"a file changed while its collected objects were uploaded again"
									.into(),
							));
						};
						plan.replace(&stat.path, entry, row);
					}
					started = self.state.uploads().await?.1;
					report.commit_attempts -= 1;
					continue;
				}
			}

			if lease.is_some_and(|lease| !lease.intact()) {
				return Err(BackupError::LeaseLapsed);
			}
			let record = next_root(&head, &self.drive, epoch, root_dir, stamp);
			let (outcome, record, sealed) = commit_root_leased(
				store.as_ref(),
				&keyring,
				&device_keys.signing,
				record,
				Some(head.tag.clone()),
				CommitContext {
					expected_epoch: head.record.authority_epoch,
					..CommitContext::default()
				},
				&mut OsEntropy,
				lease,
			)
			.await?;
			match outcome {
				CommitOutcome::Committed { tag } => {
					info!(
						version = record.version.0,
						attempts = report.commit_attempts,
						"backup root committed"
					);
					// The other writer's version of identical bytes is what the
					// drive holds, so it becomes this device's base.
					for (path, entry) in &adopted {
						let DirEntry::File { file_manifest, .. } = entry else {
							continue;
						};
						let theirs = prior_from_manifest(&ctx, file_manifest).await?;
						if let Some(row) = plan.rows.iter_mut().find(|r| &r.path == path) {
							row.file_version_id = theirs.file_version_id;
							row.file_key = theirs.file_key;
							row.manifest = theirs.manifest;
							row.epoch = theirs.epoch;
						}
					}
					for row in &plan.rows {
						self.state.put_file(row).await?;
					}
					for path in plan.gone.iter().chain(&deleted) {
						self.state.remove_file(path).await?;
					}
					self.state.clear_uploads().await?;
					next_cursor.last_root_version = record.version.0;
					next_cursor.last_root_name = Some(sealed.name.to_string());
					if plan.unstable.is_empty() {
						self.state.set_cursor(&next_cursor).await?;
					} else {
						// The log is replayed next run so the skipped files
						// are tried again.
						self.state
							.set_cursor(&Cursor {
								last_event_seq: cursor.last_event_seq,
								..next_cursor
							})
							.await?;
					}
					report.files_deleted = deleted.len() as u64;
					report.conflicts = conflicts;
					report.committed = true;
					report.root_version = record.version.0;
					report.root_name = Some(sealed.name);
					report.head_tag = Some(tag);
					return Ok(report);
				}
				CommitOutcome::Stale { .. } => {
					debug!("head moved; rebasing");
					tokio::time::sleep(Duration::from_millis(
						5 * u64::from(report.commit_attempts),
					))
					.await;
					let next = self
						.drive
						.read_head(&keyring, head.record.version, Some(&head.checkpoint()))
						.await?
						.ok_or(BackupError::NoDrive)?;
					self.state.set_list_checkpoint(&next.checkpoint()).await?;
					if next.record.version < head.record.version
						|| (next.record.version == head.record.version && next.name != head.name)
					{
						return Err(BackupError::BadHead("head moved backward".into()));
					}
					if next.record.authority_epoch != head.record.authority_epoch {
						return Err(BackupError::AuthorityEpoch {
							local: local_epoch,
							drive: next.record.authority_epoch,
						});
					}
					head = next;
				}
			}
		}
	}

	/// Reads every touched path and turns it into tree operations, uploading
	/// new file versions on the way.
	async fn plan(
		&self,
		ctx: &FileCtx<'_>,
		nodes: &Nodes<'_>,
		base: &mut Tree,
		touched: std::collections::BTreeSet<String>,
		counters: &mut Counters,
	) -> Result<Plan> {
		let mut plan = Plan {
			ops: Vec::new(),
			rows: Vec::new(),
			gone: Vec::new(),
			unstable: Vec::new(),
			files: Vec::new(),
		};
		let mut expanded = BTreeMap::new();
		for path in touched {
			if path.is_empty() || source::excluded(&path, &[]) {
				continue;
			}
			match self.source.stat(&path).await? {
				Some(stat) if stat.kind == StatKind::Dir => {
					// A directory that moved or appeared brings its whole
					// subtree, which the log does not list file by file.
					expanded.insert(path.clone(), stat);
					for child in self
						.source
						.walk()
						.await?
						.into_iter()
						.filter(|s| s.path.starts_with(&format!("{path}/")))
					{
						expanded.insert(child.path.clone(), child);
					}
				}
				Some(stat) => {
					expanded.insert(path.clone(), stat);
				}
				None => {
					// A delete is based on the version this device last backed
					// up, like an edit, so a version another writer committed
					// since survives the rebase. A directory delete covers only
					// the files this device knew under it, whatever the head
					// it planned against already holds.
					match base.get(nodes, &path).await? {
						Some(DirEntry::Directory { .. }) => {
							for (leaf, entry) in base.leaves(nodes, &path).await? {
								let base_version = match &entry {
									DirEntry::File { .. } => match self.state.file(&leaf).await? {
										Some(row) => Some(row.file_version_id),
										None => continue,
									},
									_ => None,
								};
								plan.ops.push(Op::Delete {
									path: leaf,
									base: base_version,
								});
							}
						}
						Some(entry) => {
							let base_version = match self.state.file(&path).await? {
								Some(row) => Some(row.file_version_id),
								None => version_of(Some(&entry)),
							};
							plan.ops.push(Op::Delete {
								path: path.clone(),
								base: base_version,
							});
						}
						None => {}
					}
					plan.gone.push(path.clone());
					for (known, ..) in self.state.files().await? {
						if known.starts_with(&format!("{path}/")) {
							plan.gone.push(known);
						}
					}
				}
			}
		}

		for (path, stat) in expanded {
			match &stat.kind {
				StatKind::Dir => {
					if !matches!(
						base.get(nodes, &path).await?,
						Some(DirEntry::Directory { .. })
					) {
						plan.ops.push(Op::Mkdir { path });
					}
				}
				StatKind::Symlink(target) => {
					let entry = DirEntry::Symlink {
						name: path.rsplit('/').next().unwrap_or(&path).to_owned(),
						target: target.clone(),
					};
					let current = base.get(nodes, &path).await?;
					if current.as_ref() != Some(&entry) {
						plan.ops.push(Op::Put {
							path,
							base: version_of(current.as_ref()),
							entry,
							content: None,
						});
					}
				}
				StatKind::File => {
					let current = base.get(nodes, &path).await?;
					// The version this device last backed up is the base, even
					// when another writer has moved the head since, so an edit
					// made on top of the older version becomes a conflict copy
					// instead of replacing theirs.
					let (base_version, prior) = match self.state.file(&path).await? {
						Some(row) => (Some(row.file_version_id), Some(Prior::from(&row))),
						None => (
							version_of(current.as_ref()),
							match &current {
								Some(DirEntry::File { file_manifest, .. }) => {
									Some(prior_from_manifest(ctx, file_manifest).await?)
								}
								_ => None,
							},
						),
					};
					let mut stat = stat.clone();
					let mut tries = 0;
					loop {
						match upload_file(ctx, &stat, prior.as_ref(), counters).await? {
							FileOutcome::Uploaded { entry, row } => {
								plan.ops.push(Op::Put {
									path: path.clone(),
									entry,
									base: base_version,
									content: Some(row.confirmed_hash),
								});
								plan.rows.push(row);
								plan.files.push((stat.clone(), prior.clone()));
								break;
							}
							FileOutcome::Unchanged { row } => {
								// Same bytes, but a mode or time change still
								// reaches the tree under the same file version.
								let entry = file_entry(&stat, row.manifest, row.file_version_id);
								let same_version =
									version_of(current.as_ref()) == Some(row.file_version_id);
								if same_version && current.as_ref() != Some(&entry) {
									plan.ops.push(Op::Put {
										path: path.clone(),
										entry,
										base: Some(row.file_version_id),
										content: Some(row.confirmed_hash),
									});
								}
								plan.rows.push(row);
								break;
							}
							FileOutcome::Vanished => break,
							FileOutcome::Unstable => {
								tries += 1;
								if tries >= UNSTABLE_RETRIES {
									plan.unstable.push(path.clone());
									break;
								}
								match self.source.stat(&path).await? {
									Some(next) if next.kind == StatKind::File => stat = next,
									_ => break,
								}
							}
						}
					}
				}
			}
		}
		Ok(plan)
	}
}
