//! Materializing one snapshot record into a new worktree.

use std::{
	collections::HashMap,
	ffi::OsString,
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use base64::Engine;
use tokio::io::AsyncReadExt;
use tracing::{debug, info};
use uuid::Uuid;

use super::{
	git::{os, Git, GitCredential},
	overlay,
	report::{GitFeature, MaterializeError, MaterializeReport, Mismatch, Timings},
};
use crate::ops::worktree_snapshot::{
	record::{
		EntryKind, HeadState, IndexChangeKind, ObjectFormat, ObjectId, Oid, RecordedStatus, Remote,
		RepoPath, WorktreeSnapshot, RECORD_FORMAT,
	},
	repo::strip_userinfo,
	status::{self, StatusRecord},
	store::{EntryKey, SnapshotStore},
};

/// Suffix of the directory a worktree is built in before it is renamed into
/// place.
pub const PARTIAL_SUFFIX: &str = ".sd-partial";

/// Where to build and how to reach the remote.
#[derive(Debug, Clone)]
pub struct MaterializeOptions {
	/// The worktree to create. It must not exist; its parent must.
	pub target: PathBuf,
	/// A directory in Spacedrive's own data folder for bundles and packs while
	/// they are imported.
	pub spool_dir: PathBuf,
	pub credential: Option<GitCredential>,
	/// Clone from this URL instead of the one the snapshot recorded, for a
	/// machine that reaches the remote another way. It must carry no user
	/// name or password; credentials come only from `credential`.
	pub remote_url: Option<String>,
	pub git_program: PathBuf,
	/// Limit for any one git command, including the clone.
	pub git_timeout: Duration,
}

impl MaterializeOptions {
	pub fn new(target: impl Into<PathBuf>, spool_dir: impl Into<PathBuf>) -> Self {
		Self {
			target: target.into(),
			spool_dir: spool_dir.into(),
			credential: None,
			remote_url: None,
			git_program: PathBuf::from("git"),
			git_timeout: Duration::from_secs(30 * 60),
		}
	}
}

/// Files an in-progress operation may leave in the git directory, the same
/// set capture reads.
const OPERATION_FILES: &[&str] = &[
	"MERGE_HEAD",
	"MERGE_MSG",
	"MERGE_MODE",
	"AUTO_MERGE",
	"ORIG_HEAD",
	"CHERRY_PICK_HEAD",
	"REVERT_HEAD",
	"SQUASH_MSG",
	"BISECT_LOG",
	"BISECT_START",
	"BISECT_TERMS",
	"BISECT_EXPECTED_REV",
	"BISECT_NAMES",
	"BISECT_ANCESTORS_OK",
	"BISECT_FIRST_PARENT",
	"BISECT_RUN",
];

const OPERATION_DIRS: &[&str] = &["rebase-merge", "rebase-apply", "sequencer"];

fn check_operation_file(path: &str) -> bool {
	let parts: Vec<&str> = path.split('/').collect();
	if parts
		.iter()
		.any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains('\\'))
	{
		return false;
	}
	match parts.as_slice() {
		[name] => OPERATION_FILES.contains(name),
		[dir, ..] => OPERATION_DIRS.contains(dir),
		[] => false,
	}
}

/// Refuses a record no restore can reproduce. Runs no git command and reads
/// nothing, so a refusal never costs a network call.
pub fn preflight(record: &WorktreeSnapshot) -> Result<(), MaterializeError> {
	if record.format != RECORD_FORMAT {
		return Err(MaterializeError::UnsupportedFormat(record.format));
	}
	if record.repo.lfs {
		return Err(MaterializeError::UnsupportedGitFeature(GitFeature::Lfs));
	}
	if record.repo.sparse {
		return Err(MaterializeError::UnsupportedGitFeature(
			GitFeature::SparseCheckout,
		));
	}
	if !record.submodules.is_empty() {
		return Err(MaterializeError::UnsupportedGitFeature(
			GitFeature::Submodule,
		));
	}
	if !record.complete {
		return Err(MaterializeError::Incomplete {
			skipped: record.skipped.len(),
			warnings: record.warnings.clone(),
		});
	}
	for change in &record.changes {
		overlay::check_path(&change.path)?;
	}
	for index in &record.index {
		overlay::check_path(&index.path)?;
		if index.mode == 0o160000 {
			return Err(MaterializeError::UnsupportedGitFeature(
				GitFeature::Submodule,
			));
		}
	}
	if let Some(op) = &record.operation {
		for file in &op.files {
			if !check_operation_file(&file.path) {
				return Err(MaterializeError::UnsafePath(RepoPath::from(
					file.path.as_str(),
				)));
			}
		}
	}
	if let Some(bundle) = &record.unpushed {
		for r in &bundle.refs {
			if r.name != "HEAD" && !valid_ref_name(&r.name) {
				return Err(MaterializeError::CorruptRecord(format!(
					"bundle ref {:?}",
					r.name
				)));
			}
		}
	}
	if let HeadState::Branch { name, .. } = &record.head {
		if !name.starts_with("refs/heads/") || !valid_ref_name(name) {
			return Err(MaterializeError::CorruptRecord(format!("branch {name:?}")));
		}
	}
	if record.base.is_some() && record.head.oid().is_none() {
		return Err(MaterializeError::CorruptRecord(
			"a base on an unborn branch".into(),
		));
	}
	Ok(())
}

