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
//! Pairing lends a device the user's files here, not this device itself.
//! Every action has a decision below: it runs, it runs unless it names one
//! of Spacedrive's own folders, it needs the owner's opt-in, or it is
//! refused. Refused are the ones that change this device's settings,
//! pairings, credentials, libraries or stores, mint or extend an agent
//! grant, or run a program. An action with no decision is refused, and a
//! test fails until it has one. See [`peer_access`] and `peer_paths`.

use crate::common::redact::redact_secrets;
use crate::context::CoreContext;
use crate::infra::wire::registry::op_name;
use crate::service::network::core::REMOTE_OPS_ALPN;
use crate::service::network::device::{registry::DeviceRegistry, Guarded, PairingLease};
use crate::service::network::protocol::peer_paths;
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

	let (node_id, lease) = {
		let registry = networking.device_registry();
		let registry = registry.read().await;
		registry
			.lease_for_device(device_id)
			.ok_or_else(|| anyhow::anyhow!("device {device_id} is not connected"))?
	};
	let endpoint = networking
		.endpoint()
		.ok_or_else(|| anyhow::anyhow!("networking endpoint not available"))?
		.clone();

	let connection = lease
		.while_paired(endpoint.connect(iroh::EndpointAddr::new(node_id), REMOTE_OPS_ALPN))
		.await?
		.map_err(|e| anyhow::anyhow!("connect failed: {e}"))?;
	let (mut send, recv) = lease
		.while_paired(connection.open_bi())
		.await?
		.map_err(|e| anyhow::anyhow!("open_bi failed: {e}"))?;

	write_frame(
		&mut lease.guard(&mut send),
		&RemoteOpRequest::Call {
			method: method.to_string(),
			library_id,
			payload,
		},
	)
	.await?;
	let _ = send.finish();

	match read_frame(&mut lease.guard(recv)).await? {
		RemoteOpResponse::Ok(value) => Ok(value),
		RemoteOpResponse::Err(err) => Err(anyhow::anyhow!("{err}")),
		RemoteOpResponse::Log(_) => Err(anyhow::anyhow!("unexpected log frame for a call")),
	}
}

/// A paired device's live log stream. Dropping it closes the stream and the
/// serving side's forwarding task with it.
pub struct RemoteLogStream {
	recv: Guarded<iroh::endpoint::RecvStream>,
	// Keeps the connection and our half-closed send side alive for the
	// stream's lifetime.
	_connection: iroh::endpoint::Connection,
}

impl RemoteLogStream {
	/// The next log message. The error says why the stream ended: a refusal
	/// arrives here, since the serving side sends nothing on success.
	pub async fn next(&mut self) -> anyhow::Result<crate::infra::event::log_emitter::LogMessage> {
		next_log(&mut self.recv).await
	}
}

