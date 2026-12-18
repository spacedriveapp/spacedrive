//! Request logging for mount frontends.
//!
//! [`Traced`] wraps a [`MountFs`] and emits one `debug` event per request
//! with the operation, the path and the result. Both frontends mount through
//! it, so a NFS or FUSE session shows what the kernel asked for, in the same
//! terms, without each frontend repeating the logging.
//!
//! Events are at `debug`, so a default run (`warn`) prints none of them and
//! the cost with debug off is the callsite's interest check. What is logged
//! is the operation, the path (or the two paths of a rename), sizes and the
//! error text. File bytes are never logged, and neither is anything the
//! backend holds to authenticate: a `MountFs` is given paths and bytes, not
//! credentials.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use tokio::sync::broadcast;
use tracing::debug;

use super::vfs::{DirEntry, MountError, MountFs, NodeAttr, OpenedFile};

/// A [`MountFs`] that logs every request it forwards.
pub struct Traced {
	inner: Arc<dyn MountFs>,
}

impl Traced {
	/// Wrap `fs`; the result is what a frontend should be given.
	pub fn wrap(fs: Arc<dyn MountFs>) -> Arc<dyn MountFs> {
		Arc::new(Self { inner: fs })
	}
}

/// Log one finished request that has nothing to report but its outcome.
fn done<T>(op: &'static str, path: &Path, started: Instant, result: &Result<T, MountError>) {
	let micros = started.elapsed().as_micros() as u64;
	match result {
		Ok(_) => debug!(op, path = %path.display(), micros, result = "ok", "mount request"),
		Err(err) => {
			debug!(op, path = %path.display(), micros, result = "error", %err, "mount request")
		}
	}
}

#[async_trait]
impl MountFs for Traced {
	async fn stat(&self, path: &Path) -> Result<NodeAttr, MountError> {
		let started = Instant::now();
		let result = self.inner.stat(path).await;
		done("stat", path, started, &result);
		result
	}

	async fn list(&self, path: &Path) -> Result<Vec<DirEntry>, MountError> {
		let started = Instant::now();
		let result = self.inner.list(path).await;
		match &result {
			Ok(entries) => debug!(
				op = "list",
				path = %path.display(),
				entries = entries.len(),
				result = "ok",
				"mount request"
			),
			Err(_) => done("list", path, started, &result),
		}
		result
	}

	async fn open(&self, path: &Path) -> Result<OpenedFile, MountError> {
		let started = Instant::now();
		let result = self.inner.open(path).await;
		done("open", path, started, &result);
		result
	}

	fn changes(&self) -> Option<broadcast::Receiver<PathBuf>> {
		self.inner.changes()
	}

	fn invalidated(&self, path: &Path) {
		debug!(op = "invalidated", path = %path.display(), "mount request");
		self.inner.invalidated(path)
	}

	fn writable(&self) -> bool {
		self.inner.writable()
	}

	fn staging_lost(&self) -> u64 {
		self.inner.staging_lost()
	}

	async fn create(&self, path: &Path) -> Result<NodeAttr, MountError> {
		let started = Instant::now();
		let result = self.inner.create(path).await;
		done("create", path, started, &result);
		result
	}

	async fn open_write(&self, path: &Path, truncate: bool) -> Result<(), MountError> {
		let started = Instant::now();
		let result = self.inner.open_write(path, truncate).await;
		debug!(op = "open_write", path = %path.display(), truncate, ok = result.is_ok(), micros = started.elapsed().as_micros() as u64, "mount request");
		result
	}

	async fn write(&self, path: &Path, offset: u64, data: &[u8]) -> Result<NodeAttr, MountError> {
		let started = Instant::now();
		let result = self.inner.write(path, offset, data).await;
		let micros = started.elapsed().as_micros() as u64;
		match &result {
			Ok(_) => {
				debug!(op = "write", path = %path.display(), offset, len = data.len(), micros, result = "ok", "mount request")
			}
			Err(err) => {
				debug!(op = "write", path = %path.display(), offset, len = data.len(), micros, result = "error", %err, "mount request")
			}
		}
		result
	}

	async fn truncate(&self, path: &Path, size: u64) -> Result<NodeAttr, MountError> {
		let started = Instant::now();
		let result = self.inner.truncate(path, size).await;
		debug!(op = "truncate", path = %path.display(), size, ok = result.is_ok(), micros = started.elapsed().as_micros() as u64, "mount request");
		result
	}

	async fn flush(&self, path: &Path) -> Result<(), MountError> {
		let started = Instant::now();
		let result = self.inner.flush(path).await;
		done("flush", path, started, &result);
		result
	}

	async fn release(&self, path: &Path) -> Result<(), MountError> {
		let started = Instant::now();
		let result = self.inner.release(path).await;
		done("release", path, started, &result);
		result
	}

