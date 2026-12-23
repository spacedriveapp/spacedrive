//! A large RPC response must not stall a second client (SD-44).
//!
//! Encoding a response is CPU work. When the daemon runs it on a tokio worker
//! thread it holds that thread for the whole encode, and every task queued on
//! the same worker waits, including the connection task of a client that only
//! wants a `Ping`. SD-42 measured a second client waiting 12-14 s on a 1M row
//! listing for this reason: the listing's lock was held for under 2 s, and
//! the rest was a worker running the response encode without a yield.
//!
//! The test starts a real core and RPC server in this process on a runtime
//! with a single worker, so the stall is deterministic instead of a matter of
//! which worker a woken task landed on. A registered query answers with a
//! large, prebuilt row set, so the query itself costs nothing and the encode
//! is the only CPU work. One client asks for the rows. A second client pings
//! while the first is being answered and records how long each `Pong` took.
//! Both clients run on plain threads, outside the runtime under test.

use std::{
	io::{BufRead, BufReader, Write},
	net::TcpStream,
	path::PathBuf,
	sync::{Arc, Mutex},
	time::{Duration, Instant},
};

use sd_core::{
	infra::{
		daemon::{auth, rpc::RpcServer},
		query::{CoreQuery, QueryResult},
		wire::CoreQueryEntry,
	},
	Core,
};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use tokio::net::TcpListener;

/// Row counts to try, smallest first. Sized so the encode takes seconds, not
/// milliseconds; a faster machine moves on to the next size.
const ROW_STEPS: [usize; 3] = [400_000, 800_000, 1_600_000];

#[derive(Serialize)]
struct Row {
	id: u64,
	name: String,
	path: String,
	size: u64,
	kind: &'static str,
	tags: Vec<String>,
}

struct Rows(Arc<Vec<Row>>);

impl Serialize for Rows {
	fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		self.0.serialize(serializer)
	}
}

/// Debug output of a 400k row set would be as expensive as the encode.
impl std::fmt::Debug for Rows {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "Rows({})", self.0.len())
	}
}

/// The row set the query answers with, replaced for each size tried.
static CURRENT: Mutex<Option<Arc<Vec<Row>>>> = Mutex::new(None);

fn rows() -> Arc<Vec<Row>> {
	CURRENT
		.lock()
		.unwrap()
		.clone()
		.expect("rows are set before a query runs")
}

fn use_rows(count: usize) {
	let built = (0..count as u64)
		.map(|id| Row {
			id,
			name: format!("file_{id:07}.txt"),
			path: format!("/Volumes/Data/bench/folder/file_{id:07}.txt"),
			size: id * 7,
			kind: "file",
			tags: vec![format!("t{}", id % 17), format!("u{}", id % 5)],
		})
		.collect();
	*CURRENT.lock().unwrap() = Some(Arc::new(built));
}

#[derive(Debug, Deserialize)]
struct BigInput {}

const METHOD: &str = "query:test.rpc_encode_stall.big";

struct BigQuery;

impl CoreQuery for BigQuery {
	type Input = BigInput;
	type Output = Rows;

	fn from_input(_input: BigInput) -> QueryResult<Self> {
		Ok(BigQuery)
	}

	async fn execute(
		self,
		_context: Arc<sd_core::context::CoreContext>,
		_session: sd_core::infra::api::SessionContext,
	) -> QueryResult<Rows> {
		Ok(Rows(rows()))
	}
}

inventory::submit! {
	CoreQueryEntry {
		method: METHOD,
		handler: sd_core::infra::wire::handle_core_query::<BigQuery>,
	}
}

struct Daemon {
	_temp: TempDir,
	_core: Arc<Core>,
	addr: String,
	data_dir: PathBuf,
}

async fn start_daemon() -> Daemon {
	let temp = TempDir::new().unwrap();
	let data_dir = temp.path().join("core");
	let core = Arc::new(Core::new(data_dir.clone()).await.unwrap());
	let addr = {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		listener.local_addr().unwrap().to_string()
	};
	let (server_addr, server_core) = (addr.clone(), core.clone());
	tokio::spawn(async move {
		let mut server = RpcServer::new(server_addr, server_core);
		let _ = server.start().await;
	});
	for _ in 0..200 {
		if auth::secret_path(&data_dir).exists()
			&& tokio::net::TcpStream::connect(&addr).await.is_ok()
		{
			break;
		}
		tokio::time::sleep(Duration::from_millis(50)).await;
	}
	Daemon {
		_temp: temp,
		_core: core,
		addr,
		data_dir,
	}
}

