//! Which file events make an entry dirty, and which mean a commit.
//!
//! The watcher reports every write under the worktree, including build
//! output and git's own object writes. Capturing for those would spend a
//! `git status` every few seconds on nothing, so events under ignored
//! directories, scratch globs and git internals are dropped here. Git state
//! that a restore needs (refs, the index, an operation in progress) still
//! marks the entry dirty, and a move of `HEAD` asks for a capture at once.

use std::path::{Component, Path, PathBuf};

use crate::ops::worktree_snapshot::{capture::CaptureError, record::RepoPath, select::Selector};

/// What one event means for an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
	/// Not ours, or nothing a snapshot holds.
	Ignore,
	/// Something a snapshot holds changed.
	Dirty,
	/// A ref or `HEAD` changed, so the checked-out commit may have moved.
	Refs,
}

/// Where one entry's files and git state live, and what to leave out.
pub struct EventFilter {
	pub root: PathBuf,
	/// The per-worktree git directory.
	pub git_dir: PathBuf,
	/// The directory holding shared refs. Equal to `git_dir` outside a
	/// linked worktree.
	pub common_dir: PathBuf,
	selector: Selector,
	/// Ignored directories the last capture reported, relative to the root.
	ignored: Vec<PathBuf>,
}

impl EventFilter {
	pub fn new(
		root: PathBuf,
		git_dir: PathBuf,
		common_dir: PathBuf,
		scratch: &[String],
	) -> Result<Self, CaptureError> {
		let none: &[String] = &[];
		Ok(Self {
			root,
			git_dir,
			common_dir,
			selector: Selector::new(none, scratch)?,
			ignored: Vec::new(),
		})
	}

	pub fn set_ignored(&mut self, dirs: &[RepoPath]) {
		self.ignored = dirs
			.iter()
			.map(|dir| PathBuf::from(dir.lossy().trim_end_matches('/')))
			.collect();
	}

	pub fn classify(&self, path: &Path) -> Signal {
		if let Ok(rel) = path.strip_prefix(&self.git_dir) {
			return git_dir_signal(rel);
		}
		if self.common_dir != self.git_dir {
			if let Ok(rel) = path.strip_prefix(&self.common_dir) {
				return common_dir_signal(rel);
			}
		}
		let Ok(rel) = path.strip_prefix(&self.root) else {
			return Signal::Ignore;
		};
		if rel.as_os_str().is_empty() {
			return Signal::Ignore;
		}
		if rel
			.components()
			.any(|c| c == Component::Normal(".git".as_ref()))
		{
			return Signal::Ignore;
		}
		if self.ignored.iter().any(|dir| rel.starts_with(dir)) {
			return Signal::Ignore;
		}
		if self.selector.scratch(&repo_path(rel)) {
			return Signal::Ignore;
		}
		Signal::Dirty
	}
}

fn repo_path(rel: &Path) -> RepoPath {
	let joined = rel
		.components()
		.map(|c| c.as_os_str().to_string_lossy())
		.collect::<Vec<_>>()
		.join("/");
	RepoPath(joined.into_bytes())
}

fn parts(rel: &Path) -> Vec<String> {
	rel.components()
		.map(|c| c.as_os_str().to_string_lossy().into_owned())
		.collect()
}

/// Files in the per-worktree git directory. Objects, locks and logs other
/// than `HEAD`'s never change what a snapshot holds by themselves.
fn git_dir_signal(rel: &Path) -> Signal {
	let parts = parts(rel);
	let Some(first) = parts.first() else {
		return Signal::Ignore;
	};
	if parts.last().is_some_and(|name| name.ends_with(".lock")) {
		return Signal::Ignore;
	}
	match (first.as_str(), parts.len()) {
		("HEAD", 1) | ("packed-refs", 1) => Signal::Refs,
		("logs", 2) if parts[1] == "HEAD" => Signal::Refs,
		("refs", _) => refs_signal(&parts),
		("index", 1)
		| ("shallow", 1)
		| ("MERGE_HEAD", 1)
		| ("CHERRY_PICK_HEAD", 1)
		| ("REVERT_HEAD", 1)
		| ("rebase-merge", _)
		| ("rebase-apply", _)
		| ("sequencer", _) => Signal::Dirty,
		(name, 1) if name.starts_with("BISECT_") => Signal::Dirty,
		_ => Signal::Ignore,
	}
}

/// Files in a linked worktree's shared git directory. Only shared refs
/// matter there; the other worktrees' own directories are theirs.
fn common_dir_signal(rel: &Path) -> Signal {
	let parts = parts(rel);
	if parts.last().is_some_and(|name| name.ends_with(".lock")) {
		return Signal::Ignore;
	}
	match parts.first().map(String::as_str) {
		Some("packed-refs") if parts.len() == 1 => Signal::Refs,
		Some("refs") => refs_signal(&parts),
		_ => Signal::Ignore,
	}
}

/// A fetch or push only moves remote-tracking refs, which changes what is
/// unpushed but is not urgent.
fn refs_signal(parts: &[String]) -> Signal {
	if parts.get(1).is_some_and(|p| p == "remotes") {
		Signal::Dirty
	} else {
		Signal::Refs
	}
}

