//! Checks a vector directory through the format API and exits non-zero on
//! any failure.
//!
//! `cargo run -p sd-backup-format --bin conformance [dir]` reads `dir`, or
//! this crate's `vectors/` directory when no argument is given.

use std::{path::PathBuf, process::ExitCode};

use tracing::{error, info};

fn main() -> ExitCode {
	tracing_subscriber::fmt().with_target(false).init();
	let dir = std::env::args_os()
		.nth(1)
		.map(PathBuf::from)
		.unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vectors"));
	let files = match sd_backup_format::vectors::read(&dir) {
		Ok(files) => files,
		Err(e) => {
			error!(dir = %dir.display(), "cannot read vectors: {e}");
			return ExitCode::FAILURE;
		}
	};
	let failures = sd_backup_format::vectors::verify(&files);
	for failure in &failures {
		error!("{failure}");
	}
	if failures.is_empty() {
		info!("{} vector files conform", files.len());
		ExitCode::SUCCESS
	} else {
		ExitCode::FAILURE
	}
}
