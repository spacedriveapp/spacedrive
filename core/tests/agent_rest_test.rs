//! Acceptance for the space endpoint's REST surface, block reads and event
//! stream (`docs/core/design/space-endpoint.md`).
//!
//! Starts the endpoint on an ephemeral loopback port over one `Core` and
//! talks to it as a harness and a mount client do: plain HTTP, a bearer
//! token, the tool registry under `/v1/spaces/<space>/tools`, ranged block
//! reads with etags, and an SSE stream of changes.

#![cfg(unix)]

mod helpers;

use std::{path::Path, time::Duration};

use futures::StreamExt;
use helpers::*;
use reqwest::{header, StatusCode};
use sd_core::{
	domain::SpaceKind,
	infra::action::LibraryAction,
	ops::{
		grants::{
			create::{CreateGrantAction, CreateGrantInput, CreateGrantOutput},
			revoke::{RevokeGrantAction, RevokeGrantInput},
			GrantCap, TokenFormat,
		},
		spaces::{store::advance_authority_epoch, SpaceCreateAction, SpaceCreateInput},
	},
	service::agent_mcp::{self, Limits},
};
use serde_json::{json, Value};

const MIB: usize = 1024 * 1024;

async fn grant(
	harness: &IndexingHarness,
	path: &Path,
	caps: GrantCap,
) -> anyhow::Result<CreateGrantOutput> {
	Ok(CreateGrantAction::from_input(CreateGrantInput {
		path: path.to_path_buf(),
		caps: Some(caps),
		ttl_seconds: None,
		label: Some("rest acceptance".to_string()),
		kind: None,
		token_format: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?)
}

fn limits() -> Limits {
	Limits {
		rate_per_second: 1000.0,
		rate_burst: 1000.0,
		..Limits::default()
	}
}

struct Rest {
	http: reqwest::Client,
	base: String,
	token: String,
	space: String,
}

struct Reply {
	status: StatusCode,
	headers: header::HeaderMap,
	bytes: Vec<u8>,
}

impl Reply {
	fn json(&self) -> Value {
		serde_json::from_slice(&self.bytes).unwrap_or(Value::Null)
	}

	fn header(&self, name: &str) -> String {
		self.headers
			.get(name)
			.map(|value| value.to_str().unwrap().to_string())
			.unwrap_or_default()
	}

	fn code(&self) -> String {
		self.json()["error"]["code"]
			.as_str()
			.unwrap_or_default()
			.to_string()
	}
}

impl Rest {
	fn new(base: &str, token: &str, space: &str) -> Self {
		Self {
			http: reqwest::Client::new(),
			base: base.to_string(),
			token: token.to_string(),
			space: space.to_string(),
		}
	}

	fn url(&self, rest: &str) -> String {
		format!("{}/v1/spaces/{}/{rest}", self.base, self.space)
	}

	async fn send(&self, request: reqwest::RequestBuilder) -> Reply {
		let response = request
			.bearer_auth(&self.token)
			.send()
			.await
			.expect("request");
		Reply {
			status: response.status(),
			headers: response.headers().clone(),
			bytes: response.bytes().await.expect("body").to_vec(),
		}
	}

	async fn get(&self, rest: &str) -> Reply {
		self.send(self.http.get(self.url(rest))).await
	}

	async fn blocks(&self, path: &str, range: Option<&str>, if_match: Option<&str>) -> Reply {
		let mut request = self.http.get(self.url(&format!("blocks/{path}")));
		if let Some(range) = range {
			request = request.header(header::RANGE, range);
		}
		if let Some(tag) = if_match {
			request = request.header(header::IF_MATCH, tag);
		}
		self.send(request).await
	}

	async fn tool(&self, name: &str, arguments: Value) -> Reply {
		self.send(
			self.http
				.post(self.url(&format!("tools/{name}")))
				.header(header::CONTENT_TYPE, "application/json")
				.body(arguments.to_string()),
		)
		.await
	}

	async fn ok(&self, name: &str, arguments: Value) -> Value {
		let reply = self.tool(name, arguments.clone()).await;
		assert_eq!(
			reply.status,
			StatusCode::OK,
			"{name} {arguments}: {}",
			reply.json()
		);
		reply.json()
	}
}

/// The MCP `tools/list` result for `token`, for comparing the surfaces.
async fn mcp_tools(base: &str, token: &str) -> Value {
	let http = reqwest::Client::new();
	let post = |body: Value, session: Option<String>| {
		let mut request = http
			.post(format!("{base}/mcp"))
			.bearer_auth(token)
			.header(header::ACCEPT, "application/json, text/event-stream")
			.header(header::CONTENT_TYPE, "application/json")
			.body(body.to_string());
		if let Some(session) = session {
			request = request.header("mcp-session-id", session);
		}
		request.send()
	};
	let init = post(
		json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
			"protocolVersion": "2025-06-18", "capabilities": {},
			"clientInfo": { "name": "rest", "version": "0" },
		}}),
		None,
	)
	.await
	.unwrap();
	let session = init.headers()["mcp-session-id"]
		.to_str()
		.unwrap()
		.to_string();
	let bytes = post(
		json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
		Some(session),
	)
	.await
	.unwrap()
	.bytes()
	.await
	.unwrap();
	let reply: Value = serde_json::from_slice(&bytes).unwrap();
	reply["result"].clone()
}

