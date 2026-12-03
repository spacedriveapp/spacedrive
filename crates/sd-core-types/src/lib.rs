//! # Spacedrive daemon protocol types
//!
//! `sd-core-types` holds the types a client needs to talk to the daemon: the
//! request and response envelopes, event and log filters, log messages, the
//! `Wire` trait that names an operation's method, the RPC auth line, and the
//! rule that maps an instance to its port and data directory. It depends on
//! serde and specta only, so a client can speak the protocol without
//! compiling core. Core re-exports every type here under its old path.
//!
//! Event bodies and path scopes are type parameters defaulting to JSON. Core
//! fills them with its own `Event` and `SdPath`; a light client decodes them
//! into its own types or reads the JSON.
//!
//! ## Example
//! ```rust
//! use sd_core_types::{DaemonRequest, DaemonResponse};
//!
//! let request: DaemonRequest = DaemonRequest::Ping;
//! let line = serde_json::to_string(&request).unwrap();
//! assert_eq!(line, "\"Ping\"");
//! let response: DaemonResponse = serde_json::from_str("\"Pong\"").unwrap();
//! assert!(matches!(response, DaemonResponse::Pong));
//! ```

pub mod addr;
pub mod auth;
mod log;
mod protocol;
pub mod wire;

pub use log::LogMessage;
pub use protocol::{DaemonError, DaemonRequest, DaemonResponse, EventFilter, LogFilter};
pub use wire::{preflight_method, Preflight, Wire};
