//! `bindings.events`: the changes inside a binding's entries, one cursor
//! across all of them.
//!
//! Every change the space event log records is offered here. A change under
//! an entry's folder becomes a binding event with a path relative to that
//! entry, numbered by the binding's own sequence. Events outside every entry
//! never reach the binding, even inside a wider space it reuses. A cursor is
//! `<log>-<seq>`; one from another binding, from the future, or older than
//! what is kept answers `reset` with the current position.
//!
//! Events are kept for the shortest of 30 days and the retention of every
//! space behind the binding, and at most 10,000 per binding, so a binding
//! never keeps a path longer than its space keeps it.

use std::{
	collections::HashMap,
	sync::{Arc, LazyLock},
	time::Duration,
};

use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use sea_orm::{
	ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder,
	QuerySelect,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::Notify;
use uuid::Uuid;

use super::{
	caller, entry_id, parse_handle, store, BindingError, DEFAULT_EVENT_LIMIT, EVENT_RETENTION_DAYS,
	MAX_EVENTS, MAX_EVENT_LIMIT, MAX_WAIT_MS,
};
use crate::{
	context::CoreContext,
	infra::{
		api::SessionContext,
		db::entities::{binding, binding_event},
		query::{LibraryQuery, QueryResult},
	},
	library::Library,
	ops::spaces::events::inside,
};

/// What a binding event is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BindingEventKind {
	/// A file or folder under an entry changed.
	Changed,
	/// Reserved for snapshots of the binding.
	Snapshotted,
	/// Reserved for authority passing to another device.
	AuthorityMoved,
	/// Reserved for a conflict on return.
	Conflict,
	/// Something went wrong for the binding.
	Error,
}

impl BindingEventKind {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Changed => "changed",
			Self::Snapshotted => "snapshotted",
			Self::AuthorityMoved => "authority_moved",
			Self::Conflict => "conflict",
			Self::Error => "error",
		}
	}

	pub fn parse(value: &str) -> Self {
		match value {
			"snapshotted" => Self::Snapshotted,
			"authority_moved" => Self::AuthorityMoved,
			"conflict" => Self::Conflict,
			"error" => Self::Error,
			_ => Self::Changed,
		}
	}
}

