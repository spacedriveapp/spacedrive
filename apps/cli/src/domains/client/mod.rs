//! `sd client`: register the programs that drive this daemon, such as agent
//! harnesses, and answer their requests for folders.
//!
//! Approving a folder, at registration or in answer to a prompt, needs a
//! person at a terminal: the command refuses when stdin is not a TTY and asks
//! for a typed confirmation. No flag or variable skips that.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;

use anyhow::{anyhow, bail, Result};
use clap::{Args, Subcommand};
use comfy_table::{presets::UTF8_BORDERS_ONLY, Table};
use uuid::Uuid;

use crate::context::Context;
use crate::util::prelude::*;

use sd_core::ops::clients::{
	decide::{DecidePromptInput, RootDecision},
	list::{ListClientsInput, ListClientsOutput},
	prompts::{GetPromptInput, ListPromptsInput, ListPromptsOutput},
	register::{RegisterClientInput, RegisterClientOutput},
	revoke::{RevokeClientInput, RevokeClientOutput},
	roots::{RevokeClientRootInput, RevokeClientRootOutput},
	ClientInfo, Prompt, Verdict,
};

#[derive(Subcommand, Debug)]
pub enum ClientCmd {
	/// Register a client and print its credential once
	Add(ClientAddArgs),
	/// List registered clients
	List,
	/// Revoke a client; its credential stops working at once
	Revoke(ClientNameArgs),
	/// List a client's approved roots
	Roots(ClientNameArgs),
	/// Withdraw one approved root from a client
	RevokeRoot(ClientRootArgs),
	/// List requests for folders waiting on you
	Prompts,
	/// Approve a client's request for folders
	Approve(ClientDecideArgs),
	/// Deny a client's request for folders
	Deny(ClientDecideArgs),
}

#[derive(Args, Debug)]
pub struct ClientAddArgs {
	/// A name you will recognize, 1 to 64 characters
	pub name: String,
	/// A folder the client may use from the start, read-write. Repeat for
	/// more. Asks you to confirm at a terminal and is ignored without one
	#[arg(long)]
	pub preapprove: Vec<PathBuf>,
	/// The harness label, such as claude-code
	#[arg(long)]
	pub harness: Option<String>,
}

#[derive(Args, Debug)]
pub struct ClientNameArgs {
	pub name: String,
}

#[derive(Args, Debug)]
pub struct ClientRootArgs {
	pub name: String,
	pub path: String,
}

#[derive(Args, Debug)]
pub struct ClientDecideArgs {
	pub prompt_id: Uuid,
	/// Only these roots of the request. All of them when absent
	#[arg(long)]
	pub root: Vec<String>,
}

pub async fn run(ctx: &Context, cmd: ClientCmd) -> Result<()> {
	match cmd {
		ClientCmd::Add(args) => {
			let mut preapprove = Vec::with_capacity(args.preapprove.len());
			for path in &args.preapprove {
				preapprove.push(
					path.canonicalize()
						.map(sd_core::common::utils::strip_windows_extended_prefix)
						.map_err(|e| anyhow!("{}: {e}", path.display()))?,
				);
			}
			// A script can register a client, but only a person approves its
			// folders, so without a terminal the client starts with none.
			if !preapprove.is_empty() && !std::io::stdin().is_terminal() {
				eprintln!(
					"Not a terminal: registering without pre-approved folders. Each folder will need your approval."
				);
				preapprove.clear();
			}
			if !preapprove.is_empty() {
				let listed: Vec<String> =
					preapprove.iter().map(|p| p.display().to_string()).collect();
				confirm_at_terminal(&format!(
					"Let client '{}' read and write these folders without asking:\n  {}",
					args.name,
					listed.join("\n  ")
				))?;
			}
			let input = RegisterClientInput {
				name: args.name,
				harness: args.harness,
				preapprove,
				registered_via: Some("cli".to_string()),
			};
			let out: RegisterClientOutput = execute_action!(ctx, input);
			print_output!(ctx, &out, |o: &RegisterClientOutput| {
				println!("Registered client {} ({})", o.client.name, o.client.id);
				println!("Credential: {}", o.credential);
				println!("The credential is shown once. Spacedrive keeps only its hash.");
			});
		}
		ClientCmd::List => {
			let out: ListClientsOutput = execute_query!(ctx, ListClientsInput {});
			print_output!(ctx, &out, |o: &ListClientsOutput| {
				if o.clients.is_empty() {
					println!("No clients");
					return;
				}
				let mut table = Table::new();
				table.load_preset(UTF8_BORDERS_ONLY);
				table.set_header(vec![
					"Name",
					"Harness",
					"State",
					"Roots",
					"Registered",
					"Last seen",
				]);
				for client in &o.clients {
					table.add_row(vec![
						client.name.clone(),
						client.harness.clone().unwrap_or_default(),
						if client.revoked_at.is_some() {
							"revoked"
						} else {
							"active"
						}
						.to_string(),
						client.roots.len().to_string(),
						client.created_at.to_rfc3339(),
						client
							.last_seen_at
							.map(|t| t.to_rfc3339())
							.unwrap_or_default(),
					]);
				}
				println!("{table}");
			});
		}
		ClientCmd::Revoke(args) => {
			let client = find(ctx, &args.name).await?;
			let out: RevokeClientOutput = execute_action!(ctx, RevokeClientInput { id: client.id });
			print_output!(ctx, &out, |o: &RevokeClientOutput| {
				println!("Revoked client {}", o.client.name);
			});
		}
		ClientCmd::Roots(args) => {
			let client = find(ctx, &args.name).await?;
			print_output!(ctx, &client, |c: &ClientInfo| {
				if c.roots.is_empty() {
					println!("{} has no approved roots", c.name);
					return;
				}
				let mut table = Table::new();
				table.load_preset(UTF8_BORDERS_ONLY);
				table.set_header(vec!["Path", "Mode", "Cloud", "Source", "Granted"]);
				for root in &c.roots {
					table.add_row(vec![
						root.path.clone(),
						root.max_mode.as_str().to_string(),
						if root.allow_cloud { "yes" } else { "no" }.to_string(),
						root.source.clone(),
						root.granted_at.to_rfc3339(),
					]);
				}
				println!("{table}");
			});
		}
		ClientCmd::RevokeRoot(args) => {
			let client = find(ctx, &args.name).await?;
			let input = RevokeClientRootInput {
				client_id: client.id,
				path: args.path,
			};
			let out: RevokeClientRootOutput = execute_action!(ctx, input);
			print_output!(ctx, &out, |o: &RevokeClientRootOutput| {
				println!(
					"{} now has {} approved roots",
					o.client.name,
					o.client.roots.len()
				);
			});
		}
		ClientCmd::Prompts => {
			let out: ListPromptsOutput = execute_query!(ctx, ListPromptsInput {});
			print_output!(ctx, &out, |o: &ListPromptsOutput| {
				if o.prompts.is_empty() {
					println!("Nothing is waiting on you");
					return;
				}
				for prompt in &o.prompts {
					print_prompt(prompt);
				}
			});
		}
		ClientCmd::Approve(args) => decide(ctx, args, Verdict::Approved).await?,
		ClientCmd::Deny(args) => decide(ctx, args, Verdict::Denied).await?,
	}
	Ok(())
}

