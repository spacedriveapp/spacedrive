//! Remote operation dispatch between paired devices.
//!
//! Carries one Wire method call — the same `{method, library_id, payload}`
//! envelope the local daemon socket speaks — to a paired device, executes it
//! there through the same operation registries, and returns the JSON result.
//! This is what lets a client say `--device titan` and have the op run where
//! the data lives.
//!
//! One request per bidirectional stream, `[u32 BE length][rmp_serde]` frames,
//! mirroring the byterange protocol. Only paired devices are served: pairing
//! is the trust boundary, and a paired device already reads source bytes over
//! byterange, so operating the daemon is the same trust tier made explicit.
//!
//! Pairing does not lend a device this one's agent grants. The ops that
//! mint, extend or revoke a grant, and the ones that write through one, are
//! refused from a peer: a paired device that could mint a read-write grant
//! here could write anything the grant gate is meant to bound. The agent
//! write ops are allowed only for a device the owner opted in, and grant
//! minting never is. Restoring or deleting a library and resetting all data
//! administer this device, so they are refused too, as are supervising its
//! processes and installing software on it. See [`peer_access`].

use crate::common::redact::redact_secrets;
use crate::context::CoreContext;
use crate::infra::wire::registry::op_name;
use crate::service::network::core::REMOTE_OPS_ALPN;
use crate::service::network::device::registry::DeviceRegistry;
use async_trait::async_trait;
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::RwLock;
use uuid::Uuid;

pub const REMOTE_OPS_PROTOCOL_NAME: &str = "remote_ops";

/// Requests are method names and inputs; responses are whole query results.
/// A source listing with hundreds of rows fits easily, a runaway frame does
/// not.
const MAX_FRAME: u32 = 16 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub enum RemoteOpRequest {
	/// One Wire method call, answered by one `Ok` or `Err` frame.
	Call {
		method: String,
		/// A library on the *serving* device. `None` lets the server resolve
		/// its own open library, since a caller cannot know a peer's library
		/// ids without asking first.
		library_id: Option<Uuid>,
		payload: serde_json::Value,
	},
	/// The serving device's log bus, streamed as `Log` frames until either
	/// side drops the stream. The filter runs on the serving side so quiet
	/// subscriptions cost no transfer.
	SubscribeLogs {
		filter: Option<crate::infra::daemon::types::LogFilter>,
	},
}

#[derive(Debug, Serialize, Deserialize)]
pub enum RemoteOpResponse {
	Ok(serde_json::Value),
	Err(String),
	Log(crate::infra::event::log_emitter::LogMessage),
}

async fn write_frame<W, T>(stream: &mut W, msg: &T) -> anyhow::Result<()>
where
	W: AsyncWrite + Unpin,
	T: Serialize,
{
	let payload = rmp_serde::to_vec(msg)?;
	if payload.len() as u32 > MAX_FRAME {
		anyhow::bail!("frame of {} bytes exceeds limit", payload.len());
	}
	stream.write_u32(payload.len() as u32).await?;
	stream.write_all(&payload).await?;
	Ok(())
}

async fn read_frame<R, T>(stream: &mut R) -> anyhow::Result<T>
where
	R: AsyncRead + Unpin,
	T: for<'de> Deserialize<'de>,
{
	let len = stream.read_u32().await?;
	if len > MAX_FRAME {
		anyhow::bail!("frame of {len} bytes exceeds limit");
	}
	let mut buf = vec![0u8; len as usize];
	stream.read_exact(&mut buf).await?;
	Ok(rmp_serde::from_slice(&buf)?)
}

