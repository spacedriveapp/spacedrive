mod args;

use anyhow::Result;
use clap::Subcommand;
use comfy_table::presets::UTF8_BORDERS_ONLY;

use crate::format_bytes;
use crate::util::prelude::*;

use std::io::Write;

use crate::context::{Context, OutputFormat};
use sd_core::domain::{EntryKind, SdPath};
use sd_core::infra::action::preflight::{Severity, Validation};
use sd_core::infra::job::handle::JobReceipt;
use sd_core::infra::query::LibraryQuery;
use sd_core::ops::files::copy::input::FileCopyInput;
use sd_core::ops::files::delete::{DeleteTargets, FileDeleteInput};
use sd_core::ops::files::merge::FileMergeInput;
use sd_core::ops::files::plan::{ChangeKind, FsPlan, PlanBasis, SkipReason};
use sd_core::ops::files::rename::{FileRenameBatchInput, FileRenameInput};
use sd_core::ops::paths::compare::{
	CompareBy, CompareEntry, CompareSet, CompareTotals, Comparison, PathCompareInput,
	PathCompareOutput, MAX_PAGE,
};

use self::args::*;

#[derive(Subcommand, Debug)]
pub enum FileCmd {
	/// Copy files
	Copy(FileCopyArgs),
	/// Get file information
	Info(FileInfoArgs),
	/// List directory contents
	List(FileListArgs),
	/// List the thumbnail and other files Spacedrive derived from a file
	Sidecars(FileSidecarsArgs),
	/// Compare what two indexed folders hold
	Compare(FileCompareArgs),
	/// Delete files, or from a folder what a comparison names
	Delete(FileDeleteArgs),
	/// Remove surplus copies of duplicated files, after seeing the plan
	Dedupe(FileDedupeArgs),
	/// Merge folders into an existing folder, after seeing the plan
	Merge(FileMergeArgs),
	/// Rename one path, or many by rules, after seeing each new name
	Rename(FileRenameArgs),
	/// Undo what a job did, from its journal, after seeing the plan
	Undo(FileUndoArgs),
	/// Move a folder's files into subfolders by date, kind or extension
	Organize(FileOrganizeArgs),
	/// Move every file beneath a folder up to the folder itself
	Flatten(FileFlattenArgs),
	/// Write a zip or tar.zst archive holding files and folders
	Archive(FileArchiveArgs),
	/// Extract an archive into a folder, after seeing each entry's fate
	Extract(FileExtractArgs),
	/// Set the mode, modification time or hidden flag of files
	Attributes(FileAttributesArgs),
	/// Make a symlink or a hard link
	Link(FileLinkArgs),
	/// The trash: what the journals put there, restoring, and emptying
	#[command(subcommand)]
	Trash(TrashCmd),
	/// Identity holds: records kept aside instead of swept after a pre-1970 move
	#[command(subcommand)]
	Holds(HoldsCmd),
}

