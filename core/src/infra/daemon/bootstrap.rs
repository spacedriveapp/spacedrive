use std::path::PathBuf;
use std::sync::Arc;
use tracing::{info, warn};

use crate::infra::daemon::rpc::RpcServer;
use crate::Core;

/// Start a daemon server with a single Core instance. Without
/// `default_sources`, the launch pass a client starts leaves out the system
/// volume, the home folder and whole-drive maps.
pub async fn start_default_server(
	socket_addr: String,
	data_dir: PathBuf,
	enable_networking: bool,
	default_sources: bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
	// Initialize basic tracing with file logging first
	initialize_tracing_with_file_logging(&data_dir)?;

	// Before Core::new: library pools, watchers and the network endpoint open
	// descriptors under whatever limit the process has at that moment.
	#[cfg(unix)]
	raise_fd_limit();

	// Create a single Core instance
	let mut core = Core::new(data_dir.clone())
		.await
		.map_err(|e| format!("Failed to create core: {}", e))?;
	if !default_sources {
		core.context.startup_indexing.skip_default_sources();
	}

	// Initialize networking if enabled
	if enable_networking {
		core.init_networking()
			.await
			.map_err(|e| format!("Failed to initialize networking: {}", e))?;
	}

	let core = Arc::new(core);

	info!("Starting Spacedrive daemon");
	info!("Data directory: {:?}", data_dir);
	info!("Socket address: {}", socket_addr);
	info!("Networking enabled: {}", enable_networking);

	let mut server = RpcServer::new(socket_addr, core.clone());

	// Start the server, which will initialize event streaming
	server.start().await
}

/// Raises the soft file descriptor limit to the hard limit.
///
/// Watchers, stores and peer connections each hold descriptors, and a shell or
/// launchd starts the daemon at 256 to 8192. The hard limit is the most a
/// process may grant itself without privileges, so that is the target. macOS
/// reports an unlimited hard limit but refuses a soft limit above
/// kern.maxfilesperproc, so an unlimited hard limit falls back to 65536 and
/// then to OPEN_MAX (10240), which macOS always accepts. The warning stays
/// when the limit is still low after the attempt, raised or not.
#[cfg(unix)]
fn raise_fd_limit() {
	const LOW_WATER: libc::rlim_t = 10000;

	let mut limit = libc::rlimit {
		rlim_cur: 0,
		rlim_max: 0,
	};
	if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
		warn!(
			"Could not read the file descriptor limit: {}",
			std::io::Error::last_os_error()
		);
		return;
	}
	let before = limit.rlim_cur;
	let hard = if limit.rlim_max == libc::RLIM_INFINITY {
		"unlimited".to_string()
	} else {
		limit.rlim_max.to_string()
	};

	let mut targets = Vec::new();
	if limit.rlim_max != libc::RLIM_INFINITY {
		targets.push(limit.rlim_max);
	}
	targets.extend([65536, 10240]);

	for target in targets {
		if target <= before {
			break;
		}
		let raised = libc::rlimit {
			rlim_cur: target,
			rlim_max: limit.rlim_max,
		};
		if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) } == 0 {
			info!(
				"File descriptor limit raised from {} to {} (hard limit {})",
				before, target, hard
			);
			if target < LOW_WATER {
				warn!(
					"File descriptor limit is still low ({}); raise the hard limit or launchd NumberOfFiles",
					target
				);
			}
			return;
		}
	}

	if before < LOW_WATER {
		warn!(
			"File descriptor limit is low ({}) and could not be raised (hard limit {}); consider 'ulimit -n 65536' or a higher launchd NumberOfFiles",
			before, hard
		);
	} else {
		info!("File descriptor limit: {}", before);
	}
}

