# Spacedrive development commands

# Generate the cargo config
setup:
    cargo xtask setup

# Same, plus the prebuilt codec bundle (FFmpeg, libheif, Pdfium)
setup-native-deps:
    cargo xtask setup --native-deps

# Run the daemon (default dev workflow: just dev-daemon + just dev-native)
dev-daemon *ARGS:
	cargo run --bin sd-daemon {{ARGS}}

# Run the native app
dev-native:
    cargo run --release -p sd-native

# Run the docs site in dev mode (Fumadocs, standalone install in docs/)
dev-docs:
    cd docs && bun install && bun run dev

# Build the docs site
build-docs:
    cd docs && bun install && bun run build

# Run the headless server. Its web UI is embedded from apps/server/web-dist;
# run scripts/fetch-web-ui.sh first to build it.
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

# Run the CLI
cli *ARGS:
    cargo run --bin sd-cli -- {{ARGS}}
