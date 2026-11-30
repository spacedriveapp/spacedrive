//! The worktree snapshot record and the identifiers it uses.
//!
//! A record is JSON rather than a positional encoding, so adding a field never
//! silently shifts the meaning of the ones after it. Readers ignore fields
//! they do not know. A golden file pins the serialized shape, and any change
//! to it has to bump [`RECORD_FORMAT`].

use std::fmt;

use base64::Engine;
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

/// Version of the record's JSON shape.
pub const RECORD_FORMAT: u32 = 1;

/// BLAKE3 of an object's plaintext bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct ObjectId(pub [u8; 32]);

impl ObjectId {
	pub fn of(bytes: &[u8]) -> Self {
		Self(*blake3::hash(bytes).as_bytes())
	}

	pub fn to_hex(&self) -> String {
		hex::encode(self.0)
	}

	pub fn from_hex(text: &str) -> Option<Self> {
		let mut out = [0u8; 32];
		hex::decode_to_slice(text, &mut out).ok()?;
		Some(Self(out))
	}
}

impl From<blake3::Hash> for ObjectId {
	fn from(hash: blake3::Hash) -> Self {
		Self(*hash.as_bytes())
	}
}

impl fmt::Debug for ObjectId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "ObjectId({})", self.to_hex())
	}
}

impl fmt::Display for ObjectId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.to_hex())
	}
}

impl Serialize for ObjectId {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		serializer.serialize_str(&self.to_hex())
	}
}

impl<'de> Deserialize<'de> for ObjectId {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		let text = String::deserialize(deserializer)?;
		Self::from_hex(&text).ok_or_else(|| de::Error::custom("an object id is 64 hex digits"))
	}
}

/// An object and its plaintext size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectRef {
	pub id: ObjectId,
	pub size: u64,
}

/// A git object name in hex, SHA-1 or SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Oid(pub String);

impl Oid {
	/// Accepts a 40 or 64 digit lowercase hex name, as git prints them.
	pub fn parse(text: &str) -> Option<Self> {
		let text = text.trim();
		let valid = matches!(text.len(), 40 | 64)
			&& text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
		valid.then(|| Self(text.to_string()))
	}

	pub fn as_str(&self) -> &str {
		&self.0
	}

	/// The all-zero name git uses for "no object".
	pub fn is_null(&self) -> bool {
		self.0.bytes().all(|b| b == b'0')
	}
}

impl fmt::Display for Oid {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.0)
	}
}

/// A path relative to the worktree root, exactly as git reports it.
///
/// Git paths are bytes. Valid UTF-8 serializes as a plain string so records
/// stay readable; anything else as `{"b64": "..."}` so every name round trips.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct RepoPath(pub Vec<u8>);

impl RepoPath {
	pub fn as_bytes(&self) -> &[u8] {
		&self.0
	}

	/// The path for display and glob matching, with invalid bytes replaced.
	pub fn lossy(&self) -> String {
		String::from_utf8_lossy(&self.0).into_owned()
	}

	/// The first component, or `None` for a file at the root.
	pub fn top_dir(&self) -> Option<&[u8]> {
		let slash = self.0.iter().position(|&b| b == b'/')?;
		Some(&self.0[..slash])
	}

	#[cfg(unix)]
	pub fn to_path(&self) -> std::path::PathBuf {
		use std::os::unix::ffi::OsStrExt;
		std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&self.0))
	}

	#[cfg(not(unix))]
	pub fn to_path(&self) -> std::path::PathBuf {
		std::path::PathBuf::from(self.lossy())
	}
}

impl From<&str> for RepoPath {
	fn from(text: &str) -> Self {
		Self(text.as_bytes().to_vec())
	}
}

impl fmt::Debug for RepoPath {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{:?}", self.lossy())
	}
}