/// Initialize tracing with file logging to {data_dir}/logs/daemon.log
/// Supports multi-stream logging with per-stream filters
fn initialize_tracing_with_file_logging(
	data_dir: &PathBuf,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
	use crate::common::redact::RedactingWriter;
	use crate::config::AppConfig;
	use crate::infra::event::log_emitter::LogEventLayer;
	use std::sync::Once;
	use tracing_subscriber::{
		fmt, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter, Layer,
	};

	static INIT: Once = Once::new();
	let mut result: Result<(), Box<dyn std::error::Error + Send + Sync>> = Ok(());

	INIT.call_once(|| {
		// Ensure logs directory exists
		let logs_dir = data_dir.join("logs");
		if let Err(e) = std::fs::create_dir_all(&logs_dir) {
			result = Err(format!("Failed to create logs directory: {}", e).into());
			return;
		}

		// Load config to get logging streams
		let config = match AppConfig::load_from(data_dir) {
			Ok(c) => c,
			Err(e) => {
				warn!(
					"Failed to load config for logging streams: {}, using defaults",
					e
				);
				AppConfig::default_with_dir(data_dir.clone())
			}
		};

		// Set up main environment filter (for stdout and main daemon.log)
		let main_filter =
			std::env::var("RUST_LOG").unwrap_or_else(|_| config.logging.main_filter.clone());
		let max_file_bytes = config.logging.max_file_bytes;
		let max_files = config.logging.max_files;

		// Create bounded main daemon.log file appender
		let main_file_appender =
			match BoundedDailyAppender::new(&logs_dir, "daemon.log", max_file_bytes, max_files) {
				Ok(appender) => appender,
				Err(e) => {
					result = Err(format!("Failed to initialize daemon log file: {}", e).into());
					return;
				}
			};

		// Start building the subscriber with stdout and main file layers
		let mut layers = Vec::new();

		// Stdout layer with main filter
		layers.push(
			fmt::layer()
				.with_target(true)
				.with_thread_ids(true)
				.with_writer(|| RedactingWriter::new(std::io::stdout()))
				.with_filter(
					EnvFilter::try_from_default_env()
						.unwrap_or_else(|_| EnvFilter::new(&main_filter)),
				)
				.boxed(),
		);

		// Main daemon.log file layer with main filter
		layers.push(
			fmt::layer()
				.with_target(true)
				.with_thread_ids(true)
				.with_ansi(false)
				.with_writer(RedactingMakeWriter(main_file_appender))
				.with_filter(EnvFilter::new(&main_filter))
				.boxed(),
		);

		// Add custom log streams
		for stream in config.logging.streams.iter().filter(|s| s.enabled) {
			info!(
				"Configuring log stream: {} -> {} (filter: {})",
				stream.name, stream.file_name, stream.filter
			);

			let stream_appender = match BoundedDailyAppender::new(
				&logs_dir,
				&stream.file_name,
				max_file_bytes,
				max_files,
			) {
				Ok(appender) => appender,
				Err(e) => {
					warn!(
						"Failed to initialize log stream '{}' ({}): {}. Skipping stream.",
						stream.name, stream.file_name, e
					);
					continue;
				}
			};

			match EnvFilter::try_new(&stream.filter) {
				Ok(filter) => {
					layers.push(
						fmt::layer()
							.with_target(true)
							.with_thread_ids(true)
							.with_ansi(false)
							.with_writer(RedactingMakeWriter(stream_appender))
							.with_filter(filter)
							.boxed(),
					);
					info!("Log stream '{}' configured successfully", stream.name);
				}
				Err(e) => {
					warn!(
						"Failed to parse filter for log stream '{}': {}. Skipping stream.",
						stream.name, e
					);
				}
			}
		}

		// Set up layered subscriber with all streams plus the log event streaming layer.
		// If a tracing subscriber is already installed (e.g. when the daemon is embedded
		// inside sd-server which sets up its own basic subscriber first), fall back to
		// the existing one — losing the daemon's file logging is preferable to crashing.
		if let Err(e) = tracing_subscriber::registry()
			.with(layers)
			.with(LogEventLayer::new())
			.try_init()
		{
			eprintln!(
				"Note: daemon tracing setup skipped — a global subscriber is already \
				 installed by the host process. File logging to {}/daemon.log is disabled. \
				 Underlying error: {}",
				logs_dir.display(),
				e
			);
		}
	});

	result
}

/// Wraps a log file appender so every line it writes has URL credentials
/// redacted, whichever crate emitted the event.
struct RedactingMakeWriter<M>(M);

impl<'a, M> tracing_subscriber::fmt::MakeWriter<'a> for RedactingMakeWriter<M>
where
	M: tracing_subscriber::fmt::MakeWriter<'a>,
{
	type Writer = crate::common::redact::RedactingWriter<M::Writer>;

	fn make_writer(&'a self) -> Self::Writer {
		crate::common::redact::RedactingWriter::new(self.0.make_writer())
	}

	fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> Self::Writer {
		crate::common::redact::RedactingWriter::new(self.0.make_writer_for(meta))
	}
}

