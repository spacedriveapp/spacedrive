//! Both content checks reject a real daemon that cannot open the library's
//! store. Such a daemon still answers: its first listings are empty, and a
//! disk walk fills them in later. So each check gets a daemon and a copy of
//! its own, and nothing lists a folder before it.
//!
//! This is what a real daemon was seen doing. One that shows a folder's own
//! size or its total on the first listing was never seen; those cases are
//! synthetic, in `src/expect.rs` and `scripts/demo-corpus/test_expect.py`.
//!
//! `SD_PREVIEW_LIBRARY` names an unpacked demo library and `SD_PREVIEW_DAEMON`
//! an `sd-daemon`. Without them the test fails: a check that did not run must
//! not look like one that passed. The Python check also needs `sd-cli`, in
//! `SD_PREVIEW_CLI`. The Client CI lane has none, so that test is ignored
//! unless asked for:
//!
//!     cargo test -p sd-native-preview --test unreadable_store -- --include-ignored
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

/// The frozen store's schema.
const FROZEN: u32 = 8;

/// A schema far above any build's, for a copy's store to claim.
const UNSUPPORTED: u32 = 99;

/// Where an SQLite file keeps `user_version`, as a big-endian `u32`.
const USER_VERSION_OFFSET: u64 = 60;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);

#[test]
fn the_preview_harness_rejects_a_store_the_daemon_cannot_open() {
	let daemon = required("SD_PREVIEW_DAEMON");
	let copy = copy_at_schema("demo", UNSUPPORTED);
	// The harness keeps its scratch directory, inside ours, for its daemon's
	// log. It stops the daemon either way.
	let scratch = copy.path().join("scratch");
	fs::create_dir(&scratch).unwrap();

	let output = Command::new(env!("CARGO_BIN_EXE_sd-native-preview"))
		.args(["render", "--scene", "shell-ready", "--theme", "dark"])
		.args(["--viewport", "narrow", "--library"])
		.arg(copy.path())
		.arg("--daemon")
		.arg(daemon)
		.arg("--out")
		.arg(copy.path().join("out"))
		.env("TMPDIR", &scratch)
		.env("SD_PREVIEW_KEEP", "1")
		.output()
		.expect("run sd-native-preview");

	// A run whose daemon loses its port tries again with a fresh one, so there
	// can be more than one log. The harness names each attempt's directory as
	// it ends, so the last one named is the attempt it reported on.
	let stderr = String::from_utf8_lossy(&output.stderr);
	let log = stderr
		.lines()
		.rev()
		.find_map(|line| {
			let kept = line
				.strip_prefix("sd-native-preview: kept ")?
				.strip_suffix(" (SD_PREVIEW_KEEP)")?;
			Some(Path::new(kept).join("daemon.log"))
		})
		.unwrap_or_else(|| panic!("the harness kept no daemon log: {}", text(&output)));
	assert_store_did_not_open(&read(&log));
	assert_rejected(&output);
	assert!(output.stdout.is_empty(), "a scene was rendered");
}

#[test]
#[ignore = "needs sd-cli in SD_PREVIEW_CLI, which the Client CI lane does not have"]
fn expect_py_rejects_a_store_the_daemon_cannot_open() {
	// The control: with the schema left alone, the same steps pass.
	let (output, log) = run_expect_py(FROZEN);
	assert!(output.status.success(), "{}", text(&output));
	assert!(!log.contains(STORE_DID_NOT_OPEN), "{log}");

	let (output, log) = run_expect_py(UNSUPPORTED);
	assert_store_did_not_open(&log);
	assert_rejected(&output);
}

/// What `expect.py` says of a daemon on a copy whose store claims `schema`,
/// and that daemon's log.
fn run_expect_py(schema: u32) -> (Output, String) {
	let daemon = required("SD_PREVIEW_DAEMON");
	let cli = required("SD_PREVIEW_CLI");
	let instance = free_instance();
	let copy = copy_at_schema(&instance, schema);
	let data = copy.path().join("data");
	let corpus = copy.path().join("corpus").canonicalize().unwrap();
	// The daemon reads the corpus in place, as the harness's does.
	let status = Command::new("chmod")
		.args(["-R", "a-w"])
		.arg(&corpus)
		.status()
		.expect("run chmod");
	assert!(status.success(), "make {} read-only", corpus.display());

	let log = copy.path().join("daemon.log");
	let out = File::create(&log).unwrap();
	let mut running = Running(
		Command::new(daemon)
			.arg("--data-dir")
			.arg(&data)
			.args(["--instance", &instance, "--no-default-sources"])
			.stdin(Stdio::null())
			.stdout(out.try_clone().unwrap())
			.stderr(out)
			.spawn()
			.expect("start sd-daemon"),
	);
	let sd = |args: &[&str]| {
		Command::new(&cli)
			.arg("--data-dir")
			.arg(&data)
			.args(["--instance", &instance])
			.args(args)
			.output()
			.expect("run sd-cli")
	};

	let deadline = Instant::now() + STARTUP_TIMEOUT;
	while !sd(&["status"]).status.success() {
		if let Some(status) = running.0.try_wait().unwrap() {
			panic!(
				"the daemon exited during startup ({status}): {}",
				read(&log)
			);
		}
		assert!(
			Instant::now() < deadline,
			"the daemon did not answer: {}",
			read(&log)
		);
		std::thread::sleep(Duration::from_millis(200));
	}
	let relocated = sd(&["sources", "relocate", "Demo Home", corpus.to_str().unwrap()]);
	assert!(relocated.status.success(), "relocate: {}", text(&relocated));

	let output = Command::new("python3")
		.arg(demo_corpus().join("expect.py"))
		.arg("content")
		.arg("--cli")
		.arg(&cli)
		.arg("--data-dir")
		.arg(&data)
		.args(["--instance", &instance, "--corpus"])
		.arg(&corpus)
		.output()
		.expect("run python3");
	drop(running);
	let log = read(&log);
	(output, log)
}