#[tokio::test]
async fn rest_serves_tools_and_block_reads_from_one_registry() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_rest")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked
		.write_file("project/docs/readme.md", "# Readme\nline two\n")
		.await?;
	tracked.write_file("project/small.txt", "hello").await?;
	tracked.write_file("project/empty.txt", "").await?;
	tracked.write_file("private/secret.txt", "secret").await?;
	tracked.track().await?;
	let outside = harness.create_test_dir("outside").await?;
	outside.write_file("secret.txt", "outside secret").await?;

	let base = std::fs::canonicalize(harness.temp_path())?;
	let project = base.join("tracked/project");
	// 2.5 MiB of a repeating pattern, so every offset's byte is known.
	let pattern: Vec<u8> = (0..(5 * MIB / 2)).map(|i| (i % 251) as u8).collect();
	std::fs::write(project.join("blocks.bin"), &pattern)?;
	let big: Vec<u8> = (0..(10 * MIB)).map(|i| (i % 253) as u8).collect();
	std::fs::write(project.join("big.bin"), &big)?;
	std::fs::create_dir_all(project.join("page"))?;
	for i in 0..5 {
		std::fs::write(project.join(format!("page/f{i}.txt")), "x")?;
	}
	std::os::unix::fs::symlink(base.join("outside/secret.txt"), project.join("escape.txt"))?;

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(harness.core.context.clone(), listener, limits())?;
	let url = format!("http://{bound}");
	let issued = grant(&harness, &project, GrantCap::Read).await?;
	let space = issued.grant.id.to_string();
	let rest = Rest::new(&url, &issued.token, &space);

	// The space list names the one grant the token reaches.
	let reply = rest.send(rest.http.get(format!("{url}/v1/spaces"))).await;
	assert_eq!(reply.status, StatusCode::OK, "{}", reply.json());
	let spaces = reply.json();
	assert_eq!(spaces.as_array().unwrap().len(), 1);
	assert_eq!(spaces[0]["id"], json!(space));
	assert_eq!(spaces[0]["name"], json!("rest acceptance"));
	assert_eq!(spaces[0]["caps"], json!("read"));
	assert!(spaces[0]["expires_at"].is_string());

	// One registry: the REST tool table is MCP's tools/list, byte for byte.
	let reply = rest.get("tools").await;
	assert_eq!(reply.status, StatusCode::OK);
	assert_eq!(reply.json(), mcp_tools(&url, &issued.token).await);

	// Tool calls answer with the structured content.
	let read = rest.ok("read", json!({ "path": "small.txt" })).await;
	assert_eq!(read["bytes_read"], json!(5));
	assert_eq!(read["content"], json!("hello"));
	let lines = rest
		.ok("read", json!({ "path": "docs/readme.md", "start_line": 2 }))
		.await;
	assert_eq!(lines["content"], json!("line two\n"));
	assert_eq!(read["path"], json!("small.txt"));
	let listing = rest.ok("list_dir", json!({ "path": "docs" })).await;
	assert_eq!(listing["entries"][0]["path"], json!("docs/readme.md"));
	let stat = rest.ok("stat", json!({ "path": "small.txt" })).await;
	assert_eq!(stat["size"], json!(5));
	assert!(stat["content_hash"].is_string(), "{stat}");
	let reply = rest.tool("get_skill", json!({})).await;
	assert_eq!(reply.status, StatusCode::OK);
	assert!(reply.header("content-type").starts_with("text/markdown"));
	assert_eq!(String::from_utf8(reply.bytes).unwrap(), agent_mcp::SKILL);
	let reply = rest.tool("read", json!({ "path": "missing.txt" })).await;
	assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.json());
	assert_eq!(reply.code(), "not_found");
	let reply = rest
		.tool("read", json!({ "path": "small.txt", "offset": "x" }))
		.await;
	assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.json());
	let reply = rest.tool("nope", json!({})).await;
	assert_eq!(reply.status, StatusCode::NOT_FOUND);
	let reply = rest
		.tool("write_file", json!({ "path": "new.txt", "content": "x" }))
		.await;
	assert_eq!(reply.status, StatusCode::FORBIDDEN, "read-only grant");
	assert_eq!(reply.code(), "forbidden");

	// Stat: files carry an etag and the block size; the root stats too.
	let reply = rest.get("stat/blocks.bin").await;
	assert_eq!(reply.status, StatusCode::OK, "{}", reply.json());
	let stat = reply.json();
	assert_eq!(stat["kind"], json!("file"));
	assert_eq!(stat["size"], json!(pattern.len()));
	assert_eq!(stat["block_size"], json!(MIB));
	let etag = stat["etag"].as_str().unwrap().to_string();
	assert!(etag.starts_with("\"f-") && etag.ends_with('"'), "{etag}");
	let root = rest.get("stat/").await.json();
	assert_eq!(root["kind"], json!("directory"));
	assert_eq!(root["path"], json!(""));
	assert!(root.get("etag").is_none());
	assert_eq!(rest.get("stat/missing").await.status, StatusCode::NOT_FOUND);

	// List: sorted by name, links reported and not followed, paged by name.
	let listing = rest.get("list/").await.json();
	let names: Vec<&str> = listing["entries"]
		.as_array()
		.unwrap()
		.iter()
		.map(|e| e["path"].as_str().unwrap())
		.collect();
	assert_eq!(
		names,
		[
			"big.bin",
			"blocks.bin",
			"docs",
			"empty.txt",
			"escape.txt",
			"page",
			"small.txt"
		]
	);
	let link = &listing["entries"][4];
	assert_eq!(link["kind"], json!("symlink"));
	assert!(link.get("etag").is_none());
	assert!(listing.get("next_cursor").is_none());
	let mut seen = Vec::new();
	let mut cursor: Option<String> = None;
	loop {
		let query = match &cursor {
			Some(cursor) => format!("list/page?limit=2&cursor={cursor}"),
			None => "list/page?limit=2".to_string(),
		};
		let page = rest.get(&query).await.json();
		for entry in page["entries"].as_array().unwrap() {
			seen.push(entry["path"].as_str().unwrap().to_string());
		}
		match page["next_cursor"].as_str() {
			Some(next) => cursor = Some(next.to_string()),
			None => break,
		}
	}
	assert_eq!(
		seen,
		(0..5).map(|i| format!("page/f{i}.txt")).collect::<Vec<_>>()
	);
	assert_eq!(
		rest.get("list/small.txt").await.status,
		StatusCode::BAD_REQUEST
	);

	// Block reads: aligned, unaligned, the short last block, open ranges.
	let reply = rest
		.blocks("blocks.bin", Some("bytes=1048576-2097151"), None)
		.await;
	assert_eq!(reply.status, StatusCode::PARTIAL_CONTENT);
	assert_eq!(reply.bytes, pattern[MIB..2 * MIB]);
	assert_eq!(
		reply.header("content-range"),
		format!("bytes 1048576-2097151/{}", pattern.len())
	);
	assert_eq!(reply.header("content-length"), MIB.to_string());
	assert_eq!(reply.header("content-type"), "application/octet-stream");
	assert_eq!(reply.header("etag"), etag);
	let reply = rest
		.blocks("blocks.bin", Some("bytes=1000-1999"), None)
		.await;
	assert_eq!(reply.bytes, pattern[1000..2000]);
	let reply = rest
		.blocks("blocks.bin", Some("bytes=2097152-3145727"), None)
		.await;
	assert_eq!(reply.status, StatusCode::PARTIAL_CONTENT);
	assert_eq!(reply.bytes, pattern[2 * MIB..]);
	assert_eq!(
		reply.header("content-range"),
		format!("bytes 2097152-{}/{}", pattern.len() - 1, pattern.len())
	);
	let reply = rest
		.blocks("blocks.bin", Some("bytes=2500000-"), None)
		.await;
	assert_eq!(reply.bytes, pattern[2_500_000..]);

	// One answer carries at most 8 MiB.
	let reply = rest.blocks("big.bin", Some("bytes=0-"), None).await;
	assert_eq!(reply.status, StatusCode::PARTIAL_CONTENT);
	assert_eq!(reply.bytes.len(), 8 * MIB);
	assert_eq!(reply.bytes, big[..8 * MIB]);
	assert_eq!(
		reply.header("content-range"),
		format!("bytes 0-{}/{}", 8 * MIB - 1, big.len())
	);

	// Past the end, and on an empty file, the answer is 416.
	let reply = rest
		.blocks("blocks.bin", Some("bytes=3145728-"), None)
		.await;
	assert_eq!(reply.status, StatusCode::RANGE_NOT_SATISFIABLE);
	assert_eq!(
		reply.header("content-range"),
		format!("bytes */{}", pattern.len())
	);
	assert_eq!(reply.code(), "range");
	let reply = rest.blocks("empty.txt", Some("bytes=0-"), None).await;
	assert_eq!(reply.status, StatusCode::RANGE_NOT_SATISFIABLE);

	// A missing or multiple range is refused.
	let reply = rest.blocks("blocks.bin", None, None).await;
	assert_eq!(reply.status, StatusCode::BAD_REQUEST);
	assert_eq!(reply.code(), "invalid");
	let reply = rest.blocks("blocks.bin", Some("bytes=0-1,5-6"), None).await;
	assert_eq!(reply.status, StatusCode::BAD_REQUEST);

	// If-Match passes while the file is unchanged and fails once it changes.
	let reply = rest
		.blocks("blocks.bin", Some("bytes=0-9"), Some(&etag))
		.await;
	assert_eq!(reply.status, StatusCode::PARTIAL_CONTENT);
	std::fs::write(project.join("blocks.bin"), b"rewritten")?;
	let reply = rest
		.blocks("blocks.bin", Some("bytes=0-9"), Some(&etag))
		.await;
	assert_eq!(reply.status, StatusCode::PRECONDITION_FAILED);
	assert_eq!(reply.code(), "stale");
	let current = reply.json()["error"]["etag"].as_str().unwrap().to_string();
	assert_ne!(current, etag);
	assert_eq!(
		rest.get("stat/blocks.bin").await.json()["etag"],
		json!(current)
	);
	assert!(reply.bytes.len() < 512, "no file bytes in a 412");

	// A link out of the root, and a dot segment, are refused.
	let reply = rest.blocks("escape.txt", Some("bytes=0-"), None).await;
	assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.json());
	assert_eq!(reply.code(), "forbidden");
	assert!(!String::from_utf8_lossy(&reply.bytes).contains(base.to_str().unwrap()));
	for path in ["docs%2F..%2Fsmall.txt", "..%2Fprivate%2Fsecret.txt", "a//b"] {
		let reply = rest.blocks(path, Some("bytes=0-"), None).await;
		assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
	}

	// A space the token does not grant is the same 404 as no space at all.
	let private = grant(&harness, &base.join("tracked/private"), GrantCap::Read).await?;
	for other in [private.grant.id.to_string(), "not-a-space".to_string()] {
		let wrong = Rest::new(&url, &issued.token, &other);
		let reply = wrong.get("stat/small.txt").await;
		assert_eq!(reply.status, StatusCode::NOT_FOUND, "{other}");
		assert_eq!(reply.code(), "not_found");
	}

	// The token travels in the header only, from no browser, and every bad
	// token gets the same 401.
	let reply = rest
		.get(&format!("stat/small.txt?token={}", issued.token))
		.await;
	assert_eq!(reply.status, StatusCode::BAD_REQUEST);
	let reply = rest
		.send(
			rest.http
				.get(rest.url("stat/small.txt"))
				.header(header::ORIGIN, "https://example.com"),
		)
		.await;
	assert_eq!(reply.status, StatusCode::FORBIDDEN);
	let reply = rest
		.send(
			rest.http
				.request(reqwest::Method::OPTIONS, rest.url("tools")),
		)
		.await;
	assert_eq!(reply.status, StatusCode::FORBIDDEN);
	let stranger = Rest::new(&url, &format!("sdg_{}", "0".repeat(64)), &space);
	let unknown = stranger.get("stat/small.txt").await;
	assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);
	assert_eq!(
		unknown.header("www-authenticate"),
		"Bearer realm=\"spacedrive\""
	);
	RevokeGrantAction::from_input(RevokeGrantInput {
		id: private.grant.id,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?;
	let revoked = Rest::new(&url, &private.token, &private.grant.id.to_string());
	let reply = revoked.get("stat/secret.txt").await;
	assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
	assert_eq!(reply.bytes, unknown.bytes, "one body for every 401");

	harness.shutdown().await?;
	Ok(())
}

/// One SSE event: its id, name and data.
#[derive(Debug)]
struct Event {
	id: Option<String>,
	name: String,
	data: Value,
}

struct Stream {
	body: futures::stream::BoxStream<'static, reqwest::Result<bytes::Bytes>>,
	buffer: String,
}

impl Stream {
	async fn open(rest: &Rest, last_event_id: Option<&str>) -> (StatusCode, Option<Self>) {
		let mut request = rest
			.http
			.get(rest.url("events"))
			.bearer_auth(&rest.token)
			.header(header::ACCEPT, "text/event-stream");
		if let Some(id) = last_event_id {
			request = request.header("last-event-id", id);
		}
		let response = request.send().await.expect("events");
		let status = response.status();
		if status != StatusCode::OK {
			return (status, None);
		}
		(
			status,
			Some(Self {
				body: response.bytes_stream().boxed(),
				buffer: String::new(),
			}),
		)
	}

	/// Read for `span` and count the heartbeat comments, failing if the
	/// stream closes or carries an event.
	async fn heartbeats_for(&mut self, span: Duration) -> usize {
		let deadline = tokio::time::Instant::now() + span;
		while let Ok(chunk) = tokio::time::timeout_at(deadline, self.body.next()).await {
			let chunk = chunk.expect("the stream stays open").expect("a chunk");
			self.buffer.push_str(&String::from_utf8_lossy(&chunk));
		}
		let beats = self.buffer.matches(": keep\n\n").count();
		assert_eq!(
			self.buffer.replace(": keep\n\n", ""),
			"",
			"only heartbeats arrive"
		);
		self.buffer.clear();
		beats
	}

	/// The next event, skipping comments, or `None` when the stream closed.
	async fn next(&mut self) -> Option<Event> {
		loop {
			while let Some(end) = self.buffer.find("\n\n") {
				let block: String = self.buffer.drain(..end + 2).collect();
				let mut event = Event {
					id: None,
					name: "message".to_string(),
					data: Value::Null,
				};
				let mut any = false;
				for line in block.lines() {
					if let Some(id) = line.strip_prefix("id: ") {
						event.id = Some(id.to_string());
						any = true;
					} else if let Some(name) = line.strip_prefix("event: ") {
						event.name = name.to_string();
						any = true;
					} else if let Some(data) = line.strip_prefix("data: ") {
						event.data = serde_json::from_str(data).unwrap();
					}
				}
				if any {
					return Some(event);
				}
			}
			let chunk = tokio::time::timeout(Duration::from_secs(20), self.body.next())
				.await
				.expect("an event within 20 s")?
				.ok()?;
			self.buffer.push_str(&String::from_utf8_lossy(&chunk));
		}
	}
}

#[tokio::test]
async fn rest_event_stream_carries_writes_resets_and_ends() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_rest_events")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/a.txt", "a").await?;
	tracked.track().await?;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let project = base.join("tracked/project");

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(harness.core.context.clone(), listener, limits())?;
	let url = format!("http://{bound}");
	let issued = grant(&harness, &project, GrantCap::ReadWrite).await?;
	let rest = Rest::new(&url, &issued.token, &issued.grant.id.to_string());

	// A write through the tool reaches an open stream as a create.
	let (status, stream) = Stream::open(&rest, None).await;
	assert_eq!(status, StatusCode::OK);
	let mut stream = stream.unwrap();
	rest.ok(
		"write_file",
		json!({ "path": "notes/new.txt", "content": "hi" }),
	)
	.await;
	let event = stream.next().await.expect("a change");
	assert_eq!(event.name, "change");
	assert_eq!(event.data["op"], json!("create"));
	assert_eq!(event.data["path"], json!("notes/new.txt"));
	let first = event.id.clone().unwrap();
	let (log, seq) = first.rsplit_once('-').unwrap();
	assert_eq!(seq, event.data["seq"].to_string());

	// A second write, then a reconnect from the first id replays only it.
	let stat = rest.ok("stat", json!({ "path": "a.txt" })).await;
	rest.ok(
		"write_file",
		json!({ "path": "a.txt", "content": "b", "expect": { "content_hash": stat["content_hash"] } }),
	)
	.await;
	let event = stream.next().await.expect("a second change");
	assert_eq!(event.data["op"], json!("modify"));
	assert_eq!(event.data["path"], json!("a.txt"));
	drop(stream);
	let (_, replay) = Stream::open(&rest, Some(&first)).await;
	let mut replay = replay.unwrap();
	let event = replay.next().await.unwrap();
	assert_eq!(event.name, "change");
	assert_eq!(event.data["path"], json!("a.txt"));
	drop(replay);

	// An id from another log, or one the server never issued, resets.
	for id in [
		"0-1".to_string(),
		format!("{log}-999999"),
		"junk".to_string(),
	] {
		let (_, stream) = Stream::open(&rest, Some(&id)).await;
		let mut stream = stream.unwrap();
		let event = stream.next().await.unwrap();
		assert_eq!(event.name, "reset", "{id}");
	}

	// A grant holds four streams at once; a fifth evicts the oldest, which
	// gets reset and then closes.
	let mut held = Vec::new();
	for _ in 0..4 {
		let (status, stream) = Stream::open(&rest, None).await;
		assert_eq!(status, StatusCode::OK);
		held.push(stream.unwrap());
	}
	let (status, newest) = Stream::open(&rest, None).await;
	assert_eq!(status, StatusCode::OK);
	let mut oldest = held.remove(0);
	let event = oldest.next().await.expect("reset");
	assert_eq!(event.name, "reset");
	assert!(oldest.next().await.is_none(), "the evicted stream closes");
	held.push(newest.unwrap());
	held.drain(..held.len() - 1);

	// Revoking the grant ends the stream.
	let mut stream = held.pop().unwrap();
	RevokeGrantAction::from_input(RevokeGrantInput {
		id: issued.grant.id,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?;
	let event = stream.next().await.expect("end");
	assert_eq!(event.name, "end");
	assert!(stream.next().await.is_none(), "the stream closes after end");

	harness.shutdown().await?;
	Ok(())
}

/// Raising a space's epoch retires a signed grant minted before it, and an
/// event stream that grant already holds open ends the way a revoked one does.
#[tokio::test]
async fn a_raised_epoch_ends_an_open_signed_stream() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_rest_epoch_stream")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/a.txt", "a").await?;
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");
	let space = SpaceCreateAction::from_input(SpaceCreateInput {
		name: Some("Project".to_string()),
		kind: SpaceKind::Folder,
		path: Some(project.clone()),
		content_indexing: None,
		protected: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?
	.space;
	let issued = CreateGrantAction::from_input(CreateGrantInput {
		path: project,
		caps: Some(GrantCap::ReadWrite),
		ttl_seconds: None,
		label: Some("rest epoch".to_string()),
		kind: None,
		token_format: Some(TokenFormat::Signed),
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?;

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(harness.core.context.clone(), listener, limits())?;
	let rest = Rest::new(
		&format!("http://{bound}"),
		&issued.token,
		&space.id.to_string(),
	);
	let (status, stream) = Stream::open(&rest, None).await;
	assert_eq!(status, StatusCode::OK);
	let mut stream = stream.unwrap();

	advance_authority_epoch(&harness.core.context, &space)
		.await
		.map_err(anyhow::Error::msg)?;
	let event = tokio::time::timeout(Duration::from_secs(10), stream.next())
		.await?
		.expect("end");
	assert_eq!(event.name, "end");
	assert!(stream.next().await.is_none(), "the stream closes after end");
	let (status, _) = Stream::open(&rest, None).await;
	assert_eq!(status, StatusCode::UNAUTHORIZED);

	harness.shutdown().await?;
	Ok(())
}

/// A mount that is up but not reading must keep its invalidations, so a quiet
/// stream has no idle close and stays open on heartbeats alone.
/// A client that stops reading is closed after the write timeout; that path is
/// unit-tested in `events.rs`, since stalling a real socket means filling the
/// kernel's buffers first.
#[tokio::test]
async fn rest_event_stream_stays_open_without_events() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_rest_quiet")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/a.txt", "a").await?;
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(
		harness.core.context.clone(),
		listener,
		Limits {
			stream_heartbeat: Duration::from_millis(200),
			..limits()
		},
	)?;
	let issued = grant(&harness, &project, GrantCap::ReadWrite).await?;
	let rest = Rest::new(
		&format!("http://{bound}"),
		&issued.token,
		&issued.grant.id.to_string(),
	);
	let (status, stream) = Stream::open(&rest, None).await;
	assert_eq!(status, StatusCode::OK);
	let mut stream = stream.unwrap();

	let beats = stream.heartbeats_for(Duration::from_secs(3)).await;
	assert!(beats >= 10, "a heartbeat every 200 ms, got {beats}");
	rest.ok(
		"write_file",
		json!({ "path": "late.txt", "content": "late" }),
	)
	.await;
	let event = stream.next().await.expect("a change on the quiet stream");
	assert_eq!(event.data["path"], json!("late.txt"));

	harness.shutdown().await?;
	Ok(())
}

#[tokio::test]
async fn rest_event_stream_carries_watcher_changes() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_rest_watcher")
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/a.txt", "a").await?;
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(harness.core.context.clone(), listener, limits())?;
	let issued = grant(&harness, &project, GrantCap::Read).await?;
	let rest = Rest::new(
		&format!("http://{bound}"),
		&issued.token,
		&issued.grant.id.to_string(),
	);
	let (status, stream) = Stream::open(&rest, None).await;
	assert_eq!(status, StatusCode::OK);
	let mut stream = stream.unwrap();

	// A change made outside Spacedrive reaches the stream through the watcher.
	std::fs::write(project.join("fresh.txt"), "fresh")?;
	loop {
		let event = stream.next().await.expect("a watcher change");
		if event.name == "change" && event.data["path"] == json!("fresh.txt") {
			break;
		}
	}

	harness.shutdown().await?;
	Ok(())
}

