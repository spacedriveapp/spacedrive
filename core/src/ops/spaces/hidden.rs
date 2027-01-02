//! # Hidden spaces in searches
//!
//! A registered client declares the folders it works in, and a folder that no
//! space of yours covers gets a hidden space. Hidden is a view rule, not a
//! permission: your own searches still find everything. An agent lent a wider
//! folder, though, should not wander into the folders a client declared, so
//! its searches and listings leave hidden spaces below the searched folder
//! out unless the grant is for that space.
//!
//! A hidden space can hold spaces of yours, because a client may declare a
//! folder that contains them. Those stay searchable. A path takes the
//! visibility of the innermost space below the searched folder that holds it,
//! so a hidden space inside one of yours inside a hidden one is left out
//! again. Spaces at or above the searched folder never leave anything out: a
//! search that names a folder inside a hidden space asked for it.
//!
//! The same rule serves two shapes of search. Store queries get it as
//! folders relative to the source root ([`in_source`]), so nothing inside a
//! left-out folder is ranked. Walks and post-filters get absolute folders
//! ([`LeftOut`]).

use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::{
	context::CoreContext,
	domain::{Space, SpaceVisibility},
	volume::spelling::existing_spelling,
};

/// Who is searching, which decides the hidden spaces they may enter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Searcher {
	/// The person, through the app or the CLI. Nothing is left out.
	User,
	/// An agent holding a grant, which enters only the grant's own space.
	Grant(Uuid),
}

tokio::task_local! {
	static CURRENT: Searcher;
}

impl Searcher {
	/// Run `future` with `self` as the searcher the library's search ops
	/// see. An agent tool calls those ops with a plain device session, and
	/// some ops call others, so the grant travels with the task instead.
	pub async fn scope<F: std::future::Future>(self, future: F) -> F::Output {
		CURRENT.scope(self, future).await
	}

	/// The searcher a search op serves: the one its task was scoped to,
	/// else the person. Registered clients cannot call search ops.
	pub fn current() -> Self {
		CURRENT.try_with(|searcher| *searcher).unwrap_or(Self::User)
	}

	fn leaves_out(self, space: &Space) -> bool {
		if space.visibility != SpaceVisibility::Hidden {
			return false;
		}
		match self {
			Self::User => false,
			Self::Grant(space_id) => space.id != space_id,
		}
	}
}

/// The folders below a searched folder that a search leaves out, and the
/// folders inside them it searches anyway, as absolute paths.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeftOut {
	hidden: Vec<PathBuf>,
	kept: Vec<PathBuf>,
}

impl LeftOut {
	/// The rule for `searcher` under `folder` in a library. Folders are
	/// compared resolved and in the index's spelling, so links and firmlinks
	/// compare equal, and the rule names them under `folder` as it was given,
	/// which is how the caller names what it finds.
	///
	/// A hidden folder that cannot be resolved is left out by the part of its
	/// path that can, and a visible one is not searched on its own account.
	/// Unreadable spaces leave nothing out; the grant root still bounds every
	/// search.
	pub async fn below(
		context: &CoreContext,
		library_id: Uuid,
		folder: &Path,
		searcher: Searcher,
	) -> Self {
		if searcher == Searcher::User {
			return Self::default();
		}
		let Some(library) = context.libraries().await.get_library(library_id).await else {
			return Self::default();
		};
		let mut spaces = super::store::all(&library, context)
			.await
			.unwrap_or_default();
		let given = folder.to_path_buf();
		tokio::task::spawn_blocking(move || {
			respell_under(&mut spaces, &given, searcher);
			Self::of(&spaces, &given, searcher)
		})
		.await
		.unwrap_or_else(|error| {
			// Shutdown cancels the task. Without an answer, nothing below the
			// folder is shown, since any of it could be hidden.
			tracing::warn!(%error, "could not compare space folders; leaving all of them out");
			Self::everything(folder)
		})
	}

	/// The rule that leaves out all of `folder`.
	fn everything(folder: &Path) -> Self {
		Self {
			hidden: vec![folder.to_path_buf()],
			kept: Vec::new(),
		}
	}

	/// The rule over spaces whose `path` is already resolved.
	pub fn of(spaces: &[Space], folder: &Path, searcher: Searcher) -> Self {
		let below: Vec<(&Space, &Path)> = spaces
			.iter()
			.filter_map(|space| Some((space, space.path.as_deref()?)))
			.filter(|(_, path)| *path != folder && path.starts_with(folder))
			.collect();
		let hidden: Vec<PathBuf> = below
			.iter()
			.filter(|(space, _)| searcher.leaves_out(space))
			.map(|(_, path)| path.to_path_buf())
			.collect();
		if hidden.is_empty() {
			return Self::default();
		}
		let kept = below
			.iter()
			.filter(|(space, _)| !searcher.leaves_out(space))
			.map(|(_, path)| path.to_path_buf())
			.filter(|path| hidden.iter().any(|hidden| path.starts_with(hidden)))
			.collect();
		Self { hidden, kept }
	}

