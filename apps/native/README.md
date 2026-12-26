# Spacedrive Native

The gpui client. The binary is `spacedrive-native`. Today it opens one window:
a title bar and an empty shell that shows whether the daemon is starting,
ready or failed, and names the library it is connected to. The Photos
prototype that came before it is in `archive/native-photos`, for reference.

## Install a test build

```sh
curl -fsSL https://raw.githubusercontent.com/spacedriveapp/spacedrive/main/scripts/sdn | sh
```

This installs the latest main build to `/Applications/Spacedrive Native.app`. To install a pull request's build, add `-s pr <number>` after `sh`. To open the installed build on a fresh copy of the demo library (test data, about 1.1 GB, cached in `~/Library/Caches/spacedrive-demo-library`; see `scripts/demo-corpus/README.md`), add `-s demo` after `sh`. To see which commit is installed, run `scripts/sdn --version`.

Test builds are Apple silicon only, unsupported, and published by `.github/workflows/native-build.yml` to the rolling prereleases `native-latest` and `native-pr-<number>`. Label a pull request `build` to get its own.

A packaged build starts its bundled `sd-daemon` when none answers, with its own instance and data under `~/Library/Application Support/Spacedrive Native Test`. It never opens your real library unless you ask: set `SD_NATIVE_DATA_DIR` or pass `--data-dir <path>`.

## Layout

| Crate | Path | Holds |
| --- | --- | --- |
| `sd-native` | `apps/native` | The app: `main.rs`, one folder per surface (`shell/` today), and the registries. |
| `sd-native-ui` | `crates/ui` | The UI kit and its gallery. Depends on gpui and the theme only. |
| `sd-native-theme` | `crates/theme` | Tokens, themes and the bundled icons. Depends on gpui only. |
| `sd-native-platform` | `crates/platform` | Operating system escapes, one signature on every platform. |
| `sd-native-services` | `crates/services` | The daemon side, with no gpui: wire mirrors, the `Client` trait, the launcher, the connection. |
| `sd-native-preview` | `preview` | Dev only. Renders scenes to PNG (`PREVIEWS.md`). |

None of them depends on sd-core. The client talks to the daemon through
`sd-client`, and reads core types through the mirrors in
`crates/services/src/wire/`, one file per domain, which
`core/tests/native_wire_test.rs` checks against core.

To add to a shared list, add one line:

- an action and its key: `src/actions.rs`
- a settings page: `src/settings.rs`
- an icon: `crates/theme/src/icons.rs` (the SVG goes under `crates/theme/assets/icons/`)
- a surface's preview scenes: `src/scenes.rs`, with the scenes in `src/<surface>/scenes.rs`

## Develop

```sh
# apps/native is its own cargo workspace: run these from apps/native
cargo run -p sd-native                       # waits for a daemon on the default port
cargo test -p sd-native -p sd-native-ui -p sd-native-theme -p sd-native-services -p sd-native-platform
scripts/preview-linux.sh render --out /tmp/previews
scripts/one-gpui.sh                          # exactly one gpui in the graph
```

A build that is not a packaged app never starts a daemon. It waits for one at
the default address, or the one `SD_NATIVE_INSTANCE` and `SD_NATIVE_DATA_DIR`
name. The daemon work runs on its own thread, so the window opens at once.

Every native crate carries the same `[lints]` table: no `unsafe`, `todo!`,
`unimplemented!`, `dbg!` or printing (use `tracing`), and the UI crates deny
string slicing. The `preview` feature exists for the preview crate alone; a
release build that enables it does not compile.

## CI

`.github/workflows/client-ci.yml` runs the client lane: format and the dependency skew check on Linux, clippy and tests on macOS, a Linux build, and the preview gallery.

`sd-client` and `sd-core-types` build in both the root workspace and `apps/native`, each from its own `Cargo.lock`, while `core/tests/native_wire_test.rs` runs only against the root versions. `scripts/dep-skew.sh` runs `cargo metadata --locked` in both and lists every package in those two crates' dependency closure that resolves to a different version in each. It needs no build. The policy:

- Crates that affect wire encoding (`serde`, `serde_core`, `serde_derive`, `serde_json`, `uuid`, `chrono`, `rmp-serde`, `bincode`, `base64`, `hex`, `url`) must resolve to the same version. The CI step fails if they differ. To fix it, run `cargo update -p <crate> --precise <version>` in the workspace that is behind. To cover another crate, add it to `WIRE` in the script.
- The `[workspace.dependencies]` tables in the root `Cargo.toml` and `apps/native/Cargo.toml` must agree, for every name in both, on version requirement, features and default-features. The same script checks this with no build. A deliberate difference needs a `# dep-sync-allow: <name> <reason>` line in `apps/native/Cargo.toml`.
- Every other package is reported and never fails the check.