#[derive(Serialize, Deserialize)]
struct EncodedBytes {
	b64: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RepoPathForm {
	Text(String),
	Encoded(EncodedBytes),
}

impl Serialize for RepoPath {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		match std::str::from_utf8(&self.0) {
			Ok(text) => serializer.serialize_str(text),
			Err(_) => EncodedBytes {
				b64: base64::engine::general_purpose::STANDARD.encode(&self.0),
			}
			.serialize(serializer),
		}
	}
}

impl<'de> Deserialize<'de> for RepoPath {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		match RepoPathForm::deserialize(deserializer)? {
			RepoPathForm::Text(text) => Ok(Self(text.into_bytes())),
			RepoPathForm::Encoded(encoded) => base64::engine::general_purpose::STANDARD
				.decode(encoded.b64)
				.map(Self)
				.map_err(de::Error::custom),
		}
	}
}

/// One sealed, point-in-time capture of a worktree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorktreeSnapshot {
	pub format: u32,
	/// The binding entry this worktree belongs to. Not a space or drive id.
	pub entry_id: Uuid,
	/// Monotonic per entry, assigned by the caller.
	pub seq: u64,
	/// Authority epoch the writer held, assigned by the caller.
	pub epoch: u64,
	/// The record this one follows, for the history chain.
	pub parent: Option<ObjectId>,
	/// RFC 3339.
	pub taken_at: String,
	pub trigger: Trigger,
	/// Opaque attribution from the harness. Stored and shown, never parsed.
	pub actor: Option<String>,
	/// BLAKE3 of this record with the per-capture fields blanked, so two
	/// captures of the same state have the same digest.
	pub digest: ObjectId,
	/// False when something left out means a restore would not reproduce
	/// the worktree.
	pub complete: bool,
	pub repo: RepoInfo,
	pub head: HeadState,
	pub base: Option<BaseRef>,
	pub operation: Option<InProgress>,
	pub index: Vec<IndexChange>,
	pub changes: Vec<FileChange>,
	pub unpushed: Option<Bundle>,
	/// Newest first, as `git stash list` prints them.
	pub stashes: Vec<Stash>,
	pub stash_pack: Option<ObjectRef>,
	pub submodules: Vec<Submodule>,
	pub worktrees: Vec<LinkedWorktree>,
	/// What `git status` reported at capture, for a restore to compare against.
	pub status: RecordedStatus,
	pub skipped: Vec<Skipped>,
	pub warnings: Vec<Warning>,
}

impl WorktreeSnapshot {
	/// The digest of the record's content, ignoring when, why and by whom it
	/// was taken and where it sits in the chain.
	pub fn content_digest(&self) -> ObjectId {
		let mut blank = self.clone();
		blank.seq = 0;
		blank.epoch = 0;
		blank.parent = None;
		blank.taken_at = String::new();
		blank.trigger = Trigger::Manual;
		blank.actor = None;
		blank.digest = ObjectId::default();
		let bytes = serde_json::to_vec(&blank).expect("a record always serializes");
		ObjectId::of(&bytes)
	}

	/// Every object the record names, without the record itself.
	pub fn references(&self) -> Vec<ObjectId> {
		let mut ids = Vec::new();
		for change in &self.changes {
			if let Some(content) = change.entry.as_ref().and_then(|e| e.content) {
				ids.push(content.id);
			}
		}
		for index in &self.index {
			if let Some(blob) = index.blob {
				ids.push(blob.id);
			}
		}
		if let Some(bundle) = &self.unpushed {
			ids.push(bundle.object.id);
		}
		if let Some(pack) = &self.stash_pack {
			ids.push(pack.id);
		}
		ids.sort();
		ids.dedup();
		ids
	}

	pub fn to_json(&self) -> Vec<u8> {
		serde_json::to_vec(self).expect("a record always serializes")
	}

	pub fn from_json(bytes: &[u8]) -> Result<Self, serde_json::Error> {
		serde_json::from_slice(bytes)
	}
}

