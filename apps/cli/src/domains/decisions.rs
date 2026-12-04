//! Ask a local decision model typed questions about files, and read the
//! answers back.

use std::path::PathBuf;

use anyhow::Result;
use clap::{Args, Subcommand, ValueEnum};
use sd_core::{
	domain::SdPath,
	ops::decisions::{
		backend::{Answer, DecisionBackendKind},
		config::{
			DecisionBackendConfigureInput, DecisionBackendStatus, DecisionSchemasInput,
			DecisionSchemasOutput,
		},
		get::{DecisionGetInput, DecisionGetOutput},
		run::{DecisionRunInput, DecisionRunOutput},
		schema::SchemaOrigin,
	},
};

use crate::{context::Context, util::prelude::*};

#[derive(Debug, Subcommand)]
pub enum DecisionsCmd {
	/// List the schemas this daemon can ask, and the model that answers
	Schemas(JsonArgs),
	/// Ask one schema about files and folders, in a background job
	Run(RunArgs),
	/// Print the answers stored for a file
	Get(GetArgs),
	/// Choose the local model, or turn decisions off for this library
	Backend(BackendArgs),
}

#[derive(Debug, Args)]
pub struct JsonArgs {
	#[arg(long)]
	pub json: bool,
}

#[derive(Debug, Args)]
pub struct RunArgs {
	/// Files and folders; a folder is read at any depth
	#[arg(required = true)]
	pub paths: Vec<String>,
	/// A schema id from `sd decisions schemas`
	#[arg(long, short)]
	pub schema: String,
	/// Ask again even where a current answer exists
	#[arg(long)]
	pub force: bool,
	#[arg(long)]
	pub json: bool,
}

#[derive(Debug, Args)]
pub struct GetArgs {
	pub path: String,
	#[arg(long)]
	pub json: bool,
}

