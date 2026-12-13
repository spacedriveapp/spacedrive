//! Application configuration

use super::{default_data_dir, Preferences};
use crate::config::migration::Migrate;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use tracing::{info, warn};

/// Main application configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
	/// Config schema version
	pub version: u32,

	/// Data directory path
	pub data_dir: PathBuf,

	/// Logging level
	pub log_level: String,

	/// Whether telemetry is enabled
	pub telemetry_enabled: bool,

	/// User preferences
	pub preferences: Preferences,

	/// Job logging configuration
	#[serde(default)]
	pub job_logging: JobLoggingConfig,

	/// Service configuration
	#[serde(default)]
	pub services: ServiceConfig,

	/// Daemon logging configuration with multi-stream support
	#[serde(default)]
	pub logging: LoggingConfig,

	/// Proxy pairing configuration
	#[serde(default)]
	pub proxy_pairing: ProxyPairingConfig,

	/// Mounted-source behaviour
	#[serde(default)]
	pub mounts: MountsConfig,

	/// Replica transfers to and from paired devices
	#[serde(default)]
	pub replication: ReplicationConfig,

	/// Library backup and restore
	#[serde(default)]
	pub backup: BackupConfig,

	/// The agent MCP endpoint
	#[serde(default)]
	pub agent_mcp: AgentMcpConfig,

	/// Registered clients and their consent to roots
	#[serde(default)]
	pub agent_bindings: AgentBindingsConfig,
}

/// Registered clients, such as agent harnesses, that present a credential on
/// the daemon socket and need the owner's consent for each root they use.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentBindingsConfig {
	/// Whether the daemon registers clients and accepts their credentials.
	/// Off until the user turns it on. With it off a connection that presents
	/// a client credential is refused.
	#[serde(default)]
	pub enabled: bool,
}

/// Settings for the agent MCP endpoint, which serves grant holders a
/// read-only tool set over streamable HTTP.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentMcpConfig {
	/// Whether the daemon serves the endpoint. Off until the user turns it on.
	#[serde(default)]
	pub enabled: bool,
	/// The address to listen on. Loopback unless the user names another IP;
	/// a non-loopback address also needs `tls_cert` and `tls_key`.
	#[serde(default = "default_agent_mcp_listen")]
	pub listen: String,
	/// PEM certificate chain served when TLS is on. Needs `tls_key`.
	#[serde(default)]
	pub tls_cert: Option<PathBuf>,
	/// PEM private key for `tls_cert`.
	#[serde(default)]
	pub tls_key: Option<PathBuf>,
	/// Names clients may send in Host on a non-loopback listener, besides the
	/// bound IP, such as the name in the certificate.
	#[serde(default)]
	pub host_names: Vec<String>,
	/// Bytes the space endpoint's block reads may return per grant per
	/// hour. Must be greater than 0.
	#[serde(default = "default_agent_mcp_block_bytes_per_hour")]
	pub block_bytes_per_hour: u64,
	/// Whether a thin mount client on this machine may write back through
	/// the space endpoint. Writes still need a writable grant and a direct
	/// loopback request, so a network listener stays read-only.
	#[serde(default)]
	pub mount_writes: bool,
}

fn default_agent_mcp_listen() -> String {
	crate::service::agent_mcp::DEFAULT_LISTEN.to_string()
}

fn default_agent_mcp_block_bytes_per_hour() -> u64 {
	crate::service::agent_mcp::DEFAULT_BLOCK_BYTES_PER_HOUR
}

impl Default for AgentMcpConfig {
	fn default() -> Self {
		Self {
			enabled: false,
			listen: default_agent_mcp_listen(),
			tls_cert: None,
			tls_key: None,
			host_names: Vec::new(),
			block_bytes_per_hour: default_agent_mcp_block_bytes_per_hour(),
			mount_writes: false,
		}
	}
}

/// Settings for library backup and restore.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupConfig {
	/// How many displaced copies `restore --replace` keeps per library
	/// under `restore-trash/`, newest first. A successful restore prunes
	/// the older ones; the copy that restore just parked is always kept,
	/// even at zero, so a bad restore can still be undone by hand.
	#[serde(default = "default_restore_trash_keep")]
	pub restore_trash_keep: u32,
	/// Whether spaces may be backed up into encrypted drives
	/// (`backup.create`, `backup.run`). Off by default while the drive
	/// format and key custody are under review.
	#[serde(default)]
	pub drives_enabled: bool,
	/// Whether the Spacedrive Cloud ops (`backup.cloud.*`) are available.
	/// Off by default while most of the server's routes are unbuilt.
	#[serde(default)]
	pub cloud_enabled: bool,
	/// The Spacedrive Cloud server origin. There is no default, so no build
	/// reaches a server nobody configured.
	#[serde(default)]
	pub cloud_origin: Option<String>,
}

