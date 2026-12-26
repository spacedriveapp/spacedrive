//! # Daemon diagnostic logs
//!
//! The main log rolls on size and at midnight UTC. The appender and CLI use
//! the same filename rules so the CLI can find retained segments.

use std::{
	fs::{self, File, OpenOptions},
	io::{self, Write},
	path::{Path, PathBuf},
	sync::Mutex,
	time::{Duration, Instant},
};

use chrono::{NaiveDate, Utc};
use tracing_subscriber::fmt::MakeWriter;

const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
const MAX_FILES: usize = 5;
const TRUNCATED: &[u8] = b" [truncated]\n";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct SegmentId {
	day: NaiveDate,
	part: u64,
}

impl SegmentId {
	fn parse(name: &str) -> Option<Self> {
		let dated = name.strip_prefix("daemon.log.")?;
		let (date, part) = match dated.split_once(".part-") {
			Some((date, part)) => {
				if part.starts_with('0') || !part.bytes().all(|byte| byte.is_ascii_digit()) {
					return None;
				}
				(date, part.parse().ok()?)
			}
			None => (dated, 0),
		};
		let day = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
		(day.format("%Y-%m-%d").to_string() == date).then_some(Self { day, part })
	}
}

struct LogFile {
	id: SegmentId,
	path: PathBuf,
}

fn log_files(directory: &Path) -> io::Result<Vec<LogFile>> {
	let entries = match fs::read_dir(directory) {
		Ok(entries) => entries,
		Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
		Err(error) => return Err(error),
	};
	let mut files = Vec::new();
	for entry in entries {
		let entry = entry?;
		let Some(id) = entry.file_name().to_str().and_then(SegmentId::parse) else {
			continue;
		};
		match entry.file_type() {
			Ok(kind) if kind.is_file() => files.push(LogFile {
				id,
				path: entry.path(),
			}),
			Ok(_) => {}
			Err(error) if error.kind() == io::ErrorKind::NotFound => {}
			Err(error) => return Err(error),
		}
	}
	files.sort_unstable_by_key(|file| std::cmp::Reverse(file.id));
	Ok(files)
}

/// Finds files for the latest daemon log day, newest segment first.
///
/// The directory is the daemon's resolved data directory joined with `logs`.
/// Older installations can have a single dated file or an undated legacy log.
pub fn daemon_log_paths(directory: &Path) -> io::Result<Vec<PathBuf>> {
	let files = log_files(directory)?;
	let today = Utc::now().date_naive();
	let today_file = files.iter().find(|file| file.id.day == today);
	let newest = today_file.or_else(|| files.first());
	let modified = |path: &Path| fs::metadata(path).and_then(|file| file.modified()).ok();
	if today_file.is_none() {
		let undated = directory.join("daemon.log");
		if undated.is_file()
			&& (files.iter().all(|file| file.id.part == 0)
				|| modified(&undated) > newest.and_then(|file| modified(&file.path)))
		{
			return Ok(vec![undated]);
		}
	}
	let Some(newest) = newest else {
		return Ok(Vec::new());
	};
	let day = newest.id.day;
	let managed = newest.id.part > 0;
	if managed {
		// A rollback can resume writing the unnumbered daily file on the same day.
		let legacy_id = SegmentId { day, part: 0 };
		if let Some(legacy) = files
			.iter()
			.find(|file| file.id == legacy_id && modified(&file.path) > modified(&newest.path))
		{
			return Ok(vec![legacy.path.clone()]);
		}
	}
	Ok(files
		.into_iter()
		.filter(|file| file.id.day == day && (!managed || file.id.part > 0))
		.map(|file| file.path)
		.collect())
}

pub(super) struct DaemonLog(Mutex<LogState>);

impl DaemonLog {
	pub(super) fn new(directory: PathBuf) -> Self {
		Self::with_limits(directory, MAX_FILE_BYTES, MAX_FILES)
	}

