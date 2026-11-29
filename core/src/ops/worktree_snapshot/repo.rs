//! Repository layout and the git directory state capture reads directly.
//!
//! The indexer's repository check looks for a `.git` directory, which misses
//! linked worktrees and submodules where `.git` is a file. Capture asks git
//! instead, and reads per-worktree state from the git directory git names.

use std::{
	ffi::OsString,
	path::{Path, PathBuf},
};

use base64::Engine;

use super::{
	capture::CaptureError,
	git::GitRunner,
	record::{GitDirFile, InProgress, ObjectFormat, Oid, OperationKind, Remote},
};

/// Where a worktree's git state lives.
#[derive(Debug, Clone)]
pub struct Layout {
	pub top: PathBuf,
	/// The per-worktree git directory.
	pub git_dir: PathBuf,
	/// The directory holding shared refs, objects and stashes.
	pub common_dir: PathBuf,
	pub is_linked: bool,
	pub shallow: bool,
	pub object_format: ObjectFormat,
}

impl Layout {
	/// A git directory path as recorded: relative to the worktree when inside
	/// it, else absolute.
	pub fn display(&self, dir: &Path) -> String {
		match dir.strip_prefix(&self.top) {
			Ok(rel) => rel.to_string_lossy().into_owned(),
			Err(_) => dir.to_string_lossy().into_owned(),
		}
	}

	/// The empty tree's name in this repository's hash.
	pub fn empty_tree(&self) -> &'static str {
		match self.object_format {
			ObjectFormat::Sha1 => "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
			ObjectFormat::Sha256 => {
				"6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321"
			}
		}
	}
}

/// Resolves the repository at `root`, which must be a worktree's top level.
pub async fn resolve(git: &GitRunner, root: &Path) -> Result<Layout, CaptureError> {
	let out = git
		.run_allow(
			&[
				"rev-parse",
				"--is-inside-work-tree",
				"--show-toplevel",
				"--absolute-git-dir",
				"--git-common-dir",
				"--is-shallow-repository",
				"--show-object-format",
			]
			.map(OsString::from),
			&[128],
		)
		.await?;
	if out.code != Some(0) {
		return Err(CaptureError::NotAGitWorktree);
	}
	let text = String::from_utf8_lossy(&out.stdout);
	let lines: Vec<&str> = text.lines().collect();
	if lines.first() != Some(&"true") || lines.len() < 6 {
		return Err(CaptureError::NotAGitWorktree);
	}
	let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
	let top = canonical(Path::new(lines[1]));
	if top != canonical(root) {
		return Err(CaptureError::RootNotToplevel);
	}
	let git_dir = canonical(Path::new(lines[2]));
	let common = Path::new(lines[3]);
	let common_dir = canonical(&if common.is_absolute() {
		common.to_path_buf()
	} else {
		root.join(common)
	});
	Ok(Layout {
		is_linked: git_dir != common_dir,
		shallow: lines[4] == "true",
		object_format: if lines[5] == "sha256" {
			ObjectFormat::Sha256
		} else {
			ObjectFormat::Sha1
		},
		top,
		git_dir,
		common_dir,
	})
}

/// Removes user name and password from a URL. An scp-style address such as
/// `git@host:path` keeps its user, which names an account rather than a
/// credential.
pub fn strip_userinfo(url: &str) -> String {
	let Some(scheme_end) = url.find("://") else {
		return url.to_string();
	};
	let authority_start = scheme_end + 3;
	let rest = &url[authority_start..];
	let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
	match rest[..authority_end].rfind('@') {
		Some(at) => format!("{}{}", &url[..authority_start], &rest[at + 1..]),
		None => url.to_string(),
	}
}

/// Every remote with a URL, credentials removed, sorted by name.
pub async fn remotes(git: &GitRunner) -> Result<Vec<Remote>, CaptureError> {
	let out = git
		.run_allow(
			&["config", "-z", "--get-regexp", r"^remote\..*\.url$"].map(OsString::from),
			&[1],
		)
		.await?;
	let mut remotes = Vec::new();
	for record in out.stdout.split(|&b| b == 0).filter(|r| !r.is_empty()) {
		let text = String::from_utf8_lossy(record);
		let Some((key, url)) = text.split_once('\n') else {
			continue;
		};
		let Some(name) = key
			.strip_prefix("remote.")
			.and_then(|k| k.strip_suffix(".url"))
		else {
			continue;
		};
		if remotes.iter().any(|r: &Remote| r.name == name) {
			continue;
		}
		remotes.push(Remote {
			name: name.to_string(),
			url: strip_userinfo(url),
		});
	}
	remotes.sort_by(|a, b| a.name.cmp(&b.name));
	Ok(remotes)
}

pub async fn config_bool(git: &GitRunner, key: &str) -> Result<bool, CaptureError> {
	let out = git
		.run_allow(
			&["config", "--bool", "--get", key].map(OsString::from),
			&[1],
		)
		.await?;
	Ok(String::from_utf8_lossy(&out.stdout).trim() == "true")
}

/// Whether `git-lfs` is on PATH.
pub fn lfs_binary_present() -> bool {
	let name = if cfg!(windows) {
		"git-lfs.exe"
	} else {
		"git-lfs"
	};
	std::env::var_os("PATH")
		.map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
		.unwrap_or(false)
}

