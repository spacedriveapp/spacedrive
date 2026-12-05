use anyhow::Result;
use clap::{Args, Subcommand};
use comfy_table::{presets::UTF8_BORDERS_ONLY, Table};
use std::path::PathBuf;

use crate::util::prelude::*;

use crate::context::Context;
use sd_core::library::AddOverrides;
use sd_core::ops::indexing::sources::StorePlacement;
use sd_core::ops::mounts::{MountsReplicationSetPausedInput, MountsReplicationSetPausedOutput};
use sd_core::ops::sources::{
	delete::action::{DeleteSourceInput, DeleteSourceOutput},
	freeze::action::{FreezeSourceInput, FreezeSourceOutput},
	list::{output::SourceInfo, query::ListSourcesInput},
	relocate::action::{RelocateSourceInput, RelocateSourceOutput},
	track::action::{TrackSourceInput, TrackSourceOutput},
	update::action::{UpdateSourceInput, UpdateSourceOutput},
	verify::action::{VerifySourceInput, VerifySourceOutput},
};

#[derive(Subcommand, Debug)]
pub enum SourceCmd {
	/// Track a root as a source and start indexing it
	Track(SourceTrackArgs),
	/// List registered sources
	List {
		/// Also the sources registered clients tracked out of sight
		#[arg(long)]
		all: bool,
	},
	/// Write a dated, self-contained copy of a source's store
	Freeze(SourceFreezeArgs),
	/// Read every byte of the source's duplicate files, upgrading their
	/// content identity from candidate to confirmed
	Verify(SourceVerifyArgs),
	/// Rename a source or change its capture policy
	Update(SourceUpdateArgs),
	/// Remove a source from the library, keeping its catalog unless asked
	Untrack(SourceUntrackArgs),
	/// Point a source at the folder its files are in now, after the folder
	/// or the library moved, keeping its catalog and settings
	Relocate(SourceRelocateArgs),
	/// Control how this device copies paired devices' source indexes
	#[command(subcommand)]
	Replication(ReplicationCmd),
}

#[derive(Subcommand, Debug)]
pub enum ReplicationCmd {
	/// Stop fetching replicas: no new transfer starts and any in flight
	/// stops, keeping its partial file. Persists across daemon restarts.
	Pause,
	/// Fetch replicas again, continuing partial transfers where they stopped
	Resume,
}

#[derive(Args, Debug)]
pub struct SourceTrackArgs {
	/// The root to track. A mount point tracks the whole drive; any path
	/// under one tracks that subtree.
	pub path: PathBuf,
	/// Display name, or the directory's own name
	#[arg(long)]
	pub name: Option<String>,
	/// Record everything readable, skipping the rules that hide system
	/// files, .git and dev directories. Archival drives want this.
	#[arg(long)]
	pub unfiltered: bool,
	/// Keep the catalog on the source itself, under .spacedrive, instead of
	/// in the library's data directory
	#[arg(long, conflicts_with = "in_library")]
	pub on_source: bool,
	/// Keep the catalog in the library's data directory
	#[arg(long)]
	pub in_library: bool,
	/// For an on-source catalog, whether the library keeps an offline copy
	#[arg(long)]
	pub keep_offline_copy: Option<bool>,
	/// Skip content identification after the walk
	#[arg(long)]
	pub no_identify: bool,
}

#[derive(Args, Debug)]
pub struct SourceFreezeArgs {
	/// The source's id, from `sources list`
	pub source_id: String,
}

#[derive(Args, Debug)]
pub struct SourceVerifyArgs {
	/// The source's id, from `sources list`
	pub source_id: String,
}

#[derive(Args, Debug)]
pub struct SourceUntrackArgs {
	/// The source's id, from `sources list`
	pub source_id: String,
	/// Also delete the catalog: records, content evidence and assertions
	#[arg(long)]
	pub delete_catalog: bool,
}

#[derive(Args, Debug)]
pub struct SourceRelocateArgs {
	/// The source's id or its name, from `sources list`
	pub source: String,
	/// The folder the source's files are in now
	pub root: PathBuf,
}

#[derive(Args, Debug)]
pub struct SourceUpdateArgs {
	/// The source's id, from `sources list`
	pub source_id: String,
	/// New display name
	#[arg(long)]
	pub name: Option<String>,
	/// Record everything readable (true), or apply the default rules to new
	/// captures (false). Widening dispatches a walk for what was skipped;
	/// narrowing removes nothing, since hiding is view-time.
	#[arg(long)]
	pub unfiltered: Option<bool>,
	/// For an on-source catalog, keep (true) or drop (false) the library's
	/// offline copy. Dropping it refuses while the drive is away.
	#[arg(long)]
	pub keep_offline_copy: Option<bool>,
}

