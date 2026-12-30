//! Sending a mirrored op to the daemon and decoding its answer.
//!
//! The shapes live in [`crate::wire`], which sd-core also compiles to check
//! them against its own.

use serde::de::DeserializeOwned;
use uuid::Uuid;

use sd_client::{CoreClient, DaemonRequest, DaemonResponse};

use crate::wire::Op;

/// The daemon answered a call by refusing it, with this message. Any other
/// error of a call leaves open whether the daemon took it: sd-client reports
/// a connection lost before the request and one lost after it alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(&self.0)
	}
}

impl std::error::Error for Refused {}

/// Why a command has no receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
	/// The daemon said no: nothing was queued.
	Refused(String),
	/// No answer that can be read. The daemon may have queued the command.
	Unconfirmed(String),
}

impl CommandError {
	/// The runtime dropped the call before it answered.
	pub fn dropped() -> Self {
		CommandError::Unconfirmed("the daemon runtime dropped the call".into())
	}
}

impl From<anyhow::Error> for CommandError {
	fn from(error: anyhow::Error) -> Self {
		let message = error.to_string();
		if error.is::<Refused>() {
			CommandError::Refused(message)
		} else {
			CommandError::Unconfirmed(message)
		}
	}
}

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
		DaemonResponse::Error(error) => Err(Refused(error.to_string()).into()),
		other => Err(anyhow::anyhow!("unexpected response: {other:?}")),
	}
}
