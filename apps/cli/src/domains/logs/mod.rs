//! Logs domain for viewing and following daemon logs

mod args;

pub use args::*;

use std::{
	collections::VecDeque,
	fs::File,
	io::{self, BufRead, BufReader},
	path::Path,
};

use anyhow::Result;
use chrono::{DateTime, Utc};
use sd_core::infra::daemon::logs::daemon_log_paths;

use crate::context::Context;

/// Run logs command
pub async fn run(ctx: &Context, cmd: LogsCmd) -> Result<()> {
	match cmd {
		LogsCmd::Show(args) => run_logs_show(ctx, args).await,
		LogsCmd::Follow(args) => run_logs_follow(ctx, args).await,
	}
}

/// Show recent logs
async fn run_logs_show(ctx: &Context, args: LogsShowArgs) -> Result<()> {
	println!("Recent logs (last {} lines)", args.lines);

	let Some(lines) = read_recent_logs(&ctx.data_dir, args.lines)? else {
		println!(
			"No log file found in {}",
			ctx.data_dir.join("logs").display()
		);
		println!("Start the daemon to begin logging");
		return Ok(());
	};

	for line in lines {
		if let Some(formatted) = format_log_line(&line, &args) {
			println!("{}", formatted);
		}
	}

	Ok(())
}

/// Follow logs in real-time
async fn run_logs_follow(ctx: &Context, args: LogsFollowArgs) -> Result<()> {
	println!("Following logs in real-time - Press Ctrl+C to exit");
	if let Some(ref level) = args.level {
		println!("Filtering by level: {}", level);
	}
	if let Some(ref component) = args.component {
		println!("Filtering by component: {}", component);
	}
	if let Some(ref job_id) = args.job_id {
		println!("Filtering by job: {}", job_id);
	}
	println!("═══════════════════════════════════════════════════════");

	// First, show recent historical logs
	show_recent_historical_logs(ctx, &args).await?;

	// Subscribe to log messages via the dedicated LogBus
	match ctx
		.core
		.subscribe_logs(
			args.job_id.clone(),
			args.level.clone(),
			args.component.clone(),
		)
		.await
	{
		Ok(mut log_stream) => {
			println!("Connected to real-time log stream");

			// Listen for log messages
			while let Some(log_msg) = log_stream.recv().await {
				// Apply client-side filters (server-side filtering already applied)

				// Format and display the log message
				let formatted_time = format_timestamp(log_msg.timestamp, args.timestamps);
				let level_colored = colorize_level(&log_msg.level);
				let target_formatted = if args.verbose {
					format!(" {}", log_msg.target)
				} else {
					String::new()
				};

				let job_info = if args.show_job_id {
					log_msg
						.job_id
						.as_ref()
						.map(|id| format!(" [job:{}]", &id[..8]))
						.unwrap_or_default()
				} else {
					String::new()
				};

				let library_info = if args.show_library_id {
					log_msg
						.library_id
						.as_ref()
						.map(|id| format!(" [lib:{}]", &id.to_string()[..8]))
						.unwrap_or_default()
				} else {
					String::new()
				};

				println!(
					"{}{}{}{}{} {}",
					formatted_time,
					level_colored,
					target_formatted,
					job_info,
					library_info,
					log_msg.message
				);
			}
		}

		Err(_) => {
			println!("Real-time log streaming not available");
			println!("Make sure the daemon is running with log streaming support");
		}
	}

	Ok(())
}

/// Check if a log level matches the filter
fn level_matches(log_level: &str, filter_level: &str) -> bool {
	let level_priority = |level: &str| match level.to_uppercase().as_str() {
		"ERROR" => 0,
		"WARN" => 1,
		"INFO" => 2,
		"DEBUG" => 3,
		"TRACE" => 4,
		_ => 5,
	};

	level_priority(log_level) <= level_priority(filter_level)
}

/// Format timestamp based on user preference
fn format_timestamp(timestamp: DateTime<Utc>, show_timestamps: bool) -> String {
	if show_timestamps {
		format!("[{}] ", timestamp.format("%H:%M:%S%.3f"))
	} else {
		String::new()
	}
}

/// Colorize log level for better readability
fn colorize_level(level: &str) -> String {
	match level.to_uppercase().as_str() {
		"ERROR" => format!("{:<5}", level),
		"WARN" => format!(" {:<5}", level),
		"INFO" => format!(" {:<5}", level),
		"DEBUG" => format!("{:<5}", level),
		"TRACE" => format!("{:<5}", level),
		_ => format!("   {:<5}", level),
	}
}

/// Reads the most recent lines across size rotations in the resolved data directory.
fn read_recent_logs(data_dir: &Path, limit: usize) -> Result<Option<Vec<String>>> {
	let paths = daemon_log_paths(&data_dir.join("logs"))?;
	let mut opened = false;
	let mut lines = Vec::new();
	for path in paths {
		let file = match File::open(path) {
			Ok(file) => file,
			// Rollover can prune a segment after discovery.
			Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
			Err(error) => return Err(error.into()),
		};
		opened = true;
		let remaining = limit - lines.len();
		if remaining == 0 {
			break;
		}
		let mut tail = VecDeque::new();
		for line in BufReader::new(file).lines() {
			let line = match line {
				Ok(line) => line,
				// A failed file write can leave a partial UTF-8 record.
				Err(error) if error.kind() == io::ErrorKind::InvalidData => continue,
				Err(error) => return Err(error.into()),
			};
			if tail.len() == remaining {
				tail.pop_front();
			}
			tail.push_back(line);
		}
		lines.extend(tail.into_iter().rev());
		if lines.len() == limit {
			break;
		}
	}
	lines.reverse();
	Ok(opened.then_some(lines))
}

