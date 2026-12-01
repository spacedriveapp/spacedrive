//! # sd binding --json
//!
//! The `sd binding --json` contract: one JSON envelope on stdout, human text
//! on stderr, and an exit code a harness can switch on.
//!
//! These run the built `sd-cli` against an instance with no daemon, so the
//! outcome is always the unreachable error, whatever the machine runs.

use std::{process::Stdio, time::Duration};

use serde_json::Value;
use tempfile::TempDir;
use tokio::process::Command;

async fn sd_binding(data_dir: &std::path::Path, args: &[&str]) -> (Option<i32>, String, String) {
	let mut command = Command::new(env!("CARGO_BIN_EXE_sd-cli"));
	command
		.arg("--data-dir")
		.arg(data_dir)
		.args(["--instance", "binding-json-test", "binding"])
		.args(args)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	let output = tokio::time::timeout(Duration::from_secs(60), command.output())
		.await
		.expect("sd binding finished")
		.expect("run sd-cli");
	(
		output.status.code(),
		String::from_utf8_lossy(&output.stdout).into_owned(),
		String::from_utf8_lossy(&output.stderr).into_owned(),
	)
}

#[tokio::test]
async fn an_unreachable_daemon_is_one_envelope_and_exit_11() {
	let temp = TempDir::new().unwrap();
	for args in [&["protocol", "--json"][..], &["protocol"][..]] {
		let (code, stdout, stderr) = sd_binding(temp.path(), args).await;
		assert_eq!(code, Some(11), "{args:?}: {stdout}{stderr}");
		assert!(stderr.contains("daemon_unreachable"), "{stderr}");
		if args.contains(&"--json") {
			assert_eq!(stdout.lines().count(), 1, "{stdout}");
			let envelope: Value = serde_json::from_str(stdout.trim()).unwrap();
			assert_eq!(envelope["ok"], false);
			assert_eq!(envelope["protocol_version"], 1);
			assert_eq!(envelope["error"]["code"], "daemon_unreachable");
			assert!(envelope["error"]["message"].is_string());
			assert!(envelope["error"]["data"].is_object());
		} else {
			assert!(stdout.is_empty(), "{stdout}");
		}
	}
}

#[tokio::test]
async fn a_usage_error_exits_2_with_nothing_on_stdout() {
	let temp = TempDir::new().unwrap();
	let (code, stdout, _) = sd_binding(temp.path(), &["protocol", "--no-such-flag"]).await;
	assert_eq!(code, Some(2));
	assert!(stdout.is_empty(), "{stdout}");
}