/// The daemon this test started, stopped however the test ends.
struct Running(Child);

impl Drop for Running {
	fn drop(&mut self) {
		let _ = self.0.kill();
		let _ = self.0.wait();
	}
}

/// The check failed, and because every folder it knows listed empty first.
fn assert_rejected(output: &Output) {
	let text = text(output);
	assert_eq!(output.status.code(), Some(1), "{text}");
	let expectation: serde_json::Value =
		serde_json::from_str(&read(&demo_corpus().join("expectation-schema8.json"))).unwrap();
	let folders: BTreeMap<String, serde_json::Value> =
		serde_json::from_value(expectation["folders"].clone()).unwrap();
	assert_eq!(folders.len(), 12);
	for (folder, entries) in folders {
		let line = format!(
			"{folder}: first listing is empty, expected {} entries",
			entries.as_object().unwrap().len()
		);
		assert!(text.contains(&line), "no {line:?} in: {text}");
	}
}

/// What the daemon logs when a source's store does not open. It does not say
/// why; the schema is the only thing these tests change.
const STORE_DID_NOT_OPEN: &str = "source store unavailable";

fn assert_store_did_not_open(log: &str) {
	assert!(
		log.contains(STORE_DID_NOT_OPEN),
		"no {STORE_DID_NOT_OPEN:?} in the log: {log}"
	);
}

/// The file or folder `variable` names. Fails when there is none.
fn required(variable: &str) -> PathBuf {
	let path = std::env::var_os(variable)
		.map(PathBuf::from)
		.unwrap_or_else(|| panic!("{variable} is not set; see the top of {}", file!()));
	path.canonicalize()
		.unwrap_or_else(|error| panic!("{variable}={}: {error}", path.display()))
}

/// A scratch copy of the demo library whose one store claims `schema`, with its
/// data saved as `instance`. The corpus is only linked to:
/// daemons read it in place and it is read-only.
fn copy_at_schema(instance: &str, schema: u32) -> TempDir {
	let library = required("SD_PREVIEW_LIBRARY");
	let from = library.join("data/instances/demo");
	assert!(
		from.is_dir() && library.join("corpus").is_dir(),
		"{} is not an unpacked demo library",
		library.display()
	);
	let copy = tempfile::Builder::new()
		.prefix("sd-unreadable-")
		.tempdir()
		.unwrap();
	let to = copy.path().join("data/instances").join(instance);
	copy_dir(&from, &to);
	std::os::unix::fs::symlink(library.join("corpus"), copy.path().join("corpus")).unwrap();

	let stores: Vec<PathBuf> = fs::read_dir(to.join("sources"))
		.unwrap()
		.map(|entry| entry.unwrap().path().join("data.db"))
		.filter(|store| store.is_file())
		.collect();
	assert_eq!(stores.len(), 1, "the demo library has one store");
	// A write-ahead log could hold a newer first page than the file.
	assert!(!stores[0].with_file_name("data.db-wal").exists());
	let mut store = File::options()
		.read(true)
		.write(true)
		.open(&stores[0])
		.unwrap();
	let mut version = [0; 4];
	store.seek(SeekFrom::Start(USER_VERSION_OFFSET)).unwrap();
	store.read_exact(&mut version).unwrap();
	assert_eq!(u32::from_be_bytes(version), FROZEN, "the store's schema");
	store.seek(SeekFrom::Start(USER_VERSION_OFFSET)).unwrap();
	store.write_all(&schema.to_be_bytes()).unwrap();
	copy
}

fn copy_dir(from: &Path, to: &Path) {
	fs::create_dir_all(to).unwrap();
	for entry in fs::read_dir(from).unwrap() {
		let entry = entry.unwrap();
		let target = to.join(entry.file_name());
		if entry.file_type().unwrap().is_dir() {
			copy_dir(&entry.path(), &target);
		} else {
			fs::copy(entry.path(), &target).unwrap();
		}
	}
}

/// An instance name whose port, a hash of the name, is free.
fn free_instance() -> String {
	(0..64)
		.map(|attempt| format!("unreadable-{}-{attempt}", std::process::id()))
		.find(|name| TcpListener::bind(sd_client::daemon_socket_addr(Some(name))).is_ok())
		.expect("a free port for the daemon")
}

fn demo_corpus() -> PathBuf {
	Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../scripts/demo-corpus")
}

fn read(path: &Path) -> String {
	String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned()
}

fn text(output: &Output) -> String {
	format!(
		"{}\n{}",
		String::from_utf8_lossy(&output.stdout),
		String::from_utf8_lossy(&output.stderr)
	)
}