#[derive(Debug, Args)]
pub struct BackendArgs {
	#[arg(long, value_enum)]
	pub backend: Option<Backend>,
	/// Base URL of the local runtime, such as http://127.0.0.1:11434
	#[arg(long)]
	pub endpoint: Option<String>,
	/// The decision model to load, such as clef-flash
	#[arg(long)]
	pub model: Option<String>,
	/// Put every setting back to its default first
	#[arg(long)]
	pub reset: bool,
	#[arg(long)]
	pub json: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Backend {
	Ollama,
	Off,
}

pub async fn run(ctx: &Context, command: DecisionsCmd) -> Result<()> {
	match command {
		DecisionsCmd::Schemas(args) => schemas(ctx, args).await,
		DecisionsCmd::Run(args) => start(ctx, args).await,
		DecisionsCmd::Get(args) => get(ctx, args).await,
		DecisionsCmd::Backend(args) => backend(ctx, args).await,
	}
}

/// A path as the user typed it: a URI, or a local path made absolute.
fn sd_path(ctx: &Context, text: &str) -> Result<SdPath> {
	if text.contains("://") {
		return Ok(SdPath::from_uri(text)?);
	}
	let path = PathBuf::from(text);
	if ctx.core.device().is_some() && !path.is_absolute() {
		anyhow::bail!("Use an absolute path when targeting another device");
	}
	let path = if path.is_absolute() {
		path
	} else {
		std::env::current_dir()?.join(path)
	};
	Ok(SdPath::Physical {
		device_slug: "local".into(),
		path,
	})
}

fn print_backend(status: &DecisionBackendStatus) {
	match status.backend {
		DecisionBackendKind::Off => println!("Backend: off"),
		DecisionBackendKind::Ollama => {
			println!("Backend: ollama/{} at {}", status.model, status.endpoint)
		}
	}
}

async fn schemas(ctx: &Context, args: JsonArgs) -> Result<()> {
	let output: DecisionSchemasOutput = execute_query!(ctx, DecisionSchemasInput {});
	if args.json {
		crate::util::output::print_json(&output);
		return Ok(());
	}
	print_backend(&output.backend);
	println!("User schemas: {}", output.user_schema_dir.display());
	println!();
	for registered in &output.schemas {
		let schema = &registered.schema;
		let origin = match &registered.origin {
			SchemaOrigin::Builtin => "built in".to_string(),
			SchemaOrigin::User(path) => path.display().to_string(),
		};
		let questions: Vec<&str> = schema.questions.keys().map(String::as_str).collect();
		println!(
			"{} v{}  {} ({origin})\n  asks: {}",
			schema.id,
			schema.version,
			schema.title,
			questions.join(", ")
		);
	}
	Ok(())
}

async fn start(ctx: &Context, args: RunArgs) -> Result<()> {
	let paths = args
		.paths
		.iter()
		.map(|path| sd_path(ctx, path))
		.collect::<Result<Vec<_>>>()?;
	let output: DecisionRunOutput = execute_action!(
		ctx,
		DecisionRunInput {
			paths,
			schema: args.schema,
			force: args.force,
		}
	);
	if args.json {
		crate::util::output::print_json(&output);
		return Ok(());
	}
	if output.job_ids.is_empty() {
		println!(
			"Every file already has a current {} v{} answer. Pass --force to ask again.",
			output.schema, output.schema_version
		);
		return Ok(());
	}
	if args.force {
		println!(
			"Asking {} v{} again with {}",
			output.schema, output.schema_version, output.model
		);
	} else {
		println!(
			"Asking {} v{} about {} with {}",
			output.schema, output.schema_version, output.pending, output.model
		);
	}
	for id in &output.job_ids {
		println!("Job {id}");
	}
	Ok(())
}

async fn get(ctx: &Context, args: GetArgs) -> Result<()> {
	let output: Option<DecisionGetOutput> = execute_query!(
		ctx,
		DecisionGetInput {
			path: sd_path(ctx, &args.path)?,
		}
	);
	if args.json {
		crate::util::output::print_json(&output);
		return Ok(());
	}
	let Some(output) = output else {
		println!("No source on this device records that file.");
		return Ok(());
	};
	if output.decisions.is_empty() {
		println!("No decisions yet. Run `sd decisions run <path> --schema <id>`.");
	}
	for decision in &output.decisions {
		let stale = if decision.stale { ", stale" } else { "" };
		println!(
			"{} v{} ({}{stale})",
			decision.schema, decision.schema_version, decision.model
		);
		if let Some(reason) = &decision.skipped {
			println!("  skipped: {reason}");
		}
		for (question, answer) in &decision.answers {
			println!("  {question}: {}", describe(answer));
		}
	}
	Ok(())
}

/// The winner and its probability, then the runners-up.
fn describe(answer: &Answer) -> String {
	let ranked = |probabilities: &std::collections::BTreeMap<String, f64>| {
		let mut ranked: Vec<_> = probabilities.iter().collect();
		ranked.sort_by(|a, b| b.1.total_cmp(a.1));
		ranked
			.into_iter()
			.take(3)
			.map(|(option, p)| format!("{option} {p:.2}"))
			.collect::<Vec<_>>()
			.join(", ")
	};
	match answer {
		Answer::Choice { probabilities, .. } => ranked(probabilities),
		Answer::Score {
			score,
			probabilities,
			..
		} => format!("{score:.2} ({})", ranked(probabilities)),
		Answer::Noul { noul } => format!("yes {noul:.2}"),
	}
}

async fn backend(ctx: &Context, args: BackendArgs) -> Result<()> {
	let status: DecisionBackendStatus = execute_action!(
		ctx,
		DecisionBackendConfigureInput {
			backend: args.backend.map(|backend| match backend {
				Backend::Ollama => DecisionBackendKind::Ollama,
				Backend::Off => DecisionBackendKind::Off,
			}),
			endpoint: args.endpoint,
			model: args.model,
			reset: args.reset,
		}
	);
	if args.json {
		crate::util::output::print_json(&status);
	} else {
		print_backend(&status);
	}
	Ok(())
}