pub async fn run(ctx: &Context, cmd: FileCmd) -> Result<()> {
	match cmd {
		FileCmd::Copy(args) => {
			let (dry_run, yes) = (args.dry_run, args.yes);
			let input = args.into_input()?;
			if let Err(errors) = input.validate() {
				anyhow::bail!(errors.join("; "))
			}
			copy_files(ctx, input, dry_run, yes).await?;
		}
		FileCmd::Info(args) => {
			let path = requested_path(ctx, &args.path)?;
			let Some(file) = get_file_info(ctx, &path).await? else {
				anyhow::bail!(
					"{} is not found or not indexed in Spacedrive",
					path.display()
				);
			};
			print_output!(ctx, &file, |file: &sd_core::domain::File| {
				println!("{}", serde_json::to_string_pretty(file).unwrap());
			});
		}
		FileCmd::Sidecars(args) => {
			use sd_core::ops::files::query::FileSidecarsOutput;
			let path = requested_path(ctx, &args.path)?;
			let out: Option<FileSidecarsOutput> =
				execute_query!(ctx, sidecars_input(ctx.core.device(), &path));
			let Some(out) = out else {
				anyhow::bail!("{} is not on this device", path.display());
			};
			print_output!(ctx, &out, |out: &FileSidecarsOutput| {
				if out.sidecars.is_empty() {
					println!("Nothing derived from {} yet", path.display());
				}
				for sidecar in &out.sidecars {
					println!(
						"{}  {}.{}  {}  {}",
						sidecar.kind,
						sidecar.variant,
						sidecar.format,
						sidecar
							.size
							.map(|size| format_bytes(size))
							.unwrap_or_else(|| "-".into()),
						sidecar.path.display()
					);
				}
			});
		}
		FileCmd::List(args) => {
			let sort_by = match args.sort_by.to_lowercase().as_str() {
				"name" => sd_core::ops::files::query::DirectorySortBy::Name,
				"modified" => sd_core::ops::files::query::DirectorySortBy::Modified,
				"size" => sd_core::ops::files::query::DirectorySortBy::Size,
				"type" => sd_core::ops::files::query::DirectorySortBy::Type,
				"datetaken" => sd_core::ops::files::query::DirectorySortBy::DateTaken,
				_ => {
					anyhow::bail!(
						"Invalid sort option: {}. Valid options are: name, modified, size, type, datetaken",
						args.sort_by
					);
				}
			};
			let path = requested_path(ctx, &args.path)?;
			let directory_listing =
				list_directory(ctx, &path, args.limit, args.include_hidden, sort_by).await?;
			print_output!(
				ctx,
				&directory_listing,
				|listing: &sd_core::ops::files::query::DirectoryListingOutput| {
					println!("Directory: {}", args.path.display());
					println!("Found {} items:", listing.files.len());
					println!();

					// Create a table to display the results
					let mut table = comfy_table::Table::new();
					table.load_preset(UTF8_BORDERS_ONLY);
					table.set_header(vec!["Name", "Type", "Size", "Modified"]);

					for file in &listing.files {
						let (file_type, size_str) = listing_type_and_size(file);
						table.add_row(vec![
							file.name.clone(),
							file_type.to_string(),
							size_str,
							file.modified_at.format("%Y-%m-%d %H:%M:%S").to_string(),
						]);
					}

					println!("{}", table);
				}
			);
		}
		FileCmd::Compare(args) => {
			let cap = args.limit;
			compare_folders(ctx, args.into_input()?, cap).await?;
		}
		FileCmd::Delete(args) => {
			let (dry_run, yes) = (args.dry_run, args.yes);
			delete_files(ctx, args.into_input()?, dry_run, yes).await?;
		}
		FileCmd::Dedupe(args) => {
			let (dry_run, yes) = (args.dry_run, args.yes);
			delete_files(ctx, args.into_input()?, dry_run, yes).await?;
		}
		FileCmd::Merge(args) => {
			let (dry_run, yes) = (args.dry_run, args.yes);
			merge_folders(ctx, args.into_input()?, dry_run, yes).await?;
		}
		FileCmd::Rename(args) => {
			let (dry_run, yes) = (args.dry_run, args.yes);
			match args.into_request()? {
				RenameRequest::One(input) => rename_files(ctx, input, dry_run, yes).await?,
				RenameRequest::Rules(input) => rename_files(ctx, input, dry_run, yes).await?,
			}
		}
		FileCmd::Undo(args) => {
			let (dry_run, yes) = (args.dry_run, args.yes);
			undo_job(ctx, args.into_input(), dry_run, yes).await?;
		}
		FileCmd::Organize(args) => {
			let (dry_run, yes) = (args.dry_run, args.yes);
			run_with_preflight(ctx, args.into_input()?, "Organize", dry_run, yes).await?;
		}
		FileCmd::Flatten(args) => {
			let (dry_run, yes) = (args.dry_run, args.yes);
			run_with_preflight(ctx, args.into_input()?, "Flatten", dry_run, yes).await?;
		}
		FileCmd::Archive(args) => {
			let (dry_run, yes) = (args.dry_run, args.yes);
			run_with_preflight(ctx, args.into_input()?, "Archive", dry_run, yes).await?;
		}
		FileCmd::Extract(args) => {
			let (dry_run, yes) = (args.dry_run, args.yes);
			run_with_preflight(ctx, args.into_input()?, "Extract", dry_run, yes).await?;
		}
		FileCmd::Attributes(args) => {
			let (dry_run, yes) = (args.dry_run, args.yes);
			run_with_preflight(ctx, args.into_input()?, "Set attributes on", dry_run, yes).await?;
		}
		FileCmd::Link(args) => {
			let (dry_run, yes) = (args.dry_run, args.yes);
			run_with_preflight(ctx, args.into_input()?, "Link", dry_run, yes).await?;
		}
		FileCmd::Trash(cmd) => trash(ctx, cmd).await?,
		FileCmd::Holds(cmd) => holds(ctx, cmd).await?,
	}
	Ok(())
}

