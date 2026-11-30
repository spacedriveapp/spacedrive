//! `spaces.copy_in`: copy one outside file into a space.

use std::{
	path::{Path, PathBuf},
	sync::Arc,
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{
	provenance,
	stage::{self, StageError},
};
use crate::{
	context::CoreContext,
	infra::action::{error::ActionError, LibraryAction},
	library::Library,
	ops::{
		actors,
		agent_write::{create_in, Fill, WriteTurn},
		grants::protect::Protection,
		spaces::{
			events::{self, Attribution, Origin},
			store, versioning,
		},
	},
	service::network::protocol::staged_receive::{StagedReceive, JOURNAL_DIR},
};

/// The folder a copy lands in when the caller names no destination.
pub const COPY_IN_FOLDER: &str = "inbox";

/// The longest caller label a copy stores.
const MAX_ACTOR_LABEL: usize = 200;

/// What happens when the destination is taken.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CopyInConflict {
	/// Land beside it under a conflict name and keep both.
	#[default]
	Rename,
	/// Refuse and write nothing.
	Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SpaceCopyInInput {
	/// The space to copy into.
	pub id: Uuid,
	/// The absolute path of a regular file outside the space.
	pub source: PathBuf,
	/// Where to put the copy, relative to the space root and `/`-separated.
	/// Defaults to `inbox/<file name>`.
	#[serde(default)]
	pub dest: Option<String>,
	#[serde(default)]
	pub on_conflict: Option<CopyInConflict>,
	/// Copy what a symbolic link points to. Off, a link is refused.
	#[serde(default)]
	pub follow_symlink: bool,
	/// A label for who asked, stored with the provenance as given.
	#[serde(default)]
	pub actor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SpaceCopyInOutput {
	/// Where the copy landed, relative to the space that holds it: the
	/// destination, or a conflict name beside it.
	pub path: String,
	/// BLAKE3 of the copied bytes, hex.
	pub content_hash: String,
	pub size: u64,
	/// Whether the destination was taken and the copy got a conflict name.
	pub conflict: bool,
	/// Pass to `files.undo` to remove the copy.
	pub undo: Option<Uuid>,
	/// The copy's row in `spaces.provenance`.
	pub provenance_id: Uuid,
	/// The `spaces.changes` entry that recorded the copy.
	pub event_seq: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaceCopyInAction {
	input: SpaceCopyInInput,
}

impl LibraryAction for SpaceCopyInAction {
	type Input = SpaceCopyInInput;
	type Output = SpaceCopyInOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if !input.source.is_absolute() {
			return Err("the source must be an absolute path".to_string());
		}
		if input
			.actor
			.as_ref()
			.is_some_and(|label| label.chars().count() > MAX_ACTOR_LABEL)
		{
			return Err(format!(
				"the actor label is at most {MAX_ACTOR_LABEL} characters"
			));
		}
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let input = self.input;
		let space = store::find(&library, &context, input.id)
			.await
			.map_err(ActionError::InvalidInput)?;
		let person = actors::this_person(&library, &context)
			.await
			.map_err(ActionError::Internal)?;

		let source = resolve_source(&input.source, input.follow_symlink)
			.await
			.map_err(ActionError::InvalidInput)?;
		let dest = match input.dest {
			Some(dest) => dest.trim_matches('/').to_string(),
			None => {
				let name = input.source.file_name().ok_or_else(|| {
					ActionError::InvalidInput("the source has no file name".to_string())
				})?;
				format!("{COPY_IN_FOLDER}/{}", name.to_string_lossy())
			}
		};
		let scope = versioning::person_scope(library.id(), &space, person, &dest)
			.await
			.map_err(ActionError::InvalidInput)?;
		if source.starts_with(&scope.root) {
			return Err(ActionError::InvalidInput(
				"the source is already inside this space; move it instead".to_string(),
			));
		}
		if let Some(name) = Protection::of(&context, &scope.path, library.id())
			.await
			.find()
		{
			return Err(ActionError::InvalidInput(format!(
				"{name} is protected in this space; copy the file under another name"
			)));
		}
		let fail_on_conflict = input.on_conflict.unwrap_or_default() == CopyInConflict::Fail;
		let taken = |path: &Path| std::fs::symlink_metadata(path).is_ok();
		if fail_on_conflict && taken(&scope.path) {
			return Err(ActionError::InvalidInput(format!("{dest} already exists")));
		}

		// Staged beside the space root rather than the destination, so no
		// folder is made before the write's turn records it.
		let staged = StagedReceive::create(
			&scope.root.join("copy-in"),
			Some(&context.data_dir.join(JOURNAL_DIR)),
		)
		.await
		.map_err(|e| ActionError::Internal(format!("could not stage the copy: {e}")))?;
		let partial = staged.path().to_path_buf();
		let copied = {
			let (source, partial) = (source.clone(), partial.clone());
			tokio::task::spawn_blocking(move || stage::copy_stable(&source, &partial))
				.await
				.map_err(|e| ActionError::Internal(e.to_string()))?
		}
		.map_err(|error| match error {
			StageError::Io(_) => ActionError::Internal(error.to_string()),
			_ => ActionError::InvalidInput(error.to_string()),
		})?;

		let turn = WriteTurn::take(Default::default()).await;
		if fail_on_conflict && taken(&scope.path) {
			return Err(ActionError::InvalidInput(format!("{dest} already exists")));
		}
		let who = Attribution {
			origin: Origin::CopyIn,
			actor: person,
			grant: None,
			undo: None,
			library: Some(library.id()),
		};
		let fill = Fill::With(Box::new(move |into: PathBuf| {
			Box::pin(async move {
				tokio::task::spawn_blocking(move || move_staged(&partial, &into))
					.await
					.map_err(|e| e.to_string())?
					.map_err(|e| format!("place the staged copy: {e}"))
			})
		}));
		let outcome = create_in(&context, &scope, who, fill, &turn)
			.await
			.map_err(|e| ActionError::InvalidInput(e.to_string()))?;
		drop(staged);

		let landed = scope.root.join(&outcome.state.path);
		let at = events::space_of(&context, &landed, Some(library.id()))
			.await
			.ok_or_else(|| {
				ActionError::Internal("the copy landed outside every space".to_string())
			})?;
		let content_hash = outcome.state.content_hash.clone().unwrap_or(copied.hash);
		let event_seq = event_of(&context, &at, outcome.undo).await;
		let device = context
			.device_manager
			.device_id()
			.map_err(|e| ActionError::Internal(format!("no device identity: {e}")))?;
		let stamp = store::stamp(&context).map_err(ActionError::Internal)?;
		let row = sd_store::ProvenanceRow {
			uuid: Uuid::now_v7(),
			space_uuid: at.space_id,
			path: at.path.clone(),
			content_hash: content_hash.clone(),
			size: i64::try_from(copied.source.size).unwrap_or(i64::MAX),
			kind: Origin::CopyIn.as_str().to_string(),
			from_path: source.to_string_lossy().into_owned(),
			from_device: device,
			from_size: i64::try_from(copied.source.size).unwrap_or(i64::MAX),
			from_modified_ns: copied.source.modified_ns,
			from_inode: copied
				.source
				.inode
				.and_then(|inode| i64::try_from(inode).ok()),
			copied_at: Utc::now().to_rfc3339(),
			actor_id: person,
			actor_label: input.actor,
			consent: "user".to_string(),
			event_seq,
			undo_id: outcome.undo,
			state: sd_store::provenance::KEPT.to_string(),
			updated_hlc: stamp.hlc,
			origin_device: stamp.device_uuid,
		};
		// The copy has landed and is journaled, so a failure here says where
		// it is and how to undo it rather than leaving it unexplained.
		if let Err(error) = provenance::record(&context, at.source_id, &row).await {
			let undo = outcome
				.undo
				.map(|id| format!("; undo it with files.undo {id}"))
				.unwrap_or_default();
			return Err(ActionError::Internal(format!(
				"copied to {} but {error}{undo}",
				at.path
			)));
		}
		drop(turn);

		Ok(SpaceCopyInOutput {
			path: at.path,
			content_hash,
			size: copied.source.size,
			conflict: outcome.conflict,
			undo: outcome.undo,
			provenance_id: row.uuid,
			event_seq,
		})
	}

	fn action_kind(&self) -> &'static str {
		"spaces.copy_in"
	}
}

crate::register_library_action!(SpaceCopyInAction, "spaces.copy_in");

/// The file a copy reads: `source` itself, or with `follow` the file a link
/// at `source` resolves to. Messages never name the path, since an error can
/// reach a log.
async fn resolve_source(source: &Path, follow: bool) -> Result<PathBuf, String> {
	let metadata = tokio::fs::symlink_metadata(source)
		.await
		.map_err(|e| format!("the source cannot be read: {}", e.kind()))?;
	if metadata.file_type().is_symlink() && !follow {
		return Err(
			"the source is a symbolic link; pass follow_symlink to copy the file it points to"
				.to_string(),
		);
	}
	let resolved = tokio::fs::canonicalize(source)
		.await
		.map_err(|e| format!("the source cannot be resolved: {}", e.kind()))?;
	let target = tokio::fs::metadata(&resolved)
		.await
		.map_err(|e| format!("the source cannot be read: {}", e.kind()))?;
	if !target.is_file() {
		return Err("the source is not a regular file".to_string());
	}
	Ok(resolved)
}

/// Put the staged copy where the write path wants its new bytes. Both sit on
/// the space's volume, so this is a rename; a destination on another mount
/// inside the space gets a copy instead.
fn move_staged(staged: &Path, into: &Path) -> std::io::Result<()> {
	match std::fs::rename(staged, into) {
		Ok(()) => Ok(()),
		Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
			std::fs::copy(staged, into).map(drop)
		}
		Err(error) => Err(error),
	}
}

/// The event the write path recorded for the copy, found by the undo id they
/// share.
async fn event_of(context: &CoreContext, at: &events::InSpace, undo: Option<Uuid>) -> Option<i64> {
	let log = events::log_of(context, at.source_id, at.space_id).await?;
	let recent = log
		.read(&sd_store::EventQuery {
			cursor: None,
			newest: true,
			path: Some(at.path.clone()),
			limit: 8,
		})
		.await
		.ok()?;
	recent
		.into_iter()
		.find(|event| {
			event.origin == Origin::CopyIn.as_str()
				&& event.op == "create"
				&& event.path == at.path
				&& (undo.is_none() || event.undo_id == undo)
		})
		.map(|event| event.seq)
}
