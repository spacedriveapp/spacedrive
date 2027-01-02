//! Query to get a single file by ID with all related data

use crate::infra::query::QueryResult;
use crate::service::network::protocol::peer_paths::Shown;
use crate::{
	context::CoreContext,
	domain::{addressing::SdPath, file::EntryKind, File},
	infra::query::LibraryQuery,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::Arc;
use uuid::Uuid;

/// Query to get a file by its ID with all related data
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct FileByIdQuery {
	pub file_id: Uuid,
}

impl FileByIdQuery {
	pub fn new(file_id: Uuid) -> Self {
		Self { file_id }
	}
}

impl LibraryQuery for FileByIdQuery {
	type Input = FileByIdQuery;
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

		let cache = context.volume_index();
		let Some(path) = cache.path_of_record(self.file_id).await else {
			return Ok(None);
		};

		let index = cache.resolve_index(&path);
		let mut index = index.write().await;
		let Some(metadata) = index.get_entry_ref(&path) else {
			return Ok(None);
		};
		let content_kind = index.get_content_kind(&path);
		drop(index);

		let mut file = File::from_arena(self.file_id, &metadata, SdPath::local(path));
		file.content_kind = content_kind;

		let mut files = [file];
		crate::ops::tags::decorate::decorate_files(&cache, &mut files).await;
		crate::ops::indexing::kinds::decorate_content(&cache, &mut files).await;
		crate::ops::search::capture::decorate_files(&cache, &mut files).await;
		let [mut file] = files;
		if let Some(shown) = &shown {
			if let Some(path) = file.sd_path.as_local_path() {
				let is_dir = file.kind == EntryKind::Directory;
				if shown.hides_one(path, is_dir).await {
					return Ok(None);
				}
			}
		}

		Ok(Some(file))
	}
}

// Register the query
crate::register_library_query!(FileByIdQuery, "files.by_id");