/// Identity holds: list them, merge one into its candidate, or discard one
/// after previewing what it carries.
async fn holds(ctx: &Context, cmd: HoldsCmd) -> Result<()> {
	use sd_core::ops::files::identity_holds::{
		DiscardHoldInput, DiscardHoldOutput, DiscardPreviewOutput, DiscardPreviewQuery,
		IdentityHoldInfo, IdentityHoldsListQuery, KeepOverlay, MergeHoldInput, MergeHoldOutput,
	};
	// The source a held record belongs to, found from the list so the
	// record uuid alone names it.
	async fn source_of(ctx: &Context, record: uuid::Uuid) -> Result<uuid::Uuid> {
		let holds: Vec<IdentityHoldInfo> = execute_query!(
			ctx,
			IdentityHoldsListQuery {
				source: None,
				include_resolved: true,
			}
		);
		holds
			.iter()
			.find(|hold| hold.record == record)
			.map(|hold| hold.source)
			.ok_or_else(|| anyhow::anyhow!("no identity hold for record {record}"))
	}
	match cmd {
		HoldsCmd::List { all } => {
			let holds: Vec<IdentityHoldInfo> = execute_query!(
				ctx,
				IdentityHoldsListQuery {
					source: None,
					include_resolved: all,
				}
			);
			print_output!(ctx, &holds, |holds: &Vec<IdentityHoldInfo>| {
				if holds.is_empty() {
					println!("No identity holds");
				}
				for hold in holds {
					println!(
						"{}  {}  {}  {} tags, {} overlays{}",
						hold.record,
						hold.state,
						hold.old_path,
						hold.impact.tag_assertions,
						hold.impact.overlays,
						hold.arena_state
							.as_deref()
							.map(|state| format!("  (arena {state})"))
							.unwrap_or_default()
					);
					for candidate in &hold.candidates {
						println!(
							"    candidate {}  {}{}",
							candidate.uuid,
							candidate.path.as_deref().unwrap_or("-"),
							if candidate.present { "" } else { "  (gone)" }
						);
					}
				}
			});
		}
		HoldsCmd::Merge {
			record,
			into,
			keep_overlay,
		} => {
			let keep_overlay = match keep_overlay.as_deref() {
				None => None,
				Some("held") => Some(KeepOverlay::Held),
				Some("candidate") => Some(KeepOverlay::Candidate),
				Some(other) => anyhow::bail!("--keep-overlay is held or candidate, not {other}"),
			};
			let source = source_of(ctx, record).await?;
			let out: MergeHoldOutput = execute_action!(
				ctx,
				MergeHoldInput {
					source,
					record,
					into,
					keep_overlay,
				}
			);
			print_output!(ctx, &out, |out: &MergeHoldOutput| {
				if out.already_merged {
					println!("{record} was already merged from {into}");
				} else {
					println!(
						"{record} merged into {}; arena {}",
						out.path.as_deref().unwrap_or("its place"),
						out.arena
					);
				}
			});
		}
		HoldsCmd::Discard { record, confirm } => {
			let source = source_of(ctx, record).await?;
			let Some(confirm) = confirm else {
				let preview: DiscardPreviewOutput =
					execute_query!(ctx, DiscardPreviewQuery { source, record });
				print_output!(ctx, &preview, |p: &DiscardPreviewOutput| {
					println!(
						"Discarding {record} retracts {} tag(s) applied to it alone; {} assertion row(s), {} content-keyed, {} overlay(s).",
						p.record_scoped_applied_tags,
						p.tag_assertions,
						p.content_keyed_rows,
						p.overlays
					);
					println!("{}", p.note);
					println!(
						"To discard: sd file holds discard {record} --confirm {}",
						p.confirm
					);
				});
				return Ok(());
			};
			let out: DiscardHoldOutput = execute_action!(
				ctx,
				DiscardHoldInput {
					source,
					record,
					confirm,
				}
			);
			print_output!(ctx, &out, |out: &DiscardHoldOutput| {
				if out.already_discarded {
					println!("{record} was already discarded");
				} else {
					println!(
						"{record} discarded; {} retraction(s) appended",
						out.retractions
					);
				}
			});
		}
	}
	Ok(())
}

/// The trash: list what the journals put there, restore one item through
/// undo, or empty it.
async fn trash(ctx: &Context, cmd: TrashCmd) -> Result<()> {
	use sd_core::ops::files::trash_view::{TrashEmptyOutput, TrashListInput, TrashListOutput};
	let human = matches!(ctx.format, OutputFormat::Human);
	match cmd {
		TrashCmd::List { limit } => {
			let out: TrashListOutput = execute_query!(ctx, TrashListInput { limit });
			print_output!(ctx, &out, |o: &TrashListOutput| {
				if o.items.is_empty() {
					println!("Nothing in the trash from Spacedrive");
				}
				for item in &o.items {
					println!(
						"{}  {} {:>4}  {}{}  {}",
						item.trashed_at.format("%Y-%m-%d %H:%M"),
						item.job,
						item.sequence,
						item.from.display(),
						if item.present { "" } else { "  (gone)" },
						if item.spacedrive_trash {
							"spacedrive trash"
						} else {
							"os trash"
						}
					);
				}
			});
		}
		TrashCmd::Restore { job, sequence, yes } => {
			undo_job(
				ctx,
				sd_core::ops::files::undo::FileUndoInput {
					job,
					effects: Some(vec![sequence]),
				},
				false,
				yes,
			)
			.await?;
		}
		TrashCmd::Empty { os, yes } => {
			confirm_or_abort(
				if os {
					"Remove for good everything Spacedrive trashed, and empty the platform's trash?"
				} else {
					"Remove for good everything Spacedrive trashed?"
				},
				yes,
			)?;
			let out: TrashEmptyOutput = execute_action!(ctx, TrashCmd::empty_input(os));
			if human {
				println!(
					"{} items removed, {} more from Spacedrive trash directories{}",
					out.purged,
					out.spacedrive_trash,
					if out.os_trash_emptied {
						", platform trash emptied"
					} else {
						""
					}
				);
				for failure in &out.failed {
					println!("  {failure}");
				}
			} else {
				crate::util::output::print_json(&out);
			}
		}
	}
	Ok(())
}

/// Undo with preflight: what cannot be reversed and what changed since,
/// the reverse as a plan, then a y/N prompt.
async fn undo_job(
	ctx: &Context,
	input: sd_core::ops::files::undo::FileUndoInput,
	dry_run: bool,
	yes: bool,
) -> Result<()> {
	let human = matches!(ctx.format, OutputFormat::Human);
	let mut out = std::io::stdout();
	let validation: Validation = execute_validate!(ctx, input.clone());
	let plan: FsPlan = execute_preview!(ctx, input.clone());
	if human {
		writeln!(out, "Undo job {}\n", input.job)?;
		print_validation(&mut out, &validation)?;
		print_plan(&mut out, &plan)?;
		let moves: Vec<_> = plan
			.changes
			.iter()
			.filter_map(|change| match &change.change {
				ChangeKind::Move { from } => Some((from, &change.path)),
				_ => None,
			})
			.collect();
		if !moves.is_empty() {
			writeln!(out, "Put back:")?;
			for (from, to) in moves.iter().take(REMOVED_LISTED) {
				writeln!(out, "  {}  ->  {}", folder_name(from), folder_name(to))?;
			}
			if moves.len() > REMOVED_LISTED {
				writeln!(out, "  and {} more", moves.len() - REMOVED_LISTED)?;
			}
			writeln!(out)?;
		}
	}
	if let Some(stop) = stop_before_dispatch(human, &validation, &plan, dry_run)? {
		return stop;
	}
	let summary = &plan.summary;
	let count =
		summary.moves.files + summary.deletes.files + summary.replaces.files + summary.attributes;
	confirm_or_abort(
		&format!(
			"Reverse {count} {}?",
			if count == 1 { "effect" } else { "effects" }
		),
		yes,
	)?;
	let receipt: JobReceipt = execute_action!(ctx, input);
	if human {
		writeln!(out, "Dispatched undo job {}", receipt.id)?;
	} else {
		crate::util::output::print_json(&serde_json::json!({
			"validation": validation,
			"plan": plan,
			"job": receipt,
		}));
	}
	Ok(())
}

