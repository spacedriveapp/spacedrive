//! A disk under the secrets database that tests can make fail. redb itself
//! sees the failures, so it refuses later writes as it does on a real disk.

use super::{KeyManager, KeyManagerError};
use redb::{backends::FileBackend, Database, StorageBackend};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Default)]
pub(crate) struct TestDisk {
	writes_broken: AtomicBool,
	fail_next_write: AtomicBool,
	fail_next_read: AtomicBool,
}

impl TestDisk {
	/// Every write fails until `heal`, and so does opening the database.
	pub(crate) fn break_writes(&self) {
		self.writes_broken.store(true, Ordering::SeqCst);
	}

	pub(crate) fn heal(&self) {
		self.writes_broken.store(false, Ordering::SeqCst);
	}

	/// One write fails, and the disk works again right after.
	pub(crate) fn fail_next_write(&self) {
		self.fail_next_write.store(true, Ordering::SeqCst);
	}

	/// One read from the disk fails.
	pub(crate) fn fail_next_read(&self) {
		self.fail_next_read.store(true, Ordering::SeqCst);
	}

	fn check_write(&self) -> io::Result<()> {
		if self.writes_broken.load(Ordering::SeqCst) {
			return Err(io::Error::other("the test disk is broken"));
		}
		Ok(())
	}
}

#[derive(Debug)]
struct Backend {
	file: FileBackend,
	disk: Arc<TestDisk>,
}

impl StorageBackend for Backend {
	fn len(&self) -> io::Result<u64> {
		self.file.len()
	}

	fn read(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
		if self.disk.fail_next_read.swap(false, Ordering::SeqCst) {
			return Err(io::Error::other("the test disk failed a read"));
		}
		self.file.read(offset, len)
	}

	fn set_len(&self, len: u64) -> io::Result<()> {
		self.disk.check_write()?;
		self.file.set_len(len)
	}

	fn sync_data(&self, eventual: bool) -> io::Result<()> {
		self.disk.check_write()?;
		self.file.sync_data(eventual)
	}

	fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
		self.disk.check_write()?;
		if self.disk.fail_next_write.swap(false, Ordering::SeqCst) {
			return Err(io::Error::other("the test disk failed a write"));
		}
		self.file.write(offset, data)
	}
}

impl KeyManager {
	/// Put the open database on a disk that can be made to fail. A reopen
	/// goes back to the real file, and fails while the disk is broken.
	pub(crate) async fn use_test_disk(&self) -> Arc<TestDisk> {
		let disk = self
			.disk
			.lock()
			.unwrap()
			.get_or_insert_with(Default::default)
			.clone();
		let mut db = self.db.write().await;
		*db = None;
		let file = std::fs::OpenOptions::new()
			.read(true)
			.write(true)
			.open(&self.db_path)
			.unwrap();
		let backend = Backend {
			file: FileBackend::new(file).unwrap(),
			disk: disk.clone(),
		};
		*db = Some(Database::builder().create_with_backend(backend).unwrap());
		disk
	}

	pub(super) fn check_disk(&self) -> Result<(), KeyManagerError> {
		if let Some(disk) = self.disk.lock().unwrap().as_ref() {
			disk.check_write()?;
		}
		Ok(())
	}
}