/// One event as a client sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BindingEvent {
	/// Resume after this event by passing it as `cursor`.
	pub cursor: String,
	pub at: DateTime<Utc>,
	pub kind: BindingEventKind,
	/// The entry, `ent_` and its uuid.
	pub entry: Option<String>,
	/// `create`, `mkdir`, `modify`, `delete` or `move`.
	pub op: Option<String>,
	/// Relative to the entry root, `/`-separated.
	pub path: Option<String>,
	/// Where a move landed, relative to the entry root.
	pub to_path: Option<String>,
	/// The binding's actor label when the change came through it.
	pub actor: Option<String>,
	/// What made the change: `agent_write`, `app_op`, `watcher`, `restore`
	/// or `copy_in`.
	pub origin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingEventsInput {
	pub binding: String,
	/// The `next_cursor` or an event's `cursor` from an earlier call. None
	/// starts at the current position with no replay.
	#[serde(default)]
	pub cursor: Option<String>,
	/// Most events to answer, 100 by default and at most 1,000.
	#[serde(default)]
	pub limit: Option<u32>,
	/// How long to wait for a first event, in milliseconds, at most 60,000.
	/// 0, the default, answers at once.
	#[serde(default)]
	pub wait_ms: Option<u64>,
	/// Fields this daemon does not know, named back in `ignored_fields`.
	#[serde(flatten, default, skip_serializing)]
	#[specta(skip)]
	pub unknown: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingEventsOutput {
	pub events: Vec<BindingEvent>,
	pub next_cursor: String,
	/// The cursor could not be resumed from; `next_cursor` is the current
	/// position and nothing before it is answered.
	pub reset: bool,
	/// Request fields this daemon does not know and ignored.
	pub ignored_fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BindingEventsQuery {
	input: BindingEventsInput,
}

impl LibraryQuery for BindingEventsQuery {
	type Input = BindingEventsInput;
	type Output = BindingEventsOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: SessionContext,
	) -> QueryResult<Self::Output> {
		let client = caller(&context, session.client.clone()).await?;
		let library = context
			.libraries()
			.await
			.get_library(client.library_id)
			.await
			.ok_or(crate::infra::query::QueryError::LibraryNotFound(
				client.library_id,
			))?;
		let id = parse_handle(&self.input.binding).ok_or(BindingError::NotFound)?;
		store::owned(library.db().conn(), client.id, id)
			.await
			.map_err(BindingError::from)?
			.ok_or(BindingError::NotFound)?;
		let mut output = read(&library, id, &self.input).await?;
		output.ignored_fields = super::ignored_fields(&self.input.unknown);
		Ok(output)
	}
}

crate::register_library_query!(BindingEventsQuery, "bindings.events");

/// The log name in a binding's cursors.
fn log_of(binding: Uuid) -> String {
	binding.simple().to_string()[20..].to_string()
}

fn cursor(binding: Uuid, seq: i64) -> String {
	format!("{}-{seq}", log_of(binding))
}

/// The sequence number a cursor of `binding` names, or None when it is
/// another log's or not a cursor.
fn parse_cursor(binding: Uuid, cursor: &str) -> Option<i64> {
	let (log, seq) = cursor.rsplit_once('-')?;
	(log == log_of(binding)).then_some(())?;
	seq.parse().ok().filter(|seq: &i64| *seq >= 0)
}

/// Answer a page of `binding`'s events after `input.cursor`, waiting up to
/// `wait_ms` for the first.
pub async fn read(
	library: &Library,
	binding_id: Uuid,
	input: &BindingEventsInput,
) -> Result<BindingEventsOutput, BindingError> {
	let db = library.db().conn();
	// Expiry runs on every read, so a quiet or released binding never
	// answers events older than it keeps.
	prune(
		library,
		binding_id,
		retention_of(library.id(), binding_id),
		None,
	)
	.await?;
	let limit = input
		.limit
		.unwrap_or(DEFAULT_EVENT_LIMIT)
		.clamp(1, MAX_EVENT_LIMIT) as u64;
	let deadline = tokio::time::Instant::now()
		+ Duration::from_millis(input.wait_ms.unwrap_or(0).min(MAX_WAIT_MS));
	let current = current_seq(library, binding_id).await?;

	let after = match &input.cursor {
		None => current,
		Some(text) => {
			let oldest = binding_event::Entity::find()
				.filter(binding_event::Column::BindingId.eq(binding_id))
				.order_by_asc(binding_event::Column::Seq)
				.one(db)
				.await?
				.map_or(current + 1, |event| event.seq);
			match parse_cursor(binding_id, text) {
				Some(seq) if seq <= current && seq + 1 >= oldest => seq,
				_ => {
					return Ok(BindingEventsOutput {
						events: Vec::new(),
						next_cursor: cursor(binding_id, current),
						reset: true,
						ignored_fields: Vec::new(),
					})
				}
			}
		}
	};

	loop {
		let notified = WAKE.notified();
		tokio::pin!(notified);
		notified.as_mut().enable();
		let rows = binding_event::Entity::find()
			.filter(binding_event::Column::BindingId.eq(binding_id))
			.filter(binding_event::Column::Seq.gt(after))
			.order_by_asc(binding_event::Column::Seq)
			.limit(limit)
			.all(db)
			.await?;
		if !rows.is_empty() || tokio::time::Instant::now() >= deadline {
			let next = rows.last().map_or(after, |row| row.seq);
			return Ok(BindingEventsOutput {
				events: rows
					.into_iter()
					.map(|row| BindingEvent {
						cursor: cursor(binding_id, row.seq),
						at: row.at,
						kind: BindingEventKind::parse(&row.kind),
						entry: row.entry_id.map(entry_id),
						op: row.op,
						path: row.path,
						to_path: row.to_path,
						actor: row.actor_label,
						origin: row.origin,
					})
					.collect(),
				next_cursor: cursor(binding_id, next),
				reset: false,
				ignored_fields: Vec::new(),
			});
		}
		let _ = tokio::time::timeout_at(deadline, notified).await;
	}
}

async fn current_seq(library: &Library, binding_id: Uuid) -> Result<i64, BindingError> {
	Ok(store::find(library.db().conn(), binding_id)
		.await?
		.ok_or(BindingError::NotFound)?
		.event_seq)
}

/// Wakes every waiting events call when any binding gains an event; each
/// re-reads its own.
static WAKE: Notify = Notify::const_new();

/// Held while an event is numbered and written, so numbers never repeat.
static WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// One active entry as the fan-out needs it.
#[derive(Debug, Clone)]
struct Watch {
	binding: Uuid,
	entry: Uuid,
	source_id: Uuid,
	/// The entry's folder relative to the source root.
	relative: String,
	actor: Option<String>,
	/// The shortest retention of the binding's spaces and the event cap.
	retention_days: i64,
}

/// Active entries by library.
static WATCHES: LazyLock<RwLock<HashMap<Uuid, Vec<Watch>>>> = LazyLock::new(Default::default);

/// Read a library's active entries again, after a declare or release and
/// when the library opens.
pub async fn reload(context: &CoreContext, library: &Library) {
	let live = match store::live_entries(library.db().conn()).await {
		Ok(live) => live,
		Err(error) => {
			tracing::warn!(library = %library.id(), %error, "could not read the bindings to watch");
			return;
		}
	};
	// Reading spaces opens every source store, so a library with no live
	// binding skips it and leaves the stores exactly as restored.
	let spaces = if live.is_empty() {
		Vec::new()
	} else {
		crate::ops::spaces::store::all(library, context)
			.await
			.unwrap_or_default()
	};
	let retention = |space_id: Uuid| {
		spaces
			.iter()
			.find(|space| space.id == space_id)
			.map_or(EVENT_RETENTION_DAYS, |space| {
				i64::from(space.retention_days).min(EVENT_RETENTION_DAYS)
			})
	};
	let mut shortest: HashMap<Uuid, i64> = HashMap::new();
	for (binding, entry) in &live {
		let days = retention(entry.space_id);
		shortest
			.entry(binding.uuid)
			.and_modify(|kept| *kept = (*kept).min(days))
			.or_insert(days);
	}
	let watches = live
		.into_iter()
		.map(|(binding, entry)| Watch {
			binding: binding.uuid,
			entry: entry.uuid,
			source_id: entry.source_id,
			relative: entry.relative,
			actor: binding.actor_label,
			retention_days: shortest
				.get(&binding.uuid)
				.copied()
				.unwrap_or(EVENT_RETENTION_DAYS),
		})
		.collect();
	WATCHES.write().insert(library.id(), watches);

	// Released bindings gain no events and may never be read again, so
	// whatever passed the longest retention goes here.
	let cutoff = Utc::now() - chrono::Duration::days(EVENT_RETENTION_DAYS);
	if let Err(error) = binding_event::Entity::delete_many()
		.filter(binding_event::Column::At.lt(cutoff))
		.exec(library.db().conn())
		.await
	{
		tracing::warn!(library = %library.id(), %error, "could not prune binding events");
	}
	for (binding, days) in shortest {
		if days < EVENT_RETENTION_DAYS {
			if let Err(error) = prune(library, binding, days, None).await {
				tracing::warn!(%binding, %error, "could not prune binding events");
			}
		}
	}
}

/// One change the space event log recorded, in source-relative paths.
pub struct Observed<'a> {
	pub source_id: Uuid,
	pub op: &'a str,
	pub path: &'a str,
	/// Where a move inside one space landed.
	pub to: Option<&'a str>,
	pub origin: &'a str,
}