	/// The same rule with every folder relative to `folder`, for a walk
	/// that names entries by their path below the folder it started in.
	pub fn relative_to(&self, folder: &Path) -> Self {
		let strip = |folders: &[PathBuf]| {
			folders
				.iter()
				.filter_map(|path| path.strip_prefix(folder).ok())
				.map(Path::to_path_buf)
				.collect()
		};
		Self {
			hidden: strip(&self.hidden),
			kept: strip(&self.kept),
		}
	}

	pub fn is_empty(&self) -> bool {
		self.hidden.is_empty()
	}

	/// Whether a path is left out: the innermost listed folder holding it is
	/// a hidden one.
	pub fn excludes(&self, path: &Path) -> bool {
		let depth = |folders: &[PathBuf]| {
			folders
				.iter()
				.filter(|folder| path.starts_with(folder))
				.map(|folder| folder.components().count())
				.max()
		};
		match (depth(&self.hidden), depth(&self.kept)) {
			(Some(hidden), Some(kept)) => hidden > kept,
			(Some(_), None) => true,
			_ => false,
		}
	}

	/// Whether a walk can skip a directory whole: it is left out and holds
	/// no folder the search keeps.
	pub fn prunes(&self, dir: &Path) -> bool {
		self.excludes(dir)
			&& !self
				.kept
				.iter()
				.any(|kept| kept != dir && kept.starts_with(dir))
	}
}

/// Name each space folder below `folder` by its path under `folder` as given,
/// and drop the path of every other one. A bucket's folders are not absolute
/// paths and have nothing to resolve, so they are compared as they are.
fn respell_under(spaces: &mut [Space], folder: &Path, searcher: Searcher) {
	let resolved = existing_spelling(folder);
	for space in spaces {
		let hidden = searcher.leaves_out(space);
		space.path = space
			.path
			.take()
			.filter(|path| hidden || !path.is_absolute() || path.canonicalize().is_ok())
			.and_then(|path| {
				let below = existing_spelling(&path);
				let below = below.strip_prefix(&resolved).ok()?;
				(!below.as_os_str().is_empty()).then(|| folder.join(below))
			});
	}
}

/// The rule for a store query over one source, as `not_under` and
/// `except_under` folders relative to the source root. `under` is the
/// searched folder in the same spelling, empty for the whole source.
pub fn in_source(
	spaces: &[Space],
	source_id: Uuid,
	under: &str,
	searcher: Searcher,
) -> (Vec<String>, Vec<String>) {
	let below: Vec<&Space> = spaces
		.iter()
		.filter(|space| space.source_id == source_id && strictly_under(&space.root, under))
		.collect();
	let hidden: Vec<String> = below
		.iter()
		.filter(|space| searcher.leaves_out(space))
		.map(|space| space.root.clone())
		.collect();
	if hidden.is_empty() {
		return (Vec::new(), Vec::new());
	}
	let kept = below
		.iter()
		.filter(|space| !searcher.leaves_out(space))
		.map(|space| space.root.clone())
		.filter(|root| hidden.iter().any(|hidden| strictly_under(root, hidden)))
		.collect();
	(hidden, kept)
}

