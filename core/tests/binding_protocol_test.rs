//! # Binding protocol conformance
//!
//! The published binding protocol, checked against a running daemon.
//!
//! The spec in `docs/protocol/bindings/v1.mdx` is the contract a third-party
//! harness codes against, so these tests hold it to the code: the committed
//! JSON Schemas must match the Rust types, every example in the spec must be a
//! fixture that validates against its schema, every request fixture replayed
//! against a daemon must answer with something its response schema accepts,
//! and the example client written only from the spec must pass.
//!
//! Set `SD_BLESS_PROTOCOL_SCHEMAS=1` to rewrite the schemas after a type
//! change you mean to publish.

use std::{
	path::{Path, PathBuf},
	sync::Arc,
	time::Duration,
};

use sd_core::{
	infra::{
		daemon::{auth, rpc::RpcServer},
		wire::json_schema::json_schema,
	},
	ops::{
		bindings::protocol::{
			registered_features, ProtocolInput, ProtocolOutput, KNOWN_FEATURES, PROTOCOL_VERSION,
		},
		clients::{
			prompts::GetPromptInput,
			whoami::{WhoamiInput, WhoamiOutput},
			Prompt,
		},
	},
	Core,
};
use serde_json::{json, Value};
use specta::{Type, TypeCollection};
use tempfile::TempDir;
use tokio::{
	io::{AsyncReadExt, AsyncWriteExt},
	net::{TcpListener, TcpStream},
};

/// Ops the spec publishes, each with the types its request and response
/// schemas come from.
const PUBLISHED: &[(&str, &str)] = &[
	("bindings.protocol", "Query"),
	("clients.whoami", "Query"),
	("clients.prompts.get", "Query"),
];

fn spec_dir() -> PathBuf {
	Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/protocol/bindings")
}

fn schema_of<T: Type>(title: &str) -> Value {
	let mut types = TypeCollection::default();
	let ty = T::definition(&mut types);
	let mut schema = json_schema(&ty, &types);
	let object = schema.as_object_mut().expect("an op type is an object");
	object.insert(
		"$schema".to_string(),
		json!("http://json-schema.org/draft-07/schema#"),
	);
	object.insert("title".to_string(), json!(title));
	schema
}

/// Every published schema, by file name, freshly generated from the types.
fn generated_schemas() -> Vec<(String, Value)> {
	let schema = |op: &str, side: &str, value: Value| (format!("{op}.{side}.schema.json"), value);
	vec![
		schema(
			"bindings.protocol",
			"request",
			schema_of::<ProtocolInput>("bindings.protocol request"),
		),
		schema(
			"bindings.protocol",
			"response",
			schema_of::<ProtocolOutput>("bindings.protocol response"),
		),
		schema(
			"clients.whoami",
			"request",
			schema_of::<WhoamiInput>("clients.whoami request"),
		),
		schema(
			"clients.whoami",
			"response",
			schema_of::<WhoamiOutput>("clients.whoami response"),
		),
		schema(
			"clients.prompts.get",
			"request",
			schema_of::<GetPromptInput>("clients.prompts.get request"),
		),
		schema(
			"clients.prompts.get",
			"response",
			schema_of::<Prompt>("clients.prompts.get response"),
		),
	]
}

fn read_json(path: &Path) -> Value {
	let text = std::fs::read_to_string(path)
		.unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
	serde_json::from_str(&text).unwrap_or_else(|e| panic!("{} is not JSON: {e}", path.display()))
}

fn committed_schema(op: &str, side: &str) -> Value {
	read_json(
		&spec_dir()
			.join("v1")
			.join(format!("{op}.{side}.schema.json")),
	)
}

fn fixture(op: &str, side: &str) -> Value {
	read_json(
		&spec_dir()
			.join("v1/examples")
			.join(format!("{op}.{side}.json")),
	)
}

fn assert_valid(schema: &Value, instance: &Value, what: &str) {
	let compiled = jsonschema::JSONSchema::compile(schema)
		.unwrap_or_else(|e| panic!("schema for {what} does not compile: {e}"));
	let errors: Vec<String> = match compiled.validate(instance) {
		Ok(()) => Vec::new(),
		Err(errors) => errors.map(|e| e.to_string()).collect(),
	};
	assert!(
		errors.is_empty(),
		"{what} does not match its schema: {errors:?}\n{instance:#}"
	);
}

