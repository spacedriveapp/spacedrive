//! Client side of the daemon's RPC auth. The line format is shared with
//! the daemon through `sd-core-types`; reading the secret and connecting
//! need tokio, so they live here.

use std::io;
use std::path::Path;

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

pub use sd_core_types::auth::{auth_line, client_auth_line, secret_path, SECRET_FILE};

/// Read the secret of the daemon owning `data_dir`.
pub async fn read(data_dir: &Path) -> io::Result<String> {
	let path = secret_path(data_dir);
	let secret = tokio::fs::read_to_string(&path).await.map_err(|e| {
		io::Error::new(
			e.kind(),
			format!(
				"cannot read the daemon's RPC secret at {}: {e}; the daemon writes it at start, for its own OS user",
				path.display()
			),
		)
	})?;
	Ok(secret.trim().to_string())
}

/// Connect to the daemon at `socket_addr` and present the secret of the
/// daemon owning `data_dir`. The request goes on the returned stream next.
///
/// Connecting comes first so a stopped daemon reads as a refused connection
/// rather than as a missing secret.
pub async fn connect(socket_addr: &str, data_dir: &Path) -> io::Result<TcpStream> {
	connect_as(socket_addr, data_dir, None).await
}

/// [`connect`], presenting a registered client's credential when given one.
pub async fn connect_as(
	socket_addr: &str,
	data_dir: &Path,
	client_credential: Option<&str>,
) -> io::Result<TcpStream> {
	let mut stream = TcpStream::connect(socket_addr).await?;
	let secret = read(data_dir).await?;
	let line = match client_credential {
		Some(credential) => client_auth_line(&secret, credential),
		None => auth_line(&secret),
	};
	stream.write_all(line.as_bytes()).await?;
	Ok(stream)
}
