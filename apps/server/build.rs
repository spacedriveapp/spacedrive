use std::env;
use std::path::PathBuf;

/// RustEmbed needs `web-dist/` to exist even for a check or clippy run, so a
/// debug build without it gets an empty one and serves a "not bundled" page.
/// A release build refuses to ship a server without a UI.
fn main() {
	let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
	let dist = manifest_dir.join("web-dist");
	println!("cargo:rerun-if-changed={}", dist.display());

	if dist.join("index.html").exists() {
		return;
	}
	if env::var("PROFILE").as_deref() == Ok("release") {
		panic!(
			"{} has no index.html; run scripts/fetch-web-ui.sh before a release build of sd-server",
			dist.display()
		);
	}
	std::fs::create_dir_all(&dist).expect("create an empty apps/server/web-dist");
	println!(
		"cargo:warning=apps/server/web-dist not found; built without the web UI. Run scripts/fetch-web-ui.sh to embed it."
	);
}