/// Rename with preflight: every new name the rules give, the conflicts,
/// then a y/N prompt. Both actions render the same way.
async fn rename_files<I>(ctx: &Context, input: I, dry_run: bool, yes: bool) -> Result<()>
where
	I: Clone + serde::Serialize + sd_core::infra::wire::Wire,
{
	run_with_preflight(ctx, input, "Rename", dry_run, yes).await
}

/// Validate, show the plan with each move as old and new name, and dispatch
/// the same input behind a y/N prompt. An error finding stops here;
/// `--dry-run` stops after the plan.
async fn run_with_preflight<I>(
	ctx: &Context,
	input: I,
	verb: &str,
	dry_run: bool,
	yes: bool,
) -> Result<()>
where
	I: Clone + serde::Serialize + sd_core::infra::wire::Wire,
{
	let human = matches!(ctx.format, OutputFormat::Human);
	let mut out = std::io::stdout();
	let validation: Validation = execute_validate!(ctx, input.clone());
	let plan: FsPlan = execute_preview!(ctx, input.clone());
	if human {
		print_validation(&mut out, &validation)?;
		print_plan(&mut out, &plan)?;
		let moves: Vec<_> = plan
			.changes
			.iter()
			.filter_map(|change| match &change.change {
				ChangeKind::Move { from } => Some((from, &change.path)),
				_ => None,
			})
			.collect();
		if !moves.is_empty() {
			writeln!(out, "Moved:")?;
			for (from, to) in moves.iter().take(REMOVED_LISTED) {
				writeln!(out, "  {}  ->  {}", folder_name(from), folder_name(to))?;
			}
			if moves.len() > REMOVED_LISTED {
				writeln!(out, "  and {} more", moves.len() - REMOVED_LISTED)?;
			}
			writeln!(out)?;
		}
	}
	if let Some(stop) = stop_before_dispatch(human, &validation, &plan, dry_run)? {
		return stop;
	}
	let summary = &plan.summary;
	let count = summary.moves.files
		+ summary.creates.files
		+ summary.replaces.files
		+ summary.deletes.files
		+ summary.attributes
		+ summary.directories_created;
	if count == 0 {
		writeln!(out, "Nothing to do")?;
		return Ok(());
	}
	confirm_or_abort(
		&format!(
			"{verb} {count} {}?",
			if count == 1 { "change" } else { "changes" }
		),
		yes,
	)?;
	let receipt: JobReceipt = execute_action!(ctx, input);
	if human {
		writeln!(out, "Dispatched job {}", receipt.id)?;
	} else {
		crate::util::output::print_json(&serde_json::json!({
			"validation": validation,
			"plan": plan,
			"job": receipt,
		}));
	}
	Ok(())
}

/// Validate, show the plan, and dispatch the same input behind a y/N prompt.
/// An error finding stops here, as the daemon would refuse it anyway;
/// `--dry-run` stops after the plan.
async fn merge_folders(
	ctx: &Context,
	input: FileMergeInput,
	dry_run: bool,
	yes: bool,
) -> Result<()> {
	let human = matches!(ctx.format, OutputFormat::Human);
	let mut out = std::io::stdout();
	let validation: Validation = execute_validate!(ctx, input.clone());
	let plan: FsPlan = execute_preview!(ctx, input.clone());

	if human {
		for source in &input.sources.paths {
			writeln!(out, "Merge {}", folder_name(source))?;
		}
		writeln!(out, "Into  {}", folder_name(&input.destination))?;
		writeln!(
			out,
			"On conflict: {}{}\n",
			match input.on_conflict {
				sd_core::ops::files::merge::MergeConflictPolicy::Skip => "skip",
				sd_core::ops::files::merge::MergeConflictPolicy::Overwrite => "overwrite",
				sd_core::ops::files::merge::MergeConflictPolicy::KeepBoth => "keep both",
				sd_core::ops::files::merge::MergeConflictPolicy::KeepNewer => "keep newer",
			},
			match (input.consume_sources, input.remove_extras) {
				(true, true) => "; consuming the sources; removing what no source holds",
				(true, false) => "; consuming the sources",
				(false, true) => "; removing what no source holds",
				(false, false) => "",
			}
		)?;
		print_validation(&mut out, &validation)?;
		print_plan(&mut out, &plan)?;
	}
	if let Some(stop) = stop_before_dispatch(human, &validation, &plan, dry_run)? {
		return stop;
	}

	let summary = &plan.summary;
	confirm_or_abort(
		&format!(
			"Merge {} files ({}) into {}{}{}?",
			summary.creates.files + summary.replaces.files,
			format_bytes(summary.bytes_needed()),
			folder_name(&input.destination),
			if input.consume_sources {
				", consuming the sources"
			} else {
				""
			},
			if input.remove_extras {
				format!(", removing {} files no source holds", summary.deletes.files)
			} else {
				String::new()
			}
		),
		yes,
	)?;

	let receipt: JobReceipt = execute_action!(ctx, input);
	if human {
		writeln!(out, "Dispatched merge job {}", receipt.id)?;
	} else {
		crate::util::output::print_json(&serde_json::json!({
			"validation": validation,
			"plan": plan,
			"job": receipt,
		}));
	}
	Ok(())
}