pub async fn run(ctx: &Context, cmd: SourceCmd) -> Result<()> {
	match cmd {
		SourceCmd::Track(args) => {
			let path = if sd_core::ops::grants::bucket::BucketUrl::parse(&args.path).is_some() {
				args.path
			} else {
				args.path
					.canonicalize()
					.map(sd_core::common::utils::strip_windows_extended_prefix)
					.map_err(|e| anyhow::anyhow!("{}: {e}", args.path.display()))?
			};
			let input = TrackSourceInput {
				path,
				name: args.name,
				overrides: AddOverrides {
					placement: if args.on_source {
						Some(StorePlacement::OnSource)
					} else if args.in_library {
						Some(StorePlacement::InLibrary)
					} else {
						None
					},
					keep_offline_copy: args.keep_offline_copy,
					unfiltered: args.unfiltered.then_some(true),
					identify_content: args.no_identify.then_some(false),
				},
			};

			let out: TrackSourceOutput = execute_action!(ctx, input);
			print_output!(ctx, &out, |o: &TrackSourceOutput| {
				println!("Tracking {} as source {}", o.root.display(), o.id);
				if let Some(store) = &o.store_path {
					println!(
						"Catalog {} at {}",
						if o.catalog_reused {
							"reopened"
						} else {
							"started"
						},
						store.display()
					);
				}
				if let Some(job) = o.job_id {
					println!("Indexing started (job {job})");
				}
			});
		}
		SourceCmd::List { all } => {
			let out: Vec<SourceInfo> = execute_query!(
				ctx,
				ListSourcesInput {
					data_type: None,
					include_hidden: all,
				}
			);
			print_output!(ctx, &out, |sources: &Vec<SourceInfo>| {
				if sources.is_empty() {
					println!("No sources registered");
					return;
				}
				let mut table = Table::new();
				table.load_preset(UTF8_BORDERS_ONLY);
				table.set_header(vec![
					"ID", "Name", "Type", "Records", "Status", "State", "Root",
				]);
				for source in sources {
					table.add_row(source_row(source));
				}
				println!("{table}");
			});
		}
		SourceCmd::Update(args) => {
			let input = UpdateSourceInput {
				source_id: args.source_id,
				name: args.name,
				unfiltered: args.unfiltered,
				keep_offline_copy: args.keep_offline_copy,
			};

			let out: UpdateSourceOutput = execute_action!(ctx, input);
			print_output!(ctx, &out, |o: &UpdateSourceOutput| {
				println!(
					"{} — capture: {}",
					o.name,
					if o.unfiltered {
						"everything"
					} else {
						"default rules"
					}
				);
				println!(
					"offline copy: {}",
					if o.keep_offline_copy {
						"kept"
					} else {
						"not kept"
					}
				);
				if let Some(job) = o.rewalk_job {
					println!("Walking for what the rules skipped (job {job})");
				}
			});
		}
		SourceCmd::Verify(args) => {
			let input = VerifySourceInput {
				source_id: args.source_id,
			};

			let out: VerifySourceOutput = execute_action!(ctx, input);
			print_output!(ctx, &out, |o: &VerifySourceOutput| {
				println!(
					"Verifying {} shared-content files (job {})",
					o.outstanding, o.job_id
				);
			});
		}
		SourceCmd::Replication(cmd) => {
			let input = MountsReplicationSetPausedInput {
				paused: matches!(cmd, ReplicationCmd::Pause),
			};
			let out: MountsReplicationSetPausedOutput = execute_core_action!(ctx, input);
			print_output!(ctx, &out, |o: &MountsReplicationSetPausedOutput| {
				println!("{}", o.message);
			});
		}
		SourceCmd::Relocate(args) => {
			let source_id = match uuid::Uuid::parse_str(args.source.trim()) {
				Ok(id) => id.to_string(),
				Err(_) => {
					let sources: Vec<SourceInfo> = execute_query!(
						ctx,
						ListSourcesInput {
							data_type: Some("filesystem".to_string()),
							include_hidden: true,
						}
					);
					source_id_by_name(&sources, &args.source)?
				}
			};
			// The daemon has its own working directory.
			let root = std::path::absolute(&args.root)?;
			let input = RelocateSourceInput { source_id, root };

			let out: RelocateSourceOutput = execute_action!(ctx, input);
			print_output!(ctx, &out, |o: &RelocateSourceOutput| {
				match &o.previous_root {
					Some(previous) => println!(
						"Source {} moved from {} to {}",
						o.id,
						previous.display(),
						o.root.display()
					),
					None => println!("Source {} now at {}", o.id, o.root.display()),
				}
			});
		}
		SourceCmd::Untrack(args) => {
			let input = DeleteSourceInput {
				source_id: args.source_id,
				delete_catalog: args.delete_catalog,
			};

			let out: DeleteSourceOutput = execute_action!(ctx, input);
			print_output!(ctx, &out, |o: &DeleteSourceOutput| {
				if o.catalog_deleted {
					println!("Removed the source and deleted its catalog");
				} else if let Some(path) = &o.catalog_path {
					println!(
						"Removed the source; its catalog stays at {} and is reopened by tracking the same path again",
						path.display()
					);
				} else {
					println!("Removed the source");
				}
			});
		}
		SourceCmd::Freeze(args) => {
			let input = FreezeSourceInput {
				source_id: args.source_id,
			};

			let out: FreezeSourceOutput = execute_action!(ctx, input);
			print_output!(ctx, &out, |o: &FreezeSourceOutput| {
				println!("Frozen {} records into {}", o.records, o.path);
			});
		}
	}

	Ok(())
}

