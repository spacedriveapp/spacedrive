//! Socket address derivation for daemon instances. The rule lives in
//! `sd-core-types` so clients that do not link core apply it identically.

pub use sd_core_types::addr::{daemon_socket_addr, instance_data_dir, parse_listen_addr};