/// Execute one operation on a paired device and return its JSON result.
pub async fn call(
	context: &Arc<CoreContext>,
	device_id: Uuid,
	method: &str,
	library_id: Option<Uuid>,
	payload: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
	let networking = context
		.networking
		.read()
		.await
		.clone()
		.ok_or_else(|| anyhow::anyhow!("networking service not available"))?;

	let node_id = {
		let registry = networking.device_registry();
		let registry = registry.read().await;
		registry
			.get_node_by_device(device_id)
			.ok_or_else(|| anyhow::anyhow!("device {device_id} is not connected"))?
	};
	let endpoint = networking
		.endpoint()
		.ok_or_else(|| anyhow::anyhow!("networking endpoint not available"))?
		.clone();

	let connection = endpoint
		.connect(iroh::EndpointAddr::new(node_id), REMOTE_OPS_ALPN)
		.await
		.map_err(|e| anyhow::anyhow!("connect failed: {e}"))?;
	let (mut send, mut recv) = connection
		.open_bi()
		.await
		.map_err(|e| anyhow::anyhow!("open_bi failed: {e}"))?;

	write_frame(
		&mut send,
		&RemoteOpRequest::Call {
			method: method.to_string(),
			library_id,
			payload,
		},
	)
	.await?;
	let _ = send.finish();

	match read_frame(&mut recv).await? {
		RemoteOpResponse::Ok(value) => Ok(value),
		RemoteOpResponse::Err(err) => Err(anyhow::anyhow!("{err}")),
		RemoteOpResponse::Log(_) => Err(anyhow::anyhow!("unexpected log frame for a call")),
	}
}

/// A paired device's live log stream. Dropping it closes the stream and the
/// serving side's forwarding task with it.
pub struct RemoteLogStream {
	recv: iroh::endpoint::RecvStream,
	// Keeps the connection and our half-closed send side alive for the
	// stream's lifetime.
	_connection: iroh::endpoint::Connection,
}

impl RemoteLogStream {
	/// The next log message, or `None` once the serving side closes.
	pub async fn next(&mut self) -> Option<crate::infra::event::log_emitter::LogMessage> {
		loop {
			match read_frame(&mut self.recv).await {
				Ok(RemoteOpResponse::Log(msg)) => return Some(msg),
				Ok(RemoteOpResponse::Err(err)) => {
					tracing::warn!("remote log stream refused: {err}");
					return None;
				}
				Ok(RemoteOpResponse::Ok(_)) => continue,
				Err(_) => return None,
			}
		}
	}
}

/// Subscribe to a paired device's logs, filtered on the serving side.
pub async fn subscribe_logs(
	context: &Arc<CoreContext>,
	device_id: Uuid,
	filter: Option<crate::infra::daemon::types::LogFilter>,
) -> anyhow::Result<RemoteLogStream> {
	let networking = context
		.networking
		.read()
		.await
		.clone()
		.ok_or_else(|| anyhow::anyhow!("networking service not available"))?;

	let node_id = {
		let registry = networking.device_registry();
		let registry = registry.read().await;
		registry
			.get_node_by_device(device_id)
			.ok_or_else(|| anyhow::anyhow!("device {device_id} is not connected"))?
	};
	let endpoint = networking
		.endpoint()
		.ok_or_else(|| anyhow::anyhow!("networking endpoint not available"))?
		.clone();

	let connection = endpoint
		.connect(iroh::EndpointAddr::new(node_id), REMOTE_OPS_ALPN)
		.await
		.map_err(|e| anyhow::anyhow!("connect failed: {e}"))?;
	let (mut send, recv) = connection
		.open_bi()
		.await
		.map_err(|e| anyhow::anyhow!("open_bi failed: {e}"))?;

	write_frame(&mut send, &RemoteOpRequest::SubscribeLogs { filter }).await?;
	let _ = send.finish();

	Ok(RemoteLogStream {
		recv,
		_connection: connection,
	})
}

/// How a paired device's call to one method is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerAccess {
	/// Runs, under the trust pairing already gives.
	Open,
	/// Runs only for a device whose owner turned on remote agent writes.
	AgentWrite,
	/// Never runs from a peer.
	Refused,
}

/// Ops that write through an agent grant. They still need a valid
/// read-write grant token, and run from a peer only when that device is
/// opted in.
pub const PEER_AGENT_WRITES: &[&str] = &[
	"agent.write_file",
	"agent.make_dir",
	"agent.move",
	"agent.delete",
];

