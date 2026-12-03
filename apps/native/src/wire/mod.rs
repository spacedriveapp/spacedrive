//! What this app sends to the daemon and reads back from it.
//!
//! The shapes live in [`types`], which sd-core also compiles to check them
//! against its own. See that module for the rules.

mod types;

use serde::de::DeserializeOwned;
use uuid::Uuid;

use sd_client::{CoreClient, DaemonRequest, DaemonResponse};

pub use types::*;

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
