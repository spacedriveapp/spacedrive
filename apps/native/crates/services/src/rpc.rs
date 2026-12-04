//! Sending a mirrored op to the daemon and decoding its answer.
//!
//! The shapes live in [`crate::wire`], which sd-core also compiles to check
//! them against its own.

use serde::de::DeserializeOwned;
use uuid::Uuid;

use sd_client::{CoreClient, DaemonRequest, DaemonResponse};

use crate::wire::Op;

/// Run a query and decode its answer.
pub async fn query<Q: Op, O: DeserializeOwned>(
	client: &CoreClient,
	input: &Q,
	library_id: Option<Uuid>,
) -> anyhow::Result<O> {
	let request = DaemonRequest::Query {
		method: Q::METHOD.into(),
		library_id,
		payload: serde_json::to_value(input)?,
		device: client.device().map(str::to_owned),
	};
	Ok(serde_json::from_value(answer(client, &request).await?)?)
}

/// Run an action and return its output as the daemon sent it.
pub async fn action<A: Op>(
	client: &CoreClient,
	input: &A,
	library_id: Option<Uuid>,
) -> anyhow::Result<serde_json::Value> {
	let request = DaemonRequest::Action {
		method: A::METHOD.into(),
		library_id,
		payload: serde_json::to_value(input)?,
		device: client.device().map(str::to_owned),
	};
	answer(client, &request).await
}

async fn answer(client: &CoreClient, request: &DaemonRequest) -> anyhow::Result<serde_json::Value> {
	match client.send_raw_request(request).await? {
		DaemonResponse::JsonOk(json) => Ok(json),
		DaemonResponse::Error(error) => Err(anyhow::anyhow!(error.to_string())),
		other => Err(anyhow::anyhow!("unexpected response: {other:?}")),
	}
}
