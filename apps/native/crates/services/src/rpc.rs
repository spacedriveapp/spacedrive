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
	/// The daemon answered with an error. Nearly always nothing was queued,
	/// but core also answers one when it queued the job and then failed to
	/// write its audit log.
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
			CommandError::Refused(readable(message))
		} else {
			CommandError::Unconfirmed(message)
		}
	}
}

/// A refusal in core's own sentences where it arrives as JSON. Any other
/// text is left as it is.
fn readable(message: String) -> String {
	findings(&message)
		.or_else(|| validation_errors(&message))
		.unwrap_or(message)
}

/// The JSON value that follows `marker` in `message`.
fn json_after(message: &str, marker: &str) -> Option<serde_json::Value> {
	let (_, rest) = message.split_once(marker)?;
	serde_json::Deserializer::from_str(rest)
		.into_iter()
		.next()?
		.ok()
}

/// `refused:{"findings": [..]}`: each error's message, and the file it names.
fn findings(message: &str) -> Option<String> {
	let refusal = json_after(message, "refused:")?;
	let all = refusal.get("findings")?.as_array()?;
	let errors: Vec<_> = all
		.iter()
		.filter(|finding| finding["severity"] == "error")
		.collect();
	let told = if errors.is_empty() {
		all.iter().collect()
	} else {
		errors
	};
	let sentences: Vec<String> = told
		.into_iter()
		.filter_map(|finding| {
			let what = finding["message"].as_str()?;
			let name = finding["path"]["Physical"]["path"]
				.as_str()
				.and_then(|path| std::path::Path::new(path).file_name()?.to_str());
			Some(match name {
				Some(name) => format!("{what}: {name}"),
				None => what.to_string(),
			})
		})
		.collect();
	(!sentences.is_empty()).then(|| sentences.join("; "))
}

/// `Validation errors: ["..", ..]`.
fn validation_errors(message: &str) -> Option<String> {
	let errors = json_after(message, "Validation errors: ")?;
	let sentences: Vec<&str> = errors
		.as_array()?
		.iter()
		.filter_map(serde_json::Value::as_str)
		.collect();
	(!sentences.is_empty()).then(|| sentences.join("; "))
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

#[cfg(test)]
mod tests {
	use std::io::{Read as _, Write as _};
	use std::net::TcpListener;
	use std::path::PathBuf;

	use sd_client::DaemonError;

	use super::*;
	use crate::wire::{FileRenameInput, SdPath};
	use crate::{Client as _, FileOpsClient as _, LiveClient};

	/// A data directory of this test's own, removed when it ends.
	struct DataDir(PathBuf);

	impl DataDir {
		fn new(name: &str) -> Self {
			let dir = std::env::temp_dir().join(format!("sd243-{name}-{}", std::process::id()));
			std::fs::create_dir_all(&dir).unwrap();
			std::fs::write(sd_client::auth::secret_path(&dir), "secret").unwrap();
			DataDir(dir)
		}
	}

	impl Drop for DataDir {
		fn drop(&mut self) {
			let _ = std::fs::remove_dir_all(&self.0);
		}
	}

	/// The live client over a socket of this test's own, whose other end
	/// reads each request whole and sends the next of `answers`.
	fn client(dir: &DataDir, answers: Vec<Vec<u8>>) -> LiveClient {
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let addr = listener.local_addr().unwrap().to_string();
		std::thread::spawn(move || {
			for answer in answers {
				let (mut stream, _) = listener.accept().unwrap();
				stream.read_to_end(&mut Vec::new()).unwrap();
				stream.write_all(&answer).unwrap();
			}
		});
		LiveClient::new(addr, dir.0.clone())
	}

	async fn rename(client: &LiveClient) -> CommandError {
		let input = FileRenameInput {
			target: SdPath::Physical {
				device_slug: "local".into(),
				path: "/a.txt".into(),
			},
			new_name: "b.txt".into(),
		};
		let sent = client.rename(Uuid::nil(), input).await;
		sent.expect_err("no receipt").into()
	}

	#[test]
	fn a_refusal_in_json_reads_as_sentences() {
		let findings = r#"Operation failed: refused:{"findings":[{"severity":"error","code":"delete.missing","message":"a file is not there","path":{"Physical":{"device_slug":"local","path":"/d/never.txt"}}}],"facts":{}}"#;
		assert_eq!(
			super::readable(findings.into()),
			"a file is not there: never.txt"
		);
		let invalid = r#"Operation failed: Invalid input: Validation errors: ["Cannot read directory: /d/x"]"#;
		assert_eq!(
			super::readable(invalid.into()),
			"Cannot read directory: /d/x"
		);
		for plain in ["Operation failed: the disk is full", "refused:{not json"] {
			assert_eq!(super::readable(plain.into()), plain);
		}
	}

	#[tokio::test]
	async fn an_error_the_daemon_answers_is_a_refusal() {
		let dir = DataDir::new("refusal");
		let error = DaemonError::OperationFailed("the disk is full".into());
		let refusal = serde_json::to_vec(&<DaemonResponse>::Error(error)).unwrap();
		let client = client(&dir, vec![refusal.clone(), refusal]);
		let message = "Operation failed: the disk is full";
		assert_eq!(rename(&client).await, CommandError::Refused(message.into()));
		let error = client.libraries().await.unwrap_err();
		assert_eq!(
			error.downcast_ref::<Refused>(),
			Some(&Refused(message.into()))
		);
	}

	#[tokio::test]
	async fn a_connection_closed_or_answered_oddly_is_unconfirmed() {
		let dir = DataDir::new("unconfirmed");
		let odd = serde_json::to_vec(&<DaemonResponse>::Pong).unwrap();
		let client = client(&dir, vec![Vec::new(), odd]);
		for case in ["closed", "odd"] {
			let error = rename(&client).await;
			assert!(
				matches!(error, CommandError::Unconfirmed(_)),
				"{case}: {error:?}"
			);
		}
	}
}