/// Ops a peer may never call. Minting, extending or revoking a grant is the
/// owner's act on this device. Undo and restore write through the same
/// change path as the agent ops with no grant at all. The opt-in itself
/// would let a peer grant itself writes. Restoring or deleting a library and
/// resetting all data administer this device rather than its files, so they
/// run only from this device. So do supervising its processes, reading
/// their status and logs, and installing software on it.
pub const PEER_REFUSED: &[&str] = &[
	"grants.create",
	"grants.extend",
	"grants.revoke",
	"files.undo",
	"spaces.restore",
	"network.device.agent_writes",
	"libraries.restore",
	"libraries.delete",
	"core.reset",
	"processes.register",
	"processes.start",
	"processes.stop",
	"processes.list",
	"processes.logs",
	"tools.install",
	"adapters.update",
	"cli.install",
	"cli.uninstall",
];

/// What follows the operation's name in every refusal. The calling daemon
/// tells a refusal from a failure by it, so changing it makes older devices
/// report refusals as failures.
const NOT_FROM_A_PEER: &str = " is not allowed from a peer";

/// How the calling daemon starts the error for a call the other device
/// refused. A client matches on it to show a refusal.
pub const REFUSED_BY: &str = "refused by ";

/// The error a refused peer gets for `method`.
fn refusal(method: &str) -> String {
	let name = op_name(method);
	match peer_access(method) {
		PeerAccess::Refused => format!("{name}{NOT_FROM_A_PEER}; run it on that device"),
		// The owner can open these to a peer, so the remedy is not to move.
		PeerAccess::AgentWrite | PeerAccess::Open => format!("{name}{NOT_FROM_A_PEER}"),
	}
}

/// `text` with its control characters escaped. Another device wrote it, and
/// clients print it to a terminal.
fn escape_controls(text: &str) -> String {
	text.chars()
		.flat_map(|c| {
			let escaped = c.is_control().then(|| c.escape_default());
			let plain = escaped.is_none().then_some(c);
			escaped.into_iter().flatten().chain(plain)
		})
		.collect()
}

/// The error a client sees when its call to `method` on `target` came back
/// as `error`. A refusal reads as one, not as a failed connection. Devices
/// from before refusals named the operation send the whole method instead.
pub fn forwarded_error(target: &str, method: &str, error: &str) -> String {
	// Redact first: an escape's backslash would end a URL's userinfo early.
	let error = escape_controls(&redact_secrets(error));
	let refused = [op_name(method), method].iter().any(|name| {
		error
			.strip_prefix(name)
			.is_some_and(|rest| rest.starts_with(NOT_FROM_A_PEER))
	});
	if refused {
		format!("{REFUSED_BY}'{target}': {error}")
	} else {
		format!("remote operation on '{target}' failed: {error}")
	}
}

/// Reads under the guarded prefixes that a peer may make.
pub const PEER_READS: &[&str] = &[
	"agent.stat",
	"grants.list",
	"grants.audit",
	"grants.setup",
	"processes.leases",
];

/// Ops under these prefixes act for a registered client on this device or
/// manage those clients, so none of them runs for a peer.
pub const PEER_CLOSED_PREFIXES: &[&str] = &["clients.", "bindings."];

/// Every op under these prefixes must be listed above. One that is not is
/// refused, so a new grant, agent or process op is closed to peers until
/// someone decides otherwise.
pub const PEER_GUARDED_PREFIXES: &[&str] = &["agent.", "grants.", "processes."];