#[tokio::test]
async fn rest_block_reads_spend_their_own_byte_budget() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_rest_block_budget")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/small.txt", "hello").await?;
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");
	std::fs::write(project.join("blocks.bin"), vec![7u8; 3 * MIB])?;

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(
		harness.core.context.clone(),
		listener,
		Limits {
			block_bytes_per_hour: 2 * MIB as u64,
			bytes_per_hour: 64 * 1024,
			..limits()
		},
	)?;
	let issued = grant(&harness, &project, GrantCap::Read).await?;
	let rest = Rest::new(
		&format!("http://{bound}"),
		&issued.token,
		&issued.grant.id.to_string(),
	);

	// Two 1 MiB blocks fit the 2 MiB block budget, though each is far over
	// the 64 KiB tools budget, which they do not touch.
	for block in 0..2 {
		let range = format!("bytes={}-{}", block * MIB, (block + 1) * MIB - 1);
		let reply = rest.blocks("blocks.bin", Some(&range), None).await;
		assert_eq!(reply.status, StatusCode::PARTIAL_CONTENT, "block {block}");
	}
	let reply = rest.ok("read", json!({ "path": "small.txt" })).await;
	assert_eq!(reply["content"], json!("hello"));

	// The third block finds the budget spent and is told when to come back.
	let reply = rest
		.blocks("blocks.bin", Some("bytes=2097152-3145727"), None)
		.await;
	assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
	assert_eq!(reply.code(), "limited");
	let retry: u64 = reply.header("retry-after").parse()?;
	assert!(
		retry > 60,
		"the window resets within the hour, not in {retry} s"
	);

	// Tools and stat keep their own budget.
	assert_eq!(rest.get("stat/blocks.bin").await.status, StatusCode::OK);

	harness.shutdown().await?;
	Ok(())
}

