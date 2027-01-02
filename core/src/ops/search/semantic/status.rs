//! # Semantic search status
//!
//! `search.semantic.status`: whether semantic search runs for a source and
//! how far its vectors are. The explorer asks before offering the mode.

use crate::service::network::protocol::peer_paths::Shown;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;

use super::{embedder, query::source_indexes, SemanticStatusInput, SemanticStatusOutput};
use crate::{
	context::CoreContext,
	infra::query::{LibraryQuery, QueryError, QueryResult},
	ops::search::grep::query::resolve_local_scope,
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SemanticStatusQuery {
	pub input: SemanticStatusInput,
}

impl LibraryQuery for SemanticStatusQuery {
	type Input = SemanticStatusInput;
	type Output = SemanticStatusOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let scope =
			resolve_local_scope(&context, &session, &self.input.scope, "semantic search").await?;
		let store = source_indexes(&context, scope.source_id, &scope.registered_root).await?;
		let scope_root = scope.registered_root.clone();
		let internal = |e: anyhow::Error| QueryError::Internal(e.to_string());
		let vectors = store.vector_index().await.map_err(internal)?;
		let scope = store.deep_scope().await.map_err(internal)?;
		let counts = vectors
			.counts()
			.await
			.map_err(|e| QueryError::Internal(e.to_string()))?;
		let pending_documents = vectors
			.pending_count(&scope)
			.await
			.map_err(|e| QueryError::Internal(e.to_string()))?;
		let size_bytes = tokio::fs::metadata(vectors.path())
			.await
			.map(|meta| meta.len())
			.unwrap_or(0);
		let reason = (!embedder::installed(&context).await).then(|| {
			if cfg!(feature = "ai-local") {
				embedder::NO_MODEL.to_string()
			} else {
				embedder::NO_LOCAL_INFERENCE.to_string()
			}
		});
		let mut output = SemanticStatusOutput {
			available: reason.is_none(),
			reason,
			model: counts.model,
			documents: counts.documents,
			chunks: counts.chunks,
			pending_documents,
			size_bytes,
		};
		// The counts cover the whole source, so they are not given for one
		// that holds what a peer is not shown.
		if let Some(shown) = Shown::for_caller(&context, session.caller).await {
			let root = &scope_root;
			if !shown
				.hidden_under(&context, root)
				.await
				.beneath(root)
				.is_zero()
			{
				output.documents = 0;
				output.chunks = 0;
				output.pending_documents = 0;
				output.size_bytes = 0;
			}
		}
		Ok(output)
	}
}

crate::register_library_query!(SemanticStatusQuery, "search.semantic.status");
