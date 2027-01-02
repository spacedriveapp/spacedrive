//! Query to get a single file by local path with all related data

use crate::infra::query::QueryResult;
use crate::service::network::protocol::peer_paths::Shown;
use crate::{
	context::CoreContext,
	domain::{addressing::SdPath, file::EntryKind, File},
	infra::query::LibraryQuery,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{path::PathBuf, sync::Arc};

/// Query to get a file by its local path with all related data
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct FileByPathQuery {
	pub path: PathBuf,
}

impl FileByPathQuery {
	pub fn new(path: PathBuf) -> Self {
		Self { path }
	}
}

impl LibraryQuery for FileByPathQuery {
	type Input = FileByPathQuery;
	type Output = Option<File>;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(input)
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let shown = Shown::for_caller(&context, session.caller).await;

		// The index holds the data volume's spelling, so a path reached through
		// a firmlink such as /Users/me is rewritten before the lookup, whether
		// or not a volume is detected for it. The path as given is tried first:
		// with no volume, a source tracked through a symlink keeps that path
		// off macOS, and one tracked by an older version can still be mapped
		// under the spelling it came in. The answer goes back in the caller's
		// spelling once the decorators, which find the store by path, are done
		// with it.
		let spelled = context.volume_manager.index_spelling(&self.path).await;
		let mut candidates = vec![self.path.clone()];
		if spelled != self.path {
			candidates.push(spelled);
		}

		// The arena is the index for every drive; the store is its durable
		// half rather than a second answer.
		let volume_index = context.volume_index();
		for path in candidates {
			volume_index.ensure_restored(&path).await;
			let index = volume_index.resolve_index(&path);
			let index_read = index.read().await;
			let (Some(entry_uuid), Some(metadata)) = (
				index_read.get_entry_uuid(&path),
				index_read.get_entry_ref(&path),
			) else {
				continue;
			};
			let content_kind = index_read.get_content_kind(&path);
			let mut file = File::from_arena(entry_uuid, &metadata, SdPath::local(path));
			file.content_kind = content_kind;
			drop(index_read);

			let mut files = [file];
			crate::ops::tags::decorate::decorate_files(&volume_index, &mut files).await;
			crate::ops::indexing::kinds::decorate_content(&volume_index, &mut files).await;
			let [mut file] = files;
			if let Some(shown) = &shown {
				let is_dir = file.kind == EntryKind::Directory;
				if let Some(recorded) = file.sd_path.as_local_path() {
					if shown.hides_one(recorded, is_dir).await {
						return Ok(None);
					}
				}
			}
			file.sd_path = SdPath::local(self.path);
			return Ok(Some(file));
		}

		Ok(None)
	}
}

crate::register_library_query!(FileByPathQuery, "files.by_path");