/// What one run of the scenario saw.
struct Outcome {
	/// How long the first client waited for its rows.
	big_response: Duration,
	/// Bytes in the first client's answer.
	big_bytes: usize,
	/// Each ping's wait for its `Pong`, in the order sent.
	pings: Vec<Duration>,
}

impl Outcome {
	fn worst_ping(&self) -> Duration {
		self.pings.iter().copied().max().unwrap_or_default()
	}
}

fn send(addr: &str, secret: &str, request: &str) -> BufReader<TcpStream> {
	let mut stream = TcpStream::connect(addr).unwrap();
	stream
		.write_all((auth::auth_line(secret) + request + "\n").as_bytes())
		.unwrap();
	BufReader::new(stream)
}

/// Ask for the rows on one connection and ping on others until they arrive.
fn scenario(addr: String, secret: String) -> Outcome {
	let request = format!(
		r#"{{"Query":{{"method":"{}","library_id":null,"payload":{{}}}}}}"#,
		METHOD
	);

	let big = {
		let (addr, secret) = (addr.clone(), secret.clone());
		std::thread::spawn(move || {
			let started = Instant::now();
			let mut reader = send(&addr, &secret, &request);
			let mut line = String::new();
			reader.read_line(&mut line).unwrap();
			assert!(line.starts_with(r#"{"JsonOk""#), "unexpected answer");
			(started.elapsed(), line.len())
		})
	};

	// The first client's request is in flight and its response is being encoded.
	std::thread::sleep(Duration::from_millis(300));

	let mut pings = Vec::new();
	while !big.is_finished() {
		let started = Instant::now();
		let mut reader = send(&addr, &secret, r#""Ping""#);
		let mut line = String::new();
		reader.read_line(&mut line).unwrap();
		assert_eq!(line.trim(), r#""Pong""#);
		pings.push(started.elapsed());
		std::thread::sleep(Duration::from_millis(50));
	}
	let (big_response, big_bytes) = big.join().unwrap();
	Outcome {
		big_response,
		big_bytes,
		pings,
	}
}

/// Time the encode where a test can see it, for a yardstick that does not
/// depend on this machine's speed.
fn encode_cost() -> Duration {
	let started = Instant::now();
	let value = serde_json::to_value(Rows(rows())).unwrap();
	let text = serde_json::to_string(&value).unwrap();
	drop((value, text));
	started.elapsed()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_large_response_does_not_stall_a_second_client() {
	let daemon = start_daemon().await;
	let secret = auth::read(&daemon.data_dir).await.unwrap();

	// A machine fast enough to answer before the first ping, or to encode in
	// under the yardstick, is not a failure: the payload grows and the run
	// repeats. Only when the largest size is still too fast does the test
	// skip, because it then has nothing to measure.
	for rows in ROW_STEPS {
		use_rows(rows);
		let cost = encode_cost();
		if cost < Duration::from_millis(400) {
			eprintln!("{rows} rows encode in {cost:?}, too fast to show a stall; trying more");
			continue;
		}

		let (addr, secret) = (daemon.addr.clone(), secret.clone());
		let outcome = tokio::task::spawn_blocking(move || scenario(addr, secret))
			.await
			.unwrap();
		let worst = outcome.worst_ping();
		eprintln!(
			"{rows} rows: encode alone {:?}; first client got {} bytes after {:?}; {} pings, worst {:?}, all {:?}",
			cost,
			outcome.big_bytes,
			outcome.big_response,
			outcome.pings.len(),
			worst,
			outcome.pings
		);
		if outcome.pings.is_empty() {
			eprintln!("the response arrived before any ping was sent; trying more rows");
			continue;
		}

		// A ping must not wait on the other client's encode. A quarter of the
		// encode is generous for a ping and still far below a stalled worker.
		let allowed = (cost / 4).max(Duration::from_millis(300));
		assert!(
			worst <= allowed,
			"a second client's ping waited {worst:?} while another client's {cost:?} response \
			 was encoded; at most {allowed:?} is allowed"
		);
		return;
	}
	eprintln!(
		"SKIPPED: this machine encodes and answers {} rows faster than a ping can be \
		 measured against, so there is no stall to observe",
		ROW_STEPS[ROW_STEPS.len() - 1]
	);
}