/// Daily rolling log writer with per-file size rotation and total file retention.
///
/// Active logs stay at `<logs_dir>/<prefix>.<YYYY-MM-DD>` so CLI log tailers find
/// them directly, while oversized intraday logs rotate cleanly and old files are pruned.
struct BoundedDailyAppender {
	state: Arc<std::sync::Mutex<BoundedLogState>>,
}

struct BoundedLogState {
	dir: PathBuf,
	prefix: String,
	max_file_bytes: u64,
	max_files: usize,
	current_date: chrono::NaiveDate,
	active_name: String,
	file: std::fs::File,
	bytes_written: u64,
}

impl BoundedDailyAppender {
	fn new(
		dir: &std::path::Path,
		prefix: &str,
		max_file_bytes: u64,
		max_files: usize,
	) -> std::io::Result<Self> {
		let max_files = max_files.max(1);
		let today = chrono::Utc::now().date_naive();
		let active_name = Self::daily_filename(prefix, today);
		let active_path = dir.join(&active_name);

		// Rotate an already-oversized active file on startup before appending more lines.
		if max_file_bytes > 0 {
			if let Ok(meta) = std::fs::metadata(&active_path) {
				if meta.len() >= max_file_bytes {
					Self::archive_file(dir, prefix, &active_name, today);
				}
			}
		}

		let file = Self::open_append(&active_path)?;
		let bytes_written = file.metadata().map(|m| m.len()).unwrap_or(0);
		Self::prune_old_files(dir, prefix, &active_name, max_files);

		Ok(Self {
			state: Arc::new(std::sync::Mutex::new(BoundedLogState {
				dir: dir.to_path_buf(),
				prefix: prefix.to_string(),
				max_file_bytes,
				max_files,
				current_date: today,
				active_name,
				file,
				bytes_written,
			})),
		})
	}

	fn daily_filename(prefix: &str, date: chrono::NaiveDate) -> String {
		format!("{}.{}", prefix, date.format("%Y-%m-%d"))
	}

	fn open_append(path: &std::path::Path) -> std::io::Result<std::fs::File> {
		std::fs::OpenOptions::new()
			.create(true)
			.append(true)
			.open(path)
	}

	fn archive_file(
		dir: &std::path::Path,
		prefix: &str,
		active_name: &str,
		date: chrono::NaiveDate,
	) {
		let src = dir.join(active_name);
		if !src.exists() {
			return;
		}
		let stamp = chrono::Utc::now().format("%H%M%S");
		let base = format!("{}.{}.{}", prefix, date.format("%Y-%m-%d"), stamp);
		let mut candidate = dir.join(&base);
		let mut seq = 1u32;
		while candidate.exists() {
			candidate = dir.join(format!("{}-{}", base, seq));
			seq += 1;
		}
		if let Err(e) = std::fs::rename(&src, &candidate) {
			// Fall back to truncation when rename fails so disk growth still stops.
			let _ = std::fs::OpenOptions::new()
				.write(true)
				.truncate(true)
				.open(&src);
			eprintln!("Failed to rotate log file {}: {}", src.display(), e);
		}
	}

	fn matches_prefix(name: &str, prefix: &str) -> bool {
		name == prefix
			|| name
				.strip_prefix(prefix)
				.is_some_and(|rest| rest.starts_with('.'))
	}

	fn prune_old_files(dir: &std::path::Path, prefix: &str, active_name: &str, max_files: usize) {
		let keep_others = max_files.saturating_sub(1);
		let Ok(entries) = std::fs::read_dir(dir) else {
			return;
		};

		let mut candidates: Vec<(std::time::SystemTime, String, PathBuf)> = entries
			.filter_map(|entry| entry.ok())
			.filter_map(|entry| {
				let path = entry.path();
				let meta = std::fs::symlink_metadata(&path).ok()?;
				if !meta.is_file() {
					return None;
				}
				let name = entry.file_name().into_string().ok()?;
				if name == active_name || !Self::matches_prefix(&name, prefix) {
					return None;
				}
				let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
				Some((modified, name, path))
			})
			.collect();

		if candidates.len() <= keep_others {
			return;
		}

		// Delete oldest archives first, leaving up to keep_others beside active_name.
		candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
		let to_remove = candidates.len() - keep_others;
		for (_, _, path) in candidates.into_iter().take(to_remove) {
			let _ = std::fs::remove_file(path);
		}
	}
}

