//! Build automation tasks for Spacedrive
//!
//! This crate provides build tasks using the xtask pattern - a Rust-native
//! approach to build automation. No bash scripts, no JavaScript, no external tools.
//!
//! ## Usage
//!
//! ```bash
//! cargo xtask setup        # Setup dev environment (replaces pnpm prep)
//! cargo xtask build-ios    # Build iOS XCFramework
//! cargo ios                # Convenient alias for build-ios
//! ```
//!
//! ## About xtask
//!
//! The xtask pattern is the idiomatic Rust way to handle build automation.
//! It's just a regular Rust binary in your workspace that you invoke via
//! `cargo xtask <command>`. This approach is used by major projects like
//! rust-analyzer, tokio, and many others.
//!
//! Benefits:
//! - Pure Rust - no shell scripts or JavaScript to maintain
//! - Type-safe and easy to debug
//! - Cross-platform by default
//! - No external tools required (except cargo/rustup)

mod bump;
mod config;
mod contributors;
mod native_deps;
mod system;
mod test_core;

use anyhow::{Context, Result};
use std::fs;
use std::process::Command;

/// Find the workspace root by walking up the directory tree
fn find_workspace_root() -> Result<std::path::PathBuf> {
	let mut current = std::env::current_dir()?;

	loop {
		let cargo_toml = current.join("Cargo.toml");
		if cargo_toml.exists() {
			let contents = std::fs::read_to_string(&cargo_toml)?;
			if contents.contains("[workspace]") {
				return Ok(current);
			}
		}

		if !current.pop() {
			anyhow::bail!(
				"Could not find workspace root. Please run from within the Spacedrive workspace."
			);
		}
	}
}

fn main() -> Result<()> {
	let args: Vec<String> = std::env::args().collect();

	if args.len() < 2 {
		eprintln!("Usage: cargo xtask <command>");
		eprintln!();
		eprintln!("Commands:");
		eprintln!("  setup        Setup development environment (generates cargo config)");
		eprintln!(
			"               --native-deps  also download FFmpeg, libheif and Pdfium, and build"
		);
		eprintln!("                              the daemon with the ffmpeg and heif features");
		eprintln!("  build-ios    Build sd-ios-core XCFramework for iOS devices and simulator");
		eprintln!("  build-mobile Build sd-mobile-core for React Native iOS/Android");
		eprintln!("  test-core    Run all core tests with progress tracking (--unit, --integration, --acceptance or --hosted to pick a group; --acceptance takes --default-features or --feature-builds for one half)");
		eprintln!("  bump <ver>   Bump version across all packages (e.g. bump 2.0.0-alpha.2)");
		eprintln!(
			"  update-contributors  Fetch contributors from GitHub and update contributors.json"
		);
		eprintln!();
		eprintln!("Examples:");
		eprintln!("  cargo xtask setup          # First time setup");
		eprintln!("  cargo xtask setup --native-deps  # ...with the bundled codecs");
		eprintln!("  cargo xtask build-ios      # Build iOS framework");
		eprintln!("  cargo xtask build-mobile   # Build mobile core for React Native");
		eprintln!("  cargo xtask test-core      # Run all core tests");
		eprintln!("  cargo ios                  # Convenient alias for build-ios");
		std::process::exit(1);
	}

	match args[1].as_str() {
		"setup" => setup(args.iter().any(|arg| arg == "--native-deps"))?,
		"build-ios" => build_ios()?,
		"build-mobile" => build_mobile()?,
		"test-core" => {
			let flags = &args[2..];
			let verbose = flags.iter().any(|s| s == "--verbose" || s == "-v");
			let selection = if flags.iter().any(|s| s == "--unit") {
				test_core::Selection::Group(test_core::Group::Unit)
			} else if flags.iter().any(|s| s == "--integration") {
				test_core::Selection::Group(test_core::Group::Integration)
			} else if flags.iter().any(|s| s == "--acceptance") {
				let default_features = flags.iter().any(|s| s == "--default-features");
				let feature_builds = flags.iter().any(|s| s == "--feature-builds");
				if default_features && feature_builds {
					anyhow::bail!(
						"--default-features and --feature-builds each pick one half of the acceptance suites; pass one, or neither to run both halves"
					);
				} else if default_features {
					test_core::Selection::Acceptance {
						feature_builds: false,
					}
				} else if feature_builds {
					test_core::Selection::Acceptance {
						feature_builds: true,
					}
				} else {
					test_core::Selection::Group(test_core::Group::Acceptance)
				}
			} else if flags.iter().any(|s| s == "--hosted") {
				test_core::Selection::Group(test_core::Group::Hosted)
			} else {
				test_core::Selection::All
			};
			test_core_command(verbose, selection)?;
		}
		"bump" => {
			let version = args.get(2).cloned().unwrap_or_else(|| {
				eprintln!("Usage: cargo xtask bump <version>");
				eprintln!("Example: cargo xtask bump 2.0.0-alpha.2");
				std::process::exit(1);
			});
			let root = find_workspace_root()?;
			bump::bump(&root, &version)?;
		}
		"update-contributors" => {
			let project_root = find_workspace_root()?;
			contributors::update(&project_root)?;
		}
		_ => {
			eprintln!("Unknown command: {}", args[1]);
			eprintln!("Run 'cargo xtask' for usage information.");
			std::process::exit(1);
		}
	}

	Ok(())
}

