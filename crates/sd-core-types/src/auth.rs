//! # RPC auth line
//!
//! Every connection to the daemon opens with one JSON line presenting the
//! secret the daemon wrote to `rpc.secret` in its data directory, and
//! optionally a registered client's `sdc_` credential. The line format lives
//! here so the daemon that checks it and clients that do not link core build
//! and parse the same bytes.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// File name of the secret inside the daemon's data directory.
pub const SECRET_FILE: &str = "rpc.secret";

/// Longest first line the daemon reads before deciding; a real auth line is
/// about 80 bytes, or about 170 with a client credential, so anything longer
/// is refused without buffering it.
pub const MAX_AUTH_LINE: u64 = 256;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthLine {
	auth: Presented,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Presented {
	Secret(String),
	WithClient(WithClient),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WithClient {
	secret: String,
	client: String,
}

/// Where the daemon owning `data_dir` keeps its RPC secret.
pub fn secret_path(data_dir: &Path) -> PathBuf {
	data_dir.join(SECRET_FILE)
}

/// The first line a client sends on every connection.
pub fn auth_line(secret: &str) -> String {
	let mut line = serde_json::to_string(&AuthLine {
		auth: Presented::Secret(secret.to_string()),
	})
	.expect("a string field always serializes");
	line.push('\n');
	line
}

/// The first line a registered client sends: the daemon's secret and the
/// client's own credential.
pub fn client_auth_line(secret: &str, credential: &str) -> String {
	let mut line = serde_json::to_string(&AuthLine {
		auth: Presented::WithClient(WithClient {
			secret: secret.to_string(),
			client: credential.to_string(),
		}),
	})
	.expect("string fields always serialize");
	line.push('\n');
	line
}

/// Parse a connection's first line into the secret and the client
/// credential it presented. Unknown fields refuse the line, so a credential
/// this side does not understand is never silently ignored.
pub fn parse_auth_line(first_line: &str) -> Option<(String, Option<String>)> {
	let line = serde_json::from_str::<AuthLine>(first_line.trim()).ok()?;
	Some(match line.auth {
		Presented::Secret(secret) => (secret, None),
		Presented::WithClient(WithClient { secret, client }) => (secret, Some(client)),
	})
}
