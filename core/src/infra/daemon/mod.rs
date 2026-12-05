//! Client-agnostic daemon infrastructure

pub mod addr;
pub mod auth;
pub mod bootstrap;
pub mod client {
	//! The daemon client moved to `sd-client`; this path stays for callers.
	pub use sd_client::DaemonClient;
}
pub mod dispatch;
pub mod event_buffer;
pub mod health;
pub mod logs;
pub mod rpc;
pub mod types;