/// Setup development environment
///
/// This replaces the old `pnpm prep` workflow with a pure Rust implementation.
/// It generates the cargo config and, with `--native-deps`, downloads the
/// prebuilt codec bundle.
fn setup(with_native_deps: bool) -> Result<()> {
	println!("Setting up Spacedrive development environment...");
	println!();

	let project_root = find_workspace_root()?;

	// Detect system - use TARGET_TRIPLE env var if set for cross-compilation
	let system = match std::env::var("TARGET_TRIPLE") {
		Ok(target_triple) if !target_triple.is_empty() => {
			println!("Using TARGET_TRIPLE from environment: {}", target_triple);
			system::SystemInfo::from_target_triple(&target_triple)?
		}
		_ => system::SystemInfo::detect()?,
	};
	println!("Detected platform: {:?} {:?}", system.os, system.arch);

	// Check for required tools
	println!("Checking for required tools...");
	if !system::has_linker("cargo") {
		anyhow::bail!("cargo not found. Please install Rust from https://rustup.rs");
	}
	if !system::has_linker("rustc") {
		anyhow::bail!("rustc not found. Please install Rust from https://rustup.rs");
	}
	println!("   ✓ Rust toolchain found");

	// crates/ffmpeg is a default workspace member that links the system libav
	// libraries, so a missing libavutil fails the first `cargo build` twelve
	// minutes in. Warn up front and point at the script that installs it.
	let has_libav = Command::new("pkg-config")
		.args([
			"--exists",
			"libavutil",
			"libavformat",
			"libavcodec",
			"libavfilter",
		])
		.status()
		.map(|status| status.success())
		.unwrap_or(false);
	if has_libav {
		println!("   ✓ FFmpeg development libraries found");
	} else {
		println!("   ! FFmpeg development libraries (libavutil, libavformat, libavcodec, libavfilter) not found via pkg-config");
		println!("     Run ./scripts/setup.sh to install them, or set PKG_CONFIG_PATH if FFmpeg lives in a custom prefix");
	}

	// The bundle carries FFmpeg, libheif and Pdfium, which only the `ffmpeg` and
	// `heif` features link against. Neither is on by default, and macOS reaches
	// the same formats through ImageIO and QuickLook, so the download is opt-in.
	// An existing bundle is kept and used, so a rerun does not undo `--native-deps`.
	let native_deps_dir = project_root.join("apps").join(".deps");
	println!();

	if with_native_deps {
		println!("Setting up native dependencies...");

		if native_deps_dir.exists() {
			fs::remove_dir_all(&native_deps_dir)
				.context("Failed to clean native deps directory")?;
		}
		fs::create_dir_all(&native_deps_dir).context("Failed to create native deps directory")?;

		let filename = system.native_deps_filename();
		native_deps::download_native_deps(&filename, &native_deps_dir)?;
	} else if native_deps_dir.exists() {
		println!("Using the native dependencies already in apps/.deps");
	} else {
		println!("Skipping native dependencies.");
		println!("   Video, HEIC and PDF thumbnails come from the system codecs on macOS.");
		println!("   Run with --native-deps for FFmpeg, libheif and Pdfium.");
	}

	let has_native_deps = native_deps_dir.exists();

	if has_native_deps {
		#[cfg(target_os = "macos")]
		{
			println!();
			println!("Creating symlinks for shared libraries...");
			native_deps::symlink_libs_macos(&project_root, &native_deps_dir)?;
		}

		#[cfg(target_os = "linux")]
		{
			println!();
			println!("Creating symlinks for shared libraries...");
			native_deps::symlink_libs_linux(&project_root, &native_deps_dir)?;
			println!("   ✓ Symlinks created");
		}
	}

	// Download iOS dependencies if on macOS and iOS targets are installed
	#[cfg(target_os = "macos")]
	{
		let rust_targets = system::get_rust_targets().unwrap_or_default();
		let ios_targets = [
			"aarch64-apple-ios",
			"aarch64-apple-ios-sim",
			"x86_64-apple-ios",
		];

		let has_ios_targets: Vec<_> = ios_targets
			.iter()
			.filter(|t| rust_targets.contains(&t.to_string()))
			.collect();

		if !has_ios_targets.is_empty() {
			println!();
			println!("iOS targets detected, downloading iOS dependencies...");

			let mobile_deps_dir = project_root.join("apps").join("mobile").join(".deps");
			fs::create_dir_all(&mobile_deps_dir)?;

			for target in has_ios_targets {
				native_deps::download_ios_deps(target, &mobile_deps_dir)?;
			}
		} else {
			println!();
			println!("️  No iOS targets installed. Skipping iOS dependencies.");
			println!("   To add iOS support, run:");
			println!(
				"   rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios"
			);
		}
	}
	{
		let rust_targets = system::get_rust_targets().unwrap_or_default();
		let android_targets = ["aarch64-linux-android", "x86_64-linux-android"];

		let has_android_targets: Vec<_> = android_targets
			.iter()
			.filter(|t| rust_targets.contains(&t.to_string()))
			.collect();

		if !has_android_targets.is_empty() {
			println!();
			println!("Android targets detected, downloading Android dependencies...");

			let mobile_deps_dir = project_root.join("apps").join("mobile").join(".deps");
			fs::create_dir_all(&mobile_deps_dir)?;

			for target in has_android_targets {
				native_deps::download_android_deps(target, &mobile_deps_dir)?;
			}
		} else {
			println!();
			println!("️  No Android targets installed. Skipping Android dependencies.");
			println!("   To add Android support, run:");
			println!("   rustup target add aarch64-linux-android x86_64-linux-android");
		}
	}

	// Generate cargo config before building daemon so FFMPEG_DIR and other env vars are set
	println!();
	let mobile_deps_dir = project_root.join("apps").join("mobile").join(".deps");
	let mobile_deps = if mobile_deps_dir.exists() {
		Some(mobile_deps_dir.as_path())
	} else {
		None
	};

	config::generate_cargo_config(
		&project_root,
		has_native_deps.then_some(native_deps_dir.as_path()),
		mobile_deps,
	)?;

	// Build the release daemon and CLI for Tauri bundler validation
	// The Tauri config references both in externalBin, so we need to build them
	// once even for dev mode to satisfy Tauri's path validation
	println!();
	let target_triple = system.target_triple();
	let mut args = vec![
		"build",
		"--release",
		"--bin",
		"sd-daemon",
		"--bin",
		"sd-cli",
	];

	if has_native_deps {
		println!("Building release daemon and CLI for Tauri (with ffmpeg,heif features)...");
		args.extend_from_slice(&["--features", "sd-core/ffmpeg,sd-core/heif"]);
	} else {
		println!("Building release daemon and CLI for Tauri...");
	}

	args.extend_from_slice(&["--target", &target_triple]);

	let status = Command::new("cargo")
		.args(&args)
		.current_dir(&project_root)
		.status()
		.context("Failed to build release daemon and CLI")?;

	if !status.success() {
		anyhow::bail!("Failed to build release daemon and CLI");
	}
	println!("   ✓ Release daemon and CLI built");

	// Create target-suffixed sidecar binaries for Tauri bundler
	// Tauri's externalBin appends the target triple to binary names
	let exe_ext = if cfg!(windows) { ".exe" } else { "" };
	for name in ["sd-daemon", "sd-cli"] {
		let source = project_root.join(format!(
			"target/{}/release/{}{}",
			target_triple, name, exe_ext
		));
		let target = project_root.join(format!(
			"target/release/{}-{}{}",
			name, target_triple, exe_ext
		));

		if source.exists() {
			fs::copy(&source, &target)
				.with_context(|| format!("Failed to create target-suffixed {name} binary"))?;
			println!("   ✓ Created {}-{}{}", name, target_triple, exe_ext);
		}
	}

	// On Windows, copy DLLs to target directories so executables can find them at runtime
	#[cfg(windows)]
	{
		println!();
		println!("Copying DLLs to target directories...");
		let dll_source_dir = native_deps_dir.join("bin");
		if dll_source_dir.exists() {
			let mut target_dirs = vec![
				("debug".to_string(), project_root.join("target/debug")),
				("release".to_string(), project_root.join("target/release")),
			];

			// Also copy to target-triple directories used by CI cross-compilation
			for triple in ["x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc"] {
				for profile in ["debug", "release"] {
					let dir = project_root.join("target").join(triple).join(profile);
					target_dirs.push((format!("{}/{}", triple, profile), dir));
				}
			}

			for (label, target_dir) in &target_dirs {
				fs::create_dir_all(target_dir).ok();

				if let Ok(entries) = fs::read_dir(&dll_source_dir) {
					for entry in entries.flatten() {
						let path = entry.path();
						if path.extension().map_or(false, |ext| ext == "dll") {
							let dest = target_dir.join(path.file_name().unwrap());
							if let Err(e) = fs::copy(&path, &dest) {
								eprintln!(
									"   Warning: Failed to copy {}: {}",
									path.file_name().unwrap().to_string_lossy(),
									e
								);
							}
						}
					}
				}
				println!("   ✓ DLLs copied to target/{}/", label);
			}
		}
	}

	println!();
	println!("Setup complete!");
	println!();
	println!("Next steps:");
	println!("   • cargo build              			- Build the CLI with daemon");
	println!("   • cargo xtask build-mobile 			- Build mobile framework for React Native");
	println!();
	println!("Then launch an app:");
	println!("   • cd apps/tauri && bun run tauri:dev   - Launch the Tauri app");
	println!("   • cd apps/mobile && bun run ios 		- Launch the React Native ios app");
	println!("   • cd apps/mobile && bun run android 	- Launch the React Native android app");
	println!();

	Ok(())
}

