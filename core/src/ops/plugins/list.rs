//! `plugins.list`: report which compiled features and runtimes are enabled in this binary.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
	context::CoreContext,
	infra::{
		api::SessionContext,
		query::{CoreQuery, QueryResult},
	},
	plugins::{collect_plugins, enabled_features, is_enabled, PluginInfo},
};

#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
pub struct ListPluginsInput {
	/// Whether disabled capabilities are included in `plugins` (defaults to true).
	#[serde(default)]
	pub include_disabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ListPluginsOutput {
	pub plugins: Vec<PluginInfo>,
	pub enabled_features: Vec<String>,
	pub wasm_supported: bool,
}

pub struct ListPluginsQuery {
	include_disabled: bool,
}

impl CoreQuery for ListPluginsQuery {
	type Input = ListPluginsInput;
	type Output = ListPluginsOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self {
			include_disabled: input.include_disabled.unwrap_or(true),
		})
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		_session: SessionContext,
	) -> QueryResult<Self::Output> {
		let mut plugins = collect_plugins(&context).await;
		if !self.include_disabled {
			plugins.retain(|plugin| plugin.enabled);
		}
		Ok(ListPluginsOutput {
			plugins,
			enabled_features: enabled_features(),
			wasm_supported: is_enabled("wasm"),
		})
	}
}

crate::register_core_query!(ListPluginsQuery, "plugins.list");