fn default_restore_trash_keep() -> u32 {
	2
}

impl Default for BackupConfig {
	fn default() -> Self {
		Self {
			restore_trash_keep: default_restore_trash_keep(),
			drives_enabled: false,
			cloud_enabled: false,
			cloud_origin: None,
		}
	}
}

/// Settings for the source replicas exchanged with paired devices.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReplicationConfig {
	/// Ceiling on replica bytes moved per second, serving and fetching
	/// combined. Zero is unlimited. An initial replica runs to gigabytes
	/// and starts on its own when a device connects, so a metered link
	/// needs this set before pairing.
	#[serde(default)]
	pub max_bytes_per_sec: u64,
	/// Whether this device fetches replicas at all. Paused, it starts no
	/// transfer and stops any in flight, keeping the partial file; it still
	/// serves its own sources to peers.
	#[serde(default)]
	pub paused: bool,
}

/// Settings for sources served as a mounted drive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MountsConfig {
	/// Ceiling on the on-disk block cache. The cache is rebuildable, so
	/// lowering this only costs refetching; it never loses anything.
	#[serde(default = "default_cache_max_bytes")]
	pub cache_max_bytes: u64,
	/// Allow FUSE mounts on Linux. Off by default: a mount shows every
	/// source to any process running as the daemon's user.
	#[serde(default)]
	pub fuse_enabled: bool,
	/// Allow localhost NFS mounts. Off by default: NFSv3 has no real
	/// authentication. A per-mount export path and tagged file handles keep
	/// other local users out, but one who reads the export path from the
	/// process list while the mount starts can attach first (threat model F7).
	#[serde(default)]
	pub nfs_enabled: bool,
}

fn default_cache_max_bytes() -> u64 {
	8 * 1024 * 1024 * 1024
}

impl Default for MountsConfig {
	fn default() -> Self {
		Self {
			cache_max_bytes: default_cache_max_bytes(),
			fuse_enabled: false,
			nfs_enabled: false,
		}
	}
}

/// Configuration for core services
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceConfig {
	/// Whether networking is enabled
	pub networking_enabled: bool,

	/// Whether volume monitoring is enabled
	pub volume_monitoring_enabled: bool,

	/// Whether filesystem watcher is enabled
	pub fs_watcher_enabled: bool,

	/// Whether statistics listener is enabled
	#[serde(default = "default_true")]
	pub statistics_listener_enabled: bool,
}

fn default_true() -> bool {
	true
}

impl Default for ServiceConfig {
	fn default() -> Self {
		Self {
			networking_enabled: true,
			volume_monitoring_enabled: true,
			fs_watcher_enabled: true,
			statistics_listener_enabled: true,
		}
	}
}

/// Configuration for job-specific logging
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobLoggingConfig {
	/// Whether job logging is enabled
	pub enabled: bool,

	/// Directory for job logs (relative to data_dir)
	pub log_directory: String,

	/// Maximum log file size in bytes (0 = unlimited)
	pub max_file_size: u64,

	/// Whether to include debug logs
	pub include_debug: bool,

	/// Whether to create log files for ephemeral (non-persistent) jobs
	#[serde(default)]
	pub log_ephemeral_jobs: bool,
}

impl Default for JobLoggingConfig {
	fn default() -> Self {
		Self {
			enabled: true,
			log_directory: "job_logs".to_string(),
			max_file_size: 10 * 1024 * 1024, // 10MB default
			include_debug: false,
			log_ephemeral_jobs: false,
		}
	}
}

/// Configuration for a single log stream
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogStreamConfig {
	/// Name of the log stream
	pub name: String,

	/// Output file name (relative to logs directory)
	pub file_name: String,

	/// RUST_LOG-style filter for this stream
	/// Examples:
	/// - "sd_core::service::watcher=debug" - all watcher logs at debug+
	/// - "sd_core::infra::event=trace" - event system at trace level
	/// - "sd_core::service::watcher=debug,sd_core::service::watcher::platform=trace" - multiple targets
	pub filter: String,

	/// Whether this stream is enabled
	pub enabled: bool,
}

