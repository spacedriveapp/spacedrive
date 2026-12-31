//! The `search.grep` query: resolve the scope on this device, then scan it.

use std::{
	path::{Path, PathBuf},
	sync::{
		atomic::{AtomicBool, Ordering},
		Arc,
	},
};

use serde::{Deserialize, Serialize};
use specta::Type;
use tracing::debug;
use uuid::Uuid;

use super::{
	scan::{self, GrepError},
	GrepInput, GrepOutput,
};
use crate::{
	context::CoreContext,
	domain::{addressing::SdPath, Space},
	infra::query::{LibraryQuery, QueryError, QueryResult},
	ops::{
		sources::registry,
		spaces::{
			hidden::{self, strictly_under, LeftOut, Searcher},
			store::{self as spaces, slash_path},
		},
	},
	service::network::protocol::peer_paths::Protected,
};

/// Search file contents under a path, live, on the device that holds them.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct GrepQuery {
	pub input: GrepInput,
}

impl LibraryQuery for GrepQuery {
	type Input = GrepInput;
	type Output = GrepOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		input
			.options
			.validate()
			.map_err(|message| QueryError::Validation {
				field: "options".to_string(),
				message,
			})?;
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let LocalScope {
			root,
			relative,
			closed,
			..
		} = resolve_local_scope(&context, &session, &self.input.scope, "grep").await?;

		debug!(scope = %root.join(&relative).display(), pattern = %self.input.options.pattern, "search.grep");

		// Dropping this future, as a disconnected client does, stops the scan.
		let cancel = Arc::new(AtomicBool::new(false));
		let _stop = CancelOnDrop(cancel.clone());
		let options = self.input.options;
		tokio::task::spawn_blocking(move || {
			let leaves_out = closed.map(|closed| Box::new(closed.leaves_out()) as scan::LeavesOut);
			scan::grep_outside(
				&root,
				&relative,
				&options,
				&LeftOut::default(),
				leaves_out,
				&cancel,
			)
		})
		.await
		.map_err(|e| QueryError::Internal(format!("grep task failed: {e}")))?
		.map_err(|error| match error {
			GrepError::Cancelled => QueryError::Cancelled,
			GrepError::Scope { path, source } => QueryError::Io { path, source },
			other => QueryError::InvalidInput(other.to_string()),
		})
	}
}

/// A path inside a source of the session's library, tracked on this device.
pub(crate) struct LocalScope {
	pub source_id: Uuid,
	/// The source root as registered, which is how its store is found.
	pub registered_root: PathBuf,
	/// The same root with symlinks resolved.
	pub root: PathBuf,
	/// The requested path below `root`, symlinks resolved.
	pub relative: PathBuf,
	/// Folders below the scope that are closed to a peer.
	pub closed: Option<Arc<Protected>>,
}

/// Resolve a requested path to the tracked source that holds it.
///
/// The path must sit inside a source of the session's library and stay
/// inside it once symlinks in it are resolved. A peer's may not be in one of
/// Spacedrive's own folders. `what` names the operation in the errors a
/// caller sees.
pub(crate) async fn resolve_local_scope(
	context: &Arc<CoreContext>,
	session: &crate::infra::api::SessionContext,
	scope: &SdPath,
	what: &str,
) -> QueryResult<LocalScope> {
	let requested = match scope {
		SdPath::Physical { device_slug, path } => {
			if !SdPath::same_device(device_slug, "local") {
				return Err(QueryError::InvalidInput(format!(
					"{what} over a source on device '{device_slug}' is not available on this device yet; run it on that device"
				)));
			}
			path.clone()
		}
		_ => {
			return Err(QueryError::InvalidInput(format!(
				"{what} needs a filesystem path on this device"
			)))
		}
	};

	let library_id = session
		.current_library_id
		.ok_or_else(|| QueryError::Internal("No library in session".to_string()))?;
	let library = context
		.libraries()
		.await
		.get_library(library_id)
		.await
		.ok_or(QueryError::LibraryNotFound(library_id))?;

	// Canonicalizing can land on a firmlink (`/tmp` resolves to `/private`),
	// so the result takes the index's spelling too.
	let canonical = crate::volume::spelling::index_spelling_owned(
		tokio::fs::canonicalize(&requested)
			.await
			.map_err(|source| QueryError::Io {
				path: requested.display().to_string(),
				source,
			})?,
	);

	let closed = Protected::for_caller(context, session.caller).await;
	if let Some(closed) = &closed {
		closed
			.admit(what, &canonical)
			.await
			.map_err(QueryError::InvalidInput)?;
	}

	let index = context.volume_index();
	let not_tracked = || {
		QueryError::InvalidInput(format!(
			"{} is not under a source tracked on this device",
			requested.display()
		))
	};
	let source_id = index
		.source_id_for(&requested)
		.or_else(|| index.source_id_for(&canonical))
		.ok_or_else(not_tracked)?;
	registry::get(library.db().conn(), source_id)
		.await
		.map_err(|_| not_tracked())?;
	let registered_root = index.source_root(source_id).ok_or_else(not_tracked)?;
	let root = crate::volume::spelling::index_spelling_owned(
		tokio::fs::canonicalize(&registered_root)
			.await
			.unwrap_or_else(|_| registered_root.clone()),
	);
	let Ok(relative) = canonical.strip_prefix(&root).map(Path::to_path_buf) else {
		return Err(QueryError::InvalidInput(format!(
			"{} resolves outside its source",
			requested.display()
		)));
	};
	Ok(LocalScope {
		source_id,
		registered_root,
		root,
		relative,
		closed,
	})
}