/// What started a capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
	Debounce,
	MaxInterval,
	Commit,
	BranchChange,
	Sleep,
	Handoff,
	Flush,
	Startup,
	Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectFormat {
	Sha1,
	Sha256,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remote {
	pub name: String,
	/// The fetch URL with any user name or password removed.
	pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoInfo {
	pub object_format: ObjectFormat,
	pub remotes: Vec<Remote>,
	/// `.git` is a file pointing at a git directory shared with other worktrees.
	pub is_linked: bool,
	/// Relative to the worktree root when inside it, else absolute.
	pub git_dir: String,
	pub common_dir: String,
	pub shallow: bool,
	pub sparse: bool,
	/// Some tracked path uses `filter=lfs`.
	pub lfs: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HeadState {
	Branch {
		name: String,
		/// `None` on a branch with no commits yet.
		oid: Option<Oid>,
		upstream: Option<String>,
		ahead: u32,
		behind: u32,
	},
	Detached {
		oid: Oid,
	},
}

impl HeadState {
	pub fn oid(&self) -> Option<&Oid> {
		match self {
			Self::Branch { oid, .. } => oid.as_ref(),
			Self::Detached { oid } => Some(oid),
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseSource {
	/// The branch's configured upstream.
	Upstream,
	/// `refs/remotes/<remote>/HEAD`.
	RemoteDefault,
	/// The closest remote-tracking ref that is an ancestor of `HEAD`.
	NearestRemoteRef,
}

/// The commit a restore starts from, which some remote already has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseRef {
	pub oid: Oid,
	pub source: BaseSource,
	/// For example `refs/remotes/origin/main`.
	pub remote_ref: String,
	/// Commits reachable from `HEAD` that no remote-tracking ref reaches.
	pub commits_ahead: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleRef {
	pub name: String,
	pub oid: Oid,
}

/// A git bundle of the commits no remote has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bundle {
	pub object: ObjectRef,
	pub refs: Vec<BundleRef>,
	/// Commits the receiving repository must already have.
	pub prerequisites: Vec<Oid>,
	pub commits: u32,
	/// No remote-tracking ref existed, so the bundle holds all of history.
	pub full_history: bool,
	/// Hash of the ref names, tips and exclusions the bundle was built from.
	/// Equal keys mean the bundle would hold the same commits, so it is reused.
	pub key: ObjectId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeOrigin {
	Modified,
	Deleted,
	TypeChanged,
	Untracked,
	Carried,
	Conflicted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
	pub path: RepoPath,
	pub origin: ChangeOrigin,
	/// `None` when the path is gone from the working tree.
	pub entry: Option<FileEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EntryKind {
	Regular { exec: bool },
	Symlink { target: RepoPath },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
	pub kind: EntryKind,
	pub size: u64,
	/// BLAKE3 of the bytes stored, or of the link target for a symlink.
	pub hash: ObjectId,
	/// `None` for a symlink, whose target is inline.
	pub content: Option<ObjectRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexChangeKind {
	Set,
	Remove,
}

/// A staged difference from `HEAD`, or one stage of an unmerged path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexChange {
	pub path: RepoPath,
	pub kind: IndexChangeKind,
	pub mode: u32,
	pub oid: Oid,
	pub stage: u8,
	/// The staged bytes, when the working file does not already hold them.
	pub blob: Option<ObjectRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
	RebaseMerge,
	RebaseApply,
	Merge,
	CherryPick,
	Revert,
	Bisect,
	Am,
}

/// A git operation stopped part way, with the state files that let a
/// restored worktree continue or abort it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InProgress {
	pub kind: OperationKind,
	pub files: Vec<GitDirFile>,
}

/// A small file from the per-worktree git directory, inline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDirFile {
	/// Relative to the git directory, `/`-separated.
	pub path: String,
	pub mode: u32,
	pub data_b64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stash {
	/// Position in `git stash list`, 0 for the newest.
	pub index: u32,
	pub oid: Oid,
	pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmoduleDirty {
	pub new_commits: bool,
	pub modified: bool,
	pub untracked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submodule {
	pub path: RepoPath,
	/// The commit the superproject records for it.
	pub oid: Oid,
	pub initialized: bool,
	pub dirty: Option<SubmoduleDirty>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedWorktree {
	pub path: String,
	pub head: Option<Oid>,
	pub branch: Option<String>,
	pub detached: bool,
	pub locked: bool,
	pub prunable: bool,
	pub is_self: bool,
}

/// The working tree state as `git status --porcelain=v2 --branch` would print
/// it after a faithful restore.
///
/// `branch` holds the `# branch.*` header lines. `entries` holds the raw
/// records for tracked changes, unmerged paths and the untracked files the
/// snapshot carries, in git's order. Untracked files the snapshot left out
/// are not listed, since a restore cannot reproduce them. The flags are
/// [`super::status::RECORDED_STATUS_ARGS`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RecordedStatus {
	pub branch: Vec<String>,
	pub entries: Vec<RepoPath>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
	pub path: RepoPath,
	pub reason: SkipReason,
	pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
	FileTooLarge,
	DirTooManyFiles,
	UntrackedBudget,
	SecretName,
	Scratch,
	Unreadable,
	SpecialFile,
	Vanished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Warning {
	GitLfsMissing,
	LfsUnsupported,
	ShallowRepo,
	SubmoduleDirty,
	FileChangedDuringCapture,
	UntrackedScanTruncated,
	IndexLockPresent,
	SparseCheckout,
	NoRemote,
	OperationStateTruncated,
}

#[cfg(test)]
mod tests {
	use super::*;

	fn oid(c: char) -> Oid {
		Oid(std::iter::repeat(c).take(40).collect())
	}

	fn obj(byte: u8, size: u64) -> ObjectRef {
		ObjectRef {
			id: ObjectId([byte; 32]),
			size,
		}
	}

	/// A record with every field and every variant shape in use.
	fn golden() -> WorktreeSnapshot {
		let mut record = WorktreeSnapshot {
			format: RECORD_FORMAT,
			entry_id: Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0001),
			seq: 7,
			epoch: 2,
			parent: Some(ObjectId([9; 32])),
			taken_at: "2026-11-30T00:00:00Z".into(),
			trigger: Trigger::Debounce,
			actor: Some("agent-1".into()),
			digest: ObjectId::default(),
			complete: false,
			repo: RepoInfo {
				object_format: ObjectFormat::Sha1,
				remotes: vec![Remote {
					name: "origin".into(),
					url: "https://example.com/x.git".into(),
				}],
				is_linked: true,
				git_dir: "/repo/.git/worktrees/wt".into(),
				common_dir: "/repo/.git".into(),
				shallow: false,
				sparse: false,
				lfs: false,
			},
			head: HeadState::Branch {
				name: "refs/heads/topic".into(),
				oid: Some(oid('a')),
				upstream: Some("origin/topic".into()),
				ahead: 1,
				behind: 0,
			},
			base: Some(BaseRef {
				oid: oid('b'),
				source: BaseSource::Upstream,
				remote_ref: "refs/remotes/origin/topic".into(),
				commits_ahead: 1,
			}),
			operation: Some(InProgress {
				kind: OperationKind::RebaseMerge,
				files: vec![GitDirFile {
					path: "rebase-merge/onto".into(),
					mode: 0o100644,
					data_b64: "YmJiYgo=".into(),
				}],
			}),
			index: vec![IndexChange {
				path: "src/lib.rs".into(),
				kind: IndexChangeKind::Set,
				mode: 0o100644,
				oid: oid('c'),
				stage: 0,
				blob: Some(obj(3, 12)),
			}],
			changes: vec![
				FileChange {
					path: "src/lib.rs".into(),
					origin: ChangeOrigin::Modified,
					entry: Some(FileEntry {
						kind: EntryKind::Regular { exec: false },
						size: 20,
						hash: ObjectId([4; 32]),
						content: Some(obj(4, 20)),
					}),
				},
				FileChange {
					path: "link".into(),
					origin: ChangeOrigin::Untracked,
					entry: Some(FileEntry {
						kind: EntryKind::Symlink {
							target: "src/lib.rs".into(),
						},
						size: 10,
						hash: ObjectId([5; 32]),
						content: None,
					}),
				},
				FileChange {
					path: RepoPath(vec![b'b', 0xff]),
					origin: ChangeOrigin::Deleted,
					entry: None,
				},
			],
			unpushed: Some(Bundle {
				object: obj(6, 900),
				refs: vec![BundleRef {
					name: "refs/heads/topic".into(),
					oid: oid('a'),
				}],
				prerequisites: vec![oid('b')],
				commits: 1,
				full_history: false,
				key: ObjectId([7; 32]),
			}),
			stashes: vec![Stash {
				index: 0,
				oid: oid('d'),
				message: "WIP on topic: aaaaaaa x".into(),
			}],
			stash_pack: Some(obj(8, 400)),
			submodules: vec![Submodule {
				path: "vendor/lib".into(),
				oid: oid('e'),
				initialized: true,
				dirty: Some(SubmoduleDirty {
					new_commits: false,
					modified: true,
					untracked: false,
				}),
			}],
			worktrees: vec![LinkedWorktree {
				path: "/repo".into(),
				head: Some(oid('f')),
				branch: Some("refs/heads/main".into()),
				detached: false,
				locked: false,
				prunable: false,
				is_self: false,
			}],
			status: RecordedStatus {
				branch: vec!["# branch.head topic".into()],
				entries: vec![RepoPath(b"? link".to_vec())],
			},
			skipped: vec![Skipped {
				path: ".env".into(),
				reason: SkipReason::SecretName,
				detail: None,
			}],
			warnings: vec![Warning::SubmoduleDirty],
		};
		record.digest = record.content_digest();
		record
	}

	#[test]
	fn golden_record_shape_is_pinned() {
		let record = golden();
		let json = serde_json::to_string_pretty(&record).unwrap();
		// A checkout may convert line endings, which is not a shape change.
		let pinned = include_str!("testdata/golden_record_v1.json").replace("\r\n", "\n");
		assert_eq!(
			json.trim_end(),
			pinned.trim_end(),
			"the record's JSON shape changed; bump RECORD_FORMAT and re-pin the golden file"
		);
		assert_eq!(
			WorktreeSnapshot::from_json(pinned.as_bytes()).unwrap(),
			record
		);
	}

	#[test]
	fn unknown_fields_are_ignored() {
		let mut value: serde_json::Value = serde_json::to_value(golden()).unwrap();
		value["added_later"] = serde_json::json!({"x": 1});
		let back: WorktreeSnapshot = serde_json::from_value(value).unwrap();
		assert_eq!(back, golden());
	}

	#[test]
	fn digest_ignores_per_capture_fields() {
		let a = golden();
		let mut b = a.clone();
		b.seq = 99;
		b.epoch = 5;
		b.parent = None;
		b.taken_at = "later".into();
		b.trigger = Trigger::Flush;
		b.actor = None;
		assert_eq!(a.content_digest(), b.content_digest());
		b.complete = true;
		assert_ne!(a.content_digest(), b.content_digest());
	}

	#[test]
	fn repo_paths_round_trip_any_bytes() {
		for bytes in [
			b"plain".to_vec(),
			vec![0xff, b'\n', b'-'],
			b"a b\nc".to_vec(),
		] {
			let path = RepoPath(bytes);
			let json = serde_json::to_string(&path).unwrap();
			assert_eq!(serde_json::from_str::<RepoPath>(&json).unwrap(), path);
		}
		assert_eq!(
			serde_json::to_string(&RepoPath::from("a")).unwrap(),
			"\"a\""
		);
		assert_eq!(
			serde_json::to_string(&RepoPath(vec![0xff])).unwrap(),
			"{\"b64\":\"/w==\"}"
		);
	}
}