/// Build sd-ios-core for iOS devices and simulator, creating an XCFramework
///
/// This task:
/// 1. Builds for aarch64-apple-ios (physical devices)
/// 2. Builds for aarch64-apple-ios-sim (M1/M2 simulator)
/// 3. Builds for x86_64-apple-ios (Intel simulator)
/// 4. Creates the XCFramework directory structure
/// 5. Copies the static libraries to the correct locations
/// 6. Generates all required Info.plist files
///
/// The resulting XCFramework is placed in `apps/ios/sd-ios-core/` where
/// Xcode can automatically use it.
fn build_ios() -> Result<()> {
	println!("Building Spacedrive v2 Core XCFramework for iOS...");
	println!();

	let project_root = find_workspace_root()?;
	let ios_core_dir = project_root.join("apps/ios/sd-ios-core");
	let framework_name = "sd_ios_core";

	// Target triple and corresponding XCFramework architecture directory
	let targets = [
		("aarch64-apple-ios", "ios-arm64", false),
		("aarch64-apple-ios-sim", "ios-arm64-simulator", true),
		("x86_64-apple-ios", "ios-x86_64-simulator", true),
	];

	// Build for each target
	for (target, arch, is_sim) in &targets {
		let platform = if *is_sim { "Simulator" } else { "Device" };
		println!("Building for iOS {} ({})...", platform, arch);

		let status = Command::new("cargo")
			.args(["build", "--release", "--target", target])
			.current_dir(&ios_core_dir)
			.env("IPHONEOS_DEPLOYMENT_TARGET", "13.0")
			.status()
			.context(format!("Failed to build for {}", target))?;

		if !status.success() {
			anyhow::bail!("Build failed for target: {}", target);
		}
		println!("{} build complete", platform);
	}

	println!();
	println!("Creating XCFramework...");

	let build_dir = ios_core_dir.join("build");
	std::fs::create_dir_all(&build_dir).context("Failed to create build directory")?;

	// Create framework structure for device (ARM64)
	let device_framework_dir = build_dir.join(format!("{}-device.framework", framework_name));
	std::fs::create_dir_all(&device_framework_dir)
		.context("Failed to create device framework directory")?;

	std::fs::copy(
		ios_core_dir.join(format!(
			"target/aarch64-apple-ios/release/lib{}.a",
			framework_name
		)),
		device_framework_dir.join(framework_name),
	)
	.context("Failed to copy device library")?;

	// Create Info.plist for device framework
	let device_plist = create_framework_info_plist(framework_name, "iPhoneOS");
	std::fs::write(device_framework_dir.join("Info.plist"), device_plist)
		.context("Failed to write device Info.plist")?;

	// Create framework structure for simulator (universal - ARM64 + x86_64)
	let sim_framework_dir = build_dir.join(format!("{}-simulator.framework", framework_name));
	std::fs::create_dir_all(&sim_framework_dir)
		.context("Failed to create simulator framework directory")?;

	// Create universal simulator library using lipo
	println!("Creating universal simulator library...");
	let status = Command::new("lipo")
		.args([
			"-create",
			ios_core_dir
				.join(format!(
					"target/aarch64-apple-ios-sim/release/lib{}.a",
					framework_name
				))
				.to_str()
				.unwrap(),
			ios_core_dir
				.join(format!(
					"target/x86_64-apple-ios/release/lib{}.a",
					framework_name
				))
				.to_str()
				.unwrap(),
			"-output",
			sim_framework_dir.join(framework_name).to_str().unwrap(),
		])
		.status()
		.context("Failed to create universal simulator library")?;

	if !status.success() {
		anyhow::bail!("lipo failed to create universal simulator library");
	}

	// Create Info.plist for simulator framework
	let sim_plist = create_framework_info_plist(framework_name, "iPhoneSimulator");
	std::fs::write(sim_framework_dir.join("Info.plist"), sim_plist)
		.context("Failed to write simulator Info.plist")?;

	// Create or update XCFramework
	let xcframework_path = ios_core_dir.join(format!("{}.xcframework", framework_name));

	if xcframework_path.exists() {
		println!(
			"Updating existing XCFramework at: {}",
			xcframework_path.display()
		);
	} else {
		println!("Creating XCFramework at: {}", xcframework_path.display());
		std::fs::create_dir_all(&xcframework_path)
			.context("Failed to create XCFramework directory")?;

		// Create Info.plist for XCFramework
		let xcframework_plist = create_xcframework_info_plist(framework_name);
		std::fs::write(xcframework_path.join("Info.plist"), xcframework_plist)
			.context("Failed to write XCFramework Info.plist")?;
	}

	// Create/update device framework directory
	let device_target = xcframework_path.join("ios-arm64");
	std::fs::create_dir_all(&device_target).context("Failed to create device target directory")?;
	std::fs::copy(
		device_framework_dir.join(framework_name),
		device_target.join(format!("lib{}.a", framework_name)),
	)
	.context("Failed to copy device library to XCFramework")?;

	// Create/update simulator framework directory
	let sim_target = xcframework_path.join("ios-arm64-simulator");
	std::fs::create_dir_all(&sim_target).context("Failed to create simulator target directory")?;
	std::fs::copy(
		sim_framework_dir.join(framework_name),
		sim_target.join(format!("lib{}.a", framework_name)),
	)
	.context("Failed to copy simulator library to XCFramework")?;

	// Clean up build directory
	std::fs::remove_dir_all(&build_dir).context("Failed to clean up build directory")?;

	println!();
	println!("XCFramework updated successfully!");
	println!("XCFramework location: {}", xcframework_path.display());
	println!("Xcode will automatically use the updated framework");
	println!();
	println!("iOS Core build complete! Ready to test.");

	Ok(())
}