/// The id of the one filesystem source called `name`.
fn source_id_by_name(sources: &[SourceInfo], name: &str) -> Result<String> {
	let mut named = sources.iter().filter(|source| source.name == name);
	match (named.next(), named.next()) {
		(Some(source), None) => Ok(source.id.to_string()),
		(None, _) => anyhow::bail!("no filesystem source is named {name:?}; see `sources list`"),
		(Some(_), Some(_)) => {
			anyhow::bail!("more than one source is named {name:?}; pass its id from `sources list`")
		}
	}
}

/// One `sd sources list` row.
///
/// The state column names what stands between the library and the
/// source's files: `mounted`, `unmounted` or `locked` for a drive the
/// volume index knows, `offline` for a root or a replica nothing answers
/// for, and `online` for an adapter, whose origin is a service.
fn source_row(source: &SourceInfo) -> Vec<String> {
	let mut status = if source.attached {
		source.status.clone()
	} else if source
		.offline_copy
		.as_ref()
		.is_some_and(|copy| copy.serving)
	{
		format!("{} (detached, offline copy)", source.status)
	} else {
		format!("{} (detached)", source.status)
	};
	if let Some(copy) = source.offline_copy.as_ref().filter(|copy| copy.present) {
		if source.attached {
			status = match copy.behind_by {
				Some(0) => format!("{status}: offline copy current"),
				Some(behind) => format!("{status}: offline copy behind by {behind}"),
				None => format!("{status}: offline copy"),
			};
		}
	}
	if !source.awaiting_permission.is_empty() {
		status = format!(
			"{status}: {} folder(s) waiting on permission",
			source.awaiting_permission.len()
		);
	}
	if let Some(transfer) = &source.transfer {
		status = format!(
			"{status}: fetching {}",
			crate::util::output::format_transfer(
				transfer.bytes,
				transfer.total,
				transfer.bytes_per_sec
			)
		);
	}
	vec![
		source.id.to_string(),
		source.name.clone(),
		source.data_type.clone(),
		source.item_count.to_string(),
		status,
		source_state_label(source).to_string(),
		source.root.clone().unwrap_or_default(),
	]
}

fn source_state_label(source: &SourceInfo) -> &'static str {
	match source.volume_state {
		Some(state) => state.as_str(),
		None if source.data_type != "filesystem" => "online",
		None if source.attached => "mounted",
		None => "offline",
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use sd_core::volume::VolumeState;

	fn source(attached: bool, volume_state: Option<VolumeState>) -> SourceInfo {
		SourceInfo {
			id: uuid::Uuid::nil(),
			name: "vault".to_string(),
			data_type: "filesystem".to_string(),
			adapter_id: None,
			item_count: 5,
			last_synced: None,
			status: "idle".to_string(),
			root: Some("/mnt/vault".to_string()),
			volume_uuid: None,
			attached,
			volume_state,
			volume_type: None,
			total_bytes: None,
			last_seen_at: None,
			device_id: None,
			device_label: None,
			transfer: None,
			placement: None,
			store_path: None,
			settings: None,
			offline_copy: None,
			awaiting_permission: Vec::new(),
		}
	}

	#[test]
	fn the_state_column_says_what_stands_between_the_library_and_the_files() {
		assert_eq!(
			source_state_label(&source(true, Some(VolumeState::Mounted))),
			"mounted"
		);
		assert_eq!(
			source_state_label(&source(false, Some(VolumeState::Locked))),
			"locked"
		);
		assert_eq!(
			source_state_label(&source(false, Some(VolumeState::Unmounted))),
			"unmounted"
		);
		assert_eq!(source_state_label(&source(false, None)), "offline");
		assert_eq!(source_state_label(&source(true, None)), "mounted");

		let mut adapter = source(true, None);
		adapter.data_type = "github".to_string();
		assert_eq!(source_state_label(&adapter), "online");
	}

	#[test]
	fn a_source_is_found_by_its_unique_name() {
		let mut other = source(true, None);
		other.id = uuid::Uuid::from_u128(2);
		other.name = "photos".to_string();
		let sources = vec![source(true, None), other];
		assert_eq!(
			source_id_by_name(&sources, "photos").unwrap(),
			uuid::Uuid::from_u128(2).to_string()
		);
		assert!(source_id_by_name(&sources, "missing").is_err());
		let twice = vec![source(true, None), source(false, None)];
		assert!(source_id_by_name(&twice, "vault").is_err());
	}

	#[test]
	fn a_locked_source_lists_detached_with_its_state() {
		let row = source_row(&source(false, Some(VolumeState::Locked)));
		assert_eq!(row[4], "idle (detached)");
		assert_eq!(row[5], "locked");
		assert_eq!(row[6], "/mnt/vault");
	}
}
