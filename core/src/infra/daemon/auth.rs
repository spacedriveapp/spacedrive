//! # RPC secret
//!
//! The RPC port answers any process that can open a loopback connection, on
//! any OS account, and through the `device` field it reaches every paired
//! device too (threat model F1). At start the daemon writes a random secret
//! to `rpc.secret` in its data directory, readable only by the daemon's own
//! account, and a connection is served only after its first line presents
//! that secret. Reading the file is the proof that a client runs as the
//! daemon's user, so the port stays plain TCP on every platform.
//!
//! The secret changes on every start. Clients read the file for each
//! connection, so a restarted daemon never strands a long-lived client.
//!
//! A registered client, such as an agent harness, also presents its own
//! credential (`sdc_`) on the same line, as `{"auth":{"secret":..,"client":..}}`.
//! The secret moves into an object rather than gaining a sibling field so a
//! daemon that predates client credentials refuses the line instead of
//! serving it with the credential ignored. The line is parsed strictly for
//! the same reason: a field this daemon does not know is a refusal.
//!
//! ## Example
//! ```rust,no_run
//! # async fn example() -> std::io::Result<()> {
//! use std::path::Path;
//! use tokio::io::AsyncWriteExt;
//!
//! let mut stream =
//! 	sd_core::infra::daemon::auth::connect("127.0.0.1:6969", Path::new("/data/spacedrive"))
//! 		.await?;
//! stream.write_all(b"\"Ping\"\n").await?;
//! # Ok(())
//! # }
//! ```

use std::io;
use std::path::Path;

use rand::RngCore;
use sha2::{Digest, Sha256};

pub use sd_client::auth::{connect, connect_as, read};
pub use sd_core_types::auth::{
	auth_line, client_auth_line, parse_auth_line, secret_path, MAX_AUTH_LINE, SECRET_FILE,
};

/// What a connection presented besides the daemon's secret.
#[derive(Default)]
pub struct Authenticated {
	/// A registered client's credential, still to be checked against the
	/// client registry. None for the app and the CLI acting as the user.
	pub client_credential: Option<String>,
}

impl std::fmt::Debug for Authenticated {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Authenticated")
			.field(
				"client_credential",
				&self.client_credential.as_ref().map(|_| ".."),
			)
			.finish()
	}
}

/// The secret a running daemon expects. Debug output never shows it.
pub struct RpcSecret {
	digest: [u8; 32],
}

impl std::fmt::Debug for RpcSecret {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("RpcSecret(..)")
	}
}

impl RpcSecret {
	/// Whether a connection's first line presents this secret.
	pub fn verify(&self, first_line: &str) -> bool {
		self.authenticate(first_line).is_some()
	}

	/// Check a connection's first line, returning what else it presented
	/// when the secret matches.
	///
	/// Both sides are hashed before comparing, so the comparison takes the same
	/// time whatever the presented value is.
	pub fn authenticate(&self, first_line: &str) -> Option<Authenticated> {
		let (secret, client_credential) = parse_auth_line(first_line)?;
		let presented: [u8; 32] = Sha256::digest(secret.as_bytes()).into();
		let matches = presented
			.iter()
			.zip(self.digest.iter())
			.fold(0u8, |acc, (a, b)| acc | (a ^ b))
			== 0;
		matches.then_some(Authenticated { client_credential })
	}
}

/// Generate a fresh secret and write it where clients look for it.
///
/// The file is written beside its final name with owner-only permissions and
/// renamed into place, so no client ever reads a partial secret and no other
/// account can read it in between. On Windows the file inherits the data
/// directory's ACL, which grants only the user under the default profile.
pub fn issue(data_dir: &Path) -> io::Result<RpcSecret> {
	let mut bytes = [0u8; 32];
	rand::rngs::OsRng.fill_bytes(&mut bytes);
	let secret = hex::encode(bytes);

	std::fs::create_dir_all(data_dir)?;
	let path = secret_path(data_dir);
	let staging = data_dir.join(format!("{SECRET_FILE}.{}.tmp", std::process::id()));
	let _ = std::fs::remove_file(&staging);
	{
		use std::io::Write;
		let mut options = std::fs::OpenOptions::new();
		options.write(true).create_new(true);
		#[cfg(unix)]
		{
			use std::os::unix::fs::OpenOptionsExt;
			options.mode(0o600);
		}
		let mut file = options.open(&staging)?;
		file.write_all(secret.as_bytes())?;
		file.sync_all()?;
	}
	std::fs::rename(&staging, &path)?;

	Ok(RpcSecret {
		digest: Sha256::digest(secret.as_bytes()).into(),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_secret_verifies_only_itself() {
		let dir = tempfile::tempdir().unwrap();
		let issued = issue(dir.path()).unwrap();
		let secret = std::fs::read_to_string(secret_path(dir.path())).unwrap();
		assert_eq!(secret.len(), 64);

		assert!(issued.verify(&auth_line(&secret)));
		assert!(!issued.verify(&auth_line(&secret[..63])));
		assert!(!issued.verify(&auth_line("")));
		assert!(!issued.verify("\"Ping\""));
		assert!(!issued.verify("GET / HTTP/1.1"));
		assert!(!format!("{issued:?}").contains(&secret));
	}

	#[test]
	fn a_client_credential_rides_on_the_secret() {
		let dir = tempfile::tempdir().unwrap();
		let issued = issue(dir.path()).unwrap();
		let secret = std::fs::read_to_string(secret_path(dir.path())).unwrap();
		let credential = format!("sdc_{}", "a".repeat(64));

		let line = client_auth_line(&secret, &credential);
		assert!((line.len() as u64) < MAX_AUTH_LINE);
		let presented = issued.authenticate(&line).expect("authenticates");
		assert_eq!(
			presented.client_credential.as_deref(),
			Some(credential.as_str())
		);
		assert!(!format!("{presented:?}").contains(&credential));

		assert!(issued
			.authenticate(&auth_line(&secret))
			.unwrap()
			.client_credential
			.is_none());
		assert!(issued
			.authenticate(&client_auth_line("wrong", &credential))
			.is_none());
		let sibling = format!(r#"{{"auth":"{secret}","client":"{credential}"}}"#);
		assert!(
			issued.authenticate(&sibling).is_none(),
			"unknown fields refuse"
		);
	}

	/// A daemon from before client credentials reads `auth` as a string, so
	/// it refuses a credentialed line rather than ignoring the credential.
	#[test]
	fn an_older_daemon_refuses_a_credentialed_line() {
		#[derive(serde::Deserialize)]
		struct OldAuthLine {
			#[allow(dead_code)]
			auth: String,
		}
		let line = client_auth_line("secret", "sdc_x");
		assert!(serde_json::from_str::<OldAuthLine>(line.trim()).is_err());
	}

	#[test]
	fn every_start_issues_a_new_secret() {
		let dir = tempfile::tempdir().unwrap();
		let first = issue(dir.path()).unwrap();
		let old = std::fs::read_to_string(secret_path(dir.path())).unwrap();
		issue(dir.path()).unwrap();
		let new = std::fs::read_to_string(secret_path(dir.path())).unwrap();
		assert_ne!(old, new);
		assert!(!first.verify(&auth_line(&new)));
	}

	#[cfg(unix)]
	#[test]
	fn only_the_owner_can_read_the_secret() {
		use std::os::unix::fs::PermissionsExt;
		let dir = tempfile::tempdir().unwrap();
		issue(dir.path()).unwrap();
		let mode = std::fs::metadata(secret_path(dir.path()))
			.unwrap()
			.permissions()
			.mode();
		assert_eq!(mode & 0o777, 0o600);
	}
}