async fn decide(ctx: &Context, args: ClientDecideArgs, verdict: Verdict) -> Result<()> {
	let prompt: Prompt = execute_query!(
		ctx,
		GetPromptInput {
			prompt_id: args.prompt_id
		}
	);
	// Without named roots, decide the ones still waiting: a verdict is final.
	let roots: Vec<String> = if args.root.is_empty() {
		let waiting: Vec<String> = prompt
			.roots
			.iter()
			.filter(|root| root.verdict.is_none())
			.map(|root| root.path.clone())
			.collect();
		if waiting.is_empty() {
			bail!("every root on prompt {} is already decided", prompt.id);
		}
		waiting
	} else {
		args.root
	};
	if verdict == Verdict::Approved {
		let lines: Vec<String> = prompt
			.roots
			.iter()
			.filter(|root| roots.contains(&root.path))
			.map(|root| {
				format!(
					"{} ({}{})",
					root.path,
					root.mode.as_str(),
					if root.cloud { ", Cloud backup" } else { "" }
				)
			})
			.collect();
		if lines.is_empty() {
			bail!("prompt {} does not ask for those roots", prompt.id);
		}
		confirm_at_terminal(&format!(
			"Let client '{}' use:\n  {}",
			prompt.client_name,
			lines.join("\n  ")
		))?;
	}
	let input = DecidePromptInput {
		prompt_id: prompt.id,
		roots: roots
			.into_iter()
			.map(|path| RootDecision { path, verdict })
			.collect(),
	};
	let out: Prompt = execute_action!(ctx, input);
	print_output!(ctx, &out, |o: &Prompt| {
		print_prompt(o);
	});
	Ok(())
}

fn print_prompt(prompt: &Prompt) {
	println!(
		"Prompt {} from {} ({:?}, expires {})",
		prompt.id,
		prompt.client_name,
		prompt.state,
		prompt.expires_at.to_rfc3339()
	);
	for root in &prompt.roots {
		let verdict = match root.verdict {
			Some(Verdict::Approved) => "approved",
			Some(Verdict::Denied) => "denied",
			None => "waiting",
		};
		println!(
			"  {} {}{} [{verdict}]",
			root.path,
			root.mode.as_str(),
			if root.cloud { " +cloud" } else { "" }
		);
	}
}

async fn find(ctx: &Context, name: &str) -> Result<ClientInfo> {
	let out: ListClientsOutput = execute_query!(ctx, ListClientsInput {});
	out.clients
		.into_iter()
		.find(|client| client.name == name)
		.ok_or_else(|| anyhow!("no client named {name}"))
}

/// Ask the person at the terminal to type `yes`. Consent cannot come from a
/// script, so there is no flag or variable that answers for them.
fn confirm_at_terminal(question: &str) -> Result<()> {
	if !std::io::stdin().is_terminal() {
		bail!("approving folders needs a person at a terminal; run this interactively or approve in the app");
	}
	let mut stderr = std::io::stderr();
	writeln!(stderr, "{question}\nType yes to approve: ")?;
	stderr.flush()?;
	let mut answer = String::new();
	std::io::stdin().read_line(&mut answer)?;
	if answer.trim() != "yes" {
		bail!("not approved");
	}
	Ok(())
}
