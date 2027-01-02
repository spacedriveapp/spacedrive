# Spacedrive development commands

# Install JS dependencies and generate the cargo config
setup:
    bun install
    cargo run -p xtask -- setup

# Same, plus the prebuilt codec bundle (FFmpeg, libheif, Pdfium)
setup-native-deps:
    bun install
    cargo run -p xtask -- setup --native-deps

# Run the daemon (default dev workflow: just dev-daemon + just dev-desktop)
dev-daemon *ARGS:
	cargo run --bin sd-daemon {{ARGS}}

# Run the desktop app in dev mode
dev-desktop: build-apps
    cd apps/tauri && bun run tauri:dev:no-watch

# Run the desktop app in dev mode, rebuilding on Rust changes
dev-desktop-watch: build-apps
    cd apps/tauri && bun run tauri:dev

# Build the apps the desktop Apps menu launches, beside the desktop binary.
# apps/native is its own cargo workspace with its own target/, so the binary
# is built there and copied to the root target/debug, where the desktop app's
# bundled_binary (apps/tauri/src-tauri/src/apps.rs) looks for it. A failed
# build fails the recipe, and with it dev-desktop and dev-desktop-watch.
build-apps:
    #!/usr/bin/env bash
    set -euo pipefail
    command -v jq >/dev/null || { echo "error: build-apps needs jq (brew install jq / apt install jq)" >&2; exit 1; }
    root_target=$(cargo metadata --no-deps --format-version 1 | jq -r .target_directory)
    native_target=$(cd apps/native && cargo metadata --no-deps --format-version 1 | jq -r .target_directory)
    if ! (cd apps/native && cargo build --locked -p sd-native); then
        echo "error: sd-native did not build; fix it or run the desktop app with 'cd apps/tauri && bun run tauri:dev'" >&2
        exit 1
    fi
    if [ "$native_target" != "$root_target" ]; then
        mkdir -p "$root_target/debug"
        cp "$native_target/debug/spacedrive-native" "$root_target/debug/spacedrive-native"
    fi

# Run the docs site in dev mode (Fumadocs, standalone install in docs/)
dev-docs:
    cd docs && bun install && bun run dev

# Build the docs site
build-docs:
    cd docs && bun install && bun run build

# Run the mobile app in dev mode
dev-mobile:
	cd apps/mobile && bun run start

# Run the mobile app on iOS
dev-mobile-ios:
	cd apps/mobile && bun run ios

# Run the mobile app on Android
dev-mobile-android:
	cd apps/mobile && bun run android

# Build the native mobile core
build-mobile:
	cargo xtask build-mobile

# Run the headless server (web UI, no desktop app)
dev-server *ARGS:
    cargo run --bin sd-server {{ARGS}}

# Run all workspace tests
test:
    cargo test --workspace

# Build everything (default members)
build:
    cargo build

# Build in release mode
build-release:
    cargo build --release

# Format and lint
check:
    cargo fmt --check
    cargo clippy --workspace

# Format code
fmt:
    cargo fmt

# Link SpaceUI packages for local development.
spaceui-link:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ ! -d ../spaceui/packages ]; then
        echo "Error: ../spaceui not found. Clone it adjacent to this repo:"
        echo "  git clone https://github.com/spacedriveapp/spaceui ../spaceui"
        exit 1
    fi
    cd ../spaceui
    bun install && bun run build --filter='@spacedrive/primitives' --filter='@spacedrive/ai' --filter='@spacedrive/forms' --filter='@spacedrive/explorer' --filter='@spacedrive/tokens'
    for pkg in primitives ai forms explorer tokens; do
        cd packages/$pkg && bun link && cd ../..
    done
    cd "{{justfile_directory()}}"
    bun link @spacedrive/primitives @spacedrive/ai @spacedrive/forms @spacedrive/explorer @spacedrive/tokens
    echo "SpaceUI packages linked successfully."

# Unlink SpaceUI packages and restore npm versions.
spaceui-unlink:
    cd packages/interface && bun unlink @spacedrive/primitives @spacedrive/ai @spacedrive/forms @spacedrive/explorer @spacedrive/tokens && bun install

# Run the CLI
cli *ARGS:
    cargo run --bin sd-cli -- {{ARGS}}