async fn next_log<R: AsyncRead + Unpin>(
	recv: &mut R,
) -> anyhow::Result<crate::infra::event::log_emitter::LogMessage> {
	loop {
		match read_frame(recv).await {
			Ok(RemoteOpResponse::Log(msg)) => return Ok(msg),
			Ok(RemoteOpResponse::Err(err)) => anyhow::bail!("{err}"),
			Ok(RemoteOpResponse::Ok(_)) => continue,
			Err(err) => anyhow::bail!("the log stream ended: {err}"),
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

	let (node_id, lease) = {
		let registry = networking.device_registry();
		let registry = registry.read().await;
		registry
			.lease_for_device(device_id)
			.ok_or_else(|| anyhow::anyhow!("device {device_id} is not connected"))?
	};
	let endpoint = networking
		.endpoint()
		.ok_or_else(|| anyhow::anyhow!("networking endpoint not available"))?
		.clone();

	let connection = lease
		.while_paired(endpoint.connect(iroh::EndpointAddr::new(node_id), REMOTE_OPS_ALPN))
		.await?
		.map_err(|e| anyhow::anyhow!("connect failed: {e}"))?;
	let (mut send, recv) = lease
		.while_paired(connection.open_bi())
		.await?
		.map_err(|e| anyhow::anyhow!("open_bi failed: {e}"))?;

	write_frame(
		&mut lease.guard(&mut send),
		&RemoteOpRequest::SubscribeLogs { filter },
	)
	.await?;
	let _ = send.finish();

	Ok(RemoteLogStream {
		recv: lease.guard(recv),
		_connection: connection,
	})
}

/// How a paired device's call to one method is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerAccess {
	/// Runs, under the trust pairing already gives.
	Open,
	/// Runs unless its input names one of Spacedrive's own folders.
	Limited,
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

/// Actions a peer may call: they work on library data, derived media, the
/// index and jobs, and take no path to write to.
pub const PEER_OPEN: &[&str] = &[
	"sources.assertions.merge",
	"sources.update",
	"sources.verify",
	"sources.freeze",
	"tags.create",
	"tags.apply",
	"tags.unapply",
	"tags.delete",
	"thumbs.generate",
	"thumbs.request",
	"thumbstrips.request",
	"decisions.run",
	"jobs.pause",
	"jobs.resume",
	"jobs.cancel",
	"indexing.start",
	"indexing.startup",
	"search.content.rebuild",
	"spaces.snapshot.create",
	"media.transcribe",
	"media.proxies.generate",
	"media.footage.run",
	"media.shots.detect",
	"volumes.track",
	"volumes.untrack",
	"volumes.refresh",
	"volumes.index",
	"volumes.speed_test",
	"layouts.create",
	"layouts.update",
	"layouts.delete",
	"layouts.add_group",
	"layouts.update_group",
	"layouts.delete_group",
	"layouts.add_item",
	"layouts.delete_item",
	"layouts.reorder_groups",
	"layouts.reorder_items",
	"navigation.set_focus",
	"mounts.sync_peers",
];

/// Actions a peer may call on the user's files and folders. Each needs an
/// arm in `peer_paths` that checks what its input names. The same check runs
/// for their validate and preview handlers.
pub const PEER_LIMITED: &[&str] = &[
	"files.copy",
	"files.delete",
	"files.merge",
	"files.rename",
	"files.rename_batch",
	"files.organize",
	"files.flatten",
	"files.archive",
	"files.extract",
	"files.set_attributes",
	"files.link",
	"files.createFolder",
	"files.trash_empty",
	"media.timeline.export",
	"media.footage.export",
	"sources.track",
	"sources.relocate",
	"sources.delete",
	"spaces.create",
	"spaces.export",
	"spaces.import",
];

/// Actions a peer may never call, because they act on this device rather
/// than on the user's files. Listing one records the decision; an unlisted
/// action is refused as well.
pub const PEER_REFUSED: &[&str] = &[
	// Agent grants, and the opt-in that lets a peer write through one.
	"grants.create",
	"grants.extend",
	"grants.revoke",
	"network.device.agent_writes",
	// Changes made with no grant, or that drop a space's history or rules.
	"files.undo",
	"spaces.restore",
	"spaces.copy_in",
	"spaces.update",
	"spaces.delete",
	"spaces.history.purge",
	"spaces.snapshot.delete",
	// Libraries and the index.
	"libraries.create",
	"libraries.open",
	"libraries.rename",
	"libraries.backup",
	"libraries.restore",
	"libraries.delete",
	"core.reset",
	"core.index_reset",
	// Settings.
	"config.app.update",
	"config.library.update",
	"device.update",
	"decisions.backend.configure",
	"ai.cloud_caption.configure",
	// Pairing and networking.
	"network.pair.generate",
	"network.pair.join",
	"network.pair.cancel",
	"network.pair.vouch",
	"network.pair.confirmProxy",
	"network.device.revoke",
	"network.start",
	"network.stop",
	"network.sync_setup",
	"network.spacedrop.send",
	// Backup drives and cloud volumes. See also PEER_REFUSED_PREFIXES.
	"backup.create",
	"backup.run",
	"backup.restore",
	"backup.gc",
	"backup.gc.configure",
	"backup.devices.join",
	"backup.devices.finish_attach",
	"backup.devices.approve",
	"backup.devices.revoke",
	"backup.devices.rotate",
	"backup.devices.repair",
	"volumes.add_cloud",
	"volumes.remove_cloud",
	// Mounts and drives.
	"volumes.eject",
	"mounts.fuse_mount",
	"mounts.fuse_unmount",
	"mounts.nfs_mount",
	"mounts.nfs_unmount",
	"mounts.replication_set_paused",
	"mounts.cache_clear",
	"mounts.trace_set",
	// Programs, extensions and installed software.
	"processes.register",
	"processes.start",
	"processes.stop",
	"processes.list",
	"processes.logs",
	"sources.create",
	"sources.sync",
	"extensions.run_job",
	"worktree.snapshot.flush",
	"tools.install",
	"adapters.update",
	"cli.install",
	"cli.uninstall",
	"ai.models.download",
	"ai.models.delete",
	"models.whisper.download",
	"models.whisper.delete",
];

/// Actions under these prefixes are refused as a whole: they sign in to the
/// owner's cloud account and handle its keys.
pub const PEER_REFUSED_PREFIXES: &[&str] = &["backup.cloud."];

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
		PeerAccess::AgentWrite | PeerAccess::Limited | PeerAccess::Open => {
			format!("{name}{NOT_FROM_A_PEER}")
		}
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

/// Queries whose input names a file or folder of this device. Each needs an
/// arm in `peer_paths`, as [`PEER_LIMITED`] does, which refuses one in
/// Spacedrive's own folders before the query runs. Those that answer with
/// what is beneath the named folder also filter it, through
/// `peer_paths::Shown`.
pub const PEER_LIMITED_READS: &[&str] = &[
	"files.sidecars",
	"files.directory_listing",
	"files.by_path",
	"files.media_listing",
	"files.size_tree",
	"files.local_path",
	"files.stream_url",
	"search.files",
	"search.media",
	"paths.compare",
	"paths.context",
	"sources.validate_path",
	"media.sidecars",
	"media.shots.list",
	"media.footage.read",
	"media.footage.status",
	"media.footage.summaries",
	"decisions.get",
];

/// Queries that answer with what this device recorded, or with sums of it.
/// Each leaves out what is in Spacedrive's own folders when a peer asks,
/// through `peer_paths`. The searches resolve the folder they look in and
/// check that too.
pub const PEER_FILTERED_READS: &[&str] = &[
	"files.by_id",
	"files.alternate_instances",
	"files.by_tag",
	"files.trash_list",
	"files.duplicates",
	"files.collection_listing",
	"search.grep",
	"search.content",
	"search.semantic",
	"search.semantic.status",
	"media.clips.search",
	"sources.list",
	"sources.get",
	"sources.list_items",
	"sources.list_records",
	"sources.media_listing",
	"sources.search",
	"spaces.list",
	"spaces.get",
	"spaces.provenance",
	"spaces.history",
	"spaces.changes",
	"spaces.snapshot.list",
	"layouts.get_sidebar",
	"navigation.focus",
	"mounts.status",
	"volumes.list",
	"libraries.list",
	"libraries.info",
	"core.status",
	"jobs.list",
	"jobs.active",
	"jobs.info",
	"agent.stat",
];

/// Queries that answer with settings, devices, installed software or labels,
/// and not with the names, paths or sizes of files.
pub const PEER_STATE_READS: &[&str] = &[
	"actors.list",
	"actors.me",
	"adapters.config",
	"adapters.list",
	"ai.providers.list",
	"backup.cloud.credentials.list",
	"backup.cloud.drives.list",
	"backup.cloud.keys.pending",
	"backup.cloud.status",
	"backup.devices.list",
	"backup.status",
	"cli.status",
	"config.app.get",
	"config.library.get",
	"core.events.list",
	"decisions.schemas.list",
	"devices.list",
	"extensions.list",
	"extensions.models",
	"grants.audit",
	"grants.list",
	"grants.setup",
	"jobs.remote.all_devices",
	"jobs.remote.for_device",
	"layouts.get",
	"layouts.list",
	"media.footage.capabilities",
	"models.whisper.list",
	"mounts.cache_status",
	"mounts.fuse_list",
	"mounts.nfs_list",
	"mounts.read_trace",
	"mounts.replication_status",
	"network.devices.list",
	"network.pair.status",
	"network.pair.vouching_session",
	"network.status",
	"network.sync_setup.discover",
	"paths.system_folders",
	"processes.leases",
	"redundancy.summary",
	"sync.activity",
	"sync.eventLog",
	"sync.metrics",
	"sync.partners",
	"tags.ancestors",
	"tags.by_id",
	"tags.children",
	"tags.search",
	"test.ping",
	"tools.list",
	"worktree.snapshot.status",
];

/// Queries a peer may never make. They answer from records that cannot be
/// checked entry by entry: a backup's manifest, sums over a whole store, the
/// state of the index, or what a job did.
pub const PEER_REFUSED_READS: &[&str] = &[
	"libraries.backup.verify",
	"backup.read.list",
	"backup.read.stat",
	"core.index_status",
	"files.content_kind_stats",
	"jobs.get_copy_metadata",
	"jobs.journal",
];

/// Preflights a peer may never make: they describe an undo, which it cannot
/// run, from the journal of what this device did.
pub const PEER_REFUSED_PREFLIGHTS: &[&str] = &["files.undo"];

/// Ops under these prefixes act for a registered client on this device or
/// manage those clients, so none of them runs for a peer.
pub const PEER_CLOSED_PREFIXES: &[&str] = &["clients.", "bindings."];

/// Queries under these prefixes must be listed in [`PEER_READS`]. One that is
/// not is refused, so a new grant, agent or process query is closed to peers
/// until someone decides otherwise.
pub const PEER_GUARDED_PREFIXES: &[&str] = &["agent.", "grants.", "processes."];

/// Classify a wire method for a call from a paired device.
///
/// An action or a query runs only when a list above says so, and one whose
/// input names a path it has to check is limited. Validation and preview
/// handlers change nothing, but they read what the action's input names, so
/// they are limited where it is.
pub fn peer_access(method: &str) -> PeerAccess {
	let name = op_name(method);
	let under = |prefixes: &[&str]| prefixes.iter().any(|prefix| name.starts_with(prefix));
	if under(PEER_CLOSED_PREFIXES) {
		return PeerAccess::Refused;
	}
	if method.starts_with("action:") {
		return if under(PEER_REFUSED_PREFIXES) || PEER_REFUSED.contains(&name) {
			PeerAccess::Refused
		} else if PEER_AGENT_WRITES.contains(&name) {
			PeerAccess::AgentWrite
		} else if PEER_LIMITED.contains(&name) {
			PeerAccess::Limited
		} else if PEER_OPEN.contains(&name) {
			PeerAccess::Open
		} else {
			PeerAccess::Refused
		};
	}
	let preflight = method.starts_with("validate:") || method.starts_with("preview:");
	if under(PEER_GUARDED_PREFIXES) && !preflight && !PEER_READS.contains(&name) {
		return PeerAccess::Refused;
	}
	if preflight {
		return if PEER_REFUSED_PREFLIGHTS.contains(&name) {
			PeerAccess::Refused
		} else if PEER_LIMITED.contains(&name) {
			PeerAccess::Limited
		} else {
			PeerAccess::Open
		};
	}
	if PEER_REFUSED_READS.contains(&name) {
		PeerAccess::Refused
	} else if PEER_LIMITED_READS.contains(&name) {
		PeerAccess::Limited
	} else if PEER_FILTERED_READS.contains(&name) || PEER_STATE_READS.contains(&name) {
		PeerAccess::Open
	} else {
		PeerAccess::Refused
	}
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
			// A limited call's paths are checked before it runs.
			PeerAccess::Open | PeerAccess::Limited => true,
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
		self.respond(device_id, None, method, library_id, payload)
			.await
	}

	/// Like [`Self::respond_call`], and refuse the call if the pairing ends
	/// before the operation starts.
	pub(super) async fn respond_leased_call(
		&self,
		lease: &PairingLease,
		method: String,
		library_id: Option<Uuid>,
		payload: serde_json::Value,
	) -> RemoteOpResponse {
		self.respond(lease.device_id(), Some(lease), method, library_id, payload)
			.await
	}

	async fn respond(
		&self,
		device_id: Uuid,
		lease: Option<&PairingLease>,
		method: String,
		library_id: Option<Uuid>,
		mut payload: serde_json::Value,
	) -> RemoteOpResponse {
		if !self.peer_may_call(device_id, &method).await {
			tracing::info!(%device_id, method, "remote_ops: refused a call from a paired device");
			return RemoteOpResponse::Err(refusal(&method));
		}
		// A caller that names no library means "your library": resolve the
		// first open one so library ops work without the caller learning the
		// serving device's library ids first. Core ops ignore the value.
		// The path check reads the same library the call then runs in.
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

		// Before the path check, so that it sees the paths the call will use.
		if let Some(id) = library_id {
			if let Some(library) = self.context.get_library(id).await {
				library.name_this_device(&mut payload).await;
			}
		}

		if peer_access(&method) == PeerAccess::Limited {
			let name = op_name(&method);
			if let Err(reason) = peer_paths::check(&self.context, library_id, name, &payload).await
			{
				tracing::info!(%device_id, method, "remote_ops: refused a path from a paired device");
				return RemoteOpResponse::Err(format!("{name}{NOT_FROM_A_PEER}{reason}"));
			}
		}

		// The checks above wait, and the pairing can end meanwhile.
		if lease.is_some_and(|lease| !lease.is_active()) {
			return RemoteOpResponse::Err("device not paired".into());
		}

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

	/// Forward the log bus onto the stream until the subscriber goes away or
	/// its pairing ends.
	async fn stream_logs<W: AsyncWrite + Send + Unpin>(
		&self,
		lease: &PairingLease,
		send: &mut W,
		filter: Option<crate::infra::daemon::types::LogFilter>,
	) -> anyhow::Result<()> {
		let Some(bus) = crate::infra::event::log_emitter::global_log_bus() else {
			write_frame(send, &RemoteOpResponse::Err("log bus not available".into())).await?;
			return Ok(());
		};

		let mut subscriber = bus.subscribe();
		let ended = lease.ended();
		tokio::pin!(ended);
		loop {
			let received = tokio::select! {
				biased;
				_ = &mut ended => return Ok(()),
				received = subscriber.recv() => received,
			};
			match received {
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
		let lease = {
			let registry = self.device_registry.read().await;
			registry.lease_for_node(remote_node_id)
		};
		let Some(lease) = lease else {
			let _ = write_frame(
				&mut send,
				&RemoteOpResponse::Err("device not paired".into()),
			)
			.await;
			return;
		};
		let device_id = lease.device_id();
		let mut send = lease.guard(send);
		let mut recv = lease.guard(recv);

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
					.respond_leased_call(&lease, method, library_id, payload)
					.await;
				if let Err(err) = write_frame(&mut send, &response).await {
					tracing::debug!("remote_ops: response failed: {err}");
				}
				let _ = send.flush().await;
			}
			RemoteOpRequest::SubscribeLogs { filter } => {
				tracing::info!("remote_ops: log subscription from device {device_id}");
				if let Err(err) = self.stream_logs(&lease, &mut send, filter).await {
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
		// A paired device must not answer the prompt about a vouch.
		assert_eq!(
			peer_access("action:network.pair.confirmProxy.input"),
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
			"action:tags.apply.input",
			"query:core.status",
			"validate:files.copy.unlisted",
		] {
			assert_eq!(peer_access(method), PeerAccess::Open, "{method}");
		}
		for name in PEER_LIMITED {
			let method = format!("action:{name}.input");
			assert_eq!(peer_access(&method), PeerAccess::Limited, "{method}");
			for kind in ["validate", "preview"] {
				let method = format!("{kind}:{name}");
				assert_eq!(peer_access(&method), PeerAccess::Limited, "{method}");
			}
		}
		for name in PEER_LIMITED_READS {
			let method = format!("query:{name}");
			assert_eq!(peer_access(&method), PeerAccess::Limited, "{method}");
		}
		for name in PEER_REFUSED_READS {
			let method = format!("query:{name}");
			assert_eq!(peer_access(&method), PeerAccess::Refused, "{method}");
		}
	}

	#[test]
	fn host_administration_is_closed_to_peers() {
		for name in [
			"libraries.backup",
			"libraries.restore",
			"libraries.delete",
			"core.reset",
		] {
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

	#[tokio::test]
	async fn a_refused_log_subscription_reports_the_reason() {
		let mut stream = Vec::new();
		let refusal = RemoteOpResponse::Err("device not paired".into());
		write_frame(&mut stream, &refusal).await.unwrap();
		let error = next_log(&mut stream.as_slice()).await.unwrap_err();
		assert_eq!(error.to_string(), "device not paired");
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

	/// Every list an action can be decided in.
	fn decisions() -> impl Iterator<Item = &'static str> {
		[PEER_OPEN, PEER_LIMITED, PEER_AGENT_WRITES, PEER_REFUSED]
			.into_iter()
			.flatten()
			.copied()
	}

	/// Fails when an action is registered without a decision about peers, or
	/// with two. Add it to one of the `PEER_*` lists.
	#[test]
	fn every_registered_action_has_one_peer_decision() {
		for method in LIBRARY_ACTIONS.keys().chain(CORE_ACTIONS.keys()) {
			assert!(method.starts_with("action:"), "{method}");
			let name = op_name(method);
			// Registered by the preflight tests only.
			let test_only = name.starts_with("probe.");
			let closed = PEER_CLOSED_PREFIXES
				.iter()
				.chain(PEER_REFUSED_PREFIXES)
				.any(|prefix| name.starts_with(prefix));
			if test_only || closed {
				continue;
			}
			let found = decisions().filter(|decided| *decided == name).count();
			assert_eq!(
				found, 1,
				"{name} needs one peer decision in remote_ops.rs, found {found}"
			);
		}
		assert_eq!(
			peer_access("action:files.unlisted.input"),
			PeerAccess::Refused
		);
	}

	/// Fails when a query under a guarded prefix is registered without a
	/// decision about peers.
	#[test]
	fn every_guarded_query_is_classified() {
		for method in LIBRARY_QUERIES.keys().chain(CORE_QUERIES.keys()) {
			let name = op_name(method);
			let guarded = PEER_GUARDED_PREFIXES
				.iter()
				.any(|prefix| name.starts_with(prefix));
			assert!(
				!guarded || PEER_READS.contains(&name) || PEER_REFUSED.contains(&name),
				"{method} is not classified for peers in remote_ops.rs"
			);
		}
	}

	/// Fails when a query is registered without a decision about what a peer
	/// is shown of it, or with two. Add it to one of the `PEER_*_READS` lists.
	#[test]
	fn every_registered_query_has_one_peer_decision() {
		let reads = [
			PEER_LIMITED_READS,
			PEER_FILTERED_READS,
			PEER_STATE_READS,
			PEER_REFUSED_READS,
		];
		for method in LIBRARY_QUERIES.keys().chain(CORE_QUERIES.keys()) {
			let name = op_name(method);
			let closed = PEER_CLOSED_PREFIXES
				.iter()
				.any(|prefix| name.starts_with(prefix));
			// A guarded query that stays local needs no entry.
			let guarded = PEER_GUARDED_PREFIXES
				.iter()
				.any(|prefix| name.starts_with(prefix))
				&& !PEER_READS.contains(&name);
			if closed || guarded {
				continue;
			}
			let found = reads
				.iter()
				.flat_map(|list| list.iter())
				.filter(|decided| **decided == name)
				.count();
			assert_eq!(
				found, 1,
				"{name} needs one peer decision in remote_ops.rs, found {found}"
			);
		}
		assert_eq!(peer_access("query:files.unlisted"), PeerAccess::Refused);
		assert_eq!(peer_access("preview:files.undo"), PeerAccess::Refused);
	}

	/// Fails when a listed op is renamed or removed, so the lists cannot
	/// drift into naming nothing.
	#[test]
	fn every_listed_op_is_registered() {
		let names: Vec<&str> = registered().into_iter().map(op_name).collect();
		let reads = [
			PEER_READS,
			PEER_LIMITED_READS,
			PEER_FILTERED_READS,
			PEER_STATE_READS,
			PEER_REFUSED_READS,
		];
		for name in decisions().chain(reads.into_iter().flatten().copied()) {
			// These are built only with their feature.
			let left_out = match name {
				"media.timeline.export" | "media.footage.read" | "media.clips.search" => {
					!cfg!(feature = "footage-clips")
				}
				"media.proxies.generate" => !cfg!(feature = "video-proxies"),
				"media.shots.detect" | "media.shots.list" => !cfg!(feature = "video-shots"),
				"media.transcribe" => !cfg!(feature = "speech-to-text"),
				_ => false,
			};
			assert!(
				left_out || names.contains(&name),
				"{name} is listed but not registered"
			);
		}
	}
}