	async fn make_dir(&self, path: &Path) -> Result<NodeAttr, MountError> {
		let started = Instant::now();
		let result = self.inner.make_dir(path).await;
		done("make_dir", path, started, &result);
		result
	}

	async fn rename(&self, from: &Path, to: &Path) -> Result<(), MountError> {
		let result = self.inner.rename(from, to).await;
		log_rename("rename", from, to, &result);
		result
	}

	async fn rename_noreplace(&self, from: &Path, to: &Path) -> Result<(), MountError> {
		let result = self.inner.rename_noreplace(from, to).await;
		log_rename("rename_noreplace", from, to, &result);
		result
	}

	async fn remove(&self, path: &Path) -> Result<(), MountError> {
		let started = Instant::now();
		let result = self.inner.remove(path).await;
		done("remove", path, started, &result);
		result
	}

	async fn set_mode(&self, path: &Path, mode: u32) -> Result<NodeAttr, MountError> {
		let started = Instant::now();
		let result = self.inner.set_mode(path, mode).await;
		debug!(op = "set_mode", path = %path.display(), mode = format_args!("{mode:o}"), ok = result.is_ok(), micros = started.elapsed().as_micros() as u64, "mount request");
		result
	}
}

fn log_rename(op: &'static str, from: &Path, to: &Path, result: &Result<(), MountError>) {
	match result {
		Ok(()) => {
			debug!(op, from = %from.display(), to = %to.display(), result = "ok", "mount request")
		}
		Err(err) => {
			debug!(op, from = %from.display(), to = %to.display(), result = "error", %err, "mount request")
		}
	}
}

#[cfg(test)]
mod tests {
	use std::io;
	use std::sync::Mutex;

	use tracing_subscriber::fmt::MakeWriter;

	use super::*;

	#[derive(Clone, Default)]
	struct Capture(Arc<Mutex<Vec<u8>>>);

	impl io::Write for Capture {
		fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
			self.0.lock().unwrap().extend_from_slice(buf);
			Ok(buf.len())
		}
		fn flush(&mut self) -> io::Result<()> {
			Ok(())
		}
	}

	impl<'a> MakeWriter<'a> for Capture {
		type Writer = Capture;
		fn make_writer(&'a self) -> Capture {
			self.clone()
		}
	}

	/// A backend that finds nothing and refuses every write.
	struct Empty;

	#[async_trait]
	impl MountFs for Empty {
		async fn stat(&self, _path: &Path) -> Result<NodeAttr, MountError> {
			Err(MountError::NotFound)
		}
		async fn list(&self, _path: &Path) -> Result<Vec<DirEntry>, MountError> {
			Ok(Vec::new())
		}
		async fn open(&self, _path: &Path) -> Result<OpenedFile, MountError> {
			Err(MountError::Denied("no".to_string()))
		}
	}

	fn logged(level: tracing::Level, run: impl std::future::Future<Output = ()>) -> String {
		let capture = Capture::default();
		let subscriber = tracing_subscriber::fmt()
			.with_max_level(level)
			.with_ansi(false)
			.with_writer(capture.clone())
			.finish();
		let runtime = tokio::runtime::Builder::new_current_thread()
			.build()
			.unwrap();
		tracing::subscriber::with_default(subscriber, || runtime.block_on(run));
		let bytes = capture.0.lock().unwrap().clone();
		String::from_utf8(bytes).unwrap()
	}

	#[test]
	fn each_request_logs_its_operation_path_and_result_at_debug() {
		let out = logged(tracing::Level::DEBUG, async {
			let fs = Traced::wrap(Arc::new(Empty));
			let _ = fs.stat(Path::new("a/b.txt")).await;
			let _ = fs.open(Path::new("c.txt")).await;
			let _ = fs.list(Path::new("")).await;
			let _ = fs.write(Path::new("w.txt"), 7, b"secret bytes").await;
		});
		assert!(
			out.contains("op=\"stat\"") && out.contains("a/b.txt") && out.contains("not found"),
			"{out}"
		);
		assert!(
			out.contains("op=\"open\"") && out.contains("denied: no"),
			"{out}"
		);
		assert!(
			out.contains("op=\"list\"") && out.contains("entries=0"),
			"{out}"
		);
		assert!(
			out.contains("op=\"write\"") && out.contains("offset=7") && out.contains("len=12"),
			"{out}"
		);
		// Sizes are logged; bytes never are.
		assert!(!out.contains("secret bytes"), "{out}");
	}

	#[test]
	fn nothing_is_logged_above_debug() {
		let out = logged(tracing::Level::INFO, async {
			let fs = Traced::wrap(Arc::new(Empty));
			let _ = fs.stat(Path::new("a")).await;
			let _ = fs.open(Path::new("a")).await;
		});
		assert!(out.is_empty(), "{out}");
	}
}
