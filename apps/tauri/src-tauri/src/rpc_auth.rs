//! # Daemon RPC secret
//!
//! The daemon serves a connection only after its first line presents the
//! secret it wrote to `rpc.secret` in its data directory at start (threat
//! model F1). This crate does not link `sd-core`, so it speaks that first line
//! here; `sd_core::infra::daemon::auth` is the definition.
//!
//! The app connects as the owner and presents no client credential. A
//! registered client's line nests the secret beside its credential, so a
//! daemon too old to know clients refuses it outright; see
//! [`connect_as_client`].

use std::path::Path;

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

/// Connect to the daemon at `socket_addr` owning `data_dir` and present its
/// secret. The request goes on the returned stream next.
///
/// The file is read on every connection because the daemon issues a new
/// secret each time it starts.
pub async fn connect(socket_addr: &str, data_dir: &Path) -> std::io::Result<TcpStream> {
	connect_with(socket_addr, data_dir, None).await
}

/// [`connect`] as a registered client, presenting its `sdc_` credential.
#[allow(dead_code)]
pub async fn connect_as_client(
	socket_addr: &str,
	data_dir: &Path,
	credential: &str,
) -> std::io::Result<TcpStream> {
	connect_with(socket_addr, data_dir, Some(credential)).await
}

async fn connect_with(
	socket_addr: &str,
	data_dir: &Path,
	credential: Option<&str>,
) -> std::io::Result<TcpStream> {
	let mut stream = TcpStream::connect(socket_addr).await?;
	let secret = tokio::fs::read_to_string(data_dir.join("rpc.secret")).await?;
	let line = auth_line(secret.trim(), credential) + "\n";
	stream.write_all(line.as_bytes()).await?;
	Ok(stream)
}

fn auth_line(secret: &str, credential: Option<&str>) -> String {
	match credential {
		Some(client) => serde_json::json!({ "auth": { "secret": secret, "client": client } }),
		None => serde_json::json!({ "auth": secret }),
	}
	.to_string()
}

#[cfg(test)]
mod tests {
	use super::auth_line;

	#[test]
	fn the_line_matches_the_daemon_shapes() {
		let parse = |line: String| serde_json::from_str::<serde_json::Value>(&line).unwrap();
		assert_eq!(
			parse(auth_line("s", None)),
			serde_json::json!({ "auth": "s" })
		);
		assert_eq!(
			parse(auth_line("s", Some("sdc_x"))),
			serde_json::json!({ "auth": { "secret": "s", "client": "sdc_x" } })
		);
	}
}