/// A conservative subset of git's ref name rules; `git update-ref` applies
/// the rest.
fn valid_ref_name(name: &str) -> bool {
	name.starts_with("refs/")
		&& !name.contains("..")
		&& !name.contains("//")
		&& !name.ends_with('/')
		&& !name.ends_with(".lock")
		&& name
			.bytes()
			.all(|b| b > b' ' && b != 0x7f && !b"~^:?*[\\".contains(&b))
}

/// Materializes the record the entry's head points at.
pub async fn materialize_head(
	store: &dyn SnapshotStore,
	entry: EntryKey,
	opts: &MaterializeOptions,
) -> Result<MaterializeReport, MaterializeError> {
	let head = store
		.read_head(entry)
		.await?
		.ok_or(MaterializeError::NoHead)?;
	let record = read_record(store, entry, head.record).await?;
	if record.seq != head.seq || record.epoch != head.epoch {
		return Err(MaterializeError::CorruptRecord(
			"record does not match the head that names it".into(),
		));
	}
	run(store, entry, head.record, &record, opts).await
}

/// Materializes one committed record, such as an older one from history.
pub async fn materialize(
	store: &dyn SnapshotStore,
	entry: EntryKey,
	record_id: ObjectId,
	opts: &MaterializeOptions,
) -> Result<MaterializeReport, MaterializeError> {
	let record = read_record(store, entry, record_id).await?;
	run(store, entry, record_id, &record, opts).await
}

async fn read_record(
	store: &dyn SnapshotStore,
	entry: EntryKey,
	id: ObjectId,
) -> Result<WorktreeSnapshot, MaterializeError> {
	let mut reader = store.get(entry, id).await?;
	let mut bytes = Vec::new();
	reader.read_to_end(&mut bytes).await?;
	if ObjectId::of(&bytes) != id {
		return Err(MaterializeError::ObjectMismatch(id));
	}
	let record = WorktreeSnapshot::from_json(&bytes)
		.map_err(|e| MaterializeError::CorruptRecord(e.to_string()))?;
	if record.entry_id != entry.0 {
		return Err(MaterializeError::CorruptRecord(
			"record belongs to another entry".into(),
		));
	}
	Ok(record)
}

/// Removes a directory this run created when dropped unless disarmed, so an
/// error, a panic or a cancelled future all leave nothing behind. With
/// `whole` unset it removes the directory only while it is still empty.
struct RemoveOnDrop {
	path: PathBuf,
	armed: bool,
	whole: bool,
}

impl Drop for RemoveOnDrop {
	fn drop(&mut self) {
		if self.armed {
			let _ = if self.whole {
				std::fs::remove_dir_all(&self.path)
			} else {
				std::fs::remove_dir(&self.path)
			};
		}
	}
}

/// The remote whose tracking ref `remote_ref` is, by the longest name match.
fn remote_of<'a>(remotes: &'a [Remote], remote_ref: &str) -> Option<&'a Remote> {
	remotes
		.iter()
		.filter(|r| {
			remote_ref
				.strip_prefix("refs/remotes/")
				.and_then(|rest| rest.strip_prefix(r.name.as_str()))
				.is_some_and(|rest| rest.starts_with('/'))
		})
		.max_by_key(|r| r.name.len())
}