fn folder_name(path: &SdPath) -> String {
	path.path()
		.map_or_else(|| path.to_string(), |path| path.display().to_string())
}

fn refusal_summary(validation: &Validation) -> String {
	validation
		.errors()
		.map(|finding| format!("{} ({})", finding.message, finding.code))
		.collect::<Vec<_>>()
		.join("; ")
}

/// Copy or move with preflight: validate, show the plan, dispatch the same
/// input behind a y/N prompt. An error finding stops here; `--dry-run`
/// stops after the plan.
async fn copy_files(ctx: &Context, input: FileCopyInput, dry_run: bool, yes: bool) -> Result<()> {
	let human = matches!(ctx.format, OutputFormat::Human);
	let mut out = std::io::stdout();
	let verb = if input.move_files { "Move" } else { "Copy" };
	let validation: Validation = execute_validate!(ctx, input.clone());
	let plan: FsPlan = execute_preview!(ctx, input.clone());

	if human {
		for source in &input.sources.paths {
			writeln!(out, "{verb} {}", folder_name(source))?;
		}
		writeln!(out, "To   {}\n", folder_name(&input.destination))?;
		print_validation(&mut out, &validation)?;
		print_plan(&mut out, &plan)?;
	}
	if let Some(stop) = stop_before_dispatch(human, &validation, &plan, dry_run)? {
		return stop;
	}

	let summary = &plan.summary;
	confirm_or_abort(
		&format!(
			"{verb} {} files ({}) to {}?",
			summary.creates.files + summary.replaces.files + summary.moves.files,
			format_bytes(summary.bytes_needed()),
			folder_name(&input.destination),
		),
		yes,
	)?;

	let receipt: JobReceipt = execute_action!(ctx, input);
	if human {
		writeln!(out, "Dispatched {} job {}", verb.to_lowercase(), receipt.id)?;
	} else {
		crate::util::output::print_json(&serde_json::json!({
			"validation": validation,
			"plan": plan,
			"job": receipt,
		}));
	}
	Ok(())
}

/// Whether a preflight command stops after showing the plan: on a
/// refusal, with the findings as the error, or at `--dry-run`. JSON output
/// carries both answers either way.
fn stop_before_dispatch(
	human: bool,
	validation: &Validation,
	plan: &FsPlan,
	dry_run: bool,
) -> Result<Option<Result<()>>> {
	if !validation.refuses() && !dry_run {
		return Ok(None);
	}
	if !human {
		crate::util::output::print_json(&serde_json::json!({
			"validation": validation,
			"plan": plan,
		}));
	}
	if validation.refuses() {
		anyhow::bail!("refused: {}", refusal_summary(validation));
	}
	Ok(Some(Ok(())))
}

/// The findings, each with its severity and code, and the facts of the
/// execution.
fn print_validation(out: &mut impl Write, validation: &Validation) -> std::io::Result<()> {
	for finding in &validation.findings {
		let severity = match finding.severity {
			Severity::Error => "error",
			Severity::Warning => "warning",
			Severity::Info => "info",
		};
		let at = finding
			.path
			.as_ref()
			.map(|path| format!("  ({})", folder_name(path)))
			.unwrap_or_default();
		writeln!(
			out,
			"{severity:<8} {}: {}{at}",
			finding.code, finding.message
		)?;
	}
	let facts = &validation.facts;
	let mut about = vec![format!("runs on {}", facts.executes_on)];
	if let Some(strategy) = &facts.strategy {
		about.push(format!("via {strategy}"));
	}
	if let (Some(files), Some(bytes)) = (facts.estimated_files, facts.estimated_bytes) {
		about.push(format!("{files} files, {} estimated", format_bytes(bytes)));
	}
	if let Some(after) = facts.free_space_after {
		about.push(format!(
			"{} free after",
			if after < 0 {
				format!("-{}", format_bytes(after.unsigned_abs()))
			} else {
				format_bytes(after as u64)
			}
		));
	}
	writeln!(out, "Facts: {}\n", about.join("; "))
}

