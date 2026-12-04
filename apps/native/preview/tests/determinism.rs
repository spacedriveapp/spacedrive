//! Renders the same scene twice, each time in a fresh process with its own
//! daemon, and checks the pixels match. Fresh processes matter: gpui sets up
//! its platform once per process, on the main thread.
//!
//! It needs a library snapshot and a daemon, named by `SD_PREVIEW_LIBRARY` and
//! `SD_PREVIEW_DAEMON` (CI sets both), and on Linux an X server. Without them
//! it says so and passes, since `cargo test` runs it everywhere.

use std::path::Path;
use std::process::Command;

#[test]
fn same_scene_renders_the_same_pixels() {
	let (Some(library), Some(daemon)) = (
		std::env::var_os("SD_PREVIEW_LIBRARY"),
		std::env::var_os("SD_PREVIEW_DAEMON"),
	) else {
		eprintln!("skipped: set SD_PREVIEW_LIBRARY and SD_PREVIEW_DAEMON to run it");
		return;
	};
	if cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_none() {
		eprintln!("skipped: no DISPLAY; run under Xvfb");
		return;
	}

	let render = |out: &Path| {
		let output = Command::new(env!("CARGO_BIN_EXE_sd-native-preview"))
			.args(["render", "--scene", "shell-ready", "--theme", "dark"])
			.args(["--viewport", "narrow", "--library"])
			.arg(&library)
			.arg("--daemon")
			.arg(&daemon)
			.arg("--out")
			.arg(out)
			.output()
			.expect("run sd-native-preview");
		assert!(
			output.status.success(),
			"render failed: {}",
			String::from_utf8_lossy(&output.stderr)
		);
		let stdout = String::from_utf8(output.stdout).expect("paths are utf-8");
		let paths: Vec<&str> = stdout.lines().collect();
		assert_eq!(
			paths.len(),
			1,
			"stdout carries one path per PNG: {stdout:?}"
		);
		image::open(paths[0]).expect("decode the PNG").to_rgba8()
	};

	let first = tempfile::tempdir().unwrap();
	let second = tempfile::tempdir().unwrap();
	let a = render(first.path());
	let b = render(second.path());
	// narrow is 420x800 logical at 2x.
	assert_eq!(a.dimensions(), (840, 1600));
	assert_eq!(a.dimensions(), b.dimensions());
	let differing = a.pixels().zip(b.pixels()).filter(|(a, b)| a != b).count();
	assert_eq!(
		differing, 0,
		"{differing} pixels differ between two renders"
	);
}
