//! # sd binding
//!
//! `sd binding` declares, inspects, watches and releases the folders a
//! registered client works in, and reports the binding protocol the daemon
//! serves.
//!
//! The binding commands act as a registered client. The credential is read
//! from the file named by `--client-token-file` or `SD_CLIENT_TOKEN_FILE`,
//! never from an argument, so it does not land in shell history or process
//! lists.
//!
//! `sd binding protocol` follows the published protocol's CLI contract: with
//! `--json` (or `--format json`), stdout carries exactly one JSON document and
//! every human line goes to stderr, and the exit code names the outcome. The
//! envelope and exit codes are documented in `docs/protocol/bindings/v1.mdx`,
//! so they change only with it.

mod envelope;

use std::io::Write;
use std::path::PathBuf;

use anyhow::{anyhow, bail, Context as _, Result};
use clap::{Args, Subcommand};
use comfy_table::{presets::UTF8_BORDERS_ONLY, Table};
use serde_json::{json, Value};

use crate::context::{Context, OutputFormat};
use crate::util::prelude::*;

use envelope::{exit_code, Failure};
use sd_client::CoreClient;
use sd_core::infra::daemon::types::{DaemonRequest, DaemonResponse};

use sd_core::ops::{
	bindings::protocol::{ProtocolOutput, PROTOCOL_VERSION},
	bindings::{
		events::BindingEvent, list::BindingSummary, Backup, BindingDeclareInput,
		BindingDeclareOutput, BindingEventsInput, BindingEventsOutput, BindingListInput,
		BindingListOutput, BindingReleaseInput, BindingReleaseOutput, BindingStatusInput,
		BindingStatusOutput, EntryInfo, EntrySpec, GitPolicy,
	},
	clients::RootMode,
};

#[derive(Args, Debug)]
pub struct BindingArgs {
	/// A file holding the client's `sdc_` credential. Defaults to
	/// SD_CLIENT_TOKEN_FILE
	#[arg(long, global = true, value_name = "PATH")]
	pub client_token_file: Option<PathBuf>,
	#[command(subcommand)]
	pub cmd: BindingCmd,
}

#[derive(Subcommand, Debug)]
pub enum BindingCmd {
	/// Show the binding protocol version and features this daemon serves
	Protocol(BindingOutputArgs),
	/// Declare a binding, or bring the one under this key to these entries
	Declare(DeclareArgs),
	/// Release a binding; its files stay where they are
	Release { binding: String },
	/// Show where a binding stands
	Status { binding: String },
	/// Show changes inside a binding's entries
	Events(EventsArgs),
	/// List this client's bindings
	List {
		/// Also released bindings
		#[arg(long)]
		all: bool,
	},
}

#[derive(Args, Debug)]
pub struct BindingOutputArgs {
	/// Print one JSON envelope on stdout, the same as --format json
	#[arg(long)]
	pub json: bool,
}

