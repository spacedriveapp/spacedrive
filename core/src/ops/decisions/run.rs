//! `decisions.run`: ask one schema about files and folders on this device.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{
	backend,
	job::DecisionJob,
	schema::{find_schema, load_registry, DecisionSubject},
};
use crate::{
	context::CoreContext,
	domain::SdPath,
	infra::{
		action::{error::ActionError, LibraryAction},
		job::types::JobPriority,
	},
	library::Library,
	ops::sources::registry,
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DecisionRunInput {
	/// Files and folders on this device. A folder is read at any depth,
	/// hidden files left out.
	pub paths: Vec<SdPath>,
	/// The id of a schema `decisions.schemas.list` returns.
	pub schema: String,
	/// Ask again even where a current answer exists.
	#[serde(default)]
	pub force: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DecisionRunOutput {
	/// One job per source the paths fall in that has work. Empty when every
	/// file already has a current answer.
	pub job_ids: Vec<Uuid>,
	pub schema: String,
	pub schema_version: u32,
	/// The backend and model that will answer, such as `ollama/clef-flash`.
	pub model: String,
	/// Files, or groups of copies, the jobs will ask about: those without a
	/// current answer, or under `force`, every one in scope.
	pub pending: u32,
}

#[derive(Debug, Clone)]
pub struct DecisionRunAction {
	input: DecisionRunInput,
}

impl LibraryAction for DecisionRunAction {
	type Input = DecisionRunInput;
	type Output = DecisionRunOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if input.paths.is_empty() {
			return Err("name at least one file or folder".into());
		}
		for path in &input.paths {
			local_path(path)?;
		}
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let Some(schema) = find_schema(&context.data_dir, &self.input.schema).await else {
			let known: Vec<String> = load_registry(&context.data_dir)
				.await
				.into_iter()
				.map(|registered| registered.schema.id)
				.collect();
			return Err(ActionError::InvalidInput(format!(
				"no decision schema '{}'; known schemas: {}",
				self.input.schema,
				known.join(", ")
			)));
		};
		let settings = library.config().await.settings.ai.decisions;
		let backend = backend::from_settings(&settings)
			.map_err(|error| ActionError::InvalidInput(error.to_string()))?;

		let index = context.volume_index();
		let mut by_root: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
		for path in &self.input.paths {
			let path = local_path(path).map_err(ActionError::InvalidInput)?;
			let not_tracked = || {
				ActionError::InvalidInput(format!(
					"{} is not under a source tracked on this device",
					path.display()
				))
			};
			let (source_id, _) = index
				.source_reached_by(&path)
				.await
				.ok_or_else(not_tracked)?;
			registry::get(library.db().conn(), source_id)
				.await
				.map_err(|_| not_tracked())?;
			let root = index.source_root(source_id).ok_or_else(not_tracked)?;
			// Copies are found through content identity, which a source
			// that reads no file contents does not have.
			if schema.subject == DecisionSubject::DuplicateGroup
				&& !index
					.source_config(source_id)
					.is_some_and(|config| config.identify_content)
			{
				return Err(ActionError::InvalidInput(format!(
					"{} does not read file contents, so it has no duplicates to decide",
					root.display()
				)));
			}
			if let Some(reason) = index.dispatch_refusal(&root) {
				return Err(ActionError::InvalidInput(reason));
			}
			let under = relative_under(&root, &path).await.ok_or_else(not_tracked)?;
			by_root.entry(root).or_default().push(under);
		}

		let model = backend.model();
		let mut pending = 0u64;
		let mut job_ids = Vec::with_capacity(by_root.len());
		for (root, mut targets) in by_root {
			targets.sort();
			targets.dedup();
			let store = index.store_for(&root).await.ok_or_else(|| {
				ActionError::Internal("the source has no store on this device".into())
			})?;
			let decisions = store
				.decision_index()
				.await
				.map_err(|e| ActionError::Internal(e.to_string()))?;
			// A forced run asks again about every answer written so far, and
			// each old answer stays until its replacement lands.
			let asked_before = if self.input.force {
				decisions
					.force_cutoff(&schema.id)
					.await
					.map_err(|e| ActionError::Internal(e.to_string()))?
			} else {
				0
			};
			let mut root_pending = 0u64;
			for under in &targets {
				let scope = sd_store::DecisionScope {
					schema: &schema.id,
					schema_version: i64::from(schema.version),
					model: &model,
					extensions: &schema.extensions,
					under,
					asked_before,
				};
				root_pending += match schema.subject {
					DecisionSubject::File => decisions.pending_count(&scope).await,
					DecisionSubject::DuplicateGroup => {
						decisions.pending_duplicate_count(&scope).await
					}
				}
				.map_err(|e| ActionError::Internal(e.to_string()))?;
			}
			pending += root_pending;
			if root_pending == 0 {
				continue;
			}
			let handle = library
				.jobs()
				.dispatch_with_priority(
					DecisionJob::new(root, targets, schema.id.clone(), asked_before),
					JobPriority::LOW,
					None,
				)
				.await?;
			job_ids.push(handle.id().0);
		}
		Ok(DecisionRunOutput {
			job_ids,
			schema: schema.id,
			schema_version: schema.version,
			model,
			pending: u32::try_from(pending).unwrap_or(u32::MAX),
		})
	}

	fn action_kind(&self) -> &'static str {
		"decisions.run"
	}
}

crate::register_library_action!(DecisionRunAction, "decisions.run");

/// An absolute path on this device, without parent traversal.
pub(super) fn local_path(path: &SdPath) -> Result<PathBuf, String> {
	let local = path
		.as_local_path()
		.ok_or("decisions run on files on this device")?;
	if !local.is_absolute()
		|| local
			.components()
			.any(|part| matches!(part, Component::ParentDir))
	{
		return Err("the path must be absolute, without parent traversal".into());
	}
	Ok(local.to_path_buf())
}

/// `path` relative to the source root in the store's spelling, or None when
/// it resolves outside the source.
pub(super) async fn relative_under(root: &Path, path: &Path) -> Option<String> {
	let canonical_root = tokio::fs::canonicalize(root)
		.await
		.unwrap_or_else(|_| root.to_path_buf());
	let canonical = tokio::fs::canonicalize(path).await.ok()?;
	let relative = canonical.strip_prefix(&canonical_root).ok()?;
	Some(
		relative
			.components()
			.map(|component| component.as_os_str().to_string_lossy())
			.collect::<Vec<_>>()
			.join("/"),
	)
}
