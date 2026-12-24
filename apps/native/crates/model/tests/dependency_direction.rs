//! Feature crates never depend on each other: each may reach only the shared
//! crates (model, ui, theme, services), so wave-1 cards build side by side.
//! The model depends on no feature crate either. Reads every Cargo.toml under
//! `apps/native/crates`, in every dependency table.

use std::fs;
use std::path::Path;

const SHARED: [&str; 4] = [
	"sd-native-model",
	"sd-native-ui",
	"sd-native-theme",
	"sd-native-services",
];
const FEATURES: [&str; 6] = [
	"explorer",
	"sidebar",
	"topbar",
	"inspector",
	"quickpreview",
	"thumbs",
];

/// Every `sd-native-*` crate a manifest names in a dependency table.
fn native_dependencies(manifest: &str) -> Vec<String> {
	let mut in_dependencies = false;
	let mut found = Vec::new();
	for line in manifest.lines().map(str::trim) {
		if line.starts_with('[') {
			in_dependencies = line
				.trim_matches(|c| c == '[' || c == ']')
				.ends_with("dependencies");
			continue;
		}
		if !in_dependencies {
			continue;
		}
		let Some((key, value)) = line.split_once('=') else {
			continue;
		};
		let key = key.trim();
		if key.starts_with("sd-native-") {
			found.push(key.to_owned());
		}
		// A renamed dependency: `alias = { package = "sd-native-x", ... }`.
		if let Some(rest) = value.split("package").nth(1) {
			if let Some(name) = rest.split('"').nth(1) {
				if name.starts_with("sd-native-") {
					found.push(name.to_owned());
				}
			}
		}
	}
	found
}

fn manifest(crate_dir: &str) -> String {
	let path = Path::new(env!("CARGO_MANIFEST_DIR"))
		.join("..")
		.join(crate_dir)
		.join("Cargo.toml");
	fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn feature_crates_depend_only_on_shared_crates() {
	for feature in FEATURES {
		for dependency in native_dependencies(&manifest(feature)) {
			assert!(
                SHARED.contains(&dependency.as_str()),
                "sd-native-{feature} depends on {dependency}; a feature crate may depend only on {SHARED:?}"
            );
		}
	}
}

#[test]
fn the_model_depends_on_no_feature_crate() {
	for dependency in native_dependencies(&manifest("model")) {
		let feature = FEATURES
			.iter()
			.any(|feature| dependency == format!("sd-native-{feature}"));
		assert!(
			!feature,
			"sd-native-model depends on the feature crate {dependency}"
		);
	}
}

#[test]
fn the_parser_sees_renamed_and_dev_dependencies() {
	let manifest = r#"
[dependencies]
gpui = { workspace = true }
sd-native-ui = { path = "../ui" }

[dev-dependencies]
grid = { package = "sd-native-explorer", path = "../explorer" }
"#;
	assert_eq!(
		native_dependencies(manifest),
		vec!["sd-native-ui".to_owned(), "sd-native-explorer".to_owned()]
	);
}