#[test]
fn committed_schemas_match_the_types() {
	let dir = spec_dir().join("v1");
	let bless = std::env::var_os("SD_BLESS_PROTOCOL_SCHEMAS").is_some();
	let mut stale = Vec::new();
	for (name, schema) in generated_schemas() {
		let path = dir.join(&name);
		if bless {
			let text = serde_json::to_string_pretty(&schema).unwrap() + "\n";
			std::fs::write(&path, text).unwrap();
			continue;
		}
		let committed = std::fs::read_to_string(&path)
			.ok()
			.and_then(|text| serde_json::from_str::<Value>(&text).ok());
		if committed.as_ref() != Some(&schema) {
			stale.push(name);
		}
	}
	assert!(
		stale.is_empty(),
		"published schemas differ from the Rust types: {stale:?}; rerun with SD_BLESS_PROTOCOL_SCHEMAS=1 if the change is meant to ship"
	);
}

#[test]
fn every_example_in_the_spec_is_a_valid_fixture() {
	let spec = std::fs::read_to_string(spec_dir().join("v1.mdx")).unwrap();
	let shown = json_blocks(&spec);
	for (op, _) in PUBLISHED {
		for side in ["request", "response"] {
			let example = fixture(op, side);
			assert_valid(
				&committed_schema(op, side),
				&example,
				&format!("{op} {side} example"),
			);
			assert!(
				shown.contains(&example),
				"v1.mdx does not show the {op} {side} example as committed:\n{example:#}"
			);
		}
	}
}

/// Every fenced `json` block in the spec that parses as one JSON value.
fn json_blocks(spec: &str) -> Vec<Value> {
	spec.split("\n```json\n")
		.skip(1)
		.filter_map(|rest| rest.split("\n```").next())
		.filter_map(|block| serde_json::from_str(block).ok())
		.collect()
}

#[test]
fn the_spec_names_no_host_paths_or_internals() {
	let spec = std::fs::read_to_string(spec_dir().join("v1.mdx")).unwrap();
	for forbidden in [
		"/Users/",
		"/home/",
		"C:\\",
		"library.db",
		"sd_core",
		"crates/",
		"core/src",
		"--token ",
	] {
		assert!(!spec.contains(forbidden), "v1.mdx mentions {forbidden:?}");
	}
}

struct Daemon {
	_temp: TempDir,
	_core: Arc<Core>,
	addr: String,
	data_dir: PathBuf,
	library_id: uuid::Uuid,
}

async fn start_daemon() -> Daemon {
	let temp = TempDir::new().unwrap();
	let data_dir = temp.path().join("core");
	let core = Arc::new(Core::new(data_dir.clone()).await.unwrap());
	let library = core
		.libraries
		.create_library("Protocol", None, core.context.clone())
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
		_core: core,
		addr,
		data_dir,
		library_id: library.id(),
	}
}

impl Daemon {
	/// One request on a fresh connection, written as the spec says; the
	/// parsed response line. A client names no library, since it works in the
	/// one it registered in; the owner names the test library.
	async fn call(
		&self,
		credential: Option<&str>,
		kind: &str,
		name: &str,
		payload: Value,
	) -> Value {
		let secret = auth::read(&self.data_dir).await.unwrap();
		let auth = match credential {
			Some(credential) => json!({ "secret": secret, "client": credential }),
			None => json!(secret),
		};
		let method = if kind == "Action" {
			format!("action:{name}.input")
		} else {
			format!("query:{name}")
		};
		let library_id = credential.is_none().then_some(self.library_id);
		let request =
			json!({ kind: { "method": method, "library_id": library_id, "payload": payload } });
		let line = format!("{}\n{}\n", json!({ "auth": auth }), request);
		let mut stream = TcpStream::connect(&self.addr).await.unwrap();
		stream.write_all(line.as_bytes()).await.unwrap();
		let mut answer = String::new();
		let _ =
			tokio::time::timeout(Duration::from_secs(10), stream.read_to_string(&mut answer)).await;
		assert_eq!(
			answer.lines().count(),
			1,
			"a regular request gets exactly one line: {answer}"
		);
		serde_json::from_str(answer.trim()).unwrap()
	}

	async fn enable(&self) {
		ok(&self
			.call(
				None,
				"Action",
				"config.app.update",
				json!({ "agent_bindings_enabled": true }),
			)
			.await);
	}

	async fn register(&self) -> String {
		let registered = self
			.call(
				None,
				"Action",
				"clients.register",
				json!({ "name": "conformance", "harness": "test", "preapprove": [] }),
			)
			.await;
		ok(&registered)["credential"].as_str().unwrap().to_string()
	}
}