/// Format a log line based on user preferences
fn format_log_line(line: &str, args: &LogsShowArgs) -> Option<String> {
	// Parse the log line format: timestamp LEVEL ThreadId(N) target: message
	// Example: 2025-09-19T02:25:54.897283Z DEBUG ThreadId(13) sd_core::infra::event: Event emitted to subscribers

	let parts: Vec<&str> = line.splitn(5, ' ').collect();
	if parts.len() < 5 {
		return Some(line.to_string()); // Return as-is if we can't parse
	}

	let timestamp = parts[0];
	let level = parts[1];
	let _thread_id = parts[2]; // ThreadId(N)
	let target = parts[3].trim_end_matches(':');
	let message = parts[4];

	// Apply filters
	if let Some(ref filter_level) = args.level {
		if !level_matches(level, filter_level) {
			return None;
		}
	}

	if let Some(ref filter_component) = args.component {
		if !target.contains(filter_component) {
			return None;
		}
	}

	// Format output
	let formatted_time = if args.timestamps {
		format!("[{}] ", timestamp)
	} else {
		String::new()
	};

	let level_colored = colorize_level(level);

	let target_formatted = if args.verbose {
		format!(" {}", target)
	} else {
		String::new()
	};

	Some(format!(
		"{}{}{} {}",
		formatted_time, level_colored, target_formatted, message
	))
}

/// Show recent historical logs before starting real-time streaming
async fn show_recent_historical_logs(ctx: &Context, args: &LogsFollowArgs) -> Result<()> {
	let Some(lines) = read_recent_logs(&ctx.data_dir, 20)? else {
		println!("No historical logs found");
		return Ok(());
	};

	println!("Recent logs:");
	println!("───────────────");

	for line in lines {
		// Convert LogsFollowArgs to LogsShowArgs for formatting
		let show_args = LogsShowArgs {
			lines: 20,
			level: args.level.clone(),
			component: args.component.clone(),
			job_id: args.job_id.clone(),
			timestamps: args.timestamps,
			verbose: args.verbose,
		};

		if let Some(formatted) = format_log_line(&line, &show_args) {
			println!("{}", formatted);
		}
	}

	println!("───────────────");
	println!("Now streaming live logs...");

	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reads_logs_from_the_data_directory() {
		let data_dir = tempfile::tempdir().unwrap();
		let logs_dir = data_dir.path().join("logs");
		std::fs::create_dir_all(&logs_dir).unwrap();
		let lines = || read_recent_logs(data_dir.path(), 20).unwrap();
		assert_eq!(lines(), None);
		std::fs::write(logs_dir.join("daemon.log.2020-01-01"), "previous\n").unwrap();
		assert_eq!(lines().unwrap(), ["previous"]);
		std::fs::write(logs_dir.join("daemon.log"), "undated\n").unwrap();
		assert_eq!(lines().unwrap(), ["undated"]);
		let today = Utc::now().date_naive();
		std::fs::write(logs_dir.join(format!("daemon.log.{today}")), "daily\n").unwrap();
		assert_eq!(lines().unwrap(), ["daily"]);
	}

	#[test]
	fn reads_across_rotated_segments_in_numeric_order() {
		let data_dir = tempfile::tempdir().unwrap();
		let logs_dir = data_dir.path().join("logs");
		std::fs::create_dir(&logs_dir).unwrap();
		std::fs::write(logs_dir.join("daemon.log"), "legacy\n").unwrap();
		std::fs::write(
			logs_dir.join("daemon.log.2020-01-01.part-9"),
			"eighth\nninth\n",
		)
		.unwrap();
		std::fs::write(
			logs_dir.join("daemon.log.2020-01-01.part-10"),
			b"tenth\n\xff",
		)
		.unwrap();
		std::fs::write(
			logs_dir.join("daemon.log.2020-01-01.part-100.bak"),
			"unrelated\n",
		)
		.unwrap();

		assert_eq!(
			read_recent_logs(data_dir.path(), 2).unwrap().unwrap(),
			["ninth", "tenth"]
		);
		assert_eq!(
			read_recent_logs(data_dir.path(), 20).unwrap().unwrap(),
			["eighth", "ninth", "tenth"]
		);
	}

	#[test]
	fn reads_the_older_daemons_log_after_a_rollback() {
		use std::io::Write;
		use std::time::{Duration, SystemTime};

		let data_dir = tempfile::tempdir().unwrap();
		let logs_dir = data_dir.path().join("logs");
		std::fs::create_dir(&logs_dir).unwrap();
		let day = Utc::now().date_naive();
		let written_first = SystemTime::UNIX_EPOCH + Duration::from_secs(60 * 60 * 24);
		let mut segment = File::create(logs_dir.join(format!("daemon.log.{day}.part-1"))).unwrap();
		writeln!(&mut segment, "new version").unwrap();
		segment.set_modified(written_first).unwrap();
		let mut legacy = File::create(logs_dir.join(format!("daemon.log.{day}"))).unwrap();
		writeln!(&mut legacy, "rollback").unwrap();
		legacy
			.set_modified(written_first + Duration::from_secs(60))
			.unwrap();

		assert_eq!(
			read_recent_logs(data_dir.path(), 20).unwrap().unwrap(),
			["rollback"]
		);
	}
}
