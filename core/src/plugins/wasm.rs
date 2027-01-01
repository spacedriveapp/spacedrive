//! The WASM extension host: `plugins/wasm`, the first implementor of [`super::Plugin`].
//!
//! The host was already optional — `core/Cargo.toml` declares `wasm = ["dep:wasmer",
//! "dep:wasmer-middlewares"]` and every module under `infra/extension` is gated on it. What it
//! did not have was a way to be *described*: `extensions.list` reported `supported: false`, and
//! that was the only signal anywhere that this binary could not load extensions.
//!
//! Declaring it here makes the capability discoverable through one uniform answer
//! (`plugins::has("wasm")`, `plugins.list`) instead of a field on a query that only exists for
//! this one feature.
//!
//! No `wasmer` import appears in this file, and that is deliberate: describing a capability
//! must not require its dependencies in order to be compiled.

use super::Plugin;

pub struct Wasm;

pub static WASM: Wasm = Wasm;

impl Plugin for Wasm {
	fn name(&self) -> &'static str {
		"wasm"
	}

	fn description(&self) -> &'static str {
		"Loads third-party extensions from `extensions/*/manifest.json` into a wasmer host, \
		 with the jobs, file kinds, viewers and model schemas they declare. Without this \
		 feature `extensions.list` reports `supported: false`."
	}
}
