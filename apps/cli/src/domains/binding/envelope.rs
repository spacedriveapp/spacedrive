//! # Binding envelope errors
//!
//! The error half of the `sd binding --json` envelope and its exit codes.
//!
//! The daemon reports a protocol error as text that carries a stable code
//! followed by a colon, such as `client_required: ...`. This finds that
//! code so a harness can switch on it, or on the exit code, without parsing
//! prose.

use serde_json::{json, Value};

use sd_core::common::redact::redact_secrets;
use sd_core::ops::bindings::protocol::PROTOCOL_VERSION;

/// Every error code the protocol defines, each with the exit code `sd
/// binding` ends with. `internal` is 1 and usage errors are 2, from clap.
const CODES: &[(&str, i32)] = &[
	("client_required", 3),
	("client_revoked", 3),
	("consent_required", 4),
	("path_claimed", 5),
	("path_not_found", 6),
	("cloud_required", 7),
	("binding_not_found", 8),
	("invalid", 9),
	("unsupported_version", 10),
	("daemon_unreachable", 11),
	("unavailable", 12),
	("forbidden", 13),
	("consent_denied", 14),
	("consent_busy", 15),
];

/// The exit code for an error code; anything unknown counts as `internal`.
pub fn exit_code(code: &str) -> i32 {
	CODES
		.iter()
		.find(|(known, _)| *known == code)
		.map_or(1, |(_, exit)| *exit)
}

/// A failed command, as the envelope reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
	pub code: String,
	pub message: String,
}

impl Failure {
	/// Classify the daemon's error text by the first protocol code in it.
	pub fn from_daemon(text: &str) -> Self {
		let message = redact_secrets(text).into_owned();
		let code = CODES
			.iter()
			.map(|(code, _)| *code)
			.filter(|code| *code != "daemon_unreachable")
			.filter_map(|code| message.find(&format!("{code}:")).map(|at| (at, code)))
			.filter(|(at, _)| at_word_start(&message, *at))
			.min_by_key(|(at, _)| *at)
			.map_or("internal", |(_, code)| code);
		Self {
			code: code.to_string(),
			message,
		}
	}

	pub fn unreachable(message: String) -> Self {
		Self {
			code: "daemon_unreachable".to_string(),
			message: redact_secrets(&message).into_owned(),
		}
	}

	pub fn internal(message: String) -> Self {
		Self {
			code: "internal".to_string(),
			message: redact_secrets(&message).into_owned(),
		}
	}

	/// The envelope's `error` object.
	pub fn to_json(&self) -> Value {
		let data = match self.code.as_str() {
			"unsupported_version" => json!({ "max": PROTOCOL_VERSION }),
			_ => json!({}),
		};
		json!({ "code": self.code, "message": self.message, "data": data })
	}
}

/// Whether a code found at `at` starts a word, so `invalid:` never matches
/// inside another word.
fn at_word_start(text: &str, at: usize) -> bool {
	text[..at]
		.chars()
		.next_back()
		.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn codes_are_found_inside_the_daemon_wrapping() {
		let failure = Failure::from_daemon(
			"Operation failed: Invalid input: client_required: clients.whoami needs a credential",
		);
		assert_eq!(failure.code, "client_required");
		assert_eq!(exit_code(&failure.code), 3);
	}

	#[test]
	fn the_first_code_wins_and_unknown_text_is_internal() {
		assert_eq!(
			Failure::from_daemon("unsupported_version: protocol 2 (forbidden: no)").code,
			"unsupported_version"
		);
		assert_eq!(Failure::from_daemon("disk full").code, "internal");
		assert_eq!(Failure::from_daemon("not_invalid: x").code, "internal");
		assert_eq!(exit_code("internal"), 1);
		assert_eq!(exit_code("a_code_from_a_newer_daemon"), 1);
	}

	#[test]
	fn every_code_has_its_own_exit_status_except_the_client_pair() {
		let mut seen = std::collections::HashMap::new();
		for (code, exit) in CODES {
			assert!(*exit > 2, "{code}");
			if let Some(other) = seen.insert(*exit, *code) {
				assert!(
					[other, *code] == ["client_required", "client_revoked"],
					"{other} and {code} share {exit}"
				);
			}
		}
	}

	#[test]
	fn credentials_never_reach_the_envelope() {
		let credential = format!("sdc_{}", "a".repeat(64));
		let failure = Failure::from_daemon(&format!("forbidden: {credential}"));
		assert!(!failure.to_json().to_string().contains(&credential));
	}
}
