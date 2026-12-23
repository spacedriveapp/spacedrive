//! # sd-native-services
//!
//! Everything the native client knows about the daemon, with no gpui in it:
//! the wire mirrors, the [`Client`] interface views read through, the
//! launcher that finds or starts the daemon, and the [`Connection`] the shell
//! shows. Services run on their own tokio runtime, off the main thread, and
//! publish watched snapshots for the UI to mirror.

pub mod client;
pub mod connection;
pub mod launcher;
#[cfg(any(test, feature = "test-support"))]
pub mod memory;
pub mod rpc;
pub mod wire;

pub use client::{
	Client, Clients, ExplorerClient, FileOpsClient, LiveClient, SearchClient, SidebarClient,
	TagsClient, ThumbsClient,
};
pub use connection::{Connection, ConnectionState};
pub use launcher::{Failure, Target};
