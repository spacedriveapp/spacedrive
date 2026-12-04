//! Backends that answer a decision schema.
//!
//! A backend takes a state, optional images and the questions, and answers
//! each question with a probability for every option. The trait is the whole
//! contract, so another local runtime is one more implementation.
//!
//! The only shipped backend is Ollama on this device. Its endpoint must be a
//! loopback address, and the client ignores proxy settings and never follows
//! a redirect, so no file content leaves the device on the way to the model. `Off` refuses every
//! run, for a person who wants the feature gone.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use specta::Type;
use url::Url;

use super::schema::Question;
pub use crate::library::config::{DecisionBackendKind, DecisionSettings};

pub const DEFAULT_OLLAMA_ENDPOINT: &str = "http://127.0.0.1:11434";
pub const DEFAULT_OLLAMA_MODEL: &str = "clef-flash";

/// A 9B model on a CPU takes tens of seconds for a long state, so the
/// timeout leaves room for that plus loading the model on first use.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

/// One question's answer, in the model's wire format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Answer {
	Choice {
		/// The most probable option.
		choice: String,
		/// Every option's probability.
		probabilities: BTreeMap<String, f64>,
		/// How peaked the distribution is, not how often it is right.
		#[serde(default)]
		confidence: Option<f64>,
	},
	Score {
		/// The probability-weighted level, which can fall between levels.
		score: f64,
		/// Each level's probability, keyed by its index.
		probabilities: BTreeMap<String, f64>,
		#[serde(default)]
		confidence: Option<f64>,
	},
	/// The probability that the answer is yes.
	Noul { noul: f64 },
}

pub type Answers = BTreeMap<String, Answer>;

/// What the model is asked.
#[derive(Debug, Clone)]
pub struct DecisionRequest {
	/// The situation, as JSON.
	pub state: serde_json::Value,
	/// Encoded images (JPEG or PNG) the model reads with the state.
	pub images: Vec<Vec<u8>>,
	pub questions: BTreeMap<String, Question>,
}

#[derive(Debug, thiserror::Error)]
pub enum BackendError {
	#[error("decisions are turned off for this library")]
	Off,
	#[error("{0}")]
	Config(String),
	#[error("the model could not be reached at {endpoint}: {reason}")]
	Unreachable { endpoint: String, reason: String },
	#[error("the model refused the request: {0}")]
	Rejected(String),
	#[error("the model answered in an unexpected shape: {0}")]
	Malformed(String),
}

impl BackendError {
	/// Whether retrying the next file is pointless, because every file
	/// would fail the same way.
	pub fn is_fatal(&self) -> bool {
		matches!(
			self,
			BackendError::Off | BackendError::Config(_) | BackendError::Unreachable { .. }
		)
	}
}

#[async_trait]
pub trait DecisionBackend: Send + Sync {
	/// The backend and model, recorded with every answer, such as
	/// `ollama/clef-flash`.
	fn model(&self) -> String;

	async fn decide(&self, request: DecisionRequest) -> Result<Answers, BackendError>;
}

/// The backend a library's settings name.
pub fn from_settings(
	settings: &DecisionSettings,
) -> Result<Arc<dyn DecisionBackend>, BackendError> {
	match settings.backend {
		DecisionBackendKind::Off => Err(BackendError::Off),
		DecisionBackendKind::Ollama => Ok(Arc::new(Ollama::new(
			settings
				.endpoint
				.as_deref()
				.unwrap_or(DEFAULT_OLLAMA_ENDPOINT),
			settings.model.as_deref().unwrap_or(DEFAULT_OLLAMA_MODEL),
		)?)),
	}
}

/// An endpoint on this device, or why not.
pub fn local_endpoint(endpoint: &str) -> Result<Url, BackendError> {
	let url = Url::parse(endpoint)
		.map_err(|e| BackendError::Config(format!("endpoint '{endpoint}' is not a URL: {e}")))?;
	if url.scheme() != "http" && url.scheme() != "https" {
		return Err(BackendError::Config(format!(
			"endpoint '{endpoint}' must be http or https"
		)));
	}
	let loopback = match url.host() {
		Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
		Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
		Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
		None => false,
	};
	if !loopback {
		return Err(BackendError::Config(format!(
			"endpoint '{endpoint}' is not on this device; decisions only run against a loopback address so file content never leaves it"
		)));
	}
	Ok(url)
}

/// Ollama's decision endpoint, `/v1/systemone`.
pub struct Ollama {
	client: reqwest::Client,
	url: Url,
	model: String,
}

impl Ollama {
	pub fn new(endpoint: &str, model: &str) -> Result<Self, BackendError> {
		if model.trim().is_empty() {
			return Err(BackendError::Config("the model name is empty".into()));
		}
		let url = local_endpoint(endpoint)?
			.join("v1/systemone")
			.map_err(|e| BackendError::Config(e.to_string()))?;
		// A proxy from the environment, or a redirect from whatever listens on
		// the port, would carry file content off the device, so the client
		// takes neither.
		let client = reqwest::Client::builder()
			.no_proxy()
			.redirect(reqwest::redirect::Policy::none())
			.timeout(REQUEST_TIMEOUT)
			.build()
			.map_err(|e| BackendError::Config(e.to_string()))?;
		Ok(Self {
			client,
			url,
			model: model.trim().to_string(),
		})
	}
}

#[async_trait]
impl DecisionBackend for Ollama {
	fn model(&self) -> String {
		format!("ollama/{}", self.model)
	}

