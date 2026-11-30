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
	match outcome {
		Ok(data) => {
			if json {
				print_json(
					&json!({ "ok": true, "protocol_version": PROTOCOL_VERSION, "data": data }),
				);
			} else {
				match human(&data) {
					Some(text) => write_line(&mut std::io::stdout(), &text),
					None => print_json(&data),
				}
			}
			0
		}
		Err(failure) => {
			if json {
				print_json(&json!({
					"ok": false,
					"protocol_version": PROTOCOL_VERSION,
					"error": failure.to_json(),
				}));
			}
			write_line(
				&mut std::io::stderr(),
				&format!("{}: {}", failure.code, failure.message),
			);
			exit_code(&failure.code)
		}
	}
}

fn print_json(value: &Value) {
	match serde_json::to_string(value) {
		Ok(text) => write_line(&mut std::io::stdout(), &text),
		Err(error) => write_line(
			&mut std::io::stderr(),
			&format!("cannot print the response: {error}"),
		),
	}
}

/// Write one line of command output. stdout is the command's product, not a
/// log, so it goes straight to the stream; a closed pipe ends the line quietly.
fn write_line(stream: &mut impl Write, text: &str) {
	let _ = writeln!(stream, "{text}");
}