fn ok(answer: &Value) -> &Value {
	answer
		.get("JsonOk")
		.unwrap_or_else(|| panic!("expected success, got {answer}"))
}

/// The error text of a failed call, which carries the stable code as
/// `<code>:`.
fn error_text(answer: &Value) -> String {
	answer
		.get("Error")
		.unwrap_or_else(|| panic!("expected an error, got {answer}"))
		.to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn protocol_discovery_answers_owner_and_client() {
	let daemon = start_daemon().await;

	let off = daemon
		.call(None, "Query", "bindings.protocol", json!({}))
		.await;
	assert!(error_text(&off).contains("unavailable:"), "{off}");

	daemon.enable().await;
	let credential = daemon.register().await;
	let schema = committed_schema("bindings.protocol", "response");

	for caller in [None, Some(credential.as_str())] {
		let answer = daemon
			.call(caller, "Query", "bindings.protocol", json!({}))
			.await;
		let info = ok(&answer);
		assert_valid(&schema, info, "bindings.protocol response");
		assert_eq!(info["protocol_version"], PROTOCOL_VERSION);
		assert_eq!(info["min_supported"], 1);

		let features: Vec<String> = serde_json::from_value(info["features"].clone()).unwrap();
		assert_eq!(features, registered_features());
		assert!(features
			.iter()
			.all(|f| KNOWN_FEATURES.contains(&f.as_str())));
		assert!(!features.iter().any(|f| f == "mount"), "{features:?}");
	}

	let newer = daemon
		.call(
			Some(&credential),
			"Query",
			"bindings.protocol",
			json!({ "protocol_version": PROTOCOL_VERSION + 1 }),
		)
		.await;
	let text = error_text(&newer);
	assert!(text.contains("unsupported_version:"), "{newer}");
	assert!(
		text.contains(&format!("(max {PROTOCOL_VERSION})")),
		"{newer}"
	);

	// A field this daemon does not know is ignored, so a newer client still
	// gets an answer.
	ok(&daemon
		.call(
			Some(&credential),
			"Query",
			"bindings.protocol",
			json!({ "protocol_version": 1, "a_later_field": true }),
		)
		.await);
}

#[tokio::test(flavor = "multi_thread")]
async fn request_fixtures_replay_to_valid_responses() {
	let daemon = start_daemon().await;
	daemon.enable().await;
	let credential = daemon.register().await;

	for op in ["bindings.protocol", "clients.whoami"] {
		let answer = daemon
			.call(Some(&credential), "Query", op, fixture(op, "request"))
			.await;
		assert_valid(
			&committed_schema(op, "response"),
			ok(&answer),
			&format!("{op} replayed response"),
		);
	}

	// A prompt id from another daemon reads as unknown, whoever asks.
	let answer = daemon
		.call(
			Some(&credential),
			"Query",
			"clients.prompts.get",
			fixture("clients.prompts.get", "request"),
		)
		.await;
	assert!(error_text(&answer).contains("no prompt"), "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_example_client_passes() {
	let Ok(python) = which_python() else {
		return;
	};
	let daemon = start_daemon().await;
	daemon.enable().await;
	let credential = daemon.register().await;

	let token_dir = TempDir::new().unwrap();
	let token_file = token_dir.path().join("spacedrive.token");
	std::fs::write(&token_file, &credential).unwrap();

	let script = spec_dir().join("v1/examples/conformance.py");
	let output = tokio::process::Command::new(python)
		.arg("-I")
		.arg(&script)
		.arg("--data-dir")
		.arg(&daemon.data_dir)
		.arg("--addr")
		.arg(&daemon.addr)
		.env("SD_CLIENT_TOKEN_FILE", &token_file)
		.output()
		.await
		.unwrap();
	let stdout = String::from_utf8_lossy(&output.stdout);
	let stderr = String::from_utf8_lossy(&output.stderr);
	assert!(
		output.status.success(),
		"conformance.py failed\n{stdout}\n{stderr}"
	);
	assert!(!stdout.contains("FAIL"), "{stdout}");
	assert!(!stdout.contains(&credential) && !stderr.contains(&credential));
}

/// The Python the example client runs on, when this machine has one.
fn which_python() -> Result<PathBuf, ()> {
	for name in ["python3", "python"] {
		let found = std::process::Command::new(name)
			.arg("--version")
			.output()
			.is_ok_and(|output| output.status.success());
		if found {
			return Ok(PathBuf::from(name));
		}
	}
	Err(())
}