fn check_url(url: &str) -> Result<(), MaterializeError> {
	if url.starts_with('-') || url.is_empty() {
		return Err(MaterializeError::RemoteRefused("not a url".into()));
	}
	// An ssh user such as `ssh://git@host/x` names an account; a password,
	// or any user on http, is a credential.
	let has_secret = strip_userinfo(url) != url
		&& (url.starts_with("http") || {
			let rest = &url[url.find("://").map(|i| i + 3).unwrap_or(0)..];
			let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
			authority
				.rsplit_once('@')
				.is_some_and(|(user, _)| user.contains(':'))
		});
	if has_secret {
		return Err(MaterializeError::RemoteRefused(
			"the url carries credentials; pass them as the git credential".into(),
		));
	}
	Ok(())
}

fn ms(since: Instant) -> u64 {
	since.elapsed().as_millis() as u64
}

async fn run(
	store: &dyn SnapshotStore,
	entry: EntryKey,
	record_id: ObjectId,
	record: &WorktreeSnapshot,
	opts: &MaterializeOptions,
) -> Result<MaterializeReport, MaterializeError> {
	preflight(record)?;
	let started = Instant::now();

	let target = &std::path::absolute(&opts.target)?;
	let spool_dir = std::path::absolute(&opts.spool_dir)?;
	let name = target
		.file_name()
		.ok_or_else(|| MaterializeError::BadTarget("target has no name".into()))?;
	let parent = target
		.parent()
		.filter(|p| !p.as_os_str().is_empty())
		.ok_or_else(|| MaterializeError::BadTarget("target has no parent".into()))?;
	if !parent.is_dir() {
		return Err(MaterializeError::BadTarget(format!(
			"{} is not a directory",
			parent.display()
		)));
	}
	if std::fs::symlink_metadata(target).is_ok() {
		return Err(MaterializeError::TargetExists(target.clone()));
	}
	let mut partial_name = name.to_os_string();
	partial_name.push(format!(".{}{PARTIAL_SUFFIX}", Uuid::new_v4().simple()));
	let partial = parent.join(partial_name);

	let remote = match &record.base {
		Some(base) => Some(
			remote_of(&record.repo.remotes, &base.remote_ref).ok_or_else(|| {
				MaterializeError::CorruptRecord("the base names no recorded remote".into())
			})?,
		),
		None => None,
	};
	if let Some(remote) = remote {
		if remote.name.starts_with('-') {
			return Err(MaterializeError::CorruptRecord("remote name".into()));
		}
	}
	let url = match (&opts.remote_url, remote) {
		(Some(url), _) => Some(url.clone()),
		(None, Some(remote)) => Some(remote.url.clone()),
		(None, None) => None,
	};
	if let Some(url) = &url {
		check_url(url)?;
	}

	// Claiming the target as an empty directory first makes a second run for
	// the same target fail here instead of racing this one to the rename.
	match std::fs::create_dir(target) {
		Ok(()) => {}
		Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
			return Err(MaterializeError::TargetExists(target.clone()))
		}
		Err(e) => return Err(e.into()),
	}
	let mut claim_guard = RemoveOnDrop {
		path: target.clone(),
		armed: true,
		whole: false,
	};
	std::fs::create_dir_all(&spool_dir)?;
	let spool = spool_dir.join(format!("materialize-{}", Uuid::new_v4().simple()));
	std::fs::create_dir(&spool)?;
	let _spool_guard = RemoveOnDrop {
		path: spool.clone(),
		armed: true,
		whole: true,
	};
	let mut partial_guard = RemoveOnDrop {
		path: partial.clone(),
		armed: true,
		whole: true,
	};

	let mut build = Build {
		store,
		entry,
		record,
		opts,
		spool,
		partial: partial.clone(),
		git: Git::new(
			&opts.git_program,
			parent,
			opts.git_timeout,
			opts.credential.as_ref(),
		)?,
		timings: Timings::default(),
	};
	let mut report = build
		.build(remote.map(|r| r.name.as_str()), url.as_deref())
		.await?;
	report.record = record_id;
	report.target = target.clone();
	if !report.mismatches.is_empty() {
		info!(
			mismatches = report.mismatches.len(),
			"materialized worktree differs from its snapshot; discarding it"
		);
		return Err(MaterializeError::Verification(Box::new(report)));
	}
	// Renaming over the empty claimed directory replaces it on unix; Windows
	// refuses, so the claim is released just before.
	#[cfg(windows)]
	std::fs::remove_dir(target)?;
	std::fs::rename(&partial, target)?;
	partial_guard.armed = false;
	claim_guard.armed = false;
	report.timings.total_ms = ms(started);
	info!(
		target = %target.display(),
		files = report.files_applied,
		total_ms = report.timings.total_ms,
		"materialized worktree"
	);
	Ok(report)
}

