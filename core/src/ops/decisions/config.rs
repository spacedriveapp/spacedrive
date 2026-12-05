//! `decisions.schemas.list` and `decisions.backend.configure`: which
//! decisions exist and which local model answers them.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;

use super::{
	backend::{local_endpoint, DEFAULT_OLLAMA_ENDPOINT, DEFAULT_OLLAMA_MODEL},
	schema::{load_registry, user_schema_dir, RegisteredSchema},
};
use crate::{
	context::CoreContext,
	infra::{
		action::{error::ActionError, LibraryAction},
		query::{LibraryQuery, QueryError, QueryResult},
	},
	library::{
		config::{DecisionBackendKind, DecisionSettings},
		Library,
	},
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DecisionSchemasInput {}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DecisionSchemasOutput {
	pub schemas: Vec<RegisteredSchema>,
	/// Where `*.json` schema files are read from.
	pub user_schema_dir: PathBuf,
	pub backend: DecisionBackendStatus,
}

/// The library's backend with its defaults filled in.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DecisionBackendStatus {
	pub backend: DecisionBackendKind,
	pub endpoint: String,
	pub model: String,
}

impl From<DecisionSettings> for DecisionBackendStatus {
	fn from(settings: DecisionSettings) -> Self {
		Self {
			backend: settings.backend,
			endpoint: settings
				.endpoint
				.unwrap_or_else(|| DEFAULT_OLLAMA_ENDPOINT.to_string()),
			model: settings
				.model
				.unwrap_or_else(|| DEFAULT_OLLAMA_MODEL.to_string()),
		}
	}
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionSchemasQuery;

impl LibraryQuery for DecisionSchemasQuery {
	type Input = DecisionSchemasInput;
	type Output = DecisionSchemasOutput;

	fn from_input(_input: Self::Input) -> QueryResult<Self> {
		Ok(Self)
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let library_id = session
			.current_library_id
			.ok_or_else(|| QueryError::Internal("No library in session".to_string()))?;
		let library = context
			.libraries()
			.await
			.get_library(library_id)
			.await
			.ok_or(QueryError::LibraryNotFound(library_id))?;
		Ok(DecisionSchemasOutput {
			schemas: load_registry(&context.data_dir).await,
			user_schema_dir: user_schema_dir(&context.data_dir),
			backend: library.config().await.settings.ai.decisions.into(),
		})
	}
}

crate::register_library_query!(DecisionSchemasQuery, "decisions.schemas.list");

/// Each named field replaces the stored one; `reset` puts every field back
/// to its default first.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DecisionBackendConfigureInput {
	#[serde(default)]
	pub backend: Option<DecisionBackendKind>,
	/// Base URL of the local runtime. Must be a loopback address.
	#[serde(default)]
	pub endpoint: Option<String>,
	#[serde(default)]
	pub model: Option<String>,
	#[serde(default)]
	pub reset: bool,
}

pub struct DecisionBackendConfigureAction {
	input: DecisionBackendConfigureInput,
}

impl LibraryAction for DecisionBackendConfigureAction {
	type Input = DecisionBackendConfigureInput;
	type Output = DecisionBackendStatus;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if let Some(endpoint) = &input.endpoint {
			local_endpoint(endpoint).map_err(|e| e.to_string())?;
		}
		if input.model.as_deref().is_some_and(|m| m.trim().is_empty()) {
			return Err("the model name is empty".into());
		}
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		_context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let input = self.input;
		library
			.update_config(|config| {
				let settings = &mut config.settings.ai.decisions;
				if input.reset {
					*settings = DecisionSettings::default();
				}
				if let Some(backend) = input.backend {
					settings.backend = backend;
				}
				if let Some(endpoint) = input.endpoint {
					settings.endpoint = Some(endpoint);
				}
				if let Some(model) = input.model {
					settings.model = Some(model.trim().to_string());
				}
			})
			.await
			.map_err(|e| ActionError::Internal(e.to_string()))?;
		Ok(library.config().await.settings.ai.decisions.into())
	}

	fn action_kind(&self) -> &'static str {
		"decisions.backend.configure"
	}
}

crate::register_library_action!(
	DecisionBackendConfigureAction,
	"decisions.backend.configure"
);