/// Classify a wire method for a call from a paired device.
///
/// Only actions are guarded. Validation and preview handlers read over an
/// action's input and change nothing.
pub fn peer_access(method: &str) -> PeerAccess {
	let name = op_name(method);
	if PEER_CLOSED_PREFIXES
		.iter()
		.any(|prefix| name.starts_with(prefix))
	{
		return PeerAccess::Refused;
	}
	let is_action = method.starts_with("action:");
	if PEER_REFUSED.contains(&name) && is_action {
		return PeerAccess::Refused;
	}
	if PEER_AGENT_WRITES.contains(&name) && is_action {
		return PeerAccess::AgentWrite;
	}
	let guarded = PEER_GUARDED_PREFIXES
		.iter()
		.any(|prefix| name.starts_with(prefix));
	let preflight = method.starts_with("validate:") || method.starts_with("preview:");
	if guarded && !preflight && !PEER_READS.contains(&name) {
		return PeerAccess::Refused;
	}
	PeerAccess::Open
}

pub struct RemoteOpsProtocolHandler {
	context: Arc<CoreContext>,
	device_registry: Arc<RwLock<DeviceRegistry>>,
}

impl RemoteOpsProtocolHandler {
	pub fn new(context: Arc<CoreContext>, device_registry: Arc<RwLock<DeviceRegistry>>) -> Self {
		Self {
			context,
			device_registry,
		}
	}

	/// Whether `device_id` may call `method` here, per [`peer_access`] and
	/// the device's own opt-in.
	async fn peer_may_call(&self, device_id: Uuid, method: &str) -> bool {
		match peer_access(method) {
			PeerAccess::Open => true,
			PeerAccess::Refused => false,
			PeerAccess::AgentWrite => {
				let persistence = self.device_registry.read().await.persistence();
				// An unreadable pairing store refuses: the opt-in cannot be shown.
				match persistence.remote_agent_writes_allowed(device_id).await {
					Ok(allowed) => allowed,
					Err(err) => {
						tracing::warn!(
							%device_id,
							"remote_ops: could not read the agent write opt-in: {err}"
						);
						false
					}
				}
			}
		}
	}

	/// Answer one call from the paired device `device_id`: refuse it under
	/// the peer policy, or run it as that device.
	pub async fn respond_call(
		&self,
		device_id: Uuid,
		method: String,
		library_id: Option<Uuid>,
		payload: serde_json::Value,
	) -> RemoteOpResponse {
		if !self.peer_may_call(device_id, &method).await {
			tracing::info!(%device_id, method, "remote_ops: refused a call from a paired device");
			return RemoteOpResponse::Err(refusal(&method));
		}

		// A caller that names no library means "your library": resolve the
		// first open one so library ops work without the caller learning the
		// serving device's library ids first. Core ops ignore the value.
		let library_id = match library_id {
			Some(id) => Some(id),
			None => self
				.context
				.libraries()
				.await
				.get_open_libraries()
				.await
				.first()
				.map(|library| library.id()),
		};

		match crate::infra::daemon::rpc::execute_json_operation_with_context(
			&method,
			library_id,
			payload,
			&self.context,
			crate::infra::api::Caller::Peer(device_id),
			None,
		)
		.await
		{
			Ok(value) => RemoteOpResponse::Ok(value),
			Err(err) => RemoteOpResponse::Err(err),
		}
	}

	/// Forward the log bus onto the stream until the subscriber goes away.
	async fn stream_logs<W: AsyncWrite + Send + Unpin>(
		&self,
		send: &mut W,
		filter: Option<crate::infra::daemon::types::LogFilter>,
	) -> anyhow::Result<()> {
		let Some(bus) = crate::infra::event::log_emitter::global_log_bus() else {
			write_frame(send, &RemoteOpResponse::Err("log bus not available".into())).await?;
			return Ok(());
		};

		let mut subscriber = bus.subscribe();
		loop {
			match subscriber.recv().await {
				Ok(msg) => {
					if filter.as_ref().is_some_and(|f| !f.matches(&msg)) {
						continue;
					}
					// A write failure is the subscriber leaving; that ends
					// the forwarding, not an error worth reporting.
					if write_frame(send, &RemoteOpResponse::Log(msg))
						.await
						.is_err()
					{
						return Ok(());
					}
					let _ = send.flush().await;
				}
				Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
				Err(tokio::sync::broadcast::error::RecvError::Closed) => return Ok(()),
			}
		}
	}
}