/// The plan's counts, then the conflicts and every collision the policy
/// resolved, since those are what a person reads a plan for.
fn print_plan(out: &mut impl Write, plan: &FsPlan) -> std::io::Result<()> {
	match &plan.basis {
		PlanBasis::Index { revisions } => {
			writeln!(out, "Plan, from the index of {} stores:", revisions.len())?
		}
		PlanBasis::Journal { job } => writeln!(out, "Plan, from the journal of job {job}:")?,
		PlanBasis::Archive { entries, .. } => writeln!(
			out,
			"Plan, from the archive's directory of {entries} entries:"
		)?,
	}
	let summary = &plan.summary;
	let tally = |files: u64, bytes: u64| format!("{files:>7} files  {:>9}", format_bytes(bytes));
	writeln!(
		out,
		"  Create          {}",
		tally(summary.creates.files, summary.creates.bytes)
	)?;
	writeln!(
		out,
		"  Replace         {}",
		tally(summary.replaces.files, summary.replaces.bytes)
	)?;
	writeln!(
		out,
		"  Skip duplicates {}  ({} confirmed)",
		tally(
			summary.skips.duplicate_candidates.files + summary.skips.duplicates_confirmed.files,
			summary.skips.duplicate_candidates.bytes + summary.skips.duplicates_confirmed.bytes
		),
		summary.skips.duplicates_confirmed.files
	)?;
	writeln!(
		out,
		"  Skip by policy  {}",
		tally(summary.skips.policy.files, summary.skips.policy.bytes)
	)?;
	writeln!(
		out,
		"  Move            {}",
		tally(summary.moves.files, summary.moves.bytes)
	)?;
	writeln!(
		out,
		"  Delete          {}",
		tally(summary.deletes.files, summary.deletes.bytes)
	)?;
	writeln!(out, "  New folders     {:>7}", summary.directories_created)?;
	writeln!(out, "  Merged folders  {:>7}", summary.merged_into)?;
	writeln!(out, "  Junk            {:>7}", summary.skips.junk)?;
	writeln!(out, "  Collisions      {:>7}", summary.collisions)?;
	writeln!(out, "  Conflicts       {:>7}", summary.conflicts)?;
	if summary.attributes > 0 {
		writeln!(out, "  Attributes      {:>7}", summary.attributes)?;
	}

	let notable: Vec<_> = plan
		.changes
		.iter()
		.filter(|change| {
			matches!(
				change.change,
				ChangeKind::Conflict { .. }
					| ChangeKind::Replace { .. }
					| ChangeKind::Skip {
						reason: SkipReason::Policy
					} | ChangeKind::Delete { last_copy: true }
			)
		})
		.collect();
	if !notable.is_empty() {
		writeln!(out, "\nConflicts, collisions, kept copies and last copies:")?;
		for change in notable {
			let what = match &change.change {
				ChangeKind::Conflict { kind } => format!("conflict {kind:?}"),
				ChangeKind::Replace { reason, .. } => format!("replace ({reason:?})"),
				ChangeKind::Skip { .. } => "kept by policy".to_string(),
				ChangeKind::Delete { .. } => "delete, last copy anywhere".to_string(),
				_ => unreachable!(),
			};
			writeln!(out, "  {what:<28} {}", folder_name(&change.path))?;
		}
	}
	// What a deletion removes is listed in full up to a cap, since a person
	// reads a delete plan for exactly that.
	let removed: Vec<_> = plan
		.changes
		.iter()
		.filter(|change| matches!(change.change, ChangeKind::Delete { .. }))
		.collect();
	if !removed.is_empty() {
		writeln!(out, "\nRemoved:")?;
		for change in removed.iter().take(REMOVED_LISTED) {
			writeln!(out, "  {}", folder_name(&change.path))?;
		}
		if removed.len() > REMOVED_LISTED {
			writeln!(out, "  and {} more", removed.len() - REMOVED_LISTED)?;
		}
	}
	if plan.truncated {
		writeln!(
			out,
			"  (the list stops at the cap; the counts above are complete)"
		)?;
	}
	writeln!(out)
}

/// How many removed files a plan lists before summing the rest.
const REMOVED_LISTED: usize = 40;

/// Delete with preflight: the findings, with the warning only an index can
/// give of which files are the last copy of their bytes, then the plan, then
/// a y/N prompt. A comparison target prints the comparison's counts first.
async fn delete_files(
	ctx: &Context,
	input: FileDeleteInput,
	dry_run: bool,
	yes: bool,
) -> Result<()> {
	let human = matches!(ctx.format, OutputFormat::Human);
	let mut out = std::io::stdout();
	if let (true, DeleteTargets::Comparison { comparison }) = (human, &input.targets) {
		let page: PathCompareOutput = execute_query!(
			ctx,
			PathCompareInput {
				comparison: comparison.clone(),
				after: None,
				limit: 1,
			}
		);
		print_summary(&mut out, comparison, &page.totals.unwrap_or_default())?;
		writeln!(out)?;
	}

	let validation: Validation = execute_validate!(ctx, input.clone());
	let plan: FsPlan = execute_preview!(ctx, input.clone());
	if human {
		print_validation(&mut out, &validation)?;
		print_plan(&mut out, &plan)?;
	}
	if let Some(stop) = stop_before_dispatch(human, &validation, &plan, dry_run)? {
		return stop;
	}

	let count = plan.summary.deletes.files;
	if count == 0 {
		writeln!(out, "Nothing to delete")?;
		return Ok(());
	}
	let from = match &input.targets {
		DeleteTargets::Comparison { .. } => " from A",
		DeleteTargets::Duplicates { .. } => ", surplus copies,",
		DeleteTargets::Paths { .. } => "",
	};
	let destination = if input.permanent {
		"permanently"
	} else {
		"to the trash"
	};
	confirm_or_abort(
		&format!(
			"Delete {count} files ({}){from} {destination}?",
			format_bytes(plan.summary.deletes.bytes)
		),
		yes,
	)?;

	let receipt: JobReceipt = execute_action!(ctx, input);
	if human {
		writeln!(out, "Dispatched delete job {}", receipt.id)?;
	} else {
		crate::util::output::print_json(&serde_json::json!({
			"validation": validation,
			"plan": plan,
			"job": receipt,
		}));
	}
	Ok(())
}