#[derive(Args, Debug)]
pub struct DeclareArgs {
	/// The idempotency key: the same key names the same binding
	#[arg(long)]
	pub key: String,
	/// An opaque label for whoever acts through the binding
	#[arg(long)]
	pub actor: Option<String>,
	/// An entry as `path=/p,mode=read_write,backup=local,ref=wt,git=auto`.
	/// Repeat for more
	#[arg(long = "entry", value_name = "SPEC")]
	pub entries: Vec<String>,
	/// Read the entries as a JSON array from this file, or `-` for stdin
	#[arg(long, conflicts_with = "entries")]
	pub from_file: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct EventsArgs {
	pub binding: String,
	/// Resume after this cursor
	#[arg(long)]
	pub cursor: Option<String>,
	/// Keep waiting for new events until interrupted
	#[arg(long)]
	pub follow: bool,
	/// Most events per page
	#[arg(long)]
	pub limit: Option<u32>,
}

/// Parse one `--entry` spec.
fn parse_entry(spec: &str) -> Result<EntrySpec> {
	let mut path = None;
	let mut entry = EntrySpec::new(PathBuf::new(), RootMode::Read);
	for part in spec.split(',') {
		let (key, value) = part
			.split_once('=')
			.ok_or_else(|| anyhow!("'{part}' in --entry is not key=value"))?;
		match key {
			"path" => path = Some(std::path::absolute(value)?),
			"mode" => {
				entry.mode = RootMode::parse(value)
					.ok_or_else(|| anyhow!("mode must be read or read_write, not '{value}'"))?
			}
			"backup" => {
				entry.backup = match value {
					"local" => Backup::Local,
					"cloud" => Backup::Cloud,
					_ => bail!("backup must be local or cloud, not '{value}'"),
				}
			}
			"ref" => entry.entry_ref = Some(value.to_string()),
			"git" => {
				entry.git = match value {
					"auto" => GitPolicy::Auto,
					"off" => GitPolicy::Off,
					_ => bail!("git must be auto or off, not '{value}'"),
				}
			}
			"handoff" => entry.handoff = value.parse()?,
			"scratch" => entry.scratch.push(value.to_string()),
			"carry" => entry.carry.push(value.to_string()),
			other => bail!("unknown --entry key '{other}'"),
		}
	}
	entry.path = path.ok_or_else(|| anyhow!("--entry needs path="))?;
	Ok(entry)
}

/// The client connection, with the credential read from its file.
fn client(ctx: &Context, file: Option<PathBuf>) -> Result<CoreClient> {
	let file = file
		.or_else(|| std::env::var_os("SD_CLIENT_TOKEN_FILE").map(PathBuf::from))
		.ok_or_else(|| {
			anyhow!("name the client's credential file with --client-token-file or SD_CLIENT_TOKEN_FILE")
		})?;
	let credential = std::fs::read_to_string(&file)
		.with_context(|| format!("could not read {}", file.display()))?
		.trim()
		.to_string();
	if !credential.starts_with("sdc_") {
		bail!("{} does not hold a client credential", file.display());
	}
	Ok(ctx.core.clone().with_client_credential(Some(credential)))
}

pub async fn run(ctx: &Context, args: BindingArgs) -> Result<()> {
	let core = client(ctx, args.client_token_file)?;
	let fail = |e: anyhow::Error| crate::util::error::improve_core_error(e.to_string());
	match args.cmd {
		BindingCmd::Protocol(_) => {
			bail!("sd binding protocol is answered before a client connects")
		}
		BindingCmd::Declare(args) => {
			let entries = match args.from_file {
				Some(file) => {
					let text = if file.as_os_str() == "-" {
						std::io::read_to_string(std::io::stdin())?
					} else {
						std::fs::read_to_string(&file)?
					};
					serde_json::from_str(&text).context("the entries are not a JSON array")?
				}
				None => args
					.entries
					.iter()
					.map(|spec| parse_entry(spec))
					.collect::<Result<Vec<_>>>()?,
			};
			let input = BindingDeclareInput {
				client: None,
				key: args.key,
				entries,
				actor: args.actor,
				unknown: Default::default(),
			};
			let out: BindingDeclareOutput =
				serde_json::from_value(core.action(&input, None).await.map_err(fail)?)?;
			print_output!(ctx, &out, |o: &BindingDeclareOutput| {
				println!(
					"{} binding {}",
					if o.created { "Declared" } else { "Updated" },
					o.binding
				);
				print_entries(&o.entries);
			});
		}
		BindingCmd::Release { binding } => {
			let out: BindingReleaseOutput = serde_json::from_value(
				core.action(
					&BindingReleaseInput {
						binding,
						unknown: Default::default(),
					},
					None,
				)
				.await
				.map_err(fail)?,
			)?;
			print_output!(ctx, &out, |o: &BindingReleaseOutput| {
				println!(
					"Released; {} entries no longer watched, {} kept by others",
					o.entries_unwatched, o.entries_kept
				);
			});
		}
		BindingCmd::Status { binding } => {
			let out: BindingStatusOutput = core
				.query(
					&BindingStatusInput {
						binding,
						unknown: Default::default(),
					},
					None,
				)
				.await
				.map_err(fail)?;
			print_output!(ctx, &out, |o: &BindingStatusOutput| {
				println!("Binding:  {}", o.binding);
				println!("State:    {:?}", o.state);
				println!("Epoch:    {}", o.epoch);
				println!("Changed:  {}", if o.dirty { "yes" } else { "no" });
				if let Some(blocker) = &o.handoff_blocker {
					println!("Handoff:  not ready ({blocker})");
				}
				print_entries(&o.entries);
			});
		}
		BindingCmd::Events(args) => {
			let mut cursor = args.cursor;
			loop {
				let out: BindingEventsOutput = core
					.query(
						&BindingEventsInput {
							binding: args.binding.clone(),
							cursor: cursor.clone(),
							limit: args.limit,
							wait_ms: args.follow.then_some(25_000),
							unknown: Default::default(),
						},
						None,
					)
					.await
					.map_err(fail)?;
				match ctx.format {
					OutputFormat::Json if args.follow => {
						for event in &out.events {
							println!("{}", serde_json::to_string(event)?);
						}
					}
					_ => print_output!(ctx, &out, |o: &BindingEventsOutput| {
						if o.reset {
							println!("The cursor could not be resumed; starting from now");
						}
						for event in &o.events {
							print_event(event);
						}
						if !args.follow {
							println!("Next cursor: {}", o.next_cursor);
						}
					}),
				}
				cursor = Some(out.next_cursor);
				if !args.follow {
					break;
				}
			}
		}
		BindingCmd::List { all } => {
			let out: BindingListOutput = core
				.query(
					&BindingListInput {
						include_released: all,
						unknown: Default::default(),
					},
					None,
				)
				.await
				.map_err(fail)?;
			print_output!(ctx, &out, |o: &BindingListOutput| {
				if o.bindings.is_empty() {
					println!("No bindings");
					return;
				}
				for binding in &o.bindings {
					print_summary(binding);
				}
			});
		}
	}
	Ok(())
}

fn print_entries(entries: &[EntryInfo]) {
	let mut table = Table::new();
	table.load_preset(UTF8_BORDERS_ONLY);
	table.set_header(vec!["Entry", "Ref", "Mode", "State", "Reused", "Path"]);
	for entry in entries {
		table.add_row(vec![
			entry.id.clone(),
			entry.entry_ref.clone().unwrap_or_default(),
			entry.mode.as_str().to_string(),
			format!("{:?}", entry.state).to_lowercase(),
			if entry.reused_space { "yes" } else { "no" }.to_string(),
			entry.path.clone(),
		]);
	}
	println!("{table}");
}

fn print_summary(binding: &BindingSummary) {
	println!(
		"{}  key={}  {:?}  {} entries",
		binding.binding,
		binding.key,
		binding.state,
		binding.entries.len()
	);
}

fn print_event(event: &BindingEvent) {
	let path = match (&event.path, &event.to_path) {
		(Some(path), Some(to)) => format!("{path} -> {to}"),
		(Some(path), None) => path.clone(),
		_ => String::new(),
	};
	println!(
		"{}  {}  {:?}  {}  {}",
		event.cursor,
		event.at.to_rfc3339(),
		event.kind,
		event.op.clone().unwrap_or_default(),
		path
	);
}

/// Run `sd binding protocol` and return the process exit code. It needs no
/// credential and talks to the daemon directly, so `--json` output is never
/// preceded by the library check's own messages.
pub async fn run_protocol(
	data_dir: PathBuf,
	socket_addr: String,
	format: OutputFormat,
	args: BindingOutputArgs,
) -> i32 {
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