#[async_trait]
impl super::ProtocolHandler for RemoteOpsProtocolHandler {
	fn protocol_name(&self) -> &str {
		REMOTE_OPS_PROTOCOL_NAME
	}

	async fn handle_stream(
		&self,
		mut send: Box<dyn AsyncWrite + Send + Unpin>,
		mut recv: Box<dyn AsyncRead + Send + Unpin>,
		remote_node_id: EndpointId,
	) {
		// Only paired devices are served; the registry is the trust set.
		let device_id = {
			let registry = self.device_registry.read().await;
			registry.get_paired_device_by_node(remote_node_id)
		};
		let Some(device_id) = device_id else {
			let _ = write_frame(
				&mut send,
				&RemoteOpResponse::Err("device not paired".into()),
			)
			.await;
			return;
		};

		let request: RemoteOpRequest = match read_frame(&mut recv).await {
			Ok(request) => request,
			Err(err) => {
				tracing::debug!("remote_ops: bad request frame: {err}");
				return;
			}
		};

		match request {
			RemoteOpRequest::Call {
				method,
				library_id,
				payload,
			} => {
				tracing::info!("remote_ops: {method} from device {device_id}");
				let response = self
					.respond_call(device_id, method, library_id, payload)
					.await;
				if let Err(err) = write_frame(&mut send, &response).await {
					tracing::debug!("remote_ops: response failed: {err}");
				}
				let _ = send.flush().await;
			}
			RemoteOpRequest::SubscribeLogs { filter } => {
				tracing::info!("remote_ops: log subscription from device {device_id}");
				if let Err(err) = self.stream_logs(&mut send, filter).await {
					tracing::debug!("remote_ops: log stream failed: {err}");
				}
			}
		}
	}

	fn as_any(&self) -> &dyn std::any::Any {
		self
	}

	async fn handle_request(
		&self,
		_from_device: Uuid,
		_request_data: Vec<u8>,
	) -> crate::service::network::Result<Vec<u8>> {
		Err(crate::service::network::NetworkingError::Protocol(
			"remote_ops is stream-only".into(),
		))
	}

	async fn handle_response(
		&self,
		_from_device: Uuid,
		_from_node: EndpointId,
		_response_data: Vec<u8>,
	) -> crate::service::network::Result<()> {
		Ok(())
	}

	async fn handle_event(
		&self,
		_event: super::ProtocolEvent,
	) -> crate::service::network::Result<()> {
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::infra::wire::registry::{
		CORE_ACTIONS, CORE_QUERIES, LIBRARY_ACTIONS, LIBRARY_QUERIES,
	};

	fn registered() -> Vec<&'static str> {
		LIBRARY_ACTIONS
			.keys()
			.chain(CORE_ACTIONS.keys())
			.chain(LIBRARY_QUERIES.keys())
			.chain(CORE_QUERIES.keys())
			.copied()
			.collect()
	}

	#[test]
	fn grant_and_write_ops_are_closed_to_peers() {
		for name in PEER_REFUSED {
			let method = format!("action:{name}.input");
			assert_eq!(peer_access(&method), PeerAccess::Refused, "{method}");
		}
		for name in PEER_AGENT_WRITES {
			let method = format!("action:{name}.input");
			assert_eq!(peer_access(&method), PeerAccess::AgentWrite, "{method}");
		}
		assert_eq!(
			peer_access("action:agent.new_write.input"),
			PeerAccess::Refused
		);
		assert_eq!(peer_access("query:grants.unlisted"), PeerAccess::Refused);
		assert_eq!(peer_access("query:clients.list"), PeerAccess::Refused);
		assert_eq!(
			peer_access("action:clients.prompts.decide.input"),
			PeerAccess::Refused
		);
		assert_eq!(
			peer_access("action:bindings.declare.input"),
			PeerAccess::Refused
		);
	}