impl BoundedLogState {
	fn archive_active(&mut self, date: chrono::NaiveDate) {
		use std::io::Write;
		let _ = self.file.flush();
		let stamp = chrono::Utc::now().format("%H%M%S");
		let base = format!("{}.{}.{}", self.prefix, date.format("%Y-%m-%d"), stamp);
		let mut candidate = self.dir.join(&base);
		let mut seq = 1u32;
		while candidate.exists() {
			candidate = self.dir.join(format!("{}-{}", base, seq));
			seq += 1;
		}
		let src = self.dir.join(&self.active_name);
		if std::fs::rename(&src, &candidate).is_err() {
			let _ = self.file.set_len(0);
		}
	}

	fn ensure_writable(&mut self, incoming_bytes: usize) -> std::io::Result<()> {
		use std::io::Write;
		let today = chrono::Utc::now().date_naive();
		if today != self.current_date {
			let _ = self.file.flush();
			self.current_date = today;
			self.active_name = BoundedDailyAppender::daily_filename(&self.prefix, today);
			self.file = BoundedDailyAppender::open_append(&self.dir.join(&self.active_name))?;
			self.bytes_written = self.file.metadata().map(|m| m.len()).unwrap_or(0);
			BoundedDailyAppender::prune_old_files(
				&self.dir,
				&self.prefix,
				&self.active_name,
				self.max_files,
			);
		}

		if self.max_file_bytes > 0
			&& self.bytes_written > 0
			&& (self.bytes_written >= self.max_file_bytes
				|| self.bytes_written.saturating_add(incoming_bytes as u64) > self.max_file_bytes)
		{
			self.archive_active(today);
			self.file = BoundedDailyAppender::open_append(&self.dir.join(&self.active_name))?;
			self.bytes_written = self.file.metadata().map(|m| m.len()).unwrap_or(0);
			BoundedDailyAppender::prune_old_files(
				&self.dir,
				&self.prefix,
				&self.active_name,
				self.max_files,
			);
		}

		Ok(())
	}
}

struct BoundedLogWriter {
	state: Arc<std::sync::Mutex<BoundedLogState>>,
}

fn utf8_lead_width(byte: u8) -> usize {
	match byte {
		0xC2..=0xDF => 2,
		0xE0..=0xEF => 3,
		0xF0..=0xF4 => 4,
		_ => 0,
	}
}

fn utf8_safe_chunk_len(slice: &[u8], cap: usize) -> usize {
	if slice.len() <= cap {
		return slice.len();
	}
	// Back up off a trailing partial UTF-8 sequence so splits never leave an
	// archive ending or the next active log starting with orphaned continuation bytes.
	let mut end = cap;
	while end > 0 && (slice[end] & 0xC0) == 0x80 && cap - end < 4 {
		end -= 1;
	}
	if end < cap {
		let char_width = utf8_lead_width(slice[end]);
		if char_width > 0 && end + char_width > cap {
			if end > 0 {
				return end;
			}
			// Cap is smaller than this single leading UTF-8 codepoint; write it
			// intact into an empty file rather than splitting mid-character.
			return char_width.min(slice.len());
		}
	}
	cap
}

