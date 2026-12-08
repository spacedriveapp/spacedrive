//! Capability plugins: optional subsystems, each declaring what it is and what it needs.
//!
//! # The problem this addresses
//!
//! Optional capabilities in this tree are Cargo features, which is the right mechanism: a
//! build without `ffmpeg` has no ffmpeg code in the binary. What is missing is a way to *ask*
//! which ones a given binary has. Today each capability invents its own answer:
//! `extensions.list` returns a `supported: bool`, a command-line surface simply does not exist
//! when its feature is off, and elsewhere the absence is silent. A client that wants to hide a
//! page it cannot use has to know each capability's individual convention.
//!
//! This module gives the question one answer:
//!
//! ```no_run
//! # use sd_core::plugins;
//! if plugins::has("wasm") {
//!     // the extension host is in this binary
//! }
//! ```
//!
//! and one wire method, `plugins.list`, so a client can ask the daemon rather than guess.
//!
//! # What this is not
//!
//! There is no dynamic loading, no unload, and no hot-reload. Rust has no stable ABI, so a
//! capability is in the binary or it is not, and that is decided when the binary is built.
//! Third-party, loadable plugins are a different thing and this tree already has a system for
//! them: the WASM extension host in [`crate::infra::extension`], with `manifest.json` and
//! `ui_manifest.json`. This module describes *first-party capabilities of the daemon*, where
//! the question is "is it compiled in", not "is this module loaded".
//!
//! A `Plugin` therefore carries no lifecycle methods. A `fn dispose(&self)` here would be a
//! promise the language cannot keep.
//!
//! # Migrations
//!
//! Deliberately absent from the trait. No capability in this tree currently owns schema
//! conditionally, so a `migrations()` method would be dead code today. The hook belongs here
//! the first time a feature-gated capability needs a table, and it should be added then, with
//! a real implementor — not now, on speculation.

/// A capability that a build of this crate may or may not contain.
///
/// Implementors are zero-sized singletons: everything a plugin describes is decided at compile
/// time, so there is no instance state and nothing to construct. A plugin that needed runtime
/// configuration should read it where the capability is served, not here — describing what is
/// in a binary must not depend on a config file.
pub trait Plugin: Send + Sync {
	/// Stable identifier, used in messages an operator reads.
	///
	/// Must match the Cargo feature name where there is one, so "which switch turns this off"
	/// has a single answer rather than two vocabularies.
	fn name(&self) -> &'static str;

	/// One sentence an operator can act on.
	fn description(&self) -> &'static str;

	/// Other plugin names this one needs to function, by name. Empty for a self-contained
	/// plugin.
	///
	/// Not enforced by the compiler — `Cargo.toml` already enforces what it can. This is where
	/// the relationship is written down for a reader and for `plugins.list`, so a client can
	/// explain why a capability is unusable rather than just absent.
	fn requires(&self) -> &'static [&'static str] {
		&[]
	}
}

#[cfg(feature = "wasm")]
pub mod wasm;

pub mod query;

/// The plugins compiled into this binary.
///
/// Ordered. Callers that care about order (a capability's dependencies before itself) get it
/// from this function; nothing else defines it.
pub fn registry() -> Vec<&'static dyn Plugin> {
	#[allow(unused_mut)]
	let mut v: Vec<&'static dyn Plugin> = Vec::new();

	#[cfg(feature = "wasm")]
	v.push(&wasm::WASM);

	v
}

/// Whether this binary contains the named plugin.
///
/// The answer is a compile-time constant dressed as a runtime function, which is the point: a
/// caller can write one branch instead of a `#[cfg]`, and a client over the wire gets the same
/// answer through `plugins.list`.
pub fn has(name: &str) -> bool {
	registry().iter().any(|p| p.name() == name)
}

/// Names of the plugins in this binary.
pub fn names() -> Vec<&'static str> {
	registry().into_iter().map(|p| p.name()).collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A plugin's name is its Cargo feature. If the two diverge, "turn off X" becomes a lie
	/// that costs someone an afternoon, so the shape is enforced rather than documented.
	#[test]
	fn a_plugins_name_is_a_plausible_feature_name() {
		for p in registry() {
			let n = p.name();
			assert!(!n.is_empty(), "a plugin has an empty name");
			assert!(
				n.chars()
					.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'),
				"plugin name `{n}` is not a Cargo-feature-shaped identifier"
			);
		}
	}

	/// The description is what an operator reads when a page will not load. One word is not
	/// enough to act on.
	#[test]
	fn a_plugin_says_what_it_is_for() {
		for p in registry() {
			assert!(
				p.description().len() > 20,
				"plugin `{}` has a description too short to act on: {:?}",
				p.name(),
				p.description()
			);
		}
	}

	#[test]
	fn names_are_unique() {
		let mut seen = std::collections::BTreeSet::new();
		for n in names() {
			assert!(seen.insert(n), "plugin `{n}` is registered twice");
		}
	}

	/// A plugin may not require itself, and may not require something that is not in the same
	/// binary — that would describe a capability that can never be used in this build.
	#[test]
	fn requirements_are_satisfied_by_this_binary() {
		let present = names();
		for p in registry() {
			for r in p.requires() {
				assert_ne!(r, &p.name(), "plugin `{}` requires itself", p.name());
				assert!(
					present.contains(r),
					"plugin `{}` requires `{r}`, which is not in this binary. Either the \
					 requirement is wrong or the feature that pulls it in is missing.",
					p.name()
				);
			}
		}
	}

	/// The whole point: `has()` must agree with the registry, both ways.
	#[test]
	fn has_agrees_with_the_registry() {
		for p in registry() {
			assert!(
				has(p.name()),
				"`{}` is registered but has() denies it",
				p.name()
			);
		}
		assert!(!has("no-such-plugin"), "has() invented a plugin");
	}

	/// With `wasm` off the extension host is not merely quiet — it is not in the list. A
	/// plugin appearing here without its feature means a `#[cfg]` was forgotten, and the
	/// binary would advertise a capability it does not have.
	#[cfg(not(feature = "wasm"))]
	#[test]
	fn the_extension_host_is_absent_without_its_feature() {
		assert!(
			!has("wasm"),
			"`wasm` is in the registry of a build without the wasm feature: {:?}",
			names()
		);
	}

	#[cfg(feature = "wasm")]
	#[test]
	fn the_extension_host_is_present_with_its_feature() {
		assert!(
			has("wasm"),
			"`wasm` is missing from a build that has the feature"
		);
	}
}