/// Configuration for daemon-level logging with multiple streams
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoggingConfig {
	/// Main daemon log filter (used for daemon.log and stdout)
	pub main_filter: String,

	/// Additional log streams with custom filters
	#[serde(default)]
	pub streams: Vec<LogStreamConfig>,

	/// Maximum size in bytes for a single log file before intraday rotation
	#[serde(default = "default_max_log_file_bytes")]
	pub max_file_bytes: u64,

	/// Maximum number of log files retained per stream across days and rotations
	#[serde(default = "default_max_log_files")]
	pub max_files: usize,
}

fn default_max_log_file_bytes() -> u64 {
	50 * 1024 * 1024
}

fn default_max_log_files() -> usize {
	7
}

/// Proxy pairing configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyPairingConfig {
	/// Automatically accept vouches from trusted devices
	pub auto_accept_vouched: bool,
	/// Automatically vouch new devices to all paired devices
	pub auto_vouch_to_all: bool,
	/// Maximum age of vouch signatures in seconds
	pub vouch_signature_max_age: u64,
	/// Timeout for proxy confirmation in seconds
	pub vouch_response_timeout: u64,
	/// Maximum retries for queued vouches
	pub vouch_queue_retry_limit: u32,
}

impl Default for ProxyPairingConfig {
	fn default() -> Self {
		Self {
			auto_accept_vouched: true,
			auto_vouch_to_all: false,
			vouch_signature_max_age: 300,
			vouch_response_timeout: 60,
			vouch_queue_retry_limit: 5,
		}
	}
}

/// The source store crate logs its schema migrations, so the default filter
/// names it beside core: an upgrade that rebuilds a store should say so.
const DEFAULT_MAIN_FILTER: &str = "sd_core=info,sd_store=info,spacedrive=info";

/// The default filter before `sd_store` was added, replaced on migration only
/// when the user never changed it.
const PREVIOUS_MAIN_FILTER: &str = "sd_core=info,spacedrive=info";

impl Default for LoggingConfig {
	fn default() -> Self {
		Self {
			main_filter: DEFAULT_MAIN_FILTER.to_string(),
			streams: vec![],
			max_file_bytes: default_max_log_file_bytes(),
			max_files: default_max_log_files(),
		}
	}
}

impl AppConfig {
	/// Load configuration from the default location
	pub fn load() -> Result<Self> {
		let data_dir = default_data_dir()?;
		Self::load_from(&data_dir)
	}

	/// Load configuration from a specific data directory
	pub fn load_from(data_dir: &PathBuf) -> Result<Self> {
		let config_path = data_dir.join("spacedrive.json");

		if config_path.exists() {
			info!("Loading config from {:?}", config_path);
			let json = fs::read_to_string(&config_path)?;
			let mut config: AppConfig = serde_json::from_str(&json)?;

			// Update data_dir if it doesn't match the current directory
			// This handles iOS container changes during development
			if config.data_dir != *data_dir {
				info!(
					"Updating config data_dir from {:?} to {:?}",
					config.data_dir, data_dir
				);
				config.data_dir = data_dir.clone();
				config.save()?;
			}

			// Apply migrations if needed
			if config.version < Self::target_version() {
				info!(
					"Migrating config from v{} to v{}",
					config.version,
					Self::target_version()
				);
				config.migrate()?;
				config.save()?;
			}

			Ok(config)
		} else {
			warn!("No config found, creating default at {:?}", config_path);
			let config = Self::default_with_dir(data_dir.clone());
			config.save()?;
			Ok(config)
		}
	}

	/// Load or create configuration
	pub fn load_or_create(data_dir: &PathBuf) -> Result<Self> {
		Self::load_from(data_dir).or_else(|_| {
			let config = Self::default_with_dir(data_dir.clone());
			config.save()?;
			Ok(config)
		})
	}

	/// Create default configuration with specific data directory
	pub fn default_with_dir(data_dir: PathBuf) -> Self {
		Self {
			version: Self::target_version(),
			data_dir,
			log_level: "info".to_string(),
			telemetry_enabled: true,
			preferences: Preferences::default(),
			job_logging: JobLoggingConfig::default(),
			services: ServiceConfig::default(),
			logging: LoggingConfig::default(),
			proxy_pairing: ProxyPairingConfig::default(),
			mounts: MountsConfig::default(),
			replication: ReplicationConfig::default(),
			backup: BackupConfig::default(),
			agent_mcp: AgentMcpConfig::default(),
			agent_bindings: AgentBindingsConfig::default(),
		}
	}