/// Run one MCP tool call for `token` and return the JSON-RPC result.
async fn mcp_call(base: &str, token: &str, name: &str, arguments: Value) -> Value {
	let http = reqwest::Client::new();
	let post = |body: Value, session: Option<String>| {
		let mut request = http
			.post(format!("{base}/mcp"))
			.bearer_auth(token)
			.header(header::ACCEPT, "application/json, text/event-stream")
			.header(header::CONTENT_TYPE, "application/json")
			.body(body.to_string());
		if let Some(session) = session {
			request = request.header("mcp-session-id", session);
		}
		request.send()
	};
	let init = post(
		json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
			"protocolVersion": "2025-06-18", "capabilities": {},
			"clientInfo": { "name": "rest", "version": "0" },
		}}),
		None,
	)
	.await
	.unwrap();
	let session = init.headers()["mcp-session-id"]
		.to_str()
		.unwrap()
		.to_string();
	let bytes = post(
		json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
			"params": { "name": name, "arguments": arguments } }),
		Some(session),
	)
	.await
	.unwrap()
	.bytes()
	.await
	.unwrap();
	let reply: Value = serde_json::from_slice(&bytes).unwrap();
	reply["result"].clone()
}

#[tokio::test]
async fn tool_arguments_are_checked_against_the_schema_on_both_surfaces() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_rest_arguments")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/a.txt", "a").await?;
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(harness.core.context.clone(), listener, limits())?;
	let url = format!("http://{bound}");
	let issued = grant(&harness, &project, GrantCap::ReadWrite).await?;
	let rest = Rest::new(&url, &issued.token, &issued.grant.id.to_string());
	let stat = rest.ok("stat", json!({ "path": "a.txt" })).await;
	let expect = json!({ "content_hash": stat["content_hash"] });

	// A move that names its source `from` is refused, and nothing moves,
	// rather than the source falling back to the grant root.
	let misnamed = json!({ "from": "a.txt", "to": "b.txt", "expect": expect });
	let reply = rest.tool("move", misnamed.clone()).await;
	assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.json());
	assert_eq!(reply.code(), "invalid");
	let message = reply.json()["error"]["message"]
		.as_str()
		.unwrap()
		.to_string();
	assert!(message.contains("unknown field `from`"), "{message}");
	let result = mcp_call(&url, &issued.token, "move", misnamed).await;
	assert_eq!(result["isError"], json!(true), "{result}");
	let text = result["content"][0]["text"].as_str().unwrap();
	assert!(text.contains("unknown field `from`"), "{text}");
	assert!(project.join("a.txt").exists() && !project.join("b.txt").exists());
	assert!(project.exists(), "the grant root stays where it was");

	// A required path that is missing, or not a string, is refused.
	let reply = rest.tool("read", json!({})).await;
	assert_eq!(reply.status, StatusCode::BAD_REQUEST);
	let message = reply.json()["error"]["message"]
		.as_str()
		.unwrap()
		.to_string();
	assert_eq!(message, "invalid arguments: missing field `path`");
	let result = mcp_call(&url, &issued.token, "read", json!({})).await;
	assert_eq!(result["isError"], json!(true), "{result}");
	assert_eq!(
		result["content"][0]["text"],
		json!("invalid arguments: missing field `path`")
	);
	let reply = rest.tool("read", json!({ "path": 5 })).await;
	assert_eq!(reply.status, StatusCode::BAD_REQUEST);

	// An optional path may be left out, and a tool without one refuses it.
	rest.ok("list_dir", json!({})).await;
	let reply = rest.tool("get_skill", json!({ "path": "a.txt" })).await;
	assert_eq!(reply.status, StatusCode::BAD_REQUEST);

	harness.shutdown().await?;
	Ok(())
}

