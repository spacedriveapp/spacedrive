use vergen::EmitBuilder;

fn main() -> Result<(), Box<dyn std::error::Error>> {
	// Emit the instructions
	EmitBuilder::builder()
		.git_sha(true)
		.git_commit_timestamp()
		.git_branch()
		.cargo_opt_level()
		.cargo_target_triple()
		.emit()?;

	// Emit build timestamp manually
	println!(
		"cargo:rustc-env=BUILD_TIMESTAMP={}",
		chrono::Utc::now().to_rfc3339()
	);

	// ONNX Runtime's prebuilt macOS archive guards newer APIs with `@available`,
	// which calls a clang runtime helper that rustc's -nodefaultlibs link drops.
	if std::env::var_os("CARGO_FEATURE_AI_LOCAL").is_some()
		&& std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
	{
		println!("cargo:rustc-link-arg=-fapple-link-rtlib");
	}

	// Watch for changes in ops and event modules to trigger client regeneration
	println!("cargo:rerun-if-changed=src/ops");
	println!("cargo:rerun-if-changed=src/infra/event");
	println!("cargo:rerun-if-changed=src/domain");

	Ok(())
}
