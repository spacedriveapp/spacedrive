fn main() -> Result<(), Box<dyn std::error::Error>> {
	// For the sd-daemon binary only; the library reads the stamp at runtime.
	// The time is taken here so any rerun of this script refreshes it, as when a
	// watched core module changes without a new commit.
	println!(
		"cargo:rustc-env=BUILD_TIMESTAMP={}",
		chrono::Utc::now().to_rfc3339()
	);
	println!("cargo:rustc-env=VERGEN_GIT_SHA={}", sd_build_stamp::GIT_SHA);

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