#[tokio::test]
async fn requests_route_by_the_space_a_grant_resolves_to() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_rest_spaces")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/docs/a.txt", "a").await?;
	tracked.write_file("loose/b.txt", "b").await?;
	tracked.track().await?;
	let base = std::fs::canonicalize(harness.temp_path())?.join("tracked");
	// Made before the space, so the grant row names no space and the grant is
	// placed by its directory.
	let early = grant(&harness, &base.join("project/docs"), GrantCap::Read).await?;
	let space = SpaceCreateAction::from_input(SpaceCreateInput {
		name: Some("Project".to_string()),
		kind: SpaceKind::Folder,
		path: Some(base.join("project")),
		content_indexing: None,
		protected: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?
	.space;

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(harness.core.context.clone(), listener, limits())?;
	let url = format!("http://{bound}");
	let spaces_of = |token: &str| {
		let rest = Rest::new(&url, token, "");
		async move {
			rest.send(rest.http.get(format!("{}/v1/spaces", rest.base)))
				.await
		}
	};

	// A grant inside a space lends from that space and is reached by its id.
	let inside = grant(&harness, &base.join("project/docs"), GrantCap::ReadWrite).await?;
	let listed = spaces_of(&inside.token).await;
	assert_eq!(listed.status, StatusCode::OK, "{}", listed.json());
	assert_eq!(listed.json()[0]["id"], json!(space.id.to_string()));
	assert_eq!(listed.json()[0]["name"], json!("Project"));
	let rest = Rest::new(&url, &inside.token, &space.id.to_string());
	let read = rest.ok("read", json!({ "path": "a.txt" })).await;
	assert_eq!(read["content"], json!("a"));
	assert_eq!(rest.get("stat/a.txt").await.status, StatusCode::OK);

	let listed = spaces_of(&early.token).await;
	assert_eq!(listed.json()[0]["id"], json!(space.id.to_string()));
	let early_rest = Rest::new(&url, &early.token, &space.id.to_string());
	assert_eq!(early_rest.get("stat/a.txt").await.status, StatusCode::OK);

	// The grant id no longer names a space.
	let by_grant = Rest::new(&url, &inside.token, &inside.grant.id.to_string());
	let reply = by_grant.tool("read", json!({ "path": "a.txt" })).await;
	assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.json());
	assert_eq!(reply.code(), "not_found");
	assert_eq!(
		by_grant.get("stat/a.txt").await.status,
		StatusCode::NOT_FOUND
	);

	// Writes name the epoch they were made against. Spaces carry no epoch
	// yet, so only 0 is current.
	let reply = rest
		.tool(
			"write_file",
			json!({ "path": "stale.txt", "content": "x", "epoch": 3 }),
		)
		.await;
	assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.json());
	assert_eq!(reply.code(), "stale_epoch");
	assert_eq!(reply.json()["error"]["epoch"], json!(0));
	assert!(!base.join("project/docs/stale.txt").exists());
	let result = mcp_call(
		&url,
		&inside.token,
		"write_file",
		json!({ "path": "stale.txt", "content": "x", "epoch": 3 }),
	)
	.await;
	assert_eq!(result["isError"], json!(true), "{result}");
	let text = result["content"][0]["text"].as_str().unwrap();
	assert!(
		text.starts_with("stale_epoch") && text.contains('0'),
		"{text}"
	);
	assert!(!base.join("project/docs/stale.txt").exists());
	rest.ok(
		"write_file",
		json!({ "path": "current.txt", "content": "x", "epoch": 0 }),
	)
	.await;
	rest.ok(
		"write_file",
		json!({ "path": "unfenced.txt", "content": "x" }),
	)
	.await;
	let reply = rest
		.tool(
			"write_file",
			json!({ "path": "bad.txt", "content": "x", "epoch": "zero" }),
		)
		.await;
	assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.json());

	// A grant outside every space is its own space, named by the grant id.
	let outside = grant(&harness, &base.join("loose"), GrantCap::Read).await?;
	let listed = spaces_of(&outside.token).await;
	assert_eq!(listed.json()[0]["id"], json!(outside.grant.id.to_string()));
	assert_eq!(listed.json()[0]["name"], json!("rest acceptance"));
	let rest = Rest::new(&url, &outside.token, &outside.grant.id.to_string());
	assert_eq!(
		rest.ok("read", json!({ "path": "b.txt" })).await["content"],
		json!("b")
	);
	let elsewhere = Rest::new(&url, &outside.token, &space.id.to_string());
	assert_eq!(
		elsewhere.get("stat/b.txt").await.status,
		StatusCode::NOT_FOUND
	);

	harness.shutdown().await?;
	Ok(())
}

