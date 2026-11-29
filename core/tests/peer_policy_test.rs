//! The remote-ops peer policy: a paired device cannot mint a grant on this
//! device or write through one unless the owner opted it in, and a write it
//! is allowed is recorded as that device's.
//!
//! The calls go through `RemoteOpsProtocolHandler::respond_call`, the same
//! entry an Iroh stream reaches after the pairing check, with one paired
//! device written straight into the pairing store.

#![cfg(unix)]

mod helpers;

use std::{path::Path, sync::Arc};

use chrono::Utc;
use helpers::*;
use sd_core::{
	infra::{action::LibraryAction, api::Caller, daemon::rpc::execute_json_operation_with_context},
	ops::grants::{
		create::{CreateGrantAction, CreateGrantInput},
		GrantCap,
	},
	service::network::{
		device::{registry::DeviceRegistry, DeviceInfo, DeviceType, PairingType, SessionKeys},
		protocol::remote_ops::{RemoteOpResponse, RemoteOpsProtocolHandler},
		utils::{identity::NetworkFingerprint, logging::SilentLogger},
	},
};
use serde_json::json;
use tokio::sync::RwLock;
use uuid::Uuid;

async fn grant(harness: &IndexingHarness, path: &Path) -> anyhow::Result<String> {
	Ok(CreateGrantAction::from_input(CreateGrantInput {
		path: path.to_path_buf(),
		caps: Some(GrantCap::ReadWrite),
		ttl_seconds: None,
		label: Some("peer policy".to_string()),
		kind: None,
		token_format: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?
	.token)
}

fn device_info(device_id: Uuid) -> DeviceInfo {
	DeviceInfo {
		device_id,
		device_name: "Peer".to_string(),
		device_slug: "peer".to_string(),
		device_type: DeviceType::Desktop,
		os_version: "test".to_string(),
		app_version: "test".to_string(),
		network_fingerprint: NetworkFingerprint {
			node_id: "peer-node-id".to_string(),
			public_key_hash: "peer-public-key-hash".to_string(),
		},
		last_seen: Utc::now(),
	}
}

fn refused(response: &RemoteOpResponse) -> bool {
	matches!(response, RemoteOpResponse::Err(message) if message.contains("not allowed from a peer"))
}

#[tokio::test]
async fn peers_cannot_mint_grants_or_write_without_opt_in() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("peer_policy")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/notes.md", "first").await?;
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");
	let token = grant(&harness, &project).await?;
	let context = harness.core.context.clone();
	let library_id = Some(harness.library.id());

	let registry = DeviceRegistry::new(
		context.device_manager.clone(),
		context.key_manager.clone(),
		Arc::new(SilentLogger),
	);
	let persistence = registry.persistence();
	let peer = Uuid::now_v7();
	persistence
		.add_paired_device(
			peer,
			device_info(peer),
			SessionKeys::from_shared_secret(vec![7; 32]),
			None,
			PairingType::Direct,
			None,
			None,
		)
		.await?;
	let handler = RemoteOpsProtocolHandler::new(context.clone(), Arc::new(RwLock::new(registry)));

	let write = |name: &str, content: &str| {
		json!({
			"token": token,
			"path": name,
			"content": content,
			"encoding": null,
			"offset": null,
			"expect": null,
		})
	};
	let mint = json!({
		"path": project,
		"caps": "read_write",
		"ttl_seconds": null,
		"label": "from a peer",
		"kind": null,
		"token_format": null,
	});

	// Without the opt-in every write op and every grant op is refused, and
	// nothing on disk changes.
	let response = handler
		.respond_call(
			peer,
			"action:agent.write_file.input".into(),
			library_id,
			write("peer.md", "peer"),
		)
		.await;
	assert!(refused(&response), "{response:?}");
	assert!(!project.join("peer.md").exists());
	for method in [
		"action:agent.make_dir.input",
		"action:agent.move.input",
		"action:agent.delete.input",
		"action:grants.create.input",
		"action:grants.extend.input",
		"action:grants.revoke.input",
		"action:files.undo.input",
		"action:spaces.restore.input",
	] {
		let response = handler
			.respond_call(peer, method.into(), library_id, json!({}))
			.await;
		assert!(refused(&response), "{method}: {response:?}");
	}
	let response = handler
		.respond_call(
			peer,
			"action:network.device.agent_writes.input".into(),
			None,
			json!({ "device_id": peer, "allow": true }),
		)
		.await;
	assert!(refused(&response), "{response:?}");
	assert!(!persistence.remote_agent_writes_allowed(peer).await?);

	// Reads stay open.
	let response = handler
		.respond_call(peer, "query:grants.list".into(), library_id, json!({}))
		.await;
	assert!(matches!(response, RemoteOpResponse::Ok(_)), "{response:?}");

	// With the opt-in a write lands, recorded as the peer's; minting still
	// does not.
	assert!(persistence.set_remote_agent_writes(peer, true).await?);
	let response = handler
		.respond_call(
			peer,
			"action:agent.write_file.input".into(),
			library_id,
			write("peer.md", "peer"),
		)
		.await;
	assert!(matches!(response, RemoteOpResponse::Ok(_)), "{response:?}");
	assert_eq!(std::fs::read_to_string(project.join("peer.md"))?, "peer");
	let response = handler
		.respond_call(
			peer,
			"action:grants.create.input".into(),
			library_id,
			mint.clone(),
		)
		.await;
	assert!(refused(&response), "{response:?}");

	// A device that is not paired gets no opt-in.
	let stranger = Uuid::now_v7();
	let response = handler
		.respond_call(
			stranger,
			"action:agent.write_file.input".into(),
			library_id,
			write("stranger.md", "x"),
		)
		.await;
	assert!(refused(&response), "{response:?}");

	let audit = execute_json_operation_with_context(
		"query:grants.audit",
		library_id,
		json!({ "grant_id": null, "limit": 10 }),
		&context,
		Caller::Local,
		None,
	)
	.await
	.map_err(anyhow::Error::msg)?;
	let peer_write = audit["entries"]
		.as_array()
		.expect("entries")
		.iter()
		.find(|entry| entry["op"] == "agent.write_file" && entry["allowed"] == true)
		.expect("the peer's write is recorded");
	assert_eq!(peer_write["peer_device"], json!(peer));

	// The local socket still runs every op, including the ones peers lose.
	let local = execute_json_operation_with_context(
		"action:grants.create.input",
		library_id,
		mint,
		&context,
		Caller::Local,
		None,
	)
	.await
	.map_err(anyhow::Error::msg)?;
	assert!(local["token"].is_string(), "{local}");
	let local_write = execute_json_operation_with_context(
		"action:agent.write_file.input",
		library_id,
		write("local.md", "local"),
		&context,
		Caller::Local,
		None,
	)
	.await
	.map_err(anyhow::Error::msg)?;
	assert!(local_write.is_object());
	let audit = execute_json_operation_with_context(
		"query:grants.audit",
		library_id,
		json!({ "grant_id": null, "limit": 1 }),
		&context,
		Caller::Local,
		None,
	)
	.await
	.map_err(anyhow::Error::msg)?;
	assert_eq!(audit["entries"][0]["peer_device"], json!(null));

	Ok(())
}