	/// Save configuration to disk
	pub fn save(&self) -> Result<()> {
		// Ensure directory exists
		fs::create_dir_all(&self.data_dir)?;

		let config_path = self.data_dir.join("spacedrive.json");
		let json = serde_json::to_string_pretty(self)?;
		fs::write(&config_path, json)?;
		info!("Saved config to {:?}", config_path);
		Ok(())
	}

	/// Get the path for logs directory
	pub fn logs_dir(&self) -> PathBuf {
		self.data_dir.join("logs")
	}

	/// Get the path for libraries directory
	pub fn libraries_dir(&self) -> PathBuf {
		self.data_dir.join("libraries")
	}

	/// Ensure all required directories exist
	///
	/// Note: On iOS, create_dir_all() can fail with "Operation not permitted" due to sandboxing
	/// restrictions, even on new directories. We skip directory creation on iOS since directories
	/// are created properly during first run and maintained by the system.
	pub fn ensure_directories(&self) -> Result<()> {
		#[cfg(target_os = "ios")]
		{
			// On iOS, skip directory creation to avoid sandboxing permission errors
			// Directories are created during first run and maintained by iOS
			return Ok(());
		}

		#[cfg(not(target_os = "ios"))]
		{
			fs::create_dir_all(&self.data_dir)?;
			fs::create_dir_all(self.logs_dir())?;
			fs::create_dir_all(self.libraries_dir())?;
			// Job logs are now stored per-library
		}

		Ok(())
	}
}

impl Default for AppConfig {
	fn default() -> Self {
		let data_dir = default_data_dir().unwrap_or_else(|_| PathBuf::from("."));
		Self::default_with_dir(data_dir)
	}
}

impl Migrate for AppConfig {
	fn current_version(&self) -> u32 {
		self.version
	}

	fn target_version() -> u32 {
		7
	}

	fn migrate(&mut self) -> Result<()> {
		match self.version {
			0 => {
				// Future migration from v0 to v1 would go here
				self.version = 1;
				self.migrate() // Continue migration chain
			}
			1 => {
				// Migration from v1 to v2: Add job logging config
				self.job_logging = JobLoggingConfig::default();
				self.version = 2;
				self.migrate()
			}
			2 => {
				// Migration from v2 to v3: Add service configuration and remove P2P config
				self.services = ServiceConfig::default();
				self.version = 3;
				self.migrate()
			}
			3 => {
				// Migration from v3 to v4: Add multi-stream logging configuration
				self.logging = LoggingConfig::default();
				self.version = 4;
				self.migrate()
			}
			4 => {
				// Migration from v4 to v5: Add proxy pairing configuration
				self.proxy_pairing = ProxyPairingConfig::default();
				self.version = 5;
				self.migrate()
			}
			5 => {
				self.version = 6;
				self.migrate()
			}
			6 => {
				if self.logging.main_filter == PREVIOUS_MAIN_FILTER {
					self.logging.main_filter = DEFAULT_MAIN_FILTER.to_string();
				}
				self.version = 7;
				self.migrate()
			}
			7 => Ok(()),
			v => Err(anyhow!("Unknown config version: {}", v)),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn an_unchanged_filter_gains_the_store_target() {
		let mut config = AppConfig::default_with_dir(PathBuf::from("/tmp/sd-config-test"));
		config.version = 6;
		config.logging.main_filter = PREVIOUS_MAIN_FILTER.to_string();
		config.migrate().unwrap();
		assert_eq!(config.version, 7);
		assert_eq!(config.logging.main_filter, DEFAULT_MAIN_FILTER);
	}

	#[test]
	fn a_custom_filter_is_kept() {
		let mut config = AppConfig::default_with_dir(PathBuf::from("/tmp/sd-config-test"));
		config.version = 6;
		config.logging.main_filter = "sd_core=debug".to_string();
		config.migrate().unwrap();
		assert_eq!(config.version, 7);
		assert_eq!(config.logging.main_filter, "sd_core=debug");
	}

	#[test]
	fn an_old_config_migrates_to_the_target_in_one_pass() {
		let mut config = AppConfig::default_with_dir(PathBuf::from("/tmp/sd-config-test"));
		config.version = 3;
		config.migrate().unwrap();
		assert_eq!(config.version, AppConfig::target_version());
		assert_eq!(config.logging.main_filter, DEFAULT_MAIN_FILTER);
	}
}