struct Build<'a> {
	store: &'a dyn SnapshotStore,
	entry: EntryKey,
	record: &'a WorktreeSnapshot,
	opts: &'a MaterializeOptions,
	spool: PathBuf,
	partial: PathBuf,
	git: Git,
	timings: Timings,
}

impl Build<'_> {
	async fn build(
		&mut self,
		remote: Option<&str>,
		url: Option<&str>,
	) -> Result<MaterializeReport, MaterializeError> {
		let record = self.record;

		let phase = Instant::now();
		let default_branch = match (&record.base, remote, url) {
			(Some(_), Some(remote), Some(url)) => {
				let mut args = os(&[
					"clone",
					"-q",
					"--filter=blob:none",
					"--no-checkout",
					"--origin",
					remote,
					"--",
					url,
				]);
				args.push(self.partial.clone().into_os_string());
				self.git.run(&args).await?;
				self.git = self.git.at(&self.partial);
				let head = self
					.git
					.run_allow(&os(&["symbolic-ref", "-q", "HEAD"]), &[1])
					.await?;
				Some(String::from_utf8_lossy(&head.stdout).trim().to_string())
			}
			_ => {
				std::fs::create_dir(&self.partial)?;
				self.git = self.git.at(&self.partial);
				let mut args = os(&["init", "-q"]);
				if record.repo.object_format == ObjectFormat::Sha256 {
					args.push("--object-format=sha256".into());
				}
				self.git.run(&args).await?;
				None
			}
		};
		for r in &record.repo.remotes {
			if Some(r.name.as_str()) == remote {
				continue;
			}
			check_url(&r.url)?;
			self.git
				.run_str(&["remote", "add", "--", &r.name, &r.url])
				.await?;
		}
		self.git.neutralize_filters().await?;
		if let Some(base) = &record.base {
			self.ensure_commit(remote, &base.oid, "base").await?;
		}
		self.timings.clone_ms = ms(phase);

		let phase = Instant::now();
		if let Some(bundle) = &record.unpushed {
			for prerequisite in &bundle.prerequisites {
				self.ensure_commit(remote, prerequisite, "bundle prerequisite")
					.await?;
			}
			let file = self.spool.join("unpushed.bundle");
			overlay::fetch_object(self.store, self.entry, bundle.object, &file).await?;
			let mut verify = os(&["bundle", "verify", "-q"]);
			verify.push(file.clone().into_os_string());
			self.git.run(&verify).await?;
			let mut unbundle = os(&["bundle", "unbundle"]);
			unbundle.push(file.clone().into_os_string());
			self.git.run(&unbundle).await?;
			for r in &bundle.refs {
				if r.name != "HEAD" {
					self.git
						.run_str(&["update-ref", &r.name, r.oid.as_str()])
						.await?;
				}
			}
		}
		if let Some(oid) = record.head.oid() {
			self.ensure_commit(remote, oid, "head").await?;
		}
		self.timings.history_ms = ms(phase);

		let phase = Instant::now();
		match &record.head {
			HeadState::Branch {
				name,
				oid,
				upstream,
				..
			} => {
				if let Some(oid) = oid {
					self.git
						.run_str(&["read-tree", "--reset", "-u", oid.as_str()])
						.await?;
					self.git
						.run_str(&["update-ref", name, oid.as_str()])
						.await?;
				}
				self.git.run_str(&["symbolic-ref", "HEAD", name]).await?;
				// The clone may have set tracking for a branch of the same
				// name; only what the snapshot recorded is kept.
				self.clear_upstream(name).await?;
				if let Some(upstream) = upstream {
					self.set_upstream(name, upstream).await?;
				}
			}
			HeadState::Detached { oid } => {
				self.git
					.run_str(&["read-tree", "--reset", "-u", oid.as_str()])
					.await?;
				self.git
					.run_str(&["update-ref", "--no-deref", "HEAD", oid.as_str()])
					.await?;
			}
		}
		if let Some(default) = default_branch.filter(|d| d.starts_with("refs/heads/")) {
			let ours = matches!(&record.head, HeadState::Branch { name, .. } if *name == default);
			let bundled = record
				.unpushed
				.as_ref()
				.is_some_and(|b| b.refs.iter().any(|r| r.name == default));
			if !ours && !bundled {
				self.git.run_str(&["update-ref", "-d", &default]).await?;
				self.clear_upstream(&default).await?;
			}
		}
		self.timings.checkout_ms = ms(phase);

		let phase = Instant::now();
		let applied =
			overlay::apply(self.store, self.entry, &self.partial, &record.changes).await?;
		self.timings.overlay_ms = ms(phase);

		let phase = Instant::now();
		let index_entries = self.restore_index().await?;
		self.git
			.run_allow(&os(&["update-index", "-q", "--refresh"]), &[1])
			.await?;
		let stashes = self.restore_stashes().await?;
		self.restore_operation()?;
		self.timings.index_ms = ms(phase);

		let phase = Instant::now();
		let mut notes = Vec::new();
		let mut mismatches = self.verify(&mut notes).await?;
		let root = self.partial.clone();
		let changes = record.changes.clone();
		let files = tokio::task::spawn_blocking(move || overlay::verify(&root, &changes))
			.await
			.map_err(|e| MaterializeError::Io(e.to_string()))?;
		for (path, reason) in files {
			mismatches.push(Mismatch::File { path, reason });
		}
		self.timings.verify_ms = ms(phase);

		Ok(MaterializeReport {
			target: PathBuf::new(),
			record: ObjectId::default(),
			head: record.head.oid().map(|o| o.0.clone()),
			branch: match &record.head {
				HeadState::Branch { name, .. } => Some(name.clone()),
				HeadState::Detached { .. } => None,
			},
			files_applied: applied.files,
			deletions: applied.deletions,
			index_entries,
			stashes,
			operation: record.operation.as_ref().map(|o| o.kind),
			notes,
			mismatches,
			timings: self.timings,
		})
	}

	async fn has_commit(&self, oid: &Oid) -> Result<bool, MaterializeError> {
		let out = self
			.git
			.offline()
			.run_allow(
				&os(&["cat-file", "-e", &format!("{}^{{commit}}", oid.as_str())]),
				&[1, 128],
			)
			.await?;
		Ok(out.code == Some(0))
	}

	/// Makes sure a commit is local, fetching it by id when the clone did not
	/// bring it, as when its branch was force-pushed away.
	async fn ensure_commit(
		&self,
		remote: Option<&str>,
		oid: &Oid,
		what: &str,
	) -> Result<(), MaterializeError> {
		if self.has_commit(oid).await? {
			return Ok(());
		}
		if let Some(remote) = remote {
			debug!(%oid, what, "fetching a commit the clone did not bring");
			let fetched = self
				.git
				.run_allow(
					&os(&[
						"fetch",
						"-q",
						"--no-tags",
						"--no-write-fetch-head",
						remote,
						oid.as_str(),
					]),
					&[1, 128],
				)
				.await?;
			if fetched.code == Some(0) && self.has_commit(oid).await? {
				return Ok(());
			}
		}
		Err(MaterializeError::BaseMissing(format!(
			"{what} commit {oid} is not on the remote"
		)))
	}

	async fn clear_upstream(&self, branch: &str) -> Result<(), MaterializeError> {
		let short = branch.strip_prefix("refs/heads/").unwrap_or(branch);
		for key in ["remote", "merge"] {
			self.git
				.run_allow(
					&os(&["config", "--unset-all", &format!("branch.{short}.{key}")]),
					&[5],
				)
				.await?;
		}
		Ok(())
	}

	async fn set_upstream(&self, branch: &str, upstream: &str) -> Result<(), MaterializeError> {
		let short = branch.strip_prefix("refs/heads/").unwrap_or(branch);
		let (remote, merge) = match self
			.record
			.repo
			.remotes
			.iter()
			.filter_map(|r| {
				upstream
					.strip_prefix(r.name.as_str())
					.and_then(|rest| rest.strip_prefix('/'))
					.map(|rest| (r.name.as_str(), rest))
			})
			.max_by_key(|(name, _)| name.len())
		{
			Some((remote, rest)) => (remote.to_string(), format!("refs/heads/{rest}")),
			None => (".".to_string(), format!("refs/heads/{upstream}")),
		};
		self.git
			.run_str(&["config", &format!("branch.{short}.remote"), &remote])
			.await?;
		self.git
			.run_str(&["config", &format!("branch.{short}.merge"), &merge])
			.await?;
		Ok(())
	}

	/// Writes a staged object into the repository and checks its git name.
	async fn hash_object(
		&self,
		path: &RepoPath,
		expected: &Oid,
		source: &Path,
	) -> Result<(), MaterializeError> {
		let mut args = os(&["hash-object", "-w", "--no-filters", "--"]);
		args.push(source.as_os_str().to_os_string());
		let out = self.git.run(&args).await?;
		let actual = String::from_utf8_lossy(&out).trim().to_string();
		if actual != expected.as_str() {
			return Err(MaterializeError::GitObjectMismatch {
				path: path.clone(),
				expected: expected.0.clone(),
				actual,
			});
		}
		Ok(())
	}

	async fn has_object(&self, oid: &Oid, lazy: bool) -> Result<bool, MaterializeError> {
		let git = if lazy {
			self.git.clone()
		} else {
			self.git.offline()
		};
		let out = git
			.run_allow(&os(&["cat-file", "-e", oid.as_str()]), &[1, 128])
			.await?;
		Ok(out.code == Some(0))
	}

	/// Rebuilds the staged state on top of `HEAD`'s tree: staged edits,
	/// staged removals and every stage of an unmerged path.
	async fn restore_index(&self) -> Result<u32, MaterializeError> {
		let record = self.record;
		if record.index.is_empty() {
			return Ok(0);
		}
		let working: HashMap<&RepoPath, &EntryKind> = record
			.changes
			.iter()
			.filter_map(|c| c.entry.as_ref().map(|e| (&c.path, &e.kind)))
			.collect();
		let null = "0".repeat(record.index[0].oid.as_str().len());
		let mut input: Vec<u8> = Vec::new();
		let mut cleared: Vec<&RepoPath> = Vec::new();
		for change in &record.index {
			if change.stage > 0 && !cleared.contains(&&change.path) {
				input.extend_from_slice(format!("0 {null}\t").as_bytes());
				input.extend_from_slice(change.path.as_bytes());
				input.push(0);
				cleared.push(&change.path);
			}
			match change.kind {
				IndexChangeKind::Remove => {
					input.extend_from_slice(format!("0 {null}\t").as_bytes());
				}
				IndexChangeKind::Set => {
					self.stage_object(change.path.clone(), &change.oid, change.blob, &working)
						.await?;
					input.extend_from_slice(
						format!("{:o} {} {}\t", change.mode, change.oid, change.stage).as_bytes(),
					);
				}
			}
			input.extend_from_slice(change.path.as_bytes());
			input.push(0);
		}
		self.git
			.run_input(
				&os(&["update-index", "-z", "--index-info"]),
				&[],
				Some(input),
			)
			.await?;
		Ok(record.index.len() as u32)
	}

	async fn stage_object(
		&self,
		path: RepoPath,
		oid: &Oid,
		blob: Option<crate::ops::worktree_snapshot::record::ObjectRef>,
		working: &HashMap<&RepoPath, &EntryKind>,
	) -> Result<(), MaterializeError> {
		if let Some(blob) = blob {
			let file = self.spool.join(format!("blob-{}", Uuid::new_v4().simple()));
			overlay::fetch_object(self.store, self.entry, blob, &file).await?;
			let result = self.hash_object(&path, oid, &file).await;
			let _ = std::fs::remove_file(&file);
			return result;
		}
		if self.has_object(oid, false).await? {
			return Ok(());
		}
		// Capture leaves out a staged blob that equals the working file, so
		// the overlay already holds it.
		match working.get(&path) {
			Some(EntryKind::Regular { .. }) => {
				return self
					.hash_object(&path, oid, &self.partial.join(path.to_path()))
					.await;
			}
			Some(EntryKind::Symlink { target }) => {
				let file = self.spool.join(format!("link-{}", Uuid::new_v4().simple()));
				std::fs::write(&file, target.as_bytes())?;
				let result = self.hash_object(&path, oid, &file).await;
				let _ = std::fs::remove_file(&file);
				return result;
			}
			None => {}
		}
		if self.has_object(oid, true).await? {
			return Ok(());
		}
		Err(MaterializeError::CorruptRecord(format!(
			"no source for the staged object of {path:?}"
		)))
	}

	async fn restore_stashes(&self) -> Result<u32, MaterializeError> {
		let record = self.record;
		if record.stashes.is_empty() {
			return Ok(0);
		}
		if let Some(pack) = record.stash_pack {
			let file = self.spool.join("stashes.pack");
			overlay::fetch_object(self.store, self.entry, pack, &file).await?;
			self.git
				.run_file_input(&os(&["index-pack", "--stdin", "--fix-thin"]), &file)
				.await?;
			let _ = std::fs::remove_file(&file);
		}
		for stash in record.stashes.iter().rev() {
			self.git
				.run_str(&["stash", "store", "-m", &stash.message, stash.oid.as_str()])
				.await?;
		}
		Ok(record.stashes.len() as u32)
	}

	fn restore_operation(&self) -> Result<(), MaterializeError> {
		let Some(op) = &self.record.operation else {
			return Ok(());
		};
		let git_dir = self.partial.join(".git");
		for file in &op.files {
			let data = base64::engine::general_purpose::STANDARD
				.decode(&file.data_b64)
				.map_err(|e| MaterializeError::CorruptRecord(format!("{}: {e}", file.path)))?;
			let path = git_dir.join(file.path.replace('/', std::path::MAIN_SEPARATOR_STR));
			if let Some(dir) = path.parent() {
				std::fs::create_dir_all(dir)?;
			}
			std::fs::write(&path, data)?;
			#[cfg(unix)]
			{
				use std::os::unix::fs::PermissionsExt;
				std::fs::set_permissions(
					&path,
					std::fs::Permissions::from_mode(file.mode & 0o777),
				)?;
			}
		}
		Ok(())
	}

	/// Compares the result with what the record says: `HEAD`, the branch,
	/// the stash list and the `git status` capture recorded.
	async fn verify(&self, notes: &mut Vec<String>) -> Result<Vec<Mismatch>, MaterializeError> {
		let record = self.record;
		let mut out = Vec::new();

		let head = self
			.git
			.run_allow(&os(&["rev-parse", "-q", "--verify", "HEAD"]), &[1])
			.await?;
		let head = (head.code == Some(0))
			.then(|| String::from_utf8_lossy(&head.stdout).trim().to_string());
		let expected = record.head.oid().map(|o| o.0.clone());
		if head != expected {
			out.push(Mismatch::Head {
				expected,
				actual: head,
			});
		}

		let branch = self
			.git
			.run_allow(&os(&["symbolic-ref", "-q", "HEAD"]), &[1])
			.await?;
		let branch = (branch.code == Some(0))
			.then(|| String::from_utf8_lossy(&branch.stdout).trim().to_string());
		let expected = match &record.head {
			HeadState::Branch { name, .. } => Some(name.clone()),
			HeadState::Detached { .. } => None,
		};
		if branch != expected {
			out.push(Mismatch::Branch {
				expected,
				actual: branch,
			});
		}

		let actual = self.status().await?;
		let lines = |s: &RecordedStatus| -> (Vec<String>, Vec<String>) {
			let mut moved = Vec::new();
			let mut rest = Vec::new();
			for h in &s.branch {
				if h.starts_with("# branch.ab ") {
					moved.push(h.clone());
				} else {
					rest.push(h.clone());
				}
			}
			rest.extend(s.entries.iter().map(|e| e.lossy()));
			(moved, rest)
		};
		let (expected_ab, expected_lines) = lines(&record.status);
		let (actual_ab, actual_lines) = lines(&actual);
		// Ahead and behind count against the remote as it is now, which may
		// have moved since capture without the worktree differing.
		if expected_ab != actual_ab {
			notes.push(format!(
				"upstream moved since capture: recorded {expected_ab:?}, now {actual_ab:?}"
			));
		}
		let missing: Vec<String> = expected_lines
			.iter()
			.filter(|l| !actual_lines.contains(l))
			.cloned()
			.collect();
		let unexpected: Vec<String> = actual_lines
			.iter()
			.filter(|l| !expected_lines.contains(l))
			.cloned()
			.collect();
		if !missing.is_empty() || !unexpected.is_empty() {
			out.push(Mismatch::Status {
				missing,
				unexpected,
			});
		}

		let expected: Vec<String> = record
			.stashes
			.iter()
			.map(|s| format!("{} {}", s.oid, s.message))
			.collect();
		let actual = self.stash_list().await?;
		if expected != actual {
			out.push(Mismatch::Stashes { expected, actual });
		}
		Ok(out)
	}

	/// `git status` in the form capture records it: headers and tracked
	/// records from git, then every untracked file as a `?` record.
	async fn status(&self) -> Result<RecordedStatus, MaterializeError> {
		let raw = self
			.git
			.run_str(&[
				"status",
				"--porcelain=v2",
				"-z",
				"--branch",
				"--untracked-files=no",
				"--no-renames",
				"--ignore-submodules=dirty",
			])
			.await?;
		let records = status::parse_status(&raw).map_err(MaterializeError::Io)?;
		let mut branch = Vec::new();
		let mut entries = Vec::new();
		for record in records {
			match record {
				StatusRecord::Header(h) => branch.push(h),
				StatusRecord::Changed(c) => entries.push(RepoPath(c.raw)),
				StatusRecord::Unmerged(u) => entries.push(RepoPath(u.raw)),
				_ => {}
			}
		}
		let untracked = self
			.git
			.run_str(&["ls-files", "-o", "--exclude-standard", "-z"])
			.await?;
		let mut extra: Vec<RepoPath> = untracked
			.split(|&b| b == 0)
			.filter(|p| !p.is_empty())
			.map(|p| {
				let mut raw = b"? ".to_vec();
				raw.extend_from_slice(p);
				RepoPath(raw)
			})
			.collect();
		extra.sort();
		entries.extend(extra);
		Ok(RecordedStatus { branch, entries })
	}

	async fn stash_list(&self) -> Result<Vec<String>, MaterializeError> {
		let exists = self
			.git
			.run_allow(&os(&["rev-parse", "-q", "--verify", "refs/stash"]), &[1])
			.await?;
		if exists.code != Some(0) {
			return Ok(Vec::new());
		}
		let out = self
			.git
			.run(&[
				OsString::from("reflog"),
				"show".into(),
				"-z".into(),
				"--format=%H %gs".into(),
				"refs/stash".into(),
				"--".into(),
			])
			.await?;
		Ok(out
			.split(|&b| b == 0)
			.filter(|r| !r.is_empty())
			.map(|r| String::from_utf8_lossy(r).trim_matches('\n').to_string())
			.collect())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn remote_by_longest_name() {
		let remotes = vec![
			Remote {
				name: "up".into(),
				url: "a".into(),
			},
			Remote {
				name: "up/stream".into(),
				url: "b".into(),
			},
		];
		assert_eq!(
			remote_of(&remotes, "refs/remotes/up/stream/main").map(|r| r.url.as_str()),
			Some("b")
		);
		assert_eq!(
			remote_of(&remotes, "refs/remotes/up/main").map(|r| r.url.as_str()),
			Some("a")
		);
		assert!(remote_of(&remotes, "refs/remotes/other/main").is_none());
	}

	#[test]
	fn urls_with_credentials_are_refused() {
		assert!(check_url("https://user:secret@example.com/x.git").is_err());
		assert!(check_url("--upload-pack=evil").is_err());
		assert!(check_url("https://example.com/x.git").is_ok());
		assert!(check_url("git@github.com:org/x.git").is_ok());
		assert!(check_url("ssh://git@github.com/org/x.git").is_ok());
		assert!(check_url("ssh://git:pw@github.com/org/x.git").is_err());
		assert!(check_url("https://token@github.com/org/x.git").is_err());
	}

	#[test]
	fn operation_files_stay_in_their_set() {
		assert!(check_operation_file("MERGE_HEAD"));
		assert!(check_operation_file("rebase-merge/onto"));
		assert!(!check_operation_file("config"));
		assert!(!check_operation_file("hooks/pre-commit"));
		assert!(!check_operation_file("rebase-merge/../config"));
		assert!(!check_operation_file("/etc/passwd"));
	}

	#[test]
	fn ref_names() {
		assert!(valid_ref_name("refs/heads/topic"));
		assert!(valid_ref_name("refs/bisect/bad"));
		assert!(!valid_ref_name("HEAD"));
		assert!(!valid_ref_name("refs/heads/../x"));
		assert!(!valid_ref_name("refs/heads/a b"));
		assert!(!valid_ref_name("-x"));
	}
}
