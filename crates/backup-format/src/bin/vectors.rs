//! Regenerates the vector files.
//!
//! `cargo run -p sd-backup-format --bin vectors [dir]` writes into `dir`, or
//! into this crate's `vectors/` directory when no argument is given.

use std::path::PathBuf;

fn main() -> std::io::Result<()> {
	let dir = std::env::args_os()
		.nth(1)
		.map(PathBuf::from)
		.unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vectors"));
	sd_backup_format::vectors::write(&dir)
}
