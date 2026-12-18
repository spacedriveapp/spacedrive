//! A mount's logs never carry the grant token.
//!
//! The thin client sends its token as a bearer credential on every request.
//! This connects to a node that refuses it, with every tracing event from
//! every crate captured down to `trace`, and checks that the node did get the
//! token while no log line has it.

use std::io;
use std::sync::{Arc, Mutex};

use sd_core::service::mounts::client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tracing_subscriber::fmt::MakeWriter;

const TOKEN: &str = "sdg_0123456789abcdefSECRETSECRETSECRET";

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl io::Write for Capture {
	fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
		self.0.lock().unwrap().extend_from_slice(buf);
		Ok(buf.len())
	}
	fn flush(&mut self) -> io::Result<()> {
		Ok(())
	}
}

impl<'a> MakeWriter<'a> for Capture {
	type Writer = Capture;
	fn make_writer(&'a self) -> Capture {
		self.clone()
	}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_token_is_not_in_the_logs() -> anyhow::Result<()> {
	let capture = Capture::default();
	// A global subscriber, not a thread-local one: the client runs its HTTP
	// on the runtime's worker threads, which a `set_default` guard on this
	// thread would not reach. This file is its own test process and holds
	// one test, so nothing else installs a subscriber.
	tracing::subscriber::set_global_default(
		tracing_subscriber::fmt()
			.with_max_level(tracing::Level::TRACE)
			.with_ansi(false)
			.with_writer(capture.clone())
			.finish(),
	)?;

	// The capture must reach worker threads, or an empty log proves nothing.
	tokio::spawn(async {
		tracing::trace!("worker-thread marker");
	})
	.await?;
	let marker_logs = String::from_utf8(capture.0.lock().unwrap().clone())?;
	assert!(
		marker_logs.contains("worker-thread marker"),
		"an event from a spawned task was not captured: {marker_logs:?}"
	);

	let listener = TcpListener::bind("127.0.0.1:0").await?;
	let url = format!("http://{}", listener.local_addr()?);
	let seen = Arc::new(Mutex::new(String::new()));
	let node = {
		let seen = seen.clone();
		tokio::spawn(async move {
			loop {
				let Ok((mut stream, _)) = listener.accept().await else {
					return;
				};
				let seen = seen.clone();
				tokio::spawn(async move {
					let mut buf = vec![0u8; 8192];
					let n = stream.read(&mut buf).await.unwrap_or(0);
					seen.lock()
						.unwrap()
						.push_str(&String::from_utf8_lossy(&buf[..n]));
					let _ = stream
						.write_all(
							b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
						)
						.await;
				});
			}
		})
	};

	let cache = tempfile::tempdir()?;
	let result = client::connect(&url, TOKEN, None, Some(cache.path().to_path_buf())).await;
	node.abort();
	assert!(result.is_err(), "a node that refuses the token is mounted");

	let request = seen.lock().unwrap().clone();
	assert!(
		request
			.to_lowercase()
			.contains(&format!("bearer {TOKEN}").to_lowercase()),
		"the node never saw the token, so this checks nothing: {request}"
	);
	let logs = String::from_utf8(capture.0.lock().unwrap().clone())?;
	assert!(!logs.contains(TOKEN), "the token reached the logs:\n{logs}");
	assert!(
		!logs.contains("SECRETSECRET"),
		"part of the token reached the logs"
	);
	Ok(())
}
