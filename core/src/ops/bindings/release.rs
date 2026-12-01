//! `bindings.release`: give a binding's folders back.
//!
//! Release drops the binding's write claims and stops delivering its events.
//! A hidden space it made is removed once no other binding stands on it,
//! and a hidden source it tracked is removed from the library once nothing
//! stands in it, keeping its catalog on disk. Files are never touched.
//! Releasing a released binding succeeds again.

use std::sync::Arc;

use chrono::Utc;
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{
	caller, claims, declare::release_spaces, events, parse_handle, store, BindingError,
	BindingState, REMOVED,
};
use crate::{
	context::CoreContext,
	infra::{
		action::{error::ActionError, LibraryAction},
		db::entities::{binding, binding_entry},
	},
	library::Library,
	ops::clients::ClientIdentity,
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingReleaseInput {
	/// The handle `bindings.declare` answered.
	pub binding: String,
	/// Fields this daemon does not know, named back in `ignored_fields`.
	#[serde(flatten, default)]
	#[specta(skip)]
	pub unknown: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingReleaseOutput {
	pub released: bool,
	/// Entries whose space no other binding stands on, so nothing watches
	/// them for a binding any more.
	pub entries_unwatched: u32,
	/// Entries whose space another binding, or the owner, still keeps.
	pub entries_kept: u32,
	/// Request fields this daemon does not know and ignored.
	pub ignored_fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BindingReleaseAction {
	input: BindingReleaseInput,
}

impl LibraryAction for BindingReleaseAction {
	type Input = BindingReleaseInput;
	type Output = BindingReleaseOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let client = caller(&context, ClientIdentity::current()).await?;
		if library.id() != client.library_id {
			return Err(BindingError::invalid(
				"library",
				"a client works only in the library it registered in",
			)
			.into());
		}
		let id = parse_handle(&self.input.binding).ok_or(BindingError::NotFound)?;
		let binding = store::owned(library.db().conn(), client.id, id)
			.await
			.map_err(BindingError::from)?
			.ok_or(BindingError::NotFound)?;
		let mut output = release(&library, &context, &binding).await?;
		output.ignored_fields = super::ignored_fields(&self.input.unknown);
		Ok(output)
	}

	fn action_kind(&self) -> &'static str {
		"bindings.release"
	}
}

crate::register_library_action!(BindingReleaseAction, "bindings.release");

/// Release `binding`, whichever client asked.
pub async fn release(
	library: &Arc<Library>,
	context: &Arc<CoreContext>,
	binding: &binding::Model,
) -> Result<BindingReleaseOutput, BindingError> {
	let one_declare = claims::DECLARES.lock().await;
	let released = release_held(library, context, binding).await;
	drop(one_declare);
	events::reload(context, library).await;
	crate::ops::backup::bindings::sync_in_background(context, library);
	released
}

/// [`release`] for a caller that holds [`claims::DECLARES`]. Cleanup runs
/// under the lock too, so no declare can take up a space between the check
/// that nothing stands on it and its removal.
async fn release_held(
	library: &Arc<Library>,
	context: &Arc<CoreContext>,
	binding: &binding::Model,
) -> Result<BindingReleaseOutput, BindingError> {
	let db = library.db().conn();
	let entries = store::entries(db, binding.uuid).await?;
	if BindingState::parse(&binding.state) == BindingState::Released && entries.is_empty() {
		return Ok(BindingReleaseOutput {
			released: true,
			entries_unwatched: 0,
			entries_kept: 0,
			ignored_fields: Vec::new(),
		});
	}
	let now = Utc::now();
	let mut active: binding::ActiveModel = binding.clone().into();
	active.state = Set(BindingState::Released.as_str().to_string());
	active.released_at = Set(Some(now));
	active.updated_at = Set(now);
	active.update(db).await?;
	binding_entry::Entity::update_many()
		.col_expr(
			binding_entry::Column::State,
			sea_orm::sea_query::Expr::value(REMOVED),
		)
		.col_expr(
			binding_entry::Column::UpdatedAt,
			sea_orm::sea_query::Expr::value(now),
		)
		.filter(binding_entry::Column::BindingId.eq(binding.uuid))
		.exec(db)
		.await?;

	let mut unwatched = 0;
	for entry in &entries {
		if !store::space_in_use(db, entry.space_id, &[])
			.await
			.unwrap_or(true)
		{
			unwatched += 1;
		}
	}
	let leaving: Vec<(Uuid, Uuid)> = entries
		.iter()
		.map(|entry| (entry.space_id, entry.source_id))
		.collect();
	release_spaces(library, context, &leaving).await;
	tracing::info!(binding = %super::handle(binding.uuid), "A binding was released");
	Ok(BindingReleaseOutput {
		released: true,
		entries_unwatched: unwatched,
		entries_kept: entries.len() as u32 - unwatched,
		ignored_fields: Vec::new(),
	})
}

/// Release every live binding of `client_id` that holds an entry under
/// `root`, or all of them when `root` is None. Called when the owner takes
/// a root back or revokes the client.
pub async fn release_under_root(
	context: &Arc<CoreContext>,
	library: &Arc<Library>,
	client_id: Uuid,
	root: Option<&str>,
) -> Result<usize, BindingError> {
	let db = library.db().conn();
	let one_declare = claims::DECLARES.lock().await;
	let mut released = 0;
	for binding in store::all(db, Some(client_id)).await? {
		if BindingState::parse(&binding.state) != BindingState::Active {
			continue;
		}
		let affected = match root {
			None => true,
			Some(root) => store::entries(db, binding.uuid)
				.await?
				.iter()
				.any(|entry| crate::ops::clients::within(&entry.path, root)),
		};
		if affected {
			release_held(library, context, &binding).await?;
			released += 1;
		}
	}
	drop(one_declare);
	events::reload(context, library).await;
	crate::ops::backup::bindings::sync_in_background(context, library);
	Ok(released)
}