/// Build sd-mobile-core for React Native (iOS and Android)
///
/// This task builds the mobile core for use with Expo/React Native.
/// For iOS: Builds static libraries for device and simulator targets
/// For Android: Builds shared libraries for arm64-v8a (and optionally x86_64)
fn build_mobile() -> Result<()> {
	println!("Building Spacedrive Mobile Core for React Native...");
	println!();

	let project_root = find_workspace_root()?;

	// Check which iOS targets are installed (macOS only)
	#[cfg(target_os = "macos")]
	{
		let rust_targets = system::get_rust_targets().unwrap_or_default();
		let ios_targets = [
			("aarch64-apple-ios", "Device", false),
			("aarch64-apple-ios-sim", "Simulator (arm64)", true),
		];

		let available_ios_targets: Vec<_> = ios_targets
			.iter()
			.filter(|(target, _, _)| rust_targets.contains(&target.to_string()))
			.collect();

		if !available_ios_targets.is_empty() {
			println!("Building for iOS targets...");
			for (target, name, _is_sim) in available_ios_targets {
				println!("  Building for iOS {} ({})...", name, target);

				let status = Command::new("cargo")
					.args([
						"build",
						"--release",
						"-p",
						"sd-mobile-core",
						"--target",
						target,
					])
					.current_dir(&project_root)
					.env("IPHONEOS_DEPLOYMENT_TARGET", "18.0")
					.status()
					.context(format!("Failed to build for {}", target))?;

				if !status.success() {
					anyhow::bail!("Build failed for target: {}", target);
				}

				println!("  ✓ {} build complete", name);
			}
		} else {
			println!("No iOS targets installed. Skipping iOS builds.");
			println!("  To add iOS support, run:");
			println!("  rustup target add aarch64-apple-ios aarch64-apple-ios-sim");
		}
	}

	// Check which Android targets are installed
	let rust_targets = system::get_rust_targets().unwrap_or_default();
	let android_targets = [
		("aarch64-linux-android", "Device", false),
		("x86_64-linux-android", "Android Emulator", true),
	];

	let available_android_targets: Vec<_> = android_targets
		.iter()
		.filter(|(target, _, _)| rust_targets.contains(&target.to_string()))
		.collect();

	if !available_android_targets.is_empty() {
		println!("Building for Android targets...");
		for (target, name, _is_emulator) in available_android_targets {
			println!("  Building for Android {} ({})...", name, target);

			let status = Command::new("cargo")
				.args([
					"build",
					"--release",
					"-p",
					"sd-mobile-core",
					"--target",
					target,
				])
				.current_dir(&project_root)
				.status()
				.context(format!("Failed to build for {}", target))?;

			if !status.success() {
				anyhow::bail!("Build failed for target: {}", target);
			}

			println!("  ✓ {} build complete", name);
		}
	} else {
		println!("No Android targets installed. Skipping Android builds.");
		println!("  To add Android support, run:");
		println!("  rustup target add aarch64-linux-android x86_64-linux-android");
	}

	// Copy built libraries to the iOS module directory
	let ios_module_dir = project_root.join("apps/mobile/modules/sd-mobile-core/ios");
	let target_dir = project_root.join("target");

	// Create libs directory structure
	let libs_dir = ios_module_dir.join("libs");
	fs::create_dir_all(libs_dir.join("device"))?;
	fs::create_dir_all(libs_dir.join("simulator"))?;

	// Copy device library
	let device_lib = target_dir.join("aarch64-apple-ios/release/libsd_mobile_core.a");
	if device_lib.exists() {
		fs::copy(&device_lib, libs_dir.join("device/libsd_mobile_core.a"))?;
		println!("  ✓ Copied device library");
	}

	// Copy simulator library
	let sim_lib = target_dir.join("aarch64-apple-ios-sim/release/libsd_mobile_core.a");
	if sim_lib.exists() {
		fs::copy(&sim_lib, libs_dir.join("simulator/libsd_mobile_core.a"))?;
		println!("  ✓ Copied simulator library");
	}

	println!();
	println!("Mobile core build complete!");
	println!();
	println!("Libraries are in: {}", libs_dir.display());
	println!();
	println!("Next steps:");
	println!("  cd apps/mobile && bun run prebuild:clean");
	println!();

	Ok(())
}

