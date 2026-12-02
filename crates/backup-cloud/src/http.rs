//! The HTTP transport: one place that sends requests, attaches the bearer
//! token and device proof, honors rate limits and turns error envelopes into
//! [`CloudError`].
//!
//! The client never sends an `Origin` header, never follows a redirect to
//! another host, and never puts a URL into an error or a log line: a
//! presigned link is a bearer credential until it expires.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use ed25519_dalek::SigningKey;
use reqwest::{Method, Url};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{Map, Value};

use sd_backup_format::entropy::{random, OsEntropy};

use crate::clock::{Clock, SystemClock};
use crate::proof::{self, Purpose};
use crate::CloudError;

pub const CLIENT_VERSION_HEADER: &str = "spacedrive-client-version";
/// Backoff never waits longer than this, whatever the server asks.
pub const MAX_BACKOFF: Duration = Duration::from_secs(300);

#[derive(Clone, Debug)]
pub struct CloudConfig {
	/// The server origin. There is no default, so a build cannot reach a
	/// real server unless someone configured one.
	pub origin: Url,
	pub client_version: String,
	/// Attempts per request for rate limits, server faults and network
	/// errors, the first included.
	pub max_attempts: u32,
}

impl CloudConfig {
	pub fn new(origin: Url, client_version: &str) -> Self {
		CloudConfig {
			origin,
			client_version: client_version.to_string(),
			max_attempts: 6,
		}
	}
}

#[derive(Clone)]
pub struct Request<'a> {
	pub method: Method,
	pub path: String,
	pub body: Option<Vec<u8>>,
	pub bearer: Option<String>,
	pub proof: Option<(&'a SigningKey, Purpose)>,
}

impl<'a> Request<'a> {
	pub fn new(method: Method, path: impl Into<String>) -> Self {
		Request {
			method,
			path: path.into(),
			body: None,
			bearer: None,
			proof: None,
		}
	}

	pub fn json<T: Serialize>(mut self, body: &T) -> Self {
		self.body = Some(serde_json::to_vec(body).expect("request bodies serialize"));
		self
	}

	pub fn bearer(mut self, token: &str) -> Self {
		self.bearer = Some(token.to_string());
		self
	}

	pub fn proof(mut self, key: &'a SigningKey, purpose: Purpose) -> Self {
		self.proof = Some((key, purpose));
		self
	}
}

#[derive(Debug)]
pub struct Response {
	pub status: u16,
	pub body: Bytes,
}

impl Response {
	pub fn parse<T: DeserializeOwned>(&self) -> Result<T, CloudError> {
		serde_json::from_slice(&self.body).map_err(|e| CloudError::Decode(e.to_string()))
	}
}

pub struct Http {
	config: CloudConfig,
	client: reqwest::Client,
	clock: Arc<dyn Clock>,
}

impl Http {
	pub fn new(config: CloudConfig) -> Self {
		Self::with_clock(config, Arc::new(SystemClock))
	}

	pub fn with_clock(config: CloudConfig, clock: Arc<dyn Clock>) -> Self {
		let client = reqwest::Client::builder()
			.redirect(reqwest::redirect::Policy::none())
			.timeout(Duration::from_secs(60))
			.build()
			.expect("HTTP client builds");
		Http {
			config,
			client,
			clock,
		}
	}

	pub fn config(&self) -> &CloudConfig {
		&self.config
	}

	pub fn clock(&self) -> &Arc<dyn Clock> {
		&self.clock
	}

	/// The proof audience: the origin plus the exact path.
	pub fn aud(&self, path: &str) -> String {
		format!(
			"{}{}",
			self.config.origin.as_str().trim_end_matches('/'),
			path
		)
	}

	async fn once(&self, req: &Request<'_>) -> Result<(Response, Option<u64>), CloudError> {
		let url = self
			.config
			.origin
			.join(&req.path)
			.map_err(|_| CloudError::Refused("invalid request path".into()))?;
		let body = req.body.clone().unwrap_or_default();
		let mut builder = self
			.client
			.request(req.method.clone(), url)
			.header(CLIENT_VERSION_HEADER, &self.config.client_version);
		if let Some(token) = &req.bearer {
			builder = builder.bearer_auth(token);
		}
		if let Some((key, purpose)) = req.proof {
			for (name, value) in proof::sign(
				key,
				&self.aud(&req.path),
				purpose,
				req.method.as_str(),
				&body,
				self.clock.now(),
			) {
				builder = builder.header(name, value);
			}
		}
		if req.body.is_some() {
			builder = builder
				.header(reqwest::header::CONTENT_TYPE, "application/json")
				.body(body);
		}
		let resp = builder
			.send()
			.await
			.map_err(|e| CloudError::Transport(e.without_url().to_string()))?;
		let status = resp.status().as_u16();
		let retry_after = resp
			.headers()
			.get(reqwest::header::RETRY_AFTER)
			.and_then(|v| v.to_str().ok())
			.and_then(|v| v.trim().parse::<u64>().ok());
		let body = resp
			.bytes()
			.await
			.map_err(|e| CloudError::Transport(e.without_url().to_string()))?;
		Ok((Response { status, body }, retry_after))
	}

