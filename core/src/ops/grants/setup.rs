//! What an agent needs to connect with a grant from this daemon: the MCP
//! endpoint's URL, whether it is on, the skill `get_skill` returns, what a
//! writable grant can never touch, and what a mount of the grant can do.
//!
//! The app mints a grant and then shows setup for it. It reads the URL here
//! rather than from the raw `agent_mcp.listen` setting so it shows the
//! address the endpoint actually binds, as the CLI's `--print-mcp-config`
//! does.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;

use super::protect::ProtectedEverywhere;
use crate::{
	config::{AgentMcpConfig, AppConfig},
	context::CoreContext,
	infra::query::{CoreQuery, QueryError, QueryResult},
	service::agent_mcp::{listen_addr, url, MCP_PATH, SKILL},
};

#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
pub struct GrantSetupInput {}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct GrantSetupOutput {
	/// Whether the daemon is configured to serve the agent MCP endpoint.
	/// Turning it on takes effect after a restart.
	pub endpoint_enabled: bool,
	/// The URL MCP clients connect to, such as `http://127.0.0.1:7765/mcp`.
	pub mcp_url: String,
	/// The URL `sd mount` takes: the endpoint's root, without `/mcp`.
	pub mount_url: String,
	/// Whether the endpoint listens on this computer only, so another
	/// machine cannot reach it.
	pub loopback_only: bool,
	/// Whether `agent_mcp.mount_writes` is on. A mount writes back only
	/// when this is on, the grant can write, and the mount runs on this
	/// computer against a loopback endpoint.
	pub mount_writes: bool,
	/// What every writable grant is refused.
	pub protected: ProtectedEverywhere,
	/// The guide the endpoint's `get_skill` tool returns, in Markdown.
	pub skill: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrantSetupQuery;

impl CoreQuery for GrantSetupQuery {
	type Input = GrantSetupInput;
	type Output = GrantSetupOutput;

	fn from_input(_input: Self::Input) -> QueryResult<Self> {
		Ok(Self)
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		_session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let data_dir = context.data_dir.clone();
		let config = tokio::task::spawn_blocking(move || AppConfig::load_from(&data_dir))
			.await
			.map_err(|e| QueryError::Internal(e.to_string()))?
			.map_err(|e| QueryError::Internal(format!("load config: {e}")))?;
		Ok(setup(&config.agent_mcp))
	}
}

fn setup(config: &AgentMcpConfig) -> GrantSetupOutput {
	let mcp_url = mcp_url(config);
	GrantSetupOutput {
		endpoint_enabled: config.enabled,
		mount_url: mcp_url
			.strip_suffix(MCP_PATH)
			.unwrap_or(&mcp_url)
			.to_string(),
		mcp_url,
		loopback_only: loopback_only(config),
		mount_writes: config.mount_writes,
		protected: ProtectedEverywhere::get(),
		skill: SKILL.to_string(),
	}
}

/// Whether the endpoint `config` describes binds loopback, judged the way
/// [`mcp_url`] is: a listen setting the endpoint would refuse means the
/// default address, which is loopback.
fn loopback_only(config: &AgentMcpConfig) -> bool {
	listen_addr(&config.listen).map_or(true, |addr| addr.ip().is_loopback())
}

/// The URL for the endpoint `config` describes: https when a certificate and
/// key are set. A listen setting the endpoint would refuse falls back to the
/// default address, which is where it binds once the setting is fixed.
pub fn mcp_url(config: &AgentMcpConfig) -> String {
	let tls = config.tls_cert.is_some() && config.tls_key.is_some();
	url(&config.listen, tls, &config.host_names)
}

crate::register_core_query!(GrantSetupQuery, "grants.setup");

#[cfg(test)]
mod tests {
	use super::{mcp_url, setup, AgentMcpConfig};
	use crate::ops::grants::{
		protect::{Protection, DEFAULT_PATTERNS},
		scope::{protected_component, PROTECTED_NAMES},
	};

	fn listening(listen: &str) -> AgentMcpConfig {
		AgentMcpConfig {
			listen: listen.to_string(),
			..AgentMcpConfig::default()
		}
	}

	#[test]
	fn url_names_the_bound_address() {
		assert_eq!(
			mcp_url(&listening("127.0.0.1:7765")),
			"http://127.0.0.1:7765/mcp"
		);
		assert_eq!(
			mcp_url(&listening("localhost:9000")),
			"http://127.0.0.1:9000/mcp"
		);
		assert_eq!(
			mcp_url(&listening("0.0.0.0:7765")),
			"http://127.0.0.1:7765/mcp"
		);
	}

	#[test]
	fn url_uses_https_when_tls_is_configured() {
		let config = AgentMcpConfig {
			tls_cert: Some("cert.pem".into()),
			tls_key: Some("key.pem".into()),
			..listening("127.0.0.1:7765")
		};
		assert_eq!(mcp_url(&config), "https://127.0.0.1:7765/mcp");
	}

	#[test]
	fn mount_url_is_the_endpoint_root() {
		let output = setup(&listening("127.0.0.1:7765"));
		assert_eq!(output.mount_url, "http://127.0.0.1:7765");
		assert!(output.loopback_only);
		assert!(!output.mount_writes);
	}

	#[test]
	fn a_wider_listener_is_not_loopback_only() {
		let config = AgentMcpConfig {
			host_names: vec!["nas.example".to_string()],
			mount_writes: true,
			..listening("192.168.1.20:7765")
		};
		let output = setup(&config);
		assert_eq!(output.mount_url, "http://nas.example:7765");
		assert!(!output.loopback_only);
		assert!(output.mount_writes);
	}

	#[test]
	fn setup_shows_exactly_what_is_protected() {
		let output = setup(&AgentMcpConfig::default());
		assert_eq!(output.protected.names, PROTECTED_NAMES);
		assert_eq!(output.protected.patterns, DEFAULT_PATTERNS);
		for name in &output.protected.names {
			assert!(
				protected_component(std::path::Path::new(name)).is_some(),
				"{name} is listed but not protected"
			);
		}
		let root = std::path::Path::new("/space");
		for sample in [
			".env",
			"app/.env.local",
			".github/workflows/ci.yml",
			"GEMINI.md",
		] {
			assert!(
				Protection::builtin(root)
					.find_below(std::path::Path::new(sample))
					.is_some(),
				"{sample} is not protected"
			);
		}
	}

	#[test]
	fn the_skill_names_everything_protected() {
		let output = setup(&AgentMcpConfig::default());
		let protected = output.protected;
		for item in protected.names.iter().chain(&protected.patterns) {
			assert!(
				output.skill.contains(item.as_str()),
				"the skill does not mention {item}"
			);
		}
	}
}
