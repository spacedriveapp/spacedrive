//! Hierarchical size tree for the analyzer, served from arena rollups.
//!
//! The analyzer is a view over the index: directory sizes come from the
//! incrementally maintained `subtree_bytes` rollups, so this query walks a
//! few levels of the in-memory tree and never touches the filesystem.
//! Depth and per-directory fan-out are capped so a whole-volume tree ships
//! in kilobytes; everything below the cap is aggregated into `other_size`.

use crate::service::network::protocol::peer_paths::{Hidden, Shown};
use crate::{
	context::CoreContext,
	infra::query::{CoreQuery, QueryError, QueryResult},
	ops::indexing::state::EntryKind,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::PathBuf;
use std::sync::Arc;

const MAX_DEPTH: u8 = 5;
const MAX_TOP: u8 = 64;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SizeTreeInput {
	/// Root of the tree; must live under a registered source.
	pub path: PathBuf,
	/// Levels below the root to expand (clamped to 5). Defaults to 2.
	#[serde(default)]
	pub depth: Option<u8>,
	/// Largest children kept per directory (clamped to 64). Defaults to 12.
	#[serde(default)]
	pub top: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SizeNode {
	pub name: String,
	pub path: PathBuf,
	pub size: u64,
	pub is_dir: bool,
	/// Populated for directories within the requested depth.
	pub children: Vec<SizeNode>,
	/// Direct children this directory actually has.
	pub child_count: u32,
	/// Bytes in children beyond the returned top-N.
	pub other_size: u64,
	/// Files anywhere beneath this node (1 for a file).
	pub file_count: u32,
	/// This directory stands for a subtree that was counted and not kept, so
	/// its size is real while its children are absent until someone opens it.
	pub summarised: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SizeTreeOutput {
	pub root: SizeNode,
	pub attached: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SizeTreeQuery {
	input: SizeTreeInput,
}

impl CoreQuery for SizeTreeQuery {
	type Input = SizeTreeInput;
	type Output = SizeTreeOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let depth = self.input.depth.unwrap_or(2).min(MAX_DEPTH);
		let top = self.input.top.unwrap_or(12).min(MAX_TOP) as usize;
		let path = self.input.path;

		let cache = context.volume_index();
		cache.ensure_restored(&path).await;
		let attached = !cache.is_detached(&path);

		let index = cache.resolve_index(&path);
		let index = index.read_owned().await;
		let shown = Shown::for_caller(&context, session.caller).await;

		fn build(
			index: &crate::ops::indexing::arena::Arena,
			shown: Option<&(Arc<Shown>, Hidden)>,
			path: PathBuf,
			depth: u8,
			top: usize,
		) -> SizeNode {
			let name = path
				.file_name()
				.map(|n| n.to_string_lossy().into_owned())
				.unwrap_or_else(|| path.to_string_lossy().into_owned());

			let meta = index.get_entry_ref(&path);
			let is_dir = meta
				.as_ref()
				.map(|m| m.kind == EntryKind::Directory)
				// The source root itself often has no entry row; it is a
				// directory by construction.
				.unwrap_or(true);

			if !is_dir {
				return SizeNode {
					name,
					path: path.clone(),
					size: meta.map(|m| m.size).unwrap_or(0),
					is_dir: false,
					children: Vec::new(),
					child_count: 0,
					other_size: 0,
					file_count: 1,
					summarised: false,
				};
			}

			let hidden = shown
				.map(|(_, hidden)| hidden.beneath(&path))
				.unwrap_or_default();
			let size = index
				.subtree_size(&path)
				.unwrap_or(0)
				.saturating_sub(hidden.bytes);
			let mut child_paths = index.list_directory(&path).unwrap_or_default();
			if let Some((shown, _)) = shown {
				child_paths.retain(|child| {
					let is_dir = index
						.get_entry_ref(child)
						.is_some_and(|m| m.kind == EntryKind::Directory);
					!shown.hides(child, is_dir)
				});
			}
			let child_count = child_paths.len() as u32;

			let mut children = Vec::new();
			let mut other_size = 0u64;

			if depth > 0 {
				// Effective size per child: rollup for dirs, own size for files.
				let mut sized: Vec<(PathBuf, u64, bool)> = child_paths
					.into_iter()
					.filter_map(|child| {
						let m = index.get_entry_ref(&child)?;
						let is_dir = m.kind == EntryKind::Directory;
						let sz = if is_dir {
							let closed = shown
								.map(|(_, hidden)| hidden.beneath(&child).bytes)
								.unwrap_or(0);
							index
								.subtree_size(&child)
								.unwrap_or(0)
								.saturating_sub(closed)
						} else {
							m.size
						};
						Some((child, sz, is_dir))
					})
					.collect();
				sized.sort_by(|a, b| b.1.cmp(&a.1));

				for (i, (child, sz, child_is_dir)) in sized.into_iter().enumerate() {
					if i < top {
						if child_is_dir {
							children.push(build(index, shown, child, depth - 1, top));
						} else {
							let child_name = child
								.file_name()
								.map(|n| n.to_string_lossy().into_owned())
								.unwrap_or_default();
							children.push(SizeNode {
								name: child_name,
								path: child,
								size: sz,
								is_dir: false,
								children: Vec::new(),
								child_count: 0,
								other_size: 0,
								file_count: 1,
								summarised: false,
							});
						}
					} else {
						other_size += sz;
					}
				}
			}

			SizeNode {
				file_count: index
					.subtree_file_count(&path)
					.unwrap_or(0)
					.saturating_sub(u32::try_from(hidden.files).unwrap_or(u32::MAX)),
				summarised: index.is_summarised(&path),
				name,
				path,
				size,
				is_dir: true,
				children,
				child_count,
				other_size,
			}
		}

		let root = match shown {
			None => build(&index, None, path, depth, top),
			Some(shown) => tokio::task::spawn_blocking(move || {
				let hidden = shown.hidden_in(&index);
				build(&index, Some(&(shown, hidden)), path, depth, top)
			})
			.await
			.map_err(|error| QueryError::Internal(error.to_string()))?,
		};
		Ok(SizeTreeOutput { root, attached })
	}
}

crate::register_core_query!(SizeTreeQuery, "files.size_tree");