	/// Sends a request, retrying rate limits, server faults and network
	/// errors with backoff, and returns the first success or the classified
	/// error. A proof is signed again on every attempt, since each carries a
	/// single-use id.
	pub async fn send(&self, req: Request<'_>) -> Result<Response, CloudError> {
		let mut attempt = 0u32;
		loop {
			attempt += 1;
			let last = attempt >= self.config.max_attempts;
			let wait = match self.once(&req).await {
				Ok((resp, _)) if (200..300).contains(&resp.status) => return Ok(resp),
				Ok((resp, retry_after)) if resp.status == 429 || resp.status >= 500 => {
					if last {
						return Err(if resp.status == 429 {
							CloudError::RetriesExhausted(attempt)
						} else {
							classify(resp.status, &resp.body)
						});
					}
					match retry_after {
						Some(secs) => Duration::from_secs(secs.max(1)).min(MAX_BACKOFF),
						None => backoff(attempt),
					}
				}
				Ok((resp, _)) => return Err(classify(resp.status, &resp.body)),
				Err(e) if last => return Err(e),
				Err(_) => backoff(attempt),
			};
			tracing::debug!(
				attempt,
				wait_secs = wait.as_secs(),
				"retrying cloud request"
			);
			self.clock.sleep(wait).await;
		}
	}

	pub async fn json<T: DeserializeOwned>(&self, req: Request<'_>) -> Result<T, CloudError> {
		self.send(req).await?.parse()
	}
}

/// Exponential backoff with jitter: from 1 s, doubling, capped at five
/// minutes, each wait between half and all of its step.
fn backoff(attempt: u32) -> Duration {
	let step = Duration::from_secs(1u64 << attempt.saturating_sub(1).min(9)).min(MAX_BACKOFF);
	let jitter: [u8; 2] = random(&mut OsEntropy);
	let fraction = f64::from(u16::from_le_bytes(jitter)) / f64::from(u16::MAX);
	step / 2 + step.mul_f64(fraction / 2.0)
}

/// Turns an error response into a [`CloudError`].
pub fn classify(status: u16, body: &[u8]) -> CloudError {
	let parsed: Option<Map<String, Value>> = serde_json::from_slice(body).ok();
	// RFC 8628's slow_down answer is the one error outside the envelope.
	if let Some(Value::String(code)) = parsed.as_ref().and_then(|m| m.get("error")) {
		return CloudError::Api {
			status,
			code: code.clone(),
			message: String::new(),
			extra: Map::new(),
		};
	}
	let envelope = parsed
		.as_ref()
		.and_then(|m| m.get("error"))
		.and_then(Value::as_object)
		.cloned();
	let Some(mut envelope) = envelope else {
		return match status {
			401 => CloudError::Unauthorized,
			_ => CloudError::Api {
				status,
				code: format!("http_{status}"),
				message: String::new(),
				extra: Map::new(),
			},
		};
	};
	let code = envelope
		.remove("code")
		.and_then(|v| v.as_str().map(str::to_string))
		.unwrap_or_else(|| format!("http_{status}"));
	let message = envelope
		.remove("message")
		.and_then(|v| v.as_str().map(str::to_string))
		.unwrap_or_default();
	match (status, code.as_str()) {
		(403, "device_revoked") => CloudError::DeviceRevoked,
		// Not a session problem, so it must not trigger a token refresh and
		// a silent retry.
		(401, "approval_expired") => CloudError::ApprovalExpired,
		(401, _) => CloudError::Unauthorized,
		_ => CloudError::Api {
			status,
			code,
			message,
			extra: envelope,
		},
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn backoff_stays_in_bounds() {
		for attempt in 1..20 {
			let wait = backoff(attempt);
			assert!(wait >= Duration::from_millis(500));
			assert!(wait <= MAX_BACKOFF);
		}
	}

	#[test]
	fn classifies_envelopes() {
		let e = classify(
			409,
			br#"{"error":{"code":"drive_exists","message":"x","max_incarnation":3}}"#,
		);
		match e {
			CloudError::Api { code, extra, .. } => {
				assert_eq!(code, "drive_exists");
				assert_eq!(
					extra.get("max_incarnation").and_then(Value::as_u64),
					Some(3)
				);
			}
			other => panic!("{other:?}"),
		}
		assert!(matches!(
			classify(403, br#"{"error":{"code":"device_revoked","message":""}}"#),
			CloudError::DeviceRevoked
		));
		assert_eq!(
			classify(400, br#"{"error":"slow_down"}"#).code(),
			Some("slow_down")
		);
		assert_eq!(classify(418, b"teapot").code(), Some("http_418"));
	}

	#[test]
	fn an_expired_approval_is_not_a_session_error() {
		assert!(matches!(
			classify(
				401,
				br#"{"error":{"code":"approval_expired","message":""}}"#
			),
			CloudError::ApprovalExpired
		));
		assert!(matches!(
			classify(401, br#"{"error":{"code":"unauthorized","message":""}}"#),
			CloudError::Unauthorized
		));
	}
}
