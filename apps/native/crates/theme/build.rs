//! Writes the embedded asset table: every SVG and WebP under `assets/icons`,
//! sorted by path, so adding an icon file needs no hand-kept list.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
	let root =
		PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("set by cargo")).join("assets");
	println!("cargo:rerun-if-changed={}", root.display());

	let mut files = Vec::new();
	collect(&root.join("icons"), &mut files);
	files.sort();

	let mut table = String::from("static FILES: &[(&str, &[u8])] = &[\n");
	for path in &files {
		let relative = path.strip_prefix(&root).expect("under assets");
		let name = relative
			.components()
			.map(|part| part.as_os_str().to_string_lossy().into_owned())
			.collect::<Vec<_>>()
			.join("/");
		writeln!(
			table,
			"\t({name:?}, include_bytes!({:?})),",
			path.display().to_string()
		)
		.expect("write to a string");
	}
	table.push_str("];\n");

	let out = PathBuf::from(std::env::var("OUT_DIR").expect("set by cargo")).join("assets.rs");
	std::fs::write(out, table).expect("write the asset table");
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
	let entries =
		std::fs::read_dir(dir).unwrap_or_else(|error| panic!("read {}: {error}", dir.display()));
	for entry in entries {
		let path = entry.expect("a directory entry").path();
		if path.is_dir() {
			collect(&path, files);
		} else if matches!(
			path.extension().and_then(|ext| ext.to_str()),
			Some("svg" | "webp")
		) {
			files.push(path);
		}
	}
}