/// Whether `path` sits below `folder`, both `/`-separated and relative to
/// one source root.
pub(crate) fn strictly_under(path: &str, folder: &str) -> bool {
	if folder.is_empty() {
		return !path.is_empty();
	}
	path.strip_prefix(folder)
		.is_some_and(|rest| rest.len() > 1 && rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
	use chrono::Utc;

	use super::*;
	use crate::domain::{SpaceKind, SpaceOrigin};

	fn space(name: &str, root: &str, visibility: SpaceVisibility, origin: SpaceOrigin) -> Space {
		Space {
			id: Uuid::new_v5(&Uuid::NAMESPACE_OID, name.as_bytes()),
			name: name.to_string(),
			kind: SpaceKind::Folder,
			source_id: Uuid::nil(),
			root: root.to_string(),
			path: Some(Path::new("/home").join(root)),
			content_indexing: true,
			versioning: false,
			protected: Vec::new(),
			authority_epoch: 0,
			retention_days: 30,
			origin,
			visibility,
			used_by: Vec::new(),
			created_at: Utc::now(),
		}
	}

	fn client(id: u128) -> SpaceOrigin {
		SpaceOrigin::Client {
			client: Uuid::from_u128(id),
			binding: Uuid::from_u128(id + 100),
		}
	}

	/// A hidden space declared over two of yours, one of which holds
	/// another client's hidden space, beside a plain hidden one.
	fn nest() -> Vec<Space> {
		use SpaceVisibility::*;
		vec![
			space("outer", "work", Hidden, client(1)),
			space("mine", "work/mine", Visible, SpaceOrigin::User),
			space("deeper", "work/mine/tmp", Hidden, client(2)),
			space("also-mine", "work/also", Visible, SpaceOrigin::User),
			space("tree", "trees/a", Hidden, client(2)),
		]
	}

	#[test]
	fn the_innermost_space_decides() {
		let spaces = nest();
		let deeper = spaces[2].id;
		let rule = LeftOut::of(&spaces, Path::new("/home"), Searcher::Grant(Uuid::nil()));
		let out = |path: &str| rule.excludes(&Path::new("/home").join(path));
		assert!(out("work/notes.md"));
		assert!(!out("work/mine/notes.md"));
		assert!(out("work/mine/tmp/x"));
		assert!(!out("work/also/x"));
		assert!(out("trees/a/x"));
		assert!(!out("trees/b/x"));
		assert!(!out("workbench/x"));
		assert!(!rule.prunes(Path::new("/home/work")));
		assert!(rule.prunes(Path::new("/home/work/other")));
		assert!(rule.prunes(Path::new("/home/trees/a")));

		let own = LeftOut::of(&spaces, Path::new("/home"), Searcher::Grant(deeper));
		assert!(!own.excludes(Path::new("/home/work/mine/tmp/x")));
		assert!(own.excludes(Path::new("/home/work/x")));
	}

	#[test]
	fn the_user_and_named_folders_leave_nothing_out() {
		let spaces = nest();
		assert!(LeftOut::of(&spaces, Path::new("/home"), Searcher::User).is_empty());
		let inside = LeftOut::of(
			&spaces,
			Path::new("/home/work"),
			Searcher::Grant(Uuid::nil()),
		);
		assert!(!inside.excludes(Path::new("/home/work/x")));
		assert!(inside.excludes(Path::new("/home/work/mine/tmp/x")));
	}

	/// A space's folder can be named by another path than the searched one,
	/// and can be gone by the time it is compared.
	#[cfg(unix)]
	#[test]
	fn a_hidden_folder_is_left_out_under_another_path_and_when_unresolved() {
		use SpaceVisibility::*;
		let dir = tempfile::tempdir().unwrap();
		let real = dir.path().canonicalize().unwrap().join("real");
		std::fs::create_dir_all(real.join("here")).unwrap();
		let link = dir.path().join("link");
		std::os::unix::fs::symlink(&real, &link).unwrap();
		let mut spaces = vec![
			space("here", "here", Hidden, client(1)),
			space("gone", "gone", Hidden, client(1)),
			space("inner", "gone/inner", Visible, SpaceOrigin::User),
		];
		for space in &mut spaces {
			space.path = Some(link.join(&space.root));
		}
		let searcher = Searcher::Grant(Uuid::nil());
		respell_under(&mut spaces, &real, searcher);
		let rule = LeftOut::of(&spaces, &real, searcher);
		assert!(rule.excludes(&real.join("here/x")));
		assert!(rule.excludes(&real.join("gone/x")));
		assert!(rule.excludes(&real.join("gone/inner/x")));
		assert!(!rule.excludes(&real.join("other/x")));
	}

	/// What a search falls back to when the folders could not be compared.
	#[test]
	fn leaving_out_everything_holds_for_absolute_and_relative_paths() {
		let folder = Path::new("/home/work");
		let rule = LeftOut::everything(folder);
		assert!(!rule.is_empty());
		assert!(rule.excludes(&folder.join("a/b")));
		assert!(rule.prunes(&folder.join("a")));
		assert!(rule.relative_to(folder).excludes(Path::new("a/b")));
	}

	/// A bucket's folders are on no filesystem, and compare as written.
	#[test]
	fn a_bucket_keeps_a_visible_space_inside_a_hidden_one() {
		let bucket = Path::new("s3://bucket");
		let mut spaces = nest();
		for space in &mut spaces {
			space.path = Some(bucket.join(&space.root));
		}
		let searcher = Searcher::Grant(Uuid::nil());
		respell_under(&mut spaces, bucket, searcher);
		let rule = LeftOut::of(&spaces, bucket, searcher);
		assert!(rule.excludes(&bucket.join("work/x")));
		assert!(!rule.excludes(&bucket.join("work/mine/x")));
	}

	#[test]
	fn a_store_query_gets_the_same_rule() {
		let spaces = nest();
		let (not_under, except_under) =
			in_source(&spaces, Uuid::nil(), "", Searcher::Grant(Uuid::nil()));
		assert_eq!(not_under, ["work", "work/mine/tmp", "trees/a"]);
		assert_eq!(except_under, ["work/mine", "work/also"]);
		let (not_under, except_under) =
			in_source(&spaces, Uuid::nil(), "work", Searcher::Grant(Uuid::nil()));
		assert_eq!(not_under, ["work/mine/tmp"]);
		assert!(except_under.is_empty());
		assert_eq!(
			in_source(&spaces, Uuid::new_v4(), "", Searcher::Grant(Uuid::nil())),
			(Vec::new(), Vec::new())
		);
	}

	#[test]
	fn only_folders_below_are_nested() {
		assert!(strictly_under("Work/Inner", "Work"));
		assert!(strictly_under("Work", ""));
		assert!(!strictly_under("", ""));
		assert!(!strictly_under("Work", "Work"));
		assert!(!strictly_under("Workbench", "Work"));
		assert!(!strictly_under("Home", "Work"));
	}
}