impl std::io::Write for BoundedLogWriter {
	fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
		if buf.is_empty() {
			return Ok(0);
		}
		let mut state = self
			.state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		let mut offset = 0usize;
		while offset < buf.len() {
			state.ensure_writable(buf.len() - offset)?;
			let chunk = if state.max_file_bytes > 0 {
				let remaining = state.max_file_bytes.saturating_sub(state.bytes_written);
				let cap = usize::try_from(remaining).unwrap_or(usize::MAX).max(1);
				let chunk_len = utf8_safe_chunk_len(&buf[offset..], cap);
				&buf[offset..offset + chunk_len]
			} else {
				&buf[offset..]
			};
			let written = state.file.write(chunk)?;
			if written == 0 {
				break;
			}
			state.bytes_written = state.bytes_written.saturating_add(written as u64);
			offset += written;
		}
		Ok(offset)
	}

	fn flush(&mut self) -> std::io::Result<()> {
		let mut state = self
			.state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		state.file.flush()
	}
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for BoundedDailyAppender {
	type Writer = BoundedLogWriter;

	fn make_writer(&'a self) -> Self::Writer {
		BoundedLogWriter {
			state: Arc::clone(&self.state),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::RedactingMakeWriter;
	use std::io::Write;
	use std::sync::{Arc, Mutex};

	#[derive(Clone, Default)]
	struct Captured(Arc<Mutex<Vec<u8>>>);

	impl Write for Captured {
		fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
			self.0.lock().unwrap().extend_from_slice(buf);
			Ok(buf.len())
		}

		fn flush(&mut self) -> std::io::Result<()> {
			Ok(())
		}
	}

	#[test]
	fn log_file_lines_have_url_credentials_redacted() {
		let captured = Captured::default();
		let sink = captured.clone();
		let subscriber = tracing_subscriber::fmt()
			.with_ansi(false)
			.with_writer(RedactingMakeWriter(move || sink.clone()))
			.finish();

		tracing::subscriber::with_default(subscriber, || {
			tracing::info!(
				"Mounts SMB share at {}",
				"smb://spacedrive:0123abcd@127.0.0.1:50123/spacedrive"
			);
			tracing::warn!(
				url = "smb://alice:hunter2@nas.example/media",
				"mount failed"
			);
			tracing::info!("share at smb://spacedrive:pa'ssword@127.0.0.1:1/spacedrive");
		});

		let output = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
		assert!(
			output.contains("smb://***@127.0.0.1:50123/spacedrive"),
			"{output}"
		);
		assert!(output.contains("smb://***@nas.example/media"), "{output}");
		assert!(!output.contains("0123abcd"), "{output}");
		assert!(!output.contains("hunter2"), "{output}");
		assert!(!output.contains("alice"), "{output}");
		assert!(!output.contains("ssword"), "{output}");
	}

	#[test]
	fn bounded_daily_appender_splits_oversized_single_write_and_caps_files() {
		use super::BoundedDailyAppender;
		use tracing_subscriber::fmt::MakeWriter;

		let dir = tempfile::tempdir().unwrap();
		let appender = BoundedDailyAppender::new(dir.path(), "daemon.log", 1024, 3).unwrap();
		let payload = vec![b'x'; 1536];
		appender.make_writer().write_all(&payload).unwrap();

		let mut files: Vec<_> = std::fs::read_dir(dir.path())
			.unwrap()
			.filter_map(|e| e.ok())
			.collect();
		assert!(
			files.len() <= 3,
			"expected at most 3 files, got {}",
			files.len()
		);
		let total_bytes: u64 = files
			.drain(..)
			.map(|entry| {
				let len = entry.metadata().unwrap().len();
				assert!(len <= 1024, "log file exceeded 1024 bytes: {len}");
				len
			})
			.sum();
		assert_eq!(total_bytes, 1536);
	}

	#[test]
	fn bounded_daily_appender_never_splits_multibyte_utf8_across_rotations() {
		use super::BoundedDailyAppender;
		use tracing_subscriber::fmt::MakeWriter;

		let dir = tempfile::tempdir().unwrap();
		let appender = BoundedDailyAppender::new(dir.path(), "daemon.log", 1024, 4).unwrap();
		let mut payload = "a".repeat(1023);
		payload.push('é');
		payload.push_str("\nnext valid line\n");
		appender
			.make_writer()
			.write_all(payload.as_bytes())
			.unwrap();

		let mut combined = String::new();
		let mut entries: Vec<_> = std::fs::read_dir(dir.path())
			.unwrap()
			.filter_map(|e| e.ok())
			.collect();
		entries.sort_by_key(|e| e.file_name());
		assert_eq!(entries.len(), 2);

		for entry in entries {
			let bytes = std::fs::read(entry.path()).unwrap();
			assert!(bytes.len() <= 1024);
			let text =
				std::str::from_utf8(&bytes).expect("rotated log segment must remain valid UTF-8");
			combined.push_str(text);
		}
		assert_eq!(combined.len(), payload.len());
		assert!(combined.contains("é\nnext valid line\n"));
	}

	#[test]
	fn bounded_daily_appender_keeps_utf8_intact_with_tiny_cap() {
		use super::BoundedDailyAppender;
		use tracing_subscriber::fmt::MakeWriter;

		let dir = tempfile::tempdir().unwrap();
		let appender = BoundedDailyAppender::new(dir.path(), "daemon.log", 2, 8).unwrap();
		appender.make_writer().write_all("🎉éa".as_bytes()).unwrap();

		let mut entries: Vec<_> = std::fs::read_dir(dir.path())
			.unwrap()
			.filter_map(|e| e.ok())
			.collect();
		entries.sort_by_key(|e| e.file_name());
		assert!(!entries.is_empty());
		for entry in entries {
			let bytes = std::fs::read(entry.path()).unwrap();
			assert!(
				std::str::from_utf8(&bytes).is_ok(),
				"segment {:?} contained split UTF-8: {:?}",
				entry.file_name(),
				bytes
			);
		}
	}
}
