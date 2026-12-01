//! # Binding protocol discovery
//!
//! `bindings.protocol` tells a harness which protocol version this daemon
//! speaks and which binding ops it serves, before it calls any of them. The
//! feature list is read from the op registry rather than written by hand, so
//! the daemon can never advertise an op it does not register.
//!
//! The query needs no binding and answers the owner and registered clients
//! alike. Like every other client op it answers `unavailable` while
//! `agent_bindings.enabled` is off, which is also how a harness learns it has
//! to ask the user to turn the feature on.
//!
//! ## Example
//! ```rust,ignore
//! use sd_core::ops::bindings::protocol::{ProtocolInput, ProtocolQuery};
//!
//! let output = ProtocolQuery::from_input(ProtocolInput::default())?
//! 	.execute(context, session)
//! 	.await?;
//! assert_eq!(output.protocol_version, 1);
//! ```

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
	context::CoreContext,
	infra::{
		api::SessionContext,
		query::{CoreQuery, QueryError, QueryResult},
		wire::registry::{CORE_ACTIONS, CORE_QUERIES, LIBRARY_ACTIONS, LIBRARY_QUERIES},
	},
};

/// The newest binding protocol major version this daemon speaks.
pub const PROTOCOL_VERSION: u32 = 1;

/// The oldest major version this daemon still serves.
pub const MIN_SUPPORTED_VERSION: u32 = 1;

/// Every feature name the protocol defines, each the suffix of one
/// `bindings.*` op. A name is advertised only once its op is registered.
pub const KNOWN_FEATURES: &[&str] = &[
	"declare",
	"release",
	"status",
	"events",
	"list",
	"snapshot",
	"take_authority",
	"grant",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
pub struct ProtocolInput {
	/// The protocol major version the caller speaks. Absent means 1.
	#[serde(default)]
	pub protocol_version: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ProtocolOutput {
	/// The newest protocol major version the daemon speaks.
	pub protocol_version: u32,
	/// The oldest protocol major version the daemon still serves.
	pub min_supported: u32,
	/// The daemon's release version, for diagnostics only.
	pub daemon_version: String,
	/// The binding ops this daemon serves, by feature name.
	pub features: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtocolQuery {
	input: ProtocolInput,
}

/// The feature names whose `bindings.<name>` op is registered.
pub fn registered_features() -> Vec<String> {
	KNOWN_FEATURES
		.iter()
		.filter(|feature| is_registered(&format!("bindings.{feature}")))
		.map(|feature| feature.to_string())
		.collect()
}

fn is_registered(name: &str) -> bool {
	let query = format!("query:{name}");
	let action = format!("action:{name}.input");
	CORE_QUERIES.contains_key(query.as_str())
		|| LIBRARY_QUERIES.contains_key(query.as_str())
		|| CORE_ACTIONS.contains_key(action.as_str())
		|| LIBRARY_ACTIONS.contains_key(action.as_str())
}

/// Refuse a caller that asked for a major version this daemon cannot speak.
pub fn check_version(requested: Option<u32>) -> Result<(), String> {
	match requested {
		Some(version) if !(MIN_SUPPORTED_VERSION..=PROTOCOL_VERSION).contains(&version) => {
			Err(format!(
				"unsupported_version: protocol {version} is not served; this daemon speaks {MIN_SUPPORTED_VERSION} to {PROTOCOL_VERSION} (max {PROTOCOL_VERSION})"
			))
		}
		_ => Ok(()),
	}
}

impl CoreQuery for ProtocolQuery {
	type Input = ProtocolInput;
	type Output = ProtocolOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		_session: SessionContext,
	) -> QueryResult<Self::Output> {
		if !crate::ops::clients::enabled(&context).await {
			return Err(QueryError::InvalidInput(crate::ops::clients::unavailable()));
		}
		check_version(self.input.protocol_version).map_err(QueryError::InvalidInput)?;
		Ok(ProtocolOutput {
			protocol_version: PROTOCOL_VERSION,
			min_supported: MIN_SUPPORTED_VERSION,
			daemon_version: env!("CARGO_PKG_VERSION").to_string(),
			features: registered_features(),
		})
	}
}

crate::register_core_query!(ProtocolQuery, "bindings.protocol");

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn absent_and_current_versions_are_served() {
		assert!(check_version(None).is_ok());
		assert!(check_version(Some(PROTOCOL_VERSION)).is_ok());
	}

	#[test]
	fn versions_outside_the_window_name_the_maximum() {
		for version in [0, PROTOCOL_VERSION + 1] {
			let error = check_version(Some(version)).unwrap_err();
			assert!(error.starts_with("unsupported_version:"), "{error}");
			assert!(
				error.contains(&format!("(max {PROTOCOL_VERSION})")),
				"{error}"
			);
		}
	}

	#[test]
	fn only_registered_ops_are_advertised() {
		for feature in registered_features() {
			assert!(KNOWN_FEATURES.contains(&feature.as_str()));
			assert!(is_registered(&format!("bindings.{feature}")));
		}
		assert!(!registered_features().iter().any(|f| f == "protocol"));
	}
}