/// Offer a recorded change to every binding with an entry around it.
pub async fn follow(context: &CoreContext, change: Observed<'_>) {
	let matched: Vec<(Uuid, Watch, binding_event::ActiveModel)> = {
		let watches = WATCHES.read();
		watches
			.iter()
			.flat_map(|(library, watches)| watches.iter().map(move |w| (*library, w)))
			.filter(|(_, watch)| watch.source_id == change.source_id)
			.filter_map(|(library, watch)| {
				let from = inside(&watch.relative, change.path);
				let to = change.to.and_then(|to| inside(&watch.relative, to));
				let (op, path, to_path) = match (change.op, from, to) {
					("move", Some(from), Some(to)) => ("move", from, Some(to)),
					("move", Some(from), None) => ("delete", from, None),
					("move", None, Some(to)) => ("create", to, None),
					(op, Some(from), _) => (op, from, None),
					_ => return None,
				};
				let event = binding_event::ActiveModel {
					binding_id: Set(watch.binding),
					entry_id: Set(Some(watch.entry)),
					kind: Set(BindingEventKind::Changed.as_str().to_string()),
					op: Set(Some(op.to_string())),
					path: Set(Some(path.to_string())),
					to_path: Set(to_path.map(str::to_string)),
					actor_label: Set(watch
						.actor
						.clone()
						.filter(|_| change.origin == "agent_write")),
					origin: Set(Some(change.origin.to_string())),
					..Default::default()
				};
				Some((library, watch.clone(), event))
			})
			.collect()
	};
	if matched.is_empty() {
		return;
	}
	let libraries = context.libraries().await;
	for (library_id, watch, event) in matched {
		let Some(library) = libraries.get_library(library_id).await else {
			continue;
		};
		if let Err(error) = append(&library, &watch, event).await {
			tracing::warn!(binding = %watch.binding, %error, "could not record a binding event");
		}
	}
	WAKE.notify_waiters();
}