/// The checked-out commit and branch, compared after a ref event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeadSeen {
	/// None on an unborn branch.
	pub oid: Option<String>,
	/// None when `HEAD` is detached.
	pub branch: Option<String>,
}

/// How `HEAD` moved between two observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadMove {
	None,
	Commit,
	BranchChange,
}

impl HeadSeen {
	pub fn moved_to(&self, next: &HeadSeen) -> HeadMove {
		if self.branch != next.branch {
			HeadMove::BranchChange
		} else if self.oid != next.oid {
			HeadMove::Commit
		} else {
			HeadMove::None
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn filter() -> EventFilter {
		let root = PathBuf::from("/w/app");
		let git = root.join(".git");
		EventFilter::new(root, git.clone(), git, &["tmp/**".to_string()]).unwrap()
	}

	fn linked() -> EventFilter {
		EventFilter::new(
			PathBuf::from("/w/feature"),
			PathBuf::from("/w/app/.git/worktrees/feature"),
			PathBuf::from("/w/app/.git"),
			&[],
		)
		.unwrap()
	}

	#[test]
	fn worktree_writes_are_dirty_unless_ignored_or_scratch() {
		let mut f = filter();
		f.set_ignored(&[RepoPath(b"target/".to_vec())]);
		assert_eq!(f.classify(Path::new("/w/app/src/lib.rs")), Signal::Dirty);
		assert_eq!(
			f.classify(Path::new("/w/app/target/debug/app")),
			Signal::Ignore
		);
		assert_eq!(
			f.classify(Path::new("/w/app/tmp/scratch.txt")),
			Signal::Ignore
		);
		assert_eq!(f.classify(Path::new("/w/other/file")), Signal::Ignore);
		assert_eq!(f.classify(Path::new("/w/app")), Signal::Ignore);
	}

	#[test]
	fn git_internals_are_split_by_what_a_snapshot_holds() {
		let f = filter();
		let at = |rel: &str| f.classify(&Path::new("/w/app/.git").join(rel));
		assert_eq!(at("HEAD"), Signal::Refs);
		assert_eq!(at("logs/HEAD"), Signal::Refs);
		assert_eq!(at("packed-refs"), Signal::Refs);
		assert_eq!(at("refs/heads/main"), Signal::Refs);
		assert_eq!(at("refs/stash"), Signal::Refs);
		assert_eq!(at("refs/remotes/origin/main"), Signal::Dirty);
		assert_eq!(at("index"), Signal::Dirty);
		assert_eq!(at("MERGE_HEAD"), Signal::Dirty);
		assert_eq!(at("BISECT_LOG"), Signal::Dirty);
		assert_eq!(at("rebase-merge/done"), Signal::Dirty);
		assert_eq!(at("sequencer/todo"), Signal::Dirty);
		assert_eq!(at("objects/ab/cdef"), Signal::Ignore);
		assert_eq!(at("objects/pack/pack-1.pack"), Signal::Ignore);
		assert_eq!(at("index.lock"), Signal::Ignore);
		assert_eq!(at("HEAD.lock"), Signal::Ignore);
		assert_eq!(at("refs/heads/main.lock"), Signal::Ignore);
		assert_eq!(at("gc.log"), Signal::Ignore);
		assert_eq!(at("logs/refs/heads/main"), Signal::Ignore);
		assert_eq!(at("config"), Signal::Ignore);
	}

	#[test]
	fn a_linked_worktree_watches_its_own_dir_and_shared_refs_only() {
		let f = linked();
		assert_eq!(
			f.classify(Path::new("/w/app/.git/worktrees/feature/HEAD")),
			Signal::Refs
		);
		assert_eq!(
			f.classify(Path::new("/w/app/.git/worktrees/feature/index")),
			Signal::Dirty
		);
		assert_eq!(
			f.classify(Path::new("/w/app/.git/refs/heads/feature")),
			Signal::Refs
		);
		assert_eq!(
			f.classify(Path::new("/w/app/.git/worktrees/other/HEAD")),
			Signal::Ignore
		);
		assert_eq!(f.classify(Path::new("/w/app/.git/HEAD")), Signal::Ignore);
		assert_eq!(f.classify(Path::new("/w/app/.git/index")), Signal::Ignore);
		assert_eq!(f.classify(Path::new("/w/feature/.git")), Signal::Ignore);
		assert_eq!(f.classify(Path::new("/w/feature/src/a.rs")), Signal::Dirty);
	}

	#[test]
	fn head_moves_are_told_apart() {
		let main = HeadSeen {
			oid: Some("a".into()),
			branch: Some("refs/heads/main".into()),
		};
		let committed = HeadSeen {
			oid: Some("b".into()),
			..main.clone()
		};
		let switched = HeadSeen {
			oid: Some("a".into()),
			branch: Some("refs/heads/dev".into()),
		};
		assert_eq!(main.moved_to(&main), HeadMove::None);
		assert_eq!(main.moved_to(&committed), HeadMove::Commit);
		assert_eq!(main.moved_to(&switched), HeadMove::BranchChange);
	}
}