/// Mount writes are for a client on the node's own machine. With the key on,
/// a direct loopback upload lands, and the node refuses the same upload, and
/// a write tool call from a mount client, when a proxy header or a
/// non-loopback Host says the request may have come from elsewhere. The
/// space listing tells such a client it may not write.
#[tokio::test]
async fn mount_writes_need_a_direct_local_request() -> anyhow::Result<()> {
	const NETWORK_WRITES_OFF: &str = "writes over the network are off until the security review";
	let harness = IndexingHarnessBuilder::new("rest_mount_writes_local")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("shared/notes.md", "first").await?;
	tracked.track().await?;
	let context = harness.core.context.clone();
	let shared = std::fs::canonicalize(harness.temp_path())?.join("tracked/shared");
	let mut config = sd_core::config::AppConfig::load_from(&context.data_dir)?;
	config.agent_mcp.mount_writes = true;
	config.save()?;

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(context.clone(), listener, limits())?;
	let base = format!("http://{bound}");
	let token = grant(&harness, &shared, GrantCap::ReadWrite).await?.token;
	let http = reqwest::Client::new();
	let list = |headers: Vec<(&'static str, String)>| {
		let mut request = http.get(format!("{base}/v1/spaces")).bearer_auth(&token);
		for (name, value) in headers {
			request = request.header(name, value);
		}
		request.send()
	};
	let spaces: Value = serde_json::from_slice(&list(vec![]).await?.bytes().await?)?;
	let space = spaces[0]["id"].as_str().unwrap().to_string();
	assert_eq!(
		spaces[0]["mount_writes"],
		json!(true),
		"a direct loopback client may write"
	);

	let hash = blake3::hash(b"first").to_hex().to_string();
	let upload = |path: &str, body: &'static str, headers: Vec<(&'static str, String)>| {
		let mut request = http
			.put(format!("{base}/v1/spaces/{space}/files/{path}"))
			.bearer_auth(&token)
			.header(agent_mcp::MOUNT_HEADER, "1")
			.header(header::IF_MATCH, format!("\"{hash}\""))
			.body(body);
		for (name, value) in headers {
			request = request.header(name, value);
		}
		request.send()
	};

	let mut remote: Vec<(&'static str, String)> = vec![("host", "nas.example.test".to_string())];
	for name in [
		"forwarded",
		"x-forwarded-for",
		"x-forwarded-host",
		"x-real-ip",
	] {
		remote.push((name, "203.0.113.7".to_string()));
	}
	for header in &remote {
		let listed: Value =
			serde_json::from_slice(&list(vec![header.clone()]).await?.bytes().await?)?;
		// A foreign Host may be refused outright; either way no listing offers writes.
		assert_ne!(listed[0]["mount_writes"], json!(true), "{}", header.0);

		let refused = upload("notes.md", "from elsewhere", vec![header.clone()]).await?;
		assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{}", header.0);
		let body: Value = serde_json::from_slice(&refused.bytes().await?)?;
		// A foreign Host is refused before the write check, as any other call.
		if header.0 != "host" {
			assert_eq!(body["error"]["message"], NETWORK_WRITES_OFF, "{}", header.0);
		}

		let refused = http
			.post(format!("{base}/v1/spaces/{space}/tools/write_file"))
			.bearer_auth(&token)
			.header(agent_mcp::MOUNT_HEADER, "1")
			.header(header.0, header.1.clone())
			.header(header::CONTENT_TYPE, "application/json")
			.body(json!({ "path": "made.md", "content": "from elsewhere" }).to_string())
			.send()
			.await?;
		assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{}", header.0);
	}
	assert_eq!(std::fs::read_to_string(shared.join("notes.md"))?, "first");
	assert!(!shared.join("made.md").exists());

	let landed = upload("notes.md", "second", vec![]).await?;
	assert_eq!(landed.status(), StatusCode::OK);
	assert_eq!(std::fs::read_to_string(shared.join("notes.md"))?, "second");
	Ok(())
}