async fn append(
	library: &Library,
	watch: &Watch,
	mut event: binding_event::ActiveModel,
) -> Result<(), sea_orm::DbErr> {
	let db = library.db().conn();
	let _one_write = WRITES.lock().await;
	let Some(row) = binding::Entity::find()
		.filter(binding::Column::Uuid.eq(watch.binding))
		.one(db)
		.await?
	else {
		return Ok(());
	};
	let seq = row.event_seq + 1;
	let mut active: binding::ActiveModel = row.into();
	active.event_seq = Set(seq);
	active.update(db).await?;
	let now = Utc::now();
	event.seq = Set(seq);
	event.at = Set(now);
	event.insert(db).await?;
	if seq % 100 == 0 {
		prune(library, watch.binding, watch.retention_days, Some(seq)).await?;
	}
	Ok(())
}

/// How many days `binding` keeps its events: the shortest retention of its
/// spaces, or the default once it holds none.
fn retention_of(library: Uuid, binding: Uuid) -> i64 {
	WATCHES
		.read()
		.get(&library)
		.and_then(|watches| {
			watches
				.iter()
				.filter(|watch| watch.binding == binding)
				.map(|watch| watch.retention_days)
				.min()
		})
		.unwrap_or(EVENT_RETENTION_DAYS)
}

/// Drop `binding`'s events older than `days`, and beyond the cap below
/// `last` when given.
async fn prune(
	library: &Library,
	binding: Uuid,
	days: i64,
	last: Option<i64>,
) -> Result<(), sea_orm::DbErr> {
	let cutoff = Utc::now() - chrono::Duration::days(days.max(1));
	let mut expired = binding_event::Column::At.lt(cutoff);
	if let Some(last) = last {
		expired = expired.or(binding_event::Column::Seq.lte(last - MAX_EVENTS));
	}
	binding_event::Entity::delete_many()
		.filter(binding_event::Column::BindingId.eq(binding))
		.filter(expired)
		.exec(library.db().conn())
		.await?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_cursor_resumes_only_in_its_own_log() {
		let one = Uuid::now_v7();
		let two = Uuid::new_v4();
		assert_eq!(parse_cursor(one, &cursor(one, 7)), Some(7));
		assert_eq!(parse_cursor(two, &cursor(one, 7)), None);
		assert_eq!(parse_cursor(one, "nonsense"), None);
		assert_eq!(parse_cursor(one, &format!("{}--1", log_of(one))), None);
	}
}
