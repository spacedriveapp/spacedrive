//! Request and stream connections to the daemon, one TCP connection each.

use std::path::PathBuf;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use serde::{de::DeserializeOwned, Serialize};

use sd_core_types::{DaemonRequest, DaemonResponse, LogMessage};

use crate::auth;

#[derive(Clone)]
pub struct DaemonClient {
	socket_addr: String,
	/// The daemon's data directory, where its RPC secret lives.
	data_dir: PathBuf,
	/// A registered client's `sdc_` credential, presented with the secret on
	/// every request.
	client_credential: Option<String>,
}

impl DaemonClient {
	pub fn new(socket_addr: String, data_dir: PathBuf) -> Self {
		Self {
			socket_addr,
			data_dir,
			client_credential: None,
		}
	}

	/// Present `credential` on every request, as a registered client.
	pub fn with_client_credential(mut self, credential: Option<String>) -> Self {
		self.client_credential = credential;
		self
	}

	/// Send one request and read its single response. The path type of the
	/// request and the event type of the response are the caller's: core
	/// passes its own, a light client keeps the JSON defaults.
	pub async fn send<P, E>(
		&self,
		req: &DaemonRequest<P>,
	) -> Result<DaemonResponse<E>, Box<dyn std::error::Error + Send + Sync>>
	where
		P: Serialize,
		E: DeserializeOwned,
	{
		let mut stream = auth::connect_as(
			&self.socket_addr,
			&self.data_dir,
			self.client_credential.as_deref(),
		)
		.await
		.map_err(|e| format!("Failed to connect to daemon at {}: {}", self.socket_addr, e))?;

		let payload =
			serde_json::to_vec(req).map_err(|e| format!("Failed to serialize request: {}", e))?;

		stream
			.write_all(&payload)
			.await
			.map_err(|e| format!("Failed to send request to daemon: {}", e))?;

		stream
			.shutdown()
			.await
			.map_err(|e| format!("Failed to shutdown write stream: {}", e))?;

		let mut buf = Vec::new();
		stream
			.read_to_end(&mut buf)
			.await
			.map_err(|e| format!("Failed to read response from daemon: {}", e))?;

		let response: DaemonResponse<E> = serde_json::from_slice(&buf)
			.map_err(|e| format!("Failed to deserialize daemon response: {}", e))?;

		Ok(response)
	}

	/// Start a streaming connection for real-time events
	pub async fn stream<P, E>(
		&self,
		request: &DaemonRequest<P>,
		event_tx: mpsc::UnboundedSender<E>,
	) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
	where
		P: Serialize,
		E: DeserializeOwned,
	{
		let mut stream = auth::connect(&self.socket_addr, &self.data_dir)
			.await
			.map_err(|e| format!("Failed to connect to daemon at {}: {}", self.socket_addr, e))?;

		// Send subscription request
		let payload = serde_json::to_string(request)
			.map_err(|e| format!("Failed to serialize request: {}", e))?;

		stream
			.write_all((payload + "\n").as_bytes())
			.await
			.map_err(|e| format!("Failed to send request to daemon: {}", e))?;

		// Split stream for reading responses
		let (reader, _writer) = stream.into_split();
		let mut buf_reader = BufReader::new(reader);
		let mut line = String::new();

		// Read streaming responses
		loop {
			line.clear();
			match buf_reader.read_line(&mut line).await {
				Ok(0) => break, // EOF
				Ok(_) => {
					if let Ok(response) = serde_json::from_str::<DaemonResponse<E>>(&line.trim()) {
						match response {
							DaemonResponse::Event(event) => {
								if event_tx.send(event).is_err() {
									break; // Receiver dropped
								}
							}
							DaemonResponse::Subscribed => {
								// Subscription confirmed, continue listening
							}
							DaemonResponse::Error(e) => {
								eprintln!("Daemon error: {}", e);
								break;
							}
							_ => {
								// Unexpected response type
								break;
							}
						}
					}
				}
				Err(_) => break, // Connection error
			}
		}

		Ok(())
	}

	/// Start a streaming connection for real-time log messages
	pub async fn stream_logs<P: Serialize>(
		&self,
		request: &DaemonRequest<P>,
		log_tx: mpsc::UnboundedSender<LogMessage>,
	) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
		let mut stream = auth::connect(&self.socket_addr, &self.data_dir)
			.await
			.map_err(|e| format!("Failed to connect to daemon at {}: {}", self.socket_addr, e))?;

		// Send subscription request
		let payload = serde_json::to_string(request)
			.map_err(|e| format!("Failed to serialize request: {}", e))?;

		stream
			.write_all((payload + "\n").as_bytes())
			.await
			.map_err(|e| format!("Failed to send request to daemon: {}", e))?;

		// Split stream for reading responses
		let (reader, _writer) = stream.into_split();
		let mut buf_reader = BufReader::new(reader);
		let mut line = String::new();

		// Read streaming responses
		loop {
			line.clear();
			match buf_reader.read_line(&mut line).await {
				Ok(0) => break, // EOF
				Ok(_) => {
					if let Ok(response) = serde_json::from_str::<DaemonResponse>(&line.trim()) {
						match response {
							DaemonResponse::LogMessage(log_msg) => {
								if log_tx.send(log_msg).is_err() {
									break; // Receiver dropped
								}
							}
							DaemonResponse::LogsSubscribed => {
								// Subscription confirmed, continue listening
							}
							DaemonResponse::Error(e) => {
								eprintln!("Daemon error: {}", e);
								break;
							}
							_ => {
								// Unexpected response type
								break;
							}
						}
					}
				}
				Err(_) => break, // Connection error
			}
		}

		Ok(())
	}
}
