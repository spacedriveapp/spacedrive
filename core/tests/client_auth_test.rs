//! Registered clients on the daemon socket: a credential rides on the
//! secret, binds the connection to one client, narrows what it may call, and
//! stops working the moment the client is revoked. Nothing logs it.
//!
//! Each test starts a core with its RPC server in this process and talks to
//! it over raw TCP, the way a harness would.

use std::{
	io::Write,
	path::PathBuf,
	sync::{Arc, Mutex, OnceLock},
	time::Duration,
};

use sd_core::{
	infra::daemon::{auth, rpc::RpcServer},
	Core,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::{
	io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
	net::{TcpListener, TcpStream},
};
use uuid::Uuid;

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
	fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
		self.0.lock().unwrap().extend_from_slice(buf);
		Ok(buf.len())
	}

	fn flush(&mut self) -> std::io::Result<()> {
		Ok(())
	}
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
	type Writer = Captured;

	fn make_writer(&'a self) -> Self::Writer {
		self.clone()
	}
}

/// Every tracing record of this test binary, written through the daemon's
/// redacting writer as `daemon.log` is.
fn captured_log() -> &'static Captured {
	static LOG: OnceLock<Captured> = OnceLock::new();
	LOG.get_or_init(|| {
		let captured = Captured::default();
		let writer = captured.clone();
		tracing::subscriber::set_global_default(
			tracing_subscriber::fmt()
				.with_max_level(tracing::Level::TRACE)
				.with_ansi(false)
				.with_writer(move || sd_core::common::redact::RedactingWriter::new(writer.clone()))
				.finish(),
		)
		.unwrap();
		captured
	})
}

struct Daemon {
	_temp: TempDir,
	core: Arc<Core>,
	addr: String,
	data_dir: PathBuf,
	library_id: Uuid,
}

async fn start_daemon() -> Daemon {
	captured_log();
	let temp = TempDir::new().unwrap();
	let data_dir = temp.path().join("core");
	let core = Arc::new(Core::new(data_dir.clone()).await.unwrap());
	let library = core
		.libraries
		.create_library("Clients", None, core.context.clone())
		.await
		.unwrap();
	let addr = {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		listener.local_addr().unwrap().to_string()
	};
	let server_addr = addr.clone();
	let server_core = core.clone();
	tokio::spawn(async move {
		let mut server = RpcServer::new(server_addr, server_core);
		let _ = server.start().await;
	});
	for _ in 0..100 {
		if auth::secret_path(&data_dir).exists() && TcpStream::connect(&addr).await.is_ok() {
			break;
		}
		tokio::time::sleep(Duration::from_millis(50)).await;
	}
	Daemon {
		_temp: temp,
		core,
		addr,
		data_dir,
		library_id: library.id(),
	}
}

impl Daemon {
	async fn first_line(&self, credential: Option<&str>) -> String {
		let secret = auth::read(&self.data_dir).await.unwrap();
		match credential {
			Some(credential) => auth::client_auth_line(&secret, credential),
			None => auth::auth_line(&secret),
		}
	}

	/// One request on a fresh connection; the parsed answer line.
	async fn call(
		&self,
		credential: Option<&str>,
		kind: &str,
		method: &str,
		payload: Value,
	) -> Value {
		let request = json!({ kind: {
			"method": method,
			"library_id": self.library_id,
			"payload": payload,
		}});
		let line = format!("{}{}\n", self.first_line(credential).await, request);
		let mut stream = TcpStream::connect(&self.addr).await.unwrap();
		stream.write_all(line.as_bytes()).await.unwrap();
		let mut answer = String::new();
		let _ =
			tokio::time::timeout(Duration::from_secs(10), stream.read_to_string(&mut answer)).await;
		serde_json::from_str(answer.lines().next().unwrap_or("null")).unwrap_or(Value::Null)
	}

	async fn action(&self, credential: Option<&str>, name: &str, payload: Value) -> Value {
		self.call(
			credential,
			"Action",
			&format!("action:{name}.input"),
			payload,
		)
		.await
	}

	async fn query(&self, credential: Option<&str>, name: &str, payload: Value) -> Value {
		self.call(credential, "Query", &format!("query:{name}"), payload)
			.await
	}
}

fn ok(answer: &Value) -> &Value {
	answer
		.get("JsonOk")
		.unwrap_or_else(|| panic!("expected success, got {answer}"))
}

fn failure(answer: &Value) -> String {
	assert!(
		answer.get("JsonOk").is_none(),
		"expected a failure, got {answer}"
	);
	answer.to_string()
}

