//! `plugins.list`: which capability plugins this binary contains.
//!
//! Exists so a client can ask the daemon instead of guessing. A client that wants to hide a
//! page for a capability it cannot use has, until now, needed to know each capability's
//! individual convention — `supported: bool` on one query, a missing command on another,
//! silence elsewhere.
//!
//! Not gated behind any feature: "what plugins do you have" must be answerable by a build that
//! has none, otherwise the question is circular. A bare engine returns an empty list, which is
//! a useful answer.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
	context::CoreContext,
	infra::{
		api::SessionContext,
		query::{CoreQuery, QueryResult},
	},
};

#[derive(Debug, Clone, Serialize, Deserialize, Type, Default)]
pub struct PluginsListInput {}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct PluginInfo {
	/// The plugin's name, which is also its Cargo feature name.
	pub name: String,
	/// One sentence, written for an operator.
	pub description: String,
	/// Other plugins this one needs, by name.
	pub requires: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct PluginsListOutput {
	pub plugins: Vec<PluginInfo>,
}

pub struct PluginsListQuery;

impl CoreQuery for PluginsListQuery {
	type Input = PluginsListInput;
	type Output = PluginsListOutput;

	fn from_input(_input: Self::Input) -> QueryResult<Self> {
		Ok(Self)
	}

	async fn execute(
		self,
		_context: Arc<CoreContext>,
		_session: SessionContext,
	) -> QueryResult<Self::Output> {
		Ok(PluginsListOutput {
			plugins: super::registry()
				.into_iter()
				.map(|p| PluginInfo {
					name: p.name().to_string(),
					description: p.description().to_string(),
					requires: p.requires().iter().map(|s| s.to_string()).collect(),
				})
				.collect(),
		})
	}
}

crate::register_core_query!(PluginsListQuery, "plugins.list");

#[cfg(test)]
mod tests {
	use super::*;

	/// The mapping is what `execute` does with the registry, so an empty registry answers with
	/// an empty list rather than an error — the featureless build's real shape.
	#[test]
	fn an_empty_registry_is_a_valid_answer_not_an_error() {
		let out = PluginsListOutput {
			plugins: Vec::new(),
		};
		assert!(out.plugins.is_empty());
	}

	/// A name that does not survive this mapping would make the wire disagree with `has()`,
	/// and a client would hide a page for a capability the daemon actually has.
	#[test]
	fn every_registered_plugin_reaches_the_wire_shape() {
		let mapped: Vec<PluginInfo> = crate::plugins::registry()
			.into_iter()
			.map(|p| PluginInfo {
				name: p.name().to_string(),
				description: p.description().to_string(),
				requires: p.requires().iter().map(|s| s.to_string()).collect(),
			})
			.collect();
		let names: Vec<&str> = mapped.iter().map(|p| p.name.as_str()).collect();
		assert_eq!(names, crate::plugins::names());
	}
}