/// Whether any `*.lock` file sits at the top of either git directory.
pub fn lock_present(layout: &Layout) -> bool {
	[&layout.git_dir, &layout.common_dir].iter().any(|dir| {
		std::fs::read_dir(dir)
			.map(|entries| {
				entries
					.filter_map(Result::ok)
					.any(|e| e.file_name().to_string_lossy().ends_with(".lock"))
			})
			.unwrap_or(false)
	})
}

/// Top-level state files an operation leaves in the per-worktree git dir.
const STATE_FILES: &[&str] = &[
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

const STATE_DIRS: &[&str] = &["rebase-merge", "rebase-apply", "sequencer"];

/// The most inline operation state one record carries.
pub const MAX_STATE_BYTES: u64 = 1024 * 1024;

pub struct OperationState {
	pub operation: Option<InProgress>,
	/// Commits the operation needs to continue or abort, for the bundle.
	pub commits: Vec<String>,
	/// A branch the operation will return to, such as a rebase's `head-name`.
	pub refs: Vec<String>,
	pub truncated: bool,
}

fn kind_of(git_dir: &Path) -> Option<OperationKind> {
	let has = |name: &str| git_dir.join(name).exists();
	if has("rebase-merge") {
		Some(OperationKind::RebaseMerge)
	} else if has("rebase-apply/applying") {
		Some(OperationKind::Am)
	} else if has("rebase-apply") {
		Some(OperationKind::RebaseApply)
	} else if has("MERGE_HEAD") {
		Some(OperationKind::Merge)
	} else if has("CHERRY_PICK_HEAD") {
		Some(OperationKind::CherryPick)
	} else if has("REVERT_HEAD") {
		Some(OperationKind::Revert)
	} else if has("BISECT_LOG") {
		Some(OperationKind::Bisect)
	} else if has("sequencer") {
		Some(OperationKind::CherryPick)
	} else {
		None
	}
}

fn collect(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) {
	let Ok(entries) = std::fs::read_dir(dir) else {
		return;
	};
	let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
	entries.sort_by_key(|e| e.file_name());
	for entry in entries {
		let name = format!("{rel}/{}", entry.file_name().to_string_lossy());
		match entry.file_type() {
			Ok(t) if t.is_dir() => collect(&entry.path(), &name, out),
			Ok(t) if t.is_file() => out.push((name, entry.path())),
			_ => {}
		}
	}
}

#[cfg(unix)]
fn file_mode(meta: &std::fs::Metadata) -> u32 {
	use std::os::unix::fs::PermissionsExt;
	meta.permissions().mode()
}

#[cfg(not(unix))]
fn file_mode(_meta: &std::fs::Metadata) -> u32 {
	0o100644
}

/// Reads an in-progress operation's state files inline.
pub fn operation_state(git_dir: &Path) -> OperationState {
	let mut state = OperationState {
		operation: None,
		commits: Vec::new(),
		refs: Vec::new(),
		truncated: false,
	};
	let Some(kind) = kind_of(git_dir) else {
		return state;
	};
	let mut files = Vec::new();
	for name in STATE_FILES {
		let path = git_dir.join(name);
		if path.is_file() {
			files.push((name.to_string(), path));
		}
	}
	for dir in STATE_DIRS {
		collect(&git_dir.join(dir), dir, &mut files);
	}
	let mut total = 0u64;
	let mut inline = Vec::new();
	for (name, path) in files {
		let Ok(meta) = std::fs::metadata(&path) else {
			continue;
		};
		if total + meta.len() > MAX_STATE_BYTES {
			state.truncated = true;
			continue;
		}
		let Ok(data) = std::fs::read(&path) else {
			continue;
		};
		total += data.len() as u64;
		let text = String::from_utf8_lossy(&data);
		let base = name.rsplit('/').next().unwrap_or(&name);
		match base {
			"onto"
			| "orig-head"
			| "ORIG_HEAD"
			| "MERGE_HEAD"
			| "CHERRY_PICK_HEAD"
			| "REVERT_HEAD"
			| "BISECT_EXPECTED_REV"
			| "BISECT_START" => {
				for line in text.lines() {
					if let Some(oid) = Oid::parse(line) {
						state.commits.push(oid.0);
					}
				}
			}
			"head-name" => {
				let name = text.trim();
				if name.starts_with("refs/") {
					state.refs.push(name.to_string());
				}
			}
			_ => {}
		}
		inline.push(GitDirFile {
			path: name,
			mode: file_mode(&meta),
			data_b64: base64::engine::general_purpose::STANDARD.encode(&data),
		});
	}
	state.commits.sort();
	state.commits.dedup();
	state.refs.sort();
	state.refs.dedup();
	state.operation = Some(InProgress {
		kind,
		files: inline,
	});
	state
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn userinfo_is_removed() {
		assert_eq!(
			strip_userinfo("https://user:token@host/x.git"),
			"https://host/x.git"
		);
		assert_eq!(strip_userinfo("ssh://git@host:22/x"), "ssh://host:22/x");
		assert_eq!(strip_userinfo("https://host/a@b"), "https://host/a@b");
		assert_eq!(
			strip_userinfo("git@github.com:o/r.git"),
			"git@github.com:o/r.git"
		);
		assert_eq!(strip_userinfo("/local/path"), "/local/path");
	}
}