fn refused(answer: &Value) -> bool {
	answer.to_string().contains("SecurityError")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_credential_binds_the_connection_until_revoked() {
	let daemon = start_daemon().await;

	// Off by default: nothing registers and no credential is taken.
	let answer = daemon
		.action(None, "clients.register", json!({ "name": "harness" }))
		.await;
	assert!(failure(&answer).contains("unavailable"), "{answer}");
	ok(&daemon
		.action(
			None,
			"config.app.update",
			json!({ "agent_bindings_enabled": true }),
		)
		.await);

	let registered = daemon
		.action(
			None,
			"clients.register",
			json!({ "name": "harness", "harness": "test", "preapprove": [] }),
		)
		.await;
	let credential = ok(&registered)["credential"].as_str().unwrap().to_string();
	assert!(credential.starts_with("sdc_") && credential.len() == 68);
	let client_id = ok(&registered)["client"]["id"]
		.as_str()
		.unwrap()
		.to_string();

	// The credential names the caller.
	let me = daemon
		.query(Some(&credential), "clients.whoami", json!({}))
		.await;
	assert_eq!(ok(&me)["name"], "harness");
	assert_eq!(ok(&me)["revoked"], false);

	// A client reaches only its own ops and a few reads.
	ok(&daemon
		.query(Some(&credential), "core.status", Value::Null)
		.await);
	for (kind, name) in [
		("Action", "clients.register"),
		("Action", "grants.create"),
		("Query", "grants.list"),
		("Query", "clients.list"),
	] {
		let method = if kind == "Action" {
			format!("action:{name}.input")
		} else {
			format!("query:{name}")
		};
		let answer = daemon
			.call(Some(&credential), kind, &method, json!({}))
			.await;
		assert!(failure(&answer).contains("forbidden"), "{name}: {answer}");
	}

	// A client op without a credential has no one to act for.
	let answer = daemon.query(None, "clients.whoami", json!({})).await;
	assert!(failure(&answer).contains("client_required"), "{answer}");

	// A wrong credential, a malformed one and an unknown field are refused
	// like a wrong secret.
	let wrong = format!("sdc_{}", "0".repeat(64));
	assert!(refused(
		&daemon.query(Some(&wrong), "core.status", Value::Null).await
	));
	assert!(refused(
		&daemon
			.query(Some("sdc_short"), "core.status", Value::Null)
			.await
	));
	let secret = auth::read(&daemon.data_dir).await.unwrap();
	let sibling = format!(
		"{}\n\"Ping\"\n",
		json!({ "auth": secret, "client": credential })
	);
	let mut stream = TcpStream::connect(&daemon.addr).await.unwrap();
	stream.write_all(sibling.as_bytes()).await.unwrap();
	let mut answer = String::new();
	let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_string(&mut answer)).await;
	assert!(
		answer.contains("SecurityError") && !answer.contains("Pong"),
		"{answer}"
	);

	// An open stream of the client closes when it is revoked, and the
	// credential is refused from then on.
	let mut stream = TcpStream::connect(&daemon.addr).await.unwrap();
	let subscribe = json!({ "Subscribe": { "event_types": ["LibraryOpened"], "filter": null } });
	stream
		.write_all(
			format!(
				"{}{subscribe}\n",
				daemon.first_line(Some(&credential)).await
			)
			.as_bytes(),
		)
		.await
		.unwrap();
	let mut lines = BufReader::new(stream).lines();
	let subscribed = lines.next_line().await.unwrap().unwrap();
	assert!(subscribed.contains("Subscribed"), "{subscribed}");

	ok(&daemon
		.action(None, "clients.revoke", json!({ "id": client_id }))
		.await);
	let closing = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
		.await
		.expect("the stream answers")
		.unwrap()
		.unwrap_or_default();
	assert!(closing.contains("client_revoked"), "{closing}");
	let after = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
		.await
		.expect("the stream closes");
	assert!(matches!(after, Ok(None)), "{after:?}");
	assert!(refused(
		&daemon
			.query(Some(&credential), "core.status", Value::Null)
			.await
	));

	let listed = daemon.query(None, "clients.list", json!({})).await;
	assert!(!ok(&listed)["clients"][0]["revoked_at"].is_null());

	// Turning the feature off refuses every credential.
	let again = daemon
		.action(None, "clients.register", json!({ "name": "second" }))
		.await;
	let second = ok(&again)["credential"].as_str().unwrap().to_string();
	ok(&daemon
		.query(Some(&second), "clients.whoami", json!({}))
		.await);
	ok(&daemon
		.action(
			None,
			"config.app.update",
			json!({ "agent_bindings_enabled": false }),
		)
		.await);
	assert!(refused(
		&daemon
			.query(Some(&second), "core.status", Value::Null)
			.await
	));

	// No credential reached the log.
	let log = String::from_utf8(captured_log().0.lock().unwrap().clone()).unwrap();
	for leaked in [&credential, &second] {
		assert!(
			!log.contains(leaked.as_str()),
			"a credential reached the log"
		);
	}
	assert!(
		!log.contains(&credential[4..]),
		"a credential's secret half reached the log"
	);
	drop(daemon.core);
}
