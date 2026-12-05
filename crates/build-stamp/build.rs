use vergen::EmitBuilder;

fn main() -> Result<(), Box<dyn std::error::Error>> {
	// vergen watches the git refs, so the stamp is redone on every new commit.
	EmitBuilder::builder().git_sha(true).emit()?;
	println!(
		"cargo:rustc-env=BUILD_TIMESTAMP={}",
		chrono::Utc::now().to_rfc3339()
	);
	Ok(())
}