/// Every page of a comparison, up to `cap` files. Human output prints each
/// page as it arrives, one line per file; JSON output is one document holding
/// every entry. A reader that closes the pipe early, like `head`, ends the
/// listing quietly.
async fn compare_folders(ctx: &Context, input: PathCompareInput, cap: Option<u32>) -> Result<()> {
	match walk_comparison(ctx, input, cap).await {
		Err(error)
			if error
				.downcast_ref::<std::io::Error>()
				.is_some_and(|error| error.kind() == std::io::ErrorKind::BrokenPipe) =>
		{
			Ok(())
		}
		result => result,
	}
}

async fn walk_comparison(
	ctx: &Context,
	mut input: PathCompareInput,
	cap: Option<u32>,
) -> Result<()> {
	let human = matches!(ctx.format, OutputFormat::Human);
	let mut out = std::io::stdout();
	let mut totals = None;
	let mut entries = Vec::new();
	let mut listed = 0;
	let next = loop {
		input.limit = cap.map_or(MAX_PAGE, |cap| (cap - listed).min(MAX_PAGE));
		let page: PathCompareOutput = execute_query!(ctx, input.clone());
		if let Some(first) = page.totals {
			if human {
				print_summary(&mut out, &input.comparison, &first)?;
			}
			totals = Some(first);
		}
		for entry in page.entries {
			if human {
				print_entry(&mut out, &entry, listed == 0)?;
			} else {
				entries.push(entry);
			}
			listed += 1;
		}
		match page.next {
			Some(cursor) if cap.is_none_or(|cap| listed < cap) => input.after = Some(cursor),
			next => break next,
		}
	};

	if !human {
		let output = PathCompareOutput {
			entries,
			next,
			totals,
		};
		writeln!(out, "{}", serde_json::to_string_pretty(&output)?)?;
		return Ok(());
	}
	if listed == 0 {
		writeln!(out, "None")?;
	} else if let Some(total) = totals
		.map(|totals| totals.count(input.comparison.show))
		.filter(|&total| listed < total)
	{
		writeln!(out, "\n{listed} of {total} listed")?;
	}
	Ok(())
}

/// Name A and B, say how their files matched, and print every set's count
/// from the comparison's first page, then the title of the listing below.
fn print_summary(
	out: &mut impl Write,
	comparison: &Comparison,
	totals: &CompareTotals,
) -> std::io::Result<()> {
	let folder = |path: &SdPath| {
		path.path()
			.map_or_else(|| path.to_string(), |path| path.display().to_string())
	};
	writeln!(out, "A  {}", folder(&comparison.a))?;
	writeln!(out, "B  {}", folder(&comparison.b))?;
	let (by, sets): (&str, &[CompareSet]) = match comparison.by {
		CompareBy::Path => (
			"path",
			&[
				CompareSet::OnlyA,
				CompareSet::OnlyB,
				CompareSet::Both,
				CompareSet::Different,
			],
		),
		CompareBy::Content => (
			"content",
			&[CompareSet::OnlyA, CompareSet::OnlyB, CompareSet::Both],
		),
	};
	writeln!(out, "Matched by {by}\n")?;

	let label_width = sets
		.iter()
		.map(|&set| set_label(set).len())
		.max()
		.unwrap_or(0);
	let count_width = sets
		.iter()
		.map(|&set| totals.count(set).to_string().len())
		.max()
		.unwrap_or(0);
	for &set in sets {
		writeln!(
			out,
			"{:<label_width$}    {:>count_width$}",
			set_label(set),
			totals.count(set)
		)?;
	}
	if totals.unhashed_a + totals.unhashed_b > 0 {
		writeln!(
			out,
			"Not hashed yet: {} in A, {} in B",
			totals.unhashed_a, totals.unhashed_b
		)?;
	}
	writeln!(out, "\n{}", set_label(comparison.show))
}

/// How a set is named in the counts and over its listing.
fn set_label(set: CompareSet) -> &'static str {
	match set {
		CompareSet::OnlyA => "Only in A",
		CompareSet::OnlyB => "Only in B",
		CompareSet::Both => "In both",
		CompareSet::Different => "Different",
	}
}

/// One file per line: each side's size and modification time in fixed
/// columns, then the path, so a long path never pushes the columns out of
/// line. The first file brings a header: column names when files have one
/// side, since the listing's title already names the folder, and A and B when
/// they have both.
fn print_entry(out: &mut impl Write, entry: &CompareEntry, header: bool) -> std::io::Result<()> {
	// Sizes right-align so their units line up; a time prints as 16
	// characters of `%Y-%m-%d %H:%M`.
	const SIZE: usize = 9;
	const MODIFIED: usize = 16;
	const SIDE: usize = SIZE + 2 + MODIFIED;

	let sides: Vec<(&str, &sd_core::domain::File)> = [("A", &entry.a), ("B", &entry.b)]
		.into_iter()
		.filter_map(|(label, file)| file.as_ref().map(|file| (label, file)))
		.collect();
	if header {
		let columns: Vec<String> = match sides.as_slice() {
			[_] => vec![format!("{:>SIZE$}  {:<MODIFIED$}", "Size", "Modified")],
			_ => sides
				.iter()
				.map(|(label, _)| format!("{label:<SIDE$}"))
				.collect(),
		};
		writeln!(out, "{}   Path", columns.join("   "))?;
	}
	let cells: Vec<String> = sides
		.iter()
		.map(|(_, file)| {
			format!(
				"{:>SIZE$}  {}",
				format_bytes(file.size),
				file.modified_at.format("%Y-%m-%d %H:%M")
			)
		})
		.collect();
	writeln!(out, "{}   {}", cells.join("   "), entry.path)
}

