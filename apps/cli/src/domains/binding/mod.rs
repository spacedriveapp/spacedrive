//! # sd binding
//!
//! `sd binding` is the CLI side of the published binding protocol.
//!
//! A harness that can run a shell command needs nothing else: with `--json`
//! (or `--format json`), stdout carries exactly one JSON document per command
//! and every human line goes to stderr, and the exit code names the outcome.
//! The envelope and exit codes are part of the protocol, documented in
//! `docs/protocol/bindings/v1.mdx`, so they change only with it.

mod envelope;

use std::io::Write;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use serde_json::{json, Value};

use sd_client::CoreClient;
use sd_core::infra::daemon::types::{DaemonRequest, DaemonResponse};
use sd_core::ops::bindings::protocol::{ProtocolOutput, PROTOCOL_VERSION};

use crate::context::OutputFormat;
use envelope::{exit_code, Failure};

#[derive(Subcommand, Debug)]
pub enum BindingCmd {
	/// Show the binding protocol version and features this daemon serves
	Protocol(BindingOutputArgs),
}

#[derive(Args, Debug)]
pub struct BindingOutputArgs {
	/// Print one JSON envelope on stdout, the same as --format json
	#[arg(long)]
	pub json: bool,
}

/// Run one `sd binding` command and return the process exit code.
pub async fn run(
	data_dir: PathBuf,
	socket_addr: String,
	format: OutputFormat,
	cmd: BindingCmd,
) -> i32 {
	match cmd {
		BindingCmd::Protocol(args) => {
			let json = args.json || matches!(format, OutputFormat::Json);
			let core = CoreClient::new(socket_addr, &data_dir);
			let outcome = query(&core, "bindings.protocol", json!({})).await;
			report(json, outcome, |data| {
				let info: ProtocolOutput = serde_json::from_value(data.clone()).ok()?;
				let features = if info.features.is_empty() {
					"none yet".to_string()
				} else {
					info.features.join(", ")
				};
				Some(format!(
					"Protocol: {} (serves {} to {})\nDaemon:   {}\nFeatures: {}",
					info.protocol_version,
					info.min_supported,
					info.protocol_version,
					info.daemon_version,
					features
				))
			})
		}
	}
}

/// Call a core or library query by name, with no library named.
async fn query(core: &CoreClient, name: &str, payload: Value) -> Result<Value, Failure> {
	let request = DaemonRequest::Query {
		method: format!("query:{name}"),
		library_id: None,
		payload,
		device: None,
	};
	match core.send_raw_request(&request).await {
		Ok(DaemonResponse::JsonOk(value)) => Ok(value),
		Ok(DaemonResponse::Error(error)) => Err(Failure::from_daemon(&error.to_string())),
		Ok(other) => Err(Failure::internal(format!(
			"unexpected daemon response: {other:?}"
		))),
		Err(error) => Err(Failure::unreachable(error.to_string())),
	}
}

/// Print an outcome as the protocol's envelope or as human text, and return
/// its exit code.
fn report(
	json: bool,
	outcome: Result<Value, Failure>,
	human: impl Fn(&Value) -> Option<String>,
) -> i32 {
	let (printed, code) = match outcome {
		Ok(data) => {
			let printed = if json {
				print_json(
					&json!({ "ok": true, "protocol_version": PROTOCOL_VERSION, "data": data }),
				)
			} else {
				match human(&data) {
					Some(text) => writeln!(std::io::stdout(), "{text}"),
					None => print_json(&data),
				}
			};
			(printed, 0)
		}
		Err(failure) => {
			let printed = if json {
				print_json(&json!({
					"ok": false,
					"protocol_version": PROTOCOL_VERSION,
					"error": failure.to_json(),
				}))
			} else {
				Ok(())
			};
			let _ = writeln!(std::io::stderr(), "{}: {}", failure.code, failure.message);
			(printed, exit_code(&failure.code))
		}
	};
	// The envelope is the command's result, so one that never reached stdout
	// is a failure even when the daemon answered.
	match printed.and_then(|()| std::io::stdout().flush()) {
		Ok(()) => code,
		Err(error) => {
			let _ = writeln!(
				std::io::stderr(),
				"internal: cannot write the output: {error}"
			);
			if code == 0 {
				1
			} else {
				code
			}
		}
	}
}

fn print_json(value: &Value) -> std::io::Result<()> {
	let text = serde_json::to_string(value).map_err(std::io::Error::other)?;
	writeln!(std::io::stdout(), "{text}")
}