/// Where an indexed search runs: one source's store, the folder in it the
/// hits must sit under, and the folders left out before ranking.
pub(crate) struct IndexScope {
	pub source_id: Uuid,
	/// The source root as registered, which is how its store is found.
	pub registered_root: PathBuf,
	/// The searched folder or file, relative to the source root and
	/// `/`-separated. Empty is the whole source.
	pub under: String,
	/// Roots of the spaces nested under `under` that the request leaves out,
	/// either by asking to or because they are hidden from the searcher.
	pub not_under: Vec<String>,
	/// Roots of spaces inside a hidden one that are searched anyway.
	pub except_under: Vec<String>,
	/// The space searched, when the request named a space instead of a path.
	pub space: Option<Space>,
	/// Folders of the source that are closed to a peer. Hits in them are
	/// dropped.
	pub closed: Option<Arc<Protected>>,
}

/// Resolve an indexed search's request to the store and folder it runs in.
///
/// A request names either a path on this device or a space of the session's
/// library. A space is found by id, so a client that holds only the id never
/// needs a host path, and its folder bounds the store query itself rather
/// than a filter over its results. With `exclude_nested`, spaces whose roots
/// sit strictly below the searched folder are left out the same way.
pub(crate) async fn resolve_index_scope(
	context: &Arc<CoreContext>,
	session: &crate::infra::api::SessionContext,
	scope: Option<&SdPath>,
	space: Option<Uuid>,
	exclude_nested: bool,
	what: &str,
) -> QueryResult<IndexScope> {
	let library_id = session
		.current_library_id
		.ok_or_else(|| QueryError::Internal("No library in session".to_string()))?;
	let library = context
		.libraries()
		.await
		.get_library(library_id)
		.await
		.ok_or(QueryError::LibraryNotFound(library_id))?;
	let searcher = Searcher::current();
	let all_spaces = if space.is_some() || exclude_nested || searcher != Searcher::User {
		spaces::all(&library, context)
			.await
			.map_err(|e| QueryError::Internal(format!("read spaces: {e}")))?
	} else {
		Vec::new()
	};

	let (source_id, registered_root, under, space, closed) = match (scope, space) {
		(Some(scope), None) => {
			let LocalScope {
				source_id,
				registered_root,
				relative,
				closed,
				..
			} = resolve_local_scope(context, session, scope, what).await?;
			(
				source_id,
				registered_root,
				slash_path(&relative),
				None,
				closed,
			)
		}
		(None, Some(id)) => {
			let space = all_spaces
				.iter()
				.find(|space| space.id == id)
				.cloned()
				.ok_or_else(|| {
					QueryError::InvalidInput(format!("no space {id} in this library"))
				})?;
			let registered_root = context
				.volume_index()
				.source_root(space.source_id)
				.filter(|_| space.path.is_some())
				.ok_or_else(|| {
					QueryError::InvalidInput(format!(
						"space '{}' is not on this device; run {what} on the device that holds it",
						space.name
					))
				})?;
			let indexed = space.content_indexing
				&& context
					.volume_index()
					.source_config(space.source_id)
					.is_some_and(|config| config.identify_content);
			if !indexed {
				return Err(QueryError::InvalidInput(format!(
					"space '{}' does not index file contents, so it has no text to search; use search.grep",
					space.name
				)));
			}
			(
				space.source_id,
				registered_root,
				space.root.clone(),
				Some(space),
				Protected::for_caller(context, session.caller).await,
			)
		}
		_ => {
			return Err(QueryError::Validation {
				field: "scope".to_string(),
				message: "give either scope or space, not both".to_string(),
			})
		}
	};

	let (mut not_under, mut except_under) =
		hidden::in_source(&all_spaces, source_id, &under, searcher);
	if exclude_nested {
		not_under = all_spaces
			.iter()
			.filter(|nested| nested.source_id == source_id && strictly_under(&nested.root, &under))
			.map(|nested| nested.root.clone())
			.collect();
		except_under.clear();
	}
	Ok(IndexScope {
		source_id,
		registered_root,
		under,
		not_under,
		except_under,
		space,
		closed,
	})
}

/// Sets the flag when dropped.
pub(crate) struct CancelOnDrop(pub(crate) Arc<AtomicBool>);

impl Drop for CancelOnDrop {
	fn drop(&mut self) {
		self.0.store(true, Ordering::Relaxed);
	}
}

crate::register_library_query!(GrepQuery, "search.grep");