	#[test]
	fn other_ops_stay_open_to_peers() {
		for method in [
			"query:grants.list",
			"query:agent.stat",
			"action:files.copy.input",
			"query:core.status",
			"validate:files.undo",
		] {
			assert_eq!(peer_access(method), PeerAccess::Open, "{method}");
		}
	}

	#[test]
	fn host_administration_is_closed_to_peers() {
		for name in ["libraries.restore", "libraries.delete", "core.reset"] {
			let method = format!("action:{name}.input");
			assert_eq!(peer_access(&method), PeerAccess::Refused, "{method}");
			assert_eq!(
				refusal(&method),
				format!("{name} is not allowed from a peer; run it on that device")
			);
		}
	}

	#[test]
	fn process_supervision_runs_only_for_a_local_caller() {
		for method in [
			"action:processes.register.input",
			"action:processes.start.input",
			"action:processes.stop.input",
			"action:processes.unlisted.input",
			"query:processes.list",
			"query:processes.logs",
			"query:processes.unlisted",
		] {
			assert_eq!(peer_access(method), PeerAccess::Refused, "{method}");
		}
		assert_eq!(peer_access("query:processes.leases"), PeerAccess::Open);
	}

	#[test]
	fn a_forwarded_refusal_does_not_read_as_a_failure() {
		let method = "action:libraries.delete.input";
		assert_eq!(
			forwarded_error("titan", method, &refusal(method)),
			"refused by 'titan': libraries.delete is not allowed from a peer; run it on that device"
		);
		// The wording of devices from before refusals named the operation.
		assert_eq!(
			forwarded_error(
				"titan",
				"action:grants.create.input",
				"action:grants.create.input is not allowed from a peer"
			),
			"refused by 'titan': action:grants.create.input is not allowed from a peer"
		);
		for error in [
			"connect failed: timed out",
			"library 'x' is not allowed from a peer",
		] {
			assert_eq!(
				forwarded_error("titan", method, error),
				format!("remote operation on 'titan' failed: {error}")
			);
		}
	}

	#[test]
	fn a_forwarded_error_carries_no_control_characters() {
		let method = "action:libraries.delete.input";
		assert_eq!(
			forwarded_error(
				"titan",
				method,
				"libraries.delete is not allowed from a peer\u{1b}[2K\r\ndeleted \u{9b}é"
			),
			"refused by 'titan': libraries.delete is not allowed from a peer\\u{1b}[2K\\r\\ndeleted \\u{9b}é"
		);
		assert_eq!(
			forwarded_error("titan", method, "disk\u{7}\u{1b}[31m full"),
			"remote operation on 'titan' failed: disk\\u{7}\\u{1b}[31m full"
		);
		assert_eq!(
			forwarded_error("titan", method, "mount smb://bob:p\u{1}w@nas/x"),
			"remote operation on 'titan' failed: mount smb://***@nas/x"
		);
	}

	/// Fails when an op under a guarded prefix is registered without a
	/// decision about peers, so a new grant, agent or process op cannot slip
	/// through.
	#[test]
	fn every_registered_op_under_a_guarded_prefix_is_classified() {
		let classified: Vec<&str> = PEER_REFUSED
			.iter()
			.chain(PEER_AGENT_WRITES)
			.chain(PEER_READS)
			.copied()
			.collect();
		for method in registered() {
			let name = op_name(method);
			let guarded = PEER_GUARDED_PREFIXES
				.iter()
				.any(|prefix| name.starts_with(prefix));
			assert!(
				!guarded || classified.contains(&name),
				"{method} is not classified for peers in remote_ops.rs"
			);
		}
	}

	/// Fails when a listed op is renamed or removed, so the lists cannot
	/// drift into naming nothing.
	#[test]
	fn every_listed_op_is_registered() {
		let names: Vec<&str> = registered().into_iter().map(op_name).collect();
		for name in PEER_REFUSED
			.iter()
			.chain(PEER_AGENT_WRITES)
			.chain(PEER_READS)
		{
			assert!(names.contains(name), "{name} is listed but not registered");
		}
	}
}