	pub(super) fn with_limits(directory: PathBuf, max_bytes: usize, max_files: usize) -> Self {
		Self(Mutex::new(LogState {
			directory,
			max_bytes,
			max_files,
			directory_lock: None,
			active: None,
			retry_at: None,
		}))
	}
}

impl<'a> MakeWriter<'a> for DaemonLog {
	type Writer = &'a Self;

	fn make_writer(&'a self) -> Self::Writer {
		self
	}
}

impl Write for &DaemonLog {
	fn write(&mut self, record: &[u8]) -> io::Result<usize> {
		let mut state = self
			.0
			.lock()
			.map_err(|_| io::Error::other("daemon log lock poisoned"))?;
		let now = Instant::now();
		if state.retry_at.is_some_and(|retry_at| now < retry_at) {
			return Ok(record.len());
		}
		if let Err(error) = state.write_record(Utc::now().date_naive(), record) {
			// A full disk can otherwise trigger a directory scan and stderr write
			// for every event. Stdout and the live log stream remain available.
			let directory = state.retry_at.is_none().then(|| state.directory.clone());
			state.retry_at = Some(now + Duration::from_secs(5));
			drop(state);
			if let Some(directory) = directory {
				let _ = writeln!(
					io::stderr(),
					"Could not write daemon logs in {}: {error}",
					directory.display()
				);
			}
			return Err(error);
		}
		state.retry_at = None;
		Ok(record.len())
	}

	fn flush(&mut self) -> io::Result<()> {
		// File writes are already unbuffered.
		Ok(())
	}
}

struct ActiveLog {
	id: SegmentId,
	file: File,
	bytes: usize,
}

struct LogState {
	directory: PathBuf,
	max_bytes: usize,
	max_files: usize,
	directory_lock: Option<File>,
	active: Option<ActiveLog>,
	retry_at: Option<Instant>,
}

impl LogState {
	fn write_record(&mut self, day: NaiveDate, record: &[u8]) -> io::Result<()> {
		let truncated;
		let record = if record.len() > self.max_bytes {
			let end = self.max_bytes - TRUNCATED.len();
			let end = std::str::from_utf8(record).map_or(end, |text| text.floor_char_boundary(end));
			truncated = [&record[..end], TRUNCATED].concat();
			&truncated
		} else {
			record
		};

		if self.active.as_ref().is_none_or(|active| {
			active.id.day != day || record.len() > self.max_bytes - active.bytes
		}) {
			self.active = Some(self.open_segment(day)?);
		}
		let active = self.active.as_mut().expect("a log segment was opened");
		if let Err(error) = active.file.write_all(record) {
			// A partial write may have reached disk. Start a fresh segment on
			// retry so neither size accounting nor line boundaries depend on it.
			self.active = None;
			return Err(error);
		}
		active.bytes += record.len();
		Ok(())
	}