/// Generate an Info.plist file for a framework
///
/// Creates the metadata file that describes the framework, including
/// bundle identifier, version, and supported platform.
fn create_framework_info_plist(framework_name: &str, platform: &str) -> String {
	format!(
		r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>{}</string>
    <key>CFBundleIdentifier</key>
    <string>com.spacedrive.core</string>
    <key>CFBundleName</key>
    <string>{}</string>
    <key>CFBundlePackageType</key>
    <string>FMWK</string>
    <key>CFBundleShortVersionString</key>
    <string>1.0</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>CFBundleSupportedPlatforms</key>
    <array>
        <string>{}</string>
    </array>
    <key>MinimumOSVersion</key>
    <string>12.0</string>
</dict>
</plist>
"#,
		framework_name, framework_name, platform
	)
}

/// Generate an Info.plist file for an XCFramework
///
/// Creates the top-level metadata for the XCFramework bundle
fn create_xcframework_info_plist(framework_name: &str) -> String {
	format!(
		r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>AvailableLibraries</key>
    <array>
        <dict>
            <key>LibraryIdentifier</key>
            <string>ios-arm64</string>
            <key>LibraryPath</key>
            <string>lib{}.a</string>
            <key>SupportedArchitectures</key>
            <array>
                <string>arm64</string>
            </array>
            <key>SupportedPlatform</key>
            <string>ios</string>
        </dict>
        <dict>
            <key>LibraryIdentifier</key>
            <string>ios-arm64-simulator</string>
            <key>LibraryPath</key>
            <string>lib{}.a</string>
            <key>SupportedArchitectures</key>
            <array>
                <string>arm64</string>
            </array>
            <key>SupportedPlatform</key>
            <string>ios</string>
            <key>SupportedPlatformVariant</key>
            <string>simulator</string>
        </dict>
    </array>
    <key>CFBundlePackageType</key>
    <string>XFWK</string>
    <key>XCFrameworkFormatVersion</key>
    <string>1.0</string>
</dict>
</plist>
"#,
		framework_name, framework_name
	)
}

/// Run all core integration tests with progress tracking
///
/// This command runs all sd-core integration tests defined in test_core.rs.
/// Tests are run sequentially with --test-threads=1 to avoid conflicts.
/// Use --verbose to see full test output.
fn test_core_command(verbose: bool, selection: test_core::Selection) -> Result<()> {
	let results = test_core::run_tests(verbose, selection)?;

	let failed_count = results.iter().filter(|r| !r.passed).count();

	if failed_count > 0 {
		std::process::exit(1);
	} else {
		if verbose {
			println!("All tests passed!");
		}
	}

	Ok(())
}