/// The Type and Size cells of a directory listing row.
///
/// The type comes from the entry's kind, since a directory carries a size
/// too. A directory prints "-" for size so the column compares files only.
fn listing_type_and_size(file: &sd_core::domain::File) -> (&'static str, String) {
	match file.kind {
		EntryKind::Directory => ("Directory", "-".to_string()),
		EntryKind::Symlink => ("Symlink", format_bytes(file.size)),
		EntryKind::File => ("File", format_bytes(file.size)),
	}
}

/// Get file information using the FileByPathQuery
/// A path as the daemon has to receive it. The daemon has its own working
/// directory, so a relative path is made absolute here, against the shell's.
/// Another device's paths cannot be, so those must be absolute already.
pub(crate) fn requested_path(ctx: &Context, path: &std::path::Path) -> Result<std::path::PathBuf> {
	if path.is_absolute() {
		return Ok(path.to_path_buf());
	}
	if ctx.core.device().is_some() {
		anyhow::bail!("Use an absolute path when targeting another device");
	}
	std::path::absolute(path).map_err(|e| anyhow::anyhow!("resolve {}: {e}", path.display()))
}

async fn get_file_info(
	ctx: &Context,
	path: &std::path::Path,
) -> Result<Option<sd_core::domain::File>> {
	use sd_core::ops::files::query::FileByPathQuery;

	// Create the query with the local path
	let query = FileByPathQuery::new(path.to_path_buf());

	// Execute the query using the core client
	let json_response = ctx
		.core
		.query(&query, ctx.optional_request_library_id())
		.await?;
	let result: Option<sd_core::domain::File> = serde_json::from_value(json_response)?;

	Ok(result)
}

/// The `SdPath` a directory listing, or the sidecars of one file, is asked for.
///
/// `SdPath::local` stamps the slug of the device running this code. A
/// request aimed at a paired device (`--device`) is executed on that
/// device, which reads the caller's slug as a third device, finds no
/// replica for it and (before it errored) listed nothing. The path is on
/// the target, so it is spelled with the `"local"` placeholder, which
/// every device resolves to itself. Without `--device` nothing changes.
fn target_sd_path(device: Option<&str>, path: &std::path::Path) -> SdPath {
	match device {
		Some(_) => SdPath::physical("local".to_string(), path.to_path_buf()),
		None => SdPath::local(path.to_path_buf()),
	}
}

/// The sidecars query for one file, aimed at the device that holds it.
fn sidecars_input(
	device: Option<&str>,
	path: &std::path::Path,
) -> sd_core::ops::files::query::FileSidecarsInput {
	sd_core::ops::files::query::FileSidecarsInput {
		path: target_sd_path(device, path),
	}
}

/// List directory contents using the DirectoryListingQuery
async fn list_directory(
	ctx: &Context,
	path: &std::path::Path,
	limit: Option<u32>,
	include_hidden: bool,
	sort_by: sd_core::ops::files::query::DirectorySortBy,
) -> Result<sd_core::ops::files::query::DirectoryListingOutput> {
	use sd_core::ops::files::query::DirectoryListingQuery;

	let sd_path = target_sd_path(ctx.core.device(), path);

	// Create the query input
	let input = sd_core::ops::files::query::DirectoryListingInput {
		path: sd_path,
		limit,
		include_hidden: Some(include_hidden),
		sort_by,
		folders_first: None,
		overlay: None,
		offset: None,
		after: None,
	};

	// Execute the query using the core client
	let json_response = ctx
		.core
		.query(&input, ctx.optional_request_library_id())
		.await?;
	let result: sd_core::ops::files::query::DirectoryListingOutput =
		serde_json::from_value(json_response)?;

	Ok(result)
}

#[cfg(test)]
mod tests {
	use super::*;

	use sd_core::domain::File;

	/// A listing aimed at a paired device names the path on that device,
	/// not on the machine the CLI runs on; a local listing is unchanged.
	#[test]
	fn a_device_targeted_listing_is_not_stamped_with_the_callers_device() {
		let path = std::path::Path::new("/data/photos");

		assert_eq!(
			target_sd_path(Some("titan"), path),
			SdPath::physical("local".to_string(), "/data/photos")
		);
		assert_eq!(
			target_sd_path(None, path),
			SdPath::local("/data/photos"),
			"a local listing is unchanged"
		);
	}

	/// Sidecars asked of a paired device name the file on that device, not
	/// on the machine the CLI runs on; a local query is unchanged.
	#[test]
	fn device_targeted_sidecars_are_not_stamped_with_the_callers_device() {
		let path = std::path::Path::new("/data/photos/a.png");

		assert_eq!(
			sidecars_input(Some("titan"), path).path,
			SdPath::physical("local".to_string(), "/data/photos/a.png")
		);
		assert_eq!(
			sidecars_input(None, path).path,
			SdPath::local("/data/photos/a.png"),
			"a local query is unchanged"
		);
	}

	/// Directories carry a size of their own now, so a non-empty folder
	/// printed as "File 2 B" when the listing guessed its type from size.
	#[test]
	fn a_listing_types_rows_by_kind_not_size() {
		let mut folder = File::planned(SdPath::local("/data/photos"), 0, true);
		folder.size = 2;
		assert_eq!(
			listing_type_and_size(&folder),
			("Directory", "-".to_string())
		);

		let empty = File::planned(SdPath::local("/data/empty.txt"), 0, false);
		assert_eq!(listing_type_and_size(&empty).0, "File");
	}
}