	fn open_segment(&mut self, day: NaiveDate) -> io::Result<ActiveLog> {
		if self.directory_lock.is_none() {
			// Keep the lock in place so competing processes always open the same
			// file, and take it only when the installed subscriber writes.
			let lock = OpenOptions::new()
				.read(true)
				.write(true)
				.create(true)
				.truncate(false)
				.open(self.directory.join("daemon.log.lock"))?;
			lock.try_lock()?;
			self.directory_lock = Some(lock);
		}

		let files = log_files(&self.directory)?;
		let mut part = files
			.iter()
			.find(|file| file.id.day == day)
			.map_or(0, |file| file.id.part);
		let active_id = self.active.as_ref().map(|active| active.id);
		// Reserve space for the new file and keep the open file out of pruning.
		let mut remaining = self.max_files - 1 - usize::from(active_id.is_some());
		for file in files.iter().filter(|file| file.id.part > 0) {
			if Some(file.id) == active_id {
				continue;
			}
			let metadata = match fs::symlink_metadata(&file.path) {
				Ok(metadata) => metadata,
				Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
				Err(error) => return Err(error),
			};
			if !metadata.is_file() {
				continue;
			}
			if remaining > 0 && metadata.len() <= self.max_bytes as u64 {
				remaining -= 1;
			} else if let Err(error) = fs::remove_file(&file.path) {
				if error.kind() != io::ErrorKind::NotFound {
					return Err(error);
				}
			}
		}

		loop {
			part = part
				.checked_add(1)
				.ok_or_else(|| io::Error::other("daemon log segment number exhausted"))?;
			let path = self.directory.join(format!("daemon.log.{day}.part-{part}"));
			match OpenOptions::new().write(true).create_new(true).open(&path) {
				Ok(file) => {
					return Ok(ActiveLog {
						id: SegmentId { day, part },
						file,
						bytes: 0,
					});
				}
				// Skip a reserved name occupied by a directory or link without
				// opening or removing it.
				Err(error)
					if error.kind() == io::ErrorKind::AlreadyExists
						|| fs::symlink_metadata(path).is_ok() => {}
				Err(error) => return Err(error),
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn rollover_and_restart_preserve_legacy_logs_and_unrelated_paths() {
		let dir = tempfile::tempdir().unwrap();
		let day = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
		let next_day = day.succ_opt().unwrap();
		let names = [
			"daemon.log.2026-12-04",
			"daemon.log",
			"daemon.log.notes",
			"watcher.log.2026-12-04",
		];
		for name in names {
			fs::write(dir.path().join(name), [b'x'; 200]).unwrap();
		}
		let reserved = dir.path().join("daemon.log.2026-12-04.part-1");
		fs::create_dir(&reserved).unwrap();
		let oversized = dir.path().join("daemon.log.2026-12-03.part-1");
		fs::write(&oversized, [b'x'; 200]).unwrap();

		let mut state = DaemonLog::with_limits(dir.path().into(), 64, 3)
			.0
			.into_inner()
			.unwrap();
		state.write_record(day, b"before midnight\n").unwrap();
		assert_eq!(state.active.as_ref().unwrap().id.part, 2);
		assert!(!oversized.exists());
		state.write_record(next_day, b"after midnight\n").unwrap();
		assert_eq!(state.active.as_ref().unwrap().id.day, next_day);
		assert_eq!(state.active.as_ref().unwrap().id.part, 1);
		state.directory_lock.as_ref().unwrap().unlock().unwrap();
		drop(state);

		let mut restarted = DaemonLog::with_limits(dir.path().into(), 64, 3)
			.0
			.into_inner()
			.unwrap();
		let mut other = DaemonLog::with_limits(dir.path().into(), 64, 3)
			.0
			.into_inner()
			.unwrap();
		other.write_record(next_day, b"other writer\n").unwrap();
		assert_eq!(
			restarted
				.write_record(next_day, b"restarted\n")
				.unwrap_err()
				.kind(),
			io::ErrorKind::WouldBlock
		);
		other.directory_lock.as_ref().unwrap().unlock().unwrap();
		drop(other);
		restarted.write_record(next_day, b"restarted\n").unwrap();
		assert_eq!(restarted.active.as_ref().unwrap().id.part, 3);
		assert!(!dir.path().join("daemon.log.2026-12-04.part-2").exists());
		assert!(reserved.is_dir());
		for name in names {
			assert_eq!(fs::read(dir.path().join(name)).unwrap(), [b'x'; 200]);
		}
	}

	#[test]
	fn an_oversized_record_remains_utf8_and_fits_the_limit() {
		let dir = tempfile::tempdir().unwrap();
		let appender = DaemonLog::with_limits(dir.path().into(), 67, 3);
		let record = "\u{1f6f0}".repeat(30);
		(&appender).write_all(record.as_bytes()).unwrap();
		let files = daemon_log_paths(dir.path()).unwrap();
		let text = fs::read_to_string(&files[0]).unwrap();
		assert_eq!(text, format!("{} [truncated]\n", "\u{1f6f0}".repeat(13)));
		assert!(text.len() <= 67);
	}
}