	async fn decide(&self, request: DecisionRequest) -> Result<Answers, BackendError> {
		let mut body = serde_json::json!({
			"model": self.model,
			"state": request.state,
			"questions": request.questions,
		});
		if !request.images.is_empty() {
			let engine = base64::engine::general_purpose::STANDARD;
			body["images"] = request
				.images
				.iter()
				.map(|image| serde_json::Value::String(engine.encode(image)))
				.collect();
		}
		let unreachable = |reason: String| BackendError::Unreachable {
			endpoint: self.url.to_string(),
			reason,
		};
		let response = self
			.client
			.post(self.url.clone())
			.header(reqwest::header::CONTENT_TYPE, "application/json")
			.body(serde_json::to_vec(&body).map_err(|e| BackendError::Malformed(e.to_string()))?)
			.send()
			.await
			.map_err(|e| unreachable(e.to_string()))?;
		let status = response.status();
		let bytes = response
			.bytes()
			.await
			.map_err(|e| unreachable(e.to_string()))?;
		if !status.is_success() {
			let message = serde_json::from_slice::<serde_json::Value>(&bytes)
				.ok()
				.and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
				.unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned());
			// A missing model fails every file alike.
			if status == reqwest::StatusCode::NOT_FOUND {
				return Err(BackendError::Config(format!(
					"{message}; pull it with `ollama pull {}`",
					self.model
				)));
			}
			return Err(BackendError::Rejected(format!("{status}: {message}")));
		}
		#[derive(Deserialize)]
		struct Response {
			answers: Answers,
		}
		Ok(serde_json::from_slice::<Response>(&bytes)
			.map_err(|e| BackendError::Malformed(e.to_string()))?
			.answers)
	}
}

/// Every question answered with its own type and a probability in [0, 1]
/// for exactly the options it asked about.
pub fn check_answers(
	questions: &BTreeMap<String, Question>,
	answers: &Answers,
) -> Result<(), BackendError> {
	let malformed = |id: &str, why: &str| BackendError::Malformed(format!("question {id}: {why}"));
	let probability = |p: f64| p.is_finite() && (0.0..=1.0).contains(&p);
	let options_match = |id: &str,
	                     probabilities: &BTreeMap<String, f64>,
	                     expected: Vec<String>|
	 -> Result<(), BackendError> {
		if !probabilities.keys().eq(expected.iter()) {
			return Err(malformed(
				id,
				"the probabilities do not cover exactly the options asked",
			));
		}
		if !probabilities.values().all(|p| probability(*p)) {
			return Err(malformed(id, "a probability falls outside 0 to 1"));
		}
		Ok(())
	};
	for (id, question) in questions {
		match (question, answers.get(id)) {
			(
				Question::Choice { criteria, .. },
				Some(Answer::Choice {
					choice,
					probabilities,
					..
				}),
			) => {
				let mut expected: Vec<String> = criteria.keys().cloned().collect();
				expected.sort();
				options_match(id, probabilities, expected)?;
				if !criteria.contains_key(choice) {
					return Err(malformed(id, "the choice is not one of the options"));
				}
			}
			(Question::Score { criteria, .. }, Some(Answer::Score { probabilities, .. })) => {
				let mut expected: Vec<String> =
					(0..criteria.len()).map(|level| level.to_string()).collect();
				expected.sort();
				options_match(id, probabilities, expected)?;
			}
			(Question::Noul { .. }, Some(Answer::Noul { noul })) if probability(*noul) => {}
			(Question::Noul { .. }, Some(Answer::Noul { .. })) => {
				return Err(malformed(id, "the probability falls outside 0 to 1"));
			}
			_ => {
				return Err(malformed(
					id,
					match question {
						Question::Choice { .. } => "no choice answer",
						Question::Score { .. } => "no score answer",
						Question::Noul { .. } => "no noul answer",
					},
				))
			}
		}
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn only_loopback_endpoints_are_accepted() {
		for endpoint in [
			"http://127.0.0.1:11434",
			"http://localhost:11434",
			"http://[::1]:11434/",
			"https://127.0.0.2",
		] {
			assert!(local_endpoint(endpoint).is_ok(), "{endpoint}");
		}
		for endpoint in [
			"http://192.168.1.4:11434",
			"https://api.cloudflare.com/client/v4",
			"http://localhost.example.com",
			"file:///tmp/socket",
			"not a url",
		] {
			assert!(local_endpoint(endpoint).is_err(), "{endpoint}");
		}
	}

	#[test]
	fn off_refuses_and_ollama_defaults_to_this_device() {
		let off = DecisionSettings {
			backend: DecisionBackendKind::Off,
			..Default::default()
		};
		assert!(matches!(from_settings(&off), Err(BackendError::Off)));
		let backend = from_settings(&DecisionSettings::default()).unwrap();
		assert_eq!(backend.model(), "ollama/clef-flash");
		let remote = DecisionSettings {
			endpoint: Some("http://10.0.0.2:11434".into()),
			..Default::default()
		};
		assert!(matches!(
			from_settings(&remote),
			Err(BackendError::Config(_))
		));
	}

	#[test]
	fn answers_parse_from_the_wire_format() {
		let answers: Answers = serde_json::from_str(
			r#"{
				"urgent": {"type": "noul", "noul": 0.998},
				"team": {"type": "choice", "choice": "technical",
					"probabilities": {"billing": 0.004, "technical": 0.996}, "confidence": 0.947},
				"severity": {"type": "score", "score": 2.851,
					"legend": {"0": "No impact", "1": "Minor"},
					"probabilities": {"0": 0.002, "1": 0.998}, "confidence": 0.631}
			}"#,
		)
		.unwrap();
		assert_eq!(answers["urgent"], Answer::Noul { noul: 0.998 });
		assert!(matches!(&answers["team"], Answer::Choice { choice, .. } if choice == "technical"));
		assert!(matches!(answers["severity"], Answer::Score { score, .. } if score > 2.8));
	}
}