/// A mount client names the authority epoch it writes against in
/// `X-Spacedrive-Epoch`, the epoch `GET /v1/spaces` reported. Once the
/// space's authority moves on, an upload naming the old epoch is refused
/// before anything is written.
#[tokio::test]
async fn a_mount_upload_naming_an_old_epoch_is_refused() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("rest_mount_upload_epoch")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("shared/notes.md", "first").await?;
	tracked.track().await?;
	let context = harness.core.context.clone();
	let shared = std::fs::canonicalize(harness.temp_path())?.join("tracked/shared");
	let space = SpaceCreateAction::from_input(SpaceCreateInput {
		name: Some("Shared".to_string()),
		kind: SpaceKind::Folder,
		path: Some(shared.clone()),
		content_indexing: None,
		protected: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), context.clone())
	.await?
	.space;
	let mut config = sd_core::config::AppConfig::load_from(&context.data_dir)?;
	config.agent_mcp.mount_writes = true;
	config.save()?;

	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
	let bound = agent_mcp::serve(context.clone(), listener, limits())?;
	let base = format!("http://{bound}");
	let token = grant(&harness, &shared, GrantCap::ReadWrite).await?.token;
	let http = reqwest::Client::new();
	let listed = || async {
		let response = http
			.get(format!("{base}/v1/spaces"))
			.bearer_auth(&token)
			.send()
			.await
			.unwrap();
		serde_json::from_slice::<Value>(&response.bytes().await.unwrap()).unwrap()
	};
	let spaces = listed().await;
	assert_eq!(spaces[0]["id"], json!(space.id.to_string()));
	assert_eq!(spaces[0]["epoch"], json!(0));

	let upload = |body: &'static str, expect: &'static str, epoch: &'static str| {
		http.put(format!("{base}/v1/spaces/{}/files/notes.md", space.id))
			.bearer_auth(&token)
			.header(agent_mcp::MOUNT_HEADER, "1")
			.header(agent_mcp::EPOCH_HEADER, epoch)
			.header(
				header::IF_MATCH,
				format!("\"{}\"", blake3::hash(expect.as_bytes()).to_hex()),
			)
			.body(body)
			.send()
	};
	let landed = upload("second", "first", "0").await?;
	assert_eq!(landed.status(), StatusCode::OK);
	assert_eq!(std::fs::read_to_string(shared.join("notes.md"))?, "second");

	let malformed = upload("third", "second", "soon").await?;
	assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);

	advance_authority_epoch(&context, &space)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(listed().await[0]["epoch"], json!(1));
	let refused = upload("third", "second", "0").await?;
	assert_eq!(refused.status(), StatusCode::CONFLICT);
	let body: Value = serde_json::from_slice(&refused.bytes().await?)?;
	assert_eq!(body["error"]["code"], json!("stale_epoch"));
	assert_eq!(body["error"]["epoch"], json!(1));
	assert_eq!(std::fs::read_to_string(shared.join("notes.md"))?, "second");

	let landed = upload("third", "second", "1").await?;
	assert_eq!(landed.status(), StatusCode::OK);
	assert_eq!(std::fs::read_to_string(shared.join("notes.md"))?, "third");

	// If-None-Match: * creates only while the name is free.
	let create_new = |path: &'static str| {
		http.put(format!("{base}/v1/spaces/{}/files/{path}", space.id))
			.bearer_auth(&token)
			.header(agent_mcp::MOUNT_HEADER, "1")
			.header(agent_mcp::EPOCH_HEADER, "1")
			.header(header::IF_NONE_MATCH, "*")
			.body("made")
			.send()
	};
	let taken = create_new("notes.md").await?;
	assert_eq!(taken.status(), StatusCode::CONFLICT);
	let body: Value = serde_json::from_slice(&taken.bytes().await?)?;
	assert_eq!(body["error"]["code"], json!("exists"));
	assert_eq!(std::fs::read_to_string(shared.join("notes.md"))?, "third");
	assert!(!shared.join("notes (agent conflict 1).md").exists());
	let made = create_new("made.md").await?;
	assert_eq!(made.status(), StatusCode::OK);
	assert_eq!(std::fs::read_to_string(shared.join("made.md"))?, "made");

	harness.shutdown().await?;
	Ok(())
}
