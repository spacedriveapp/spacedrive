//! `bindings.declare`: create a binding under a key, or bring it to a new
//! entry list.
//!
//! The same key with the same entries changes nothing and answers the same
//! handle. A changed list updates the binding in place and says what moved.
//! Every entry is checked before anything is written: its shape, its folder,
//! the owner's consent and the write claims of other bindings. A declare
//! that fails any check leaves no binding, entry, space or source behind.

use std::sync::Arc;

use chrono::Utc;
use sea_orm::{
	ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{
	caller, claims, entry_id, events, handle, paths, reuse, store, Backup, BindingError,
	BindingState, EntryInfo, EntrySpec, ACTIVE, MAX_ACTOR_LEN, MAX_BINDINGS, MAX_ENTRIES,
	MAX_KEY_LEN, MAX_REF_LEN, REMOVED,
};
use crate::{
	context::CoreContext,
	domain::SpaceOrigin,
	infra::{
		action::{error::ActionError, LibraryAction},
		db::entities::{binding, binding_entry},
	},
	library::Library,
	ops::clients::{
		gate::{self, RootRequest},
		ClientIdentity,
	},
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingDeclareInput {
	/// The calling client's name. Optional; when given it must match the
	/// credential the connection presented.
	#[serde(default)]
	pub client: Option<String>,
	/// The caller's idempotency key: 1 to 128 bytes of `[A-Za-z0-9._:-]`,
	/// unique per client.
	pub key: String,
	/// The folders, 1 to 64.
	pub entries: Vec<EntrySpec>,
	/// An opaque label for whoever acts through the binding, up to 256
	/// bytes. Stored and shown, never parsed.
	#[serde(default)]
	pub actor: Option<String>,
	/// Fields this daemon does not know, named back in `ignored_fields`.
	#[serde(flatten, default)]
	#[specta(skip)]
	pub unknown: serde_json::Map<String, serde_json::Value>,
}

/// What a declare moved, by entry id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BindingDiff {
	pub added: Vec<String>,
	pub removed: Vec<String>,
	pub changed: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingDeclareOutput {
	/// `bnd_` and the binding's uuid.
	pub binding: String,
	pub epoch: u64,
	/// False when the key already named a binding.
	pub created: bool,
	pub entries: Vec<EntryInfo>,
	pub diff: BindingDiff,
	/// Request fields this daemon does not know and ignored, such as
	/// `entries[0].live`, so a client can tell an unsupported option from
	/// an applied one.
	pub ignored_fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BindingDeclareAction {
	input: BindingDeclareInput,
}

fn charset_ok(value: &str) -> bool {
	value
		.bytes()
		.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// Check everything a declare can know without the disk or the database.
fn check_shape(input: &BindingDeclareInput) -> Result<(), BindingError> {
	if input.key.is_empty() || input.key.len() > MAX_KEY_LEN || !charset_ok(&input.key) {
		return Err(BindingError::invalid(
			"key",
			format!("the key must be 1 to {MAX_KEY_LEN} bytes of A-Z a-z 0-9 . _ : -"),
		));
	}
	if input
		.actor
		.as_ref()
		.is_some_and(|actor| actor.len() > MAX_ACTOR_LEN)
	{
		return Err(BindingError::invalid(
			"actor",
			format!("the actor label is longer than {MAX_ACTOR_LEN} bytes"),
		));
	}
	if input.entries.is_empty() || input.entries.len() > MAX_ENTRIES {
		return Err(BindingError::invalid(
			"entries",
			format!("a binding holds 1 to {MAX_ENTRIES} entries"),
		));
	}
	let mut refs = Vec::new();
	let mut cloud = Vec::new();
	for (index, entry) in input.entries.iter().enumerate() {
		if let Some(entry_ref) = &entry.entry_ref {
			if entry_ref.is_empty() || entry_ref.len() > MAX_REF_LEN || !charset_ok(entry_ref) {
				return Err(BindingError::invalid(
					format!("entries[{index}].ref"),
					format!("a ref must be 1 to {MAX_REF_LEN} bytes of A-Z a-z 0-9 . _ : -"),
				));
			}
			if refs.contains(&entry_ref) {
				return Err(BindingError::invalid(
					format!("entries[{index}].ref"),
					"two entries share one ref",
				));
			}
			refs.push(entry_ref);
		}
		if !entry.path.is_absolute() {
			return Err(BindingError::invalid(
				format!("entries[{index}].path"),
				"the path must be absolute",
			));
		}
		if entry.handoff && entry.backup != Backup::Cloud {
			return Err(BindingError::invalid(
				format!("entries[{index}].handoff"),
				"handoff needs backup \"cloud\"",
			));
		}
		if entry.backup == Backup::Cloud {
			cloud.push(format!("entries[{index}].backup"));
		}
		if entry.handoff {
			cloud.push(format!("entries[{index}].handoff"));
		}
		for (field, globs) in [("scratch", &entry.scratch), ("carry", &entry.carry)] {
			for glob in globs {
				globset::Glob::new(glob).map_err(|e| {
					BindingError::invalid(format!("entries[{index}].{field}"), e.to_string())
				})?;
			}
		}
	}
	if !cloud.is_empty() {
		return Err(BindingError::CloudRequired { fields: cloud });
	}
	Ok(())
}

impl LibraryAction for BindingDeclareAction {
	type Input = BindingDeclareInput;
	type Output = BindingDeclareOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		check_shape(&input).map_err(|e| e.to_string())?;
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
		Ok(declare(&library, &context, &client, self.input).await?)
	}

	fn action_kind(&self) -> &'static str {
		"bindings.declare"
	}
}

crate::register_library_action!(BindingDeclareAction, "bindings.declare");

/// One requested entry, resolved, and the stored entry it continues.
struct Planned {
	spec: EntrySpec,
	resolved: paths::Resolved,
	lineage: Vec<String>,
	existing: Option<binding_entry::Model>,
}

impl Planned {
	/// Whether the stored entry needs a new space: it is new or its folder
	/// moved.
	fn needs_space(&self) -> bool {
		self.existing
			.as_ref()
			.is_none_or(|existing| existing.path != self.resolved.path.to_string_lossy())
	}

	/// Whether anything about the stored entry differs from the request.
	fn changed(&self) -> bool {
		let Some(existing) = &self.existing else {
			return false;
		};
		existing.path != self.resolved.path.to_string_lossy()
			|| existing.entry_ref != self.spec.entry_ref
			|| existing.mode != self.spec.mode.as_str()
			|| existing.backup != self.spec.backup.as_str()
			|| existing.handoff != self.spec.handoff
			|| existing.git != self.spec.git.as_str()
			|| existing.scratch != json_list(&self.spec.scratch)
			|| existing.carry != json_list(&self.spec.carry)
	}
}

/// The request fields this daemon does not know, in request order.
fn ignored(input: &BindingDeclareInput) -> Vec<String> {
	let mut fields: Vec<String> = input.unknown.keys().cloned().collect();
	for (index, entry) in input.entries.iter().enumerate() {
		fields.extend(
			entry
				.unknown
				.keys()
				.map(|key| format!("entries[{index}].{key}")),
		);
	}
	fields
}

fn json_list(globs: &[String]) -> String {
	serde_json::to_string(globs).unwrap_or_else(|_| "[]".to_string())
}

/// Declare `input` for `client` in `library`.
pub async fn declare(
	library: &Arc<Library>,
	context: &Arc<CoreContext>,
	client: &ClientIdentity,
	input: BindingDeclareInput,
) -> Result<BindingDeclareOutput, BindingError> {
	check_shape(&input)?;
	let ignored_fields = ignored(&input);
	if input
		.client
		.as_ref()
		.is_some_and(|name| name != &client.name)
	{
		return Err(BindingError::invalid(
			"client",
			"the client named is not the one this connection authenticated as",
		));
	}

	let mut resolved = Vec::with_capacity(input.entries.len());
	for (index, entry) in input.entries.iter().enumerate() {
		resolved.push(paths::resolve(&entry.path, index).await?);
	}
	for (i, a) in resolved.iter().enumerate() {
		for b in &resolved[i + 1..] {
			if a.path.starts_with(&b.path) || b.path.starts_with(&a.path) {
				return Err(BindingError::invalid(
					"entries",
					"two entries of one binding cannot hold one another",
				));
			}
		}
	}

	let roots: Vec<RootRequest> = input
		.entries
		.iter()
		.zip(&resolved)
		.map(|(entry, resolved)| RootRequest {
			path: resolved.path.clone(),
			mode: entry.mode,
			cloud: false,
		})
		.collect();

	// Consent is checked under the same lock a root's revocation releases
	// bindings under, so a declare either lands before the revocation and
	// is released by it, or sees the root gone.
	let db = library.db().conn();
	let _one_declare = claims::DECLARES.lock().await;
	gate::check(context, library, client, &roots).await?;
	let existing = store::by_key(db, client.id, &input.key).await?;
	let reactivating = existing
		.as_ref()
		.is_none_or(|binding| BindingState::parse(&binding.state) != BindingState::Active);
	if reactivating {
		let live = store::all(db, Some(client.id))
			.await?
			.iter()
			.filter(|b| BindingState::parse(&b.state) == BindingState::Active)
			.count();
		if live >= MAX_BINDINGS {
			return Err(BindingError::Limited {
				limit: "bindings".to_string(),
				message: format!("a client holds at most {MAX_BINDINGS} live bindings"),
			});
		}
	}
	let binding_id = existing.as_ref().map_or_else(Uuid::now_v7, |b| b.uuid);
	let mut stored = match &existing {
		Some(binding) => store::entries(db, binding.uuid).await?,
		None => Vec::new(),
	};

	// An entry continues a stored one by ref, or by path when neither has a
	// ref.
	let mut planned = Vec::with_capacity(input.entries.len());
	for (spec, resolved) in input.entries.into_iter().zip(resolved) {
		let path = resolved.path.to_string_lossy().into_owned();
		let found = stored.iter().position(|entry| match &spec.entry_ref {
			Some(entry_ref) => entry.entry_ref.as_ref() == Some(entry_ref),
			None => entry.entry_ref.is_none() && entry.path == path,
		});
		let existing = found.map(|index| stored.remove(index));
		let lineage = paths::lineage(&resolved.path).await;
		planned.push(Planned {
			spec,
			resolved,
			lineage,
			existing,
		});
	}
	let dropped = stored;

	let wanted: Vec<claims::Wanted<'_>> = planned
		.iter()
		.filter(|plan| plan.spec.mode == crate::ops::clients::RootMode::ReadWrite)
		.map(|plan| claims::Wanted {
			resolved: &plan.resolved,
			lineage: &plan.lineage,
		})
		.collect();
	claims::check(library, Some(binding_id), &wanted).await?;

	let unchanged = existing.as_ref().is_some_and(|binding| {
		BindingState::parse(&binding.state) == BindingState::Active
			&& binding.actor_label == input.actor
	}) && dropped.is_empty()
		&& planned
			.iter()
			.all(|plan| plan.existing.is_some() && !plan.changed());
	if unchanged {
		let binding = existing.expect("checked above");
		let mut entries = Vec::new();
		for plan in &planned {
			entries.push(store::info(context, plan.existing.as_ref().expect("checked")).await);
		}
		return Ok(BindingDeclareOutput {
			binding: handle(binding.uuid),
			epoch: u64::try_from(binding.epoch).unwrap_or_default(),
			created: false,
			entries,
			diff: BindingDiff::default(),
			ignored_fields,
		});
	}

	// Spaces come last, so a refusal above leaves nothing behind. A failure
	// here undoes the spaces and sources this declare made.
	let origin = SpaceOrigin::Client {
		client: client.id,
		binding: binding_id,
	};
	let mut backings = Vec::with_capacity(planned.len());
	for plan in &planned {
		if !plan.needs_space() {
			backings.push(None);
			continue;
		}
		match reuse::back(library, context, &plan.resolved.path, origin).await {
			Ok(backing) => backings.push(Some(backing)),
			Err(error) => {
				undo(library, context, &backings).await;
				return Err(error);
			}
		}
	}

	let written = write(
		library,
		client,
		binding_id,
		existing.as_ref(),
		&input.key,
		input.actor.clone(),
		&planned,
		&backings,
		&dropped,
	)
	.await;
	let (binding, rows, diff) = match written {
		Ok(written) => written,
		Err(error) => {
			undo(library, context, &backings).await;
			return Err(error);
		}
	};
	// Entries this declare dropped or moved leave their old spaces. This
	// runs under the declare lock, so no other declare can pick up a space
	// between the check that nothing stands on it and its removal.
	let mut leaving: Vec<(Uuid, Uuid)> = dropped
		.iter()
		.map(|entry| (entry.space_id, entry.source_id))
		.collect();
	for (plan, backing) in planned.iter().zip(&backings) {
		if let (Some(old), Some(_)) = (&plan.existing, backing) {
			leaving.push((old.space_id, old.source_id));
		}
	}
	release_spaces(library, context, &leaving).await;
	drop(_one_declare);
	events::reload(context, library).await;
	crate::ops::backup::bindings::sync_in_background(context, library);

	let mut entries = Vec::with_capacity(rows.len());
	for row in &rows {
		entries.push(store::info(context, row).await);
	}
	tracing::info!(
		client = %client.name,
		binding = %handle(binding.uuid),
		entries = entries.len(),
		"A client declared a binding"
	);
	Ok(BindingDeclareOutput {
		binding: handle(binding.uuid),
		epoch: u64::try_from(binding.epoch).unwrap_or_default(),
		created: existing.is_none(),
		entries,
		diff,
		ignored_fields,
	})
}

/// Undo the spaces and sources a failed declare made.
async fn undo(
	library: &Arc<Library>,
	context: &Arc<CoreContext>,
	backings: &[Option<reuse::Backing>],
) {
	for backing in backings.iter().flatten() {
		if backing.created_space {
			reuse::discard_space(library, context, backing.space_id).await;
		}
		if backing.created_source {
			reuse::discard_source(library, context, backing.source_id).await;
		}
	}
}

/// Retire what entries left, where no live entry stands on it any more: a
/// hidden space a client declared, and a hidden source once nothing stands
/// in it. Whichever binding created them, the last one to leave retires
/// them. Callers hold [`claims::DECLARES`].
pub(super) async fn release_spaces(
	library: &Arc<Library>,
	context: &Arc<CoreContext>,
	leaving: &[(Uuid, Uuid)],
) {
	let db = library.db().conn();
	for (space_id, source_id) in leaving {
		if !store::space_in_use(db, *space_id, &[])
			.await
			.unwrap_or(true)
		{
			// Marked before the delete, which commits before its cleanup
			// can fail, and cleared only if the space is still there.
			crate::ops::backup::bindings::retired(*space_id);
			if !reuse::discard_space(library, context, *space_id).await
				&& crate::ops::spaces::store::find(library, context, *space_id)
					.await
					.is_ok()
			{
				crate::ops::backup::bindings::unretired(*space_id);
			}
		}
		if !store::source_in_use(db, *source_id, &[])
			.await
			.unwrap_or(true)
		{
			reuse::discard_source(library, context, *source_id).await;
		}
	}
}

/// Write the binding and its entries in one transaction.
#[allow(clippy::too_many_arguments)]
async fn write(
	library: &Library,
	client: &ClientIdentity,
	binding_id: Uuid,
	existing: Option<&binding::Model>,
	key: &str,
	actor: Option<String>,
	planned: &[Planned],
	backings: &[Option<reuse::Backing>],
	dropped: &[binding_entry::Model],
) -> Result<(binding::Model, Vec<binding_entry::Model>, BindingDiff), BindingError> {
	let now = Utc::now();
	let txn = library.db().conn().begin().await?;
	let binding = match existing {
		Some(binding) => {
			let mut active: binding::ActiveModel = binding.clone().into();
			active.actor_label = Set(actor);
			active.state = Set(BindingState::Active.as_str().to_string());
			active.released_at = Set(None);
			active.updated_at = Set(now);
			active.update(&txn).await?
		}
		None => {
			binding::ActiveModel {
				uuid: Set(binding_id),
				client_id: Set(client.id),
				key: Set(key.to_string()),
				actor_label: Set(actor),
				epoch: Set(0),
				event_seq: Set(0),
				state: Set(BindingState::Active.as_str().to_string()),
				created_at: Set(now),
				updated_at: Set(now),
				released_at: Set(None),
				..Default::default()
			}
			.insert(&txn)
			.await?
		}
	};

	let mut diff = BindingDiff::default();
	for entry in dropped {
		binding_entry::Entity::update_many()
			.col_expr(
				binding_entry::Column::State,
				sea_orm::sea_query::Expr::value(REMOVED),
			)
			.col_expr(
				binding_entry::Column::UpdatedAt,
				sea_orm::sea_query::Expr::value(now),
			)
			.filter(binding_entry::Column::Id.eq(entry.id))
			.exec(&txn)
			.await?;
		diff.removed.push(entry_id(entry.uuid));
	}

	let mut rows = Vec::with_capacity(planned.len());
	for (plan, backing) in planned.iter().zip(backings) {
		let path = plan.resolved.path.to_string_lossy().into_owned();
		let row = match (&plan.existing, backing) {
			(Some(existing), backing) => {
				let changed = plan.changed();
				let mut active: binding_entry::ActiveModel = existing.clone().into();
				active.entry_ref = Set(plan.spec.entry_ref.clone());
				active.path = Set(path);
				active.identity = Set(plan.resolved.identity.clone());
				active.mode = Set(plan.spec.mode.as_str().to_string());
				active.backup = Set(plan.spec.backup.as_str().to_string());
				active.handoff = Set(plan.spec.handoff);
				active.git = Set(plan.spec.git.as_str().to_string());
				active.scratch = Set(json_list(&plan.spec.scratch));
				active.carry = Set(json_list(&plan.spec.carry));
				if let Some(backing) = backing {
					active.space_id = Set(backing.space_id);
					active.source_id = Set(backing.source_id);
					active.relative = Set(backing.relative.clone());
					active.reused_space = Set(backing.reused);
					active.created_space = Set(backing.created_space);
					active.created_source = Set(backing.created_source);
				}
				if changed {
					active.updated_at = Set(now);
					diff.changed.push(entry_id(existing.uuid));
				}
				active.update(&txn).await?
			}
			(None, Some(backing)) => {
				let id = Uuid::now_v7();
				diff.added.push(entry_id(id));
				binding_entry::ActiveModel {
					uuid: Set(id),
					binding_id: Set(binding.uuid),
					entry_ref: Set(plan.spec.entry_ref.clone()),
					path: Set(path),
					identity: Set(plan.resolved.identity.clone()),
					mode: Set(plan.spec.mode.as_str().to_string()),
					backup: Set(plan.spec.backup.as_str().to_string()),
					handoff: Set(plan.spec.handoff),
					git: Set(plan.spec.git.as_str().to_string()),
					scratch: Set(json_list(&plan.spec.scratch)),
					carry: Set(json_list(&plan.spec.carry)),
					space_id: Set(backing.space_id),
					source_id: Set(backing.source_id),
					relative: Set(backing.relative.clone()),
					reused_space: Set(backing.reused),
					created_space: Set(backing.created_space),
					created_source: Set(backing.created_source),
					state: Set(ACTIVE.to_string()),
					created_at: Set(now),
					updated_at: Set(now),
					..Default::default()
				}
				.insert(&txn)
				.await?
			}
			(None, None) => {
				return Err(BindingError::Internal(
					"a new entry has no space".to_string(),
				))
			}
		};
		rows.push(row);
	}
	txn.commit().await?;
	if existing.is_none() {
		diff = BindingDiff::default();
	}
	Ok((binding, rows, diff))
}
