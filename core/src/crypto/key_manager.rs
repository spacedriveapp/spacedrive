//! Unified key management system
//!
//! Manages all encryption keys in Spacedrive:
//! - Device key: Stored in OS keychain (with file fallback)
//! - Library keys: Stored encrypted in redb database
//! - Cloud credentials: Stored encrypted in library database (not in key manager)

use chacha20poly1305::{
	aead::{Aead, KeyInit, OsRng},
	XChaCha20Poly1305, XNonce,
};
use keyring::{Entry, Error as KeyringError};
use rand::RngCore;
use redb::{
	backends::{FileBackend, InMemoryBackend},
	Database, ReadableTable, StorageBackend, Table, TableDefinition,
};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use thiserror::Error;
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use uuid::Uuid;

#[cfg(test)]
mod test_disk;
#[cfg(test)]
pub(crate) use test_disk::TestDisk;

const KEYRING_SERVICE: &str = "Spacedrive";
const DEVICE_KEY_USERNAME: &str = "device_key";
const KEY_LENGTH: usize = 32; // 256 bits

// redb table for encrypted secrets
const SECRETS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("secrets");

/// The size of redb's file header: `DB_HEADER_SIZE` in redb 2.6.3,
/// `src/tree_store/page_store/header.rs` (64 + 2 * 128). Opening reads all of
/// it, and on Windows redb's read loop does not end at the end of the file.
const MIN_DATABASE_LEN: u64 = 320;

#[derive(Error, Debug)]
pub enum KeyManagerError {
	#[error("Keyring error: {0}")]
	Keyring(#[from] KeyringError),

	#[error("Database error: {0}")]
	Database(#[from] redb::Error),

	#[error("Storage error: {0}")]
	StorageError(#[from] redb::StorageError),

	#[error("Table error: {0}")]
	TableError(#[from] redb::TableError),

	#[error("Transaction error: {0}")]
	TransactionError(#[from] redb::TransactionError),

	#[error("Commit error: {0}")]
	CommitError(#[from] redb::CommitError),

	#[error("Database error: {0}")]
	DatabaseError(#[from] redb::DatabaseError),

	#[error("Encryption error: {0}")]
	Encryption(String),

	#[error("Decryption error: {0}")]
	Decryption(String),

	#[error("Invalid key format")]
	InvalidKeyFormat,

	#[error("Key not found: {0}")]
	KeyNotFound(String),

	#[error("IO error: {0}")]
	Io(#[from] std::io::Error),
}

/// Unified key manager for all Spacedrive encryption keys
pub struct KeyManager {
	/// Path to encrypted secrets database
	db_path: PathBuf,

	/// redb database for encrypted secrets. `None` after a reopen that did
	/// not succeed.
	db: Arc<RwLock<Option<Database>>>,

	/// Set when `db` met an I/O error. redb then refuses every later write,
	/// so the next access reopens the file first.
	io_failed: AtomicBool,

	/// Device master key (cached in memory)
	device_key: Arc<RwLock<Option<[u8; KEY_LENGTH]>>>,

	/// File fallback path for device key (used in tests)
	device_key_fallback: Option<PathBuf>,

	/// Secrets whose storage fails, for tests
	#[cfg(test)]
	faults: std::sync::Mutex<std::collections::HashSet<(Access, String)>>,

	/// The disk under `db`, when a test can make it fail
	#[cfg(test)]
	disk: std::sync::Mutex<Option<Arc<TestDisk>>>,
}

/// A kind of access a test can make fail.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Access {
	Read,
	Write,
}

impl KeyManager {
	/// Make `access` to one secret fail with a storage error, or work again.
	#[cfg(test)]
	pub(crate) fn set_fault(&self, access: Access, key: &str, fails: bool) {
		let mut faults = self.faults.lock().unwrap();
		let fault = (access, key.to_string());
		if fails {
			faults.insert(fault);
		} else {
			faults.remove(&fault);
		}
	}

	#[cfg(test)]
	fn check_fault(&self, access: Access, key: &str) -> Result<(), KeyManagerError> {
		if self
			.faults
			.lock()
			.unwrap()
			.contains(&(access, key.to_string()))
		{
			return Err(std::io::Error::other("injected fault").into());
		}
		Ok(())
	}

	/// Create a new KeyManager
	pub fn new(data_dir: PathBuf) -> Result<Self, KeyManagerError> {
		Self::new_with_fallback(data_dir, None)
	}

	/// Create a new KeyManager with file fallback for device key (for tests)
	pub fn new_with_fallback(
		data_dir: PathBuf,
		device_key_fallback: Option<PathBuf>,
	) -> Result<Self, KeyManagerError> {
		let db_path = data_dir.join("secrets.redb");

		// Create or open the redb database
		let db = Database::create(&db_path)?;
		let db = Arc::new(RwLock::new(Some(db)));

		Ok(Self {
			db_path,
			db,
			io_failed: AtomicBool::new(false),
			device_key: Arc::new(RwLock::new(None)),
			device_key_fallback,
			#[cfg(test)]
			faults: Default::default(),
			#[cfg(test)]
			disk: Default::default(),
		})
	}

	/// Get or create the device master key
	pub async fn get_device_key(&self) -> Result<[u8; KEY_LENGTH], KeyManagerError> {
		// Check if already cached
		{
			let cached = self.device_key.read().await;
			if let Some(key) = *cached {
				return Ok(key);
			}
		}

		// Try to load from file fallback first (if specified and exists)
		if let Some(ref path) = self.device_key_fallback {
			if path.exists() {
				if let Ok(key_hex) = std::fs::read_to_string(path) {
					if let Ok(key_bytes) = hex::decode(key_hex.trim()) {
						if key_bytes.len() == KEY_LENGTH {
							let mut key = [0u8; KEY_LENGTH];
							key.copy_from_slice(&key_bytes);

							// Cache it
							*self.device_key.write().await = Some(key);
							return Ok(key);
						}
					}
				}
			}

			// File doesn't exist - generate new key and save to file
			let key = self.generate_key()?;
			let key_hex = hex::encode(key);

			if let Some(parent) = path.parent() {
				let _ = std::fs::create_dir_all(parent);
			}
			std::fs::write(path, &key_hex)?;

			// Cache it
			*self.device_key.write().await = Some(key);
			return Ok(key);
		}

		// No fallback - use keyring
		let entry = Entry::new(KEYRING_SERVICE, DEVICE_KEY_USERNAME)?;

		match entry.get_password() {
			Ok(key_hex) => {
				let key_bytes =
					hex::decode(key_hex).map_err(|_| KeyManagerError::InvalidKeyFormat)?;

				if key_bytes.len() != KEY_LENGTH {
					return Err(KeyManagerError::InvalidKeyFormat);
				}

				let mut key = [0u8; KEY_LENGTH];
				key.copy_from_slice(&key_bytes);

				// Cache it
				*self.device_key.write().await = Some(key);
				Ok(key)
			}
			Err(KeyringError::NoEntry) => {
				// Generate new device key
				let key = self.generate_key()?;
				let key_hex = hex::encode(key);
				entry.set_password(&key_hex)?;

				// Cache it
				*self.device_key.write().await = Some(key);
				Ok(key)
			}
			Err(e) => Err(KeyManagerError::Keyring(e)),
		}
	}

	/// Get a library encryption key (creates if doesn't exist)
	pub async fn get_library_key(
		&self,
		library_id: Uuid,
	) -> Result<[u8; KEY_LENGTH], KeyManagerError> {
		let key_id = format!("library_{}", library_id);

		// Only a key that is certainly missing is created. Any other failure
		// is returned, so that a key that could not be read is not replaced.
		let encrypted = match self.read(&key_id).await {
			Ok(encrypted) => encrypted,
			Err(
				KeyManagerError::KeyNotFound(_)
				| KeyManagerError::TableError(redb::TableError::TableDoesNotExist(_)),
			) => {
				let device_key = self.get_device_key().await?;
				let new = self.encrypt(&self.generate_key()?, &device_key)?;
				self.write(|table| {
					// Another caller may have created it meanwhile
					if let Some(stored) = table.get(key_id.as_str())? {
						return Ok(stored.value().to_vec());
					}
					table.insert(key_id.as_str(), new.as_slice())?;
					Ok(new.clone())
				})
				.await?
			}
			Err(e) => return Err(e),
		};

		let device_key = self.get_device_key().await?;
		self.decrypt(&encrypted, &device_key)?
			.try_into()
			.map_err(|_| KeyManagerError::InvalidKeyFormat)
	}

	/// Store an encrypted secret in the KV store
	pub async fn set_secret(&self, key: &str, value: &[u8]) -> Result<(), KeyManagerError> {
		#[cfg(test)]
		self.check_fault(Access::Write, key)?;
		let device_key = self.get_device_key().await?;
		let encrypted = self.encrypt(value, &device_key)?;

		self.write(|table| {
			table.insert(key, encrypted.as_slice())?;
			Ok(())
		})
		.await
	}

	/// Get a decrypted secret from the KV store
	pub async fn get_secret(&self, key: &str) -> Result<Vec<u8>, KeyManagerError> {
		#[cfg(test)]
		self.check_fault(Access::Read, key)?;
		let encrypted = self.read(key).await?;
		let device_key = self.get_device_key().await?;
		self.decrypt(&encrypted, &device_key)
	}

	/// Delete a secret from the KV store
	pub async fn delete_secret(&self, key: &str) -> Result<(), KeyManagerError> {
		#[cfg(test)]
		self.check_fault(Access::Write, key)?;
		self.write(|table| {
			table.remove(key)?;
			Ok(())
		})
		.await
	}

	/// Store and delete several secrets in one transaction: all of it
	/// happens, or none of it.
	pub async fn apply_secrets(
		&self,
		set: &[(String, Vec<u8>)],
		delete: &[String],
	) -> Result<(), KeyManagerError> {
		#[cfg(test)]
		for key in set.iter().map(|(key, _)| key).chain(delete) {
			self.check_fault(Access::Write, key)?;
		}
		let device_key = self.get_device_key().await?;
		let mut encrypted = Vec::with_capacity(set.len());
		for (key, value) in set {
			encrypted.push((key, self.encrypt(value, &device_key)?));
		}

		self.write(|table| {
			for (key, value) in &encrypted {
				table.insert(key.as_str(), value.as_slice())?;
			}
			for key in delete {
				table.remove(key.as_str())?;
			}
			Ok(())
		})
		.await
	}

	/// The encrypted value of one secret
	async fn read(&self, key: &str) -> Result<Vec<u8>, KeyManagerError> {
		let db = self.readable().await?;
		let read = || {
			let read_txn = db.begin_read()?;
			let table = read_txn.open_table(SECRETS_TABLE)?;
			let value = table
				.get(key)?
				.ok_or_else(|| KeyManagerError::KeyNotFound(key.to_string()))?;
			Ok(value.value().to_vec())
		};
		self.note_io_failure(read())
	}

	/// Make `change` to the secrets in one transaction
	async fn write<T>(
		&self,
		change: impl FnOnce(&mut Table<'_, &'static str, &'static [u8]>) -> Result<T, KeyManagerError>,
	) -> Result<T, KeyManagerError> {
		let mut guard = self.db.write().await;
		let db = self.usable(&mut guard)?;
		let write = || {
			let write_txn = db.begin_write()?;
			let changed = change(&mut write_txn.open_table(SECRETS_TABLE)?)?;
			write_txn.commit()?;
			Ok(changed)
		};
		self.note_io_failure(write())
	}

	/// The database for a read, reopened first if it has to be
	async fn readable(&self) -> Result<RwLockReadGuard<'_, Database>, KeyManagerError> {
		let guard = self.db.read().await;
		if !self.io_failed.load(Ordering::Acquire) && guard.is_some() {
			return Ok(RwLockReadGuard::map(guard, |db| {
				db.as_ref().expect("checked under this lock")
			}));
		}
		drop(guard);

		let mut guard = self.db.write().await;
		self.usable(&mut guard)?;
		Ok(RwLockReadGuard::map(guard.downgrade(), |db| {
			db.as_ref().expect("opened under the write lock")
		}))
	}

	/// The database under its write lock, reopening the file if the last
	/// handle met an I/O error. The old handle is dropped first, since it
	/// holds the file lock, so there are never two of them. Only an existing
	/// database is opened: a missing or empty file is an error, and the next
	/// access tries again.
	fn usable<'a>(
		&self,
		guard: &'a mut RwLockWriteGuard<'_, Option<Database>>,
	) -> Result<&'a Database, KeyManagerError> {
		if self.io_failed.load(Ordering::Acquire) {
			**guard = None;
			self.io_failed.store(false, Ordering::Release);
		}
		let db = match guard.take() {
			Some(db) => db,
			None => {
				let db = self.reopen().inspect_err(|e| {
					tracing::warn!("Failed to reopen the secrets database: {e}");
				})?;
				tracing::info!("Reopened the secrets database after an I/O error");
				db
			}
		};
		Ok(guard.insert(db))
	}

	fn reopen(&self) -> Result<Database, KeyManagerError> {
		#[cfg(test)]
		self.check_disk()?;
		self.check_file()?;
		// Another process can still change the file after the check
		no_panic(|| Ok(Database::open(&self.db_path)?))
	}

	/// Refuse a file redb cannot open, leaving it as it is. redb panics on
	/// some damaged files, and can rewrite the header before it fails, so a
	/// copy in memory is opened first.
	fn check_file(&self) -> Result<(), KeyManagerError> {
		let file = std::fs::OpenOptions::new()
			.read(true)
			.write(true)
			.open(&self.db_path)?;
		// Takes the file lock, so that no other holder writes during the copy
		let file = FileBackend::new(file)?;
		let len = file.len()?;
		if len < MIN_DATABASE_LEN {
			return Err(damaged("it is too short"));
		}
		let bytes = file.read(0, usize::try_from(len).map_err(std::io::Error::other)?)?;
		drop(file);

		no_panic(|| {
			let copy = InMemoryBackend::new();
			copy.set_len(len)?;
			copy.write(0, &bytes)?;
			drop(Database::builder().create_with_backend(copy)?);
			Ok(())
		})
	}

	/// Remember an I/O error, so that the next access reopens the database.
	/// Call with the database lock held.
	fn note_io_failure<T>(&self, result: Result<T, KeyManagerError>) -> Result<T, KeyManagerError> {
		use redb::{CommitError, StorageError, TableError, TransactionError};

		if let Err(
			KeyManagerError::StorageError(e)
			| KeyManagerError::TransactionError(TransactionError::Storage(e))
			| KeyManagerError::TableError(TableError::Storage(e))
			| KeyManagerError::CommitError(CommitError::Storage(e)),
		) = &result
		{
			if matches!(e, StorageError::Io(_) | StorageError::PreviousIo) {
				self.io_failed.store(true, Ordering::Release);
			}
		}
		result
	}

	/// Close the database and release its file lock, ahead of dropping the
	/// manager.
	///
	/// The stand-in is a redb database on an in-memory backend. redb has no
	/// `:memory:` path convention, so a path by that name would be a real
	/// file in the working directory that every closed manager in the
	/// process contends on.
	pub async fn close(&self) -> Result<(), KeyManagerError> {
		let mut db_guard = self.db.write().await;
		*db_guard = Some(Database::builder().create_with_backend(InMemoryBackend::new())?);
		// A closed manager must not reopen the file
		self.io_failed.store(false, Ordering::Release);
		Ok(())
	}

	/// Generate a new random key
	fn generate_key(&self) -> Result<[u8; KEY_LENGTH], KeyManagerError> {
		let mut key = [0u8; KEY_LENGTH];
		OsRng.fill_bytes(&mut key);
		Ok(key)
	}

	/// Encrypt data with XChaCha20-Poly1305
	fn encrypt(&self, data: &[u8], key: &[u8; KEY_LENGTH]) -> Result<Vec<u8>, KeyManagerError> {
		// Generate random nonce
		let mut nonce_bytes = [0u8; 24];
		OsRng.fill_bytes(&mut nonce_bytes);
		let nonce = XNonce::from_slice(&nonce_bytes);

		// Create cipher
		let cipher = XChaCha20Poly1305::new(key.into());

		// Encrypt
		let ciphertext = cipher
			.encrypt(nonce, data)
			.map_err(|e| KeyManagerError::Encryption(e.to_string()))?;

		// Prepend nonce to ciphertext
		let mut result = nonce.to_vec();
		result.extend_from_slice(&ciphertext);

		Ok(result)
	}

	/// Decrypt data with XChaCha20-Poly1305
	fn decrypt(
		&self,
		encrypted: &[u8],
		key: &[u8; KEY_LENGTH],
	) -> Result<Vec<u8>, KeyManagerError> {
		// Extract nonce (first 24 bytes)
		if encrypted.len() < 24 {
			return Err(KeyManagerError::Decryption(
				"Invalid ciphertext length".to_string(),
			));
		}

		let (nonce_bytes, ciphertext) = encrypted.split_at(24);
		let nonce = XNonce::from_slice(nonce_bytes);

		// Create cipher
		let cipher = XChaCha20Poly1305::new(key.into());

		// Decrypt
		let plaintext = cipher
			.decrypt(nonce, ciphertext)
			.map_err(|e| KeyManagerError::Decryption(e.to_string()))?;

		Ok(plaintext)
	}
}

fn damaged(why: &str) -> KeyManagerError {
	std::io::Error::new(
		std::io::ErrorKind::InvalidData,
		format!("the secrets database file is damaged: {why}"),
	)
	.into()
}

/// Turn a panic while redb opens a database into an error. Unwinding drops
/// everything `open` created, including the file lock.
fn no_panic<T>(open: impl FnOnce() -> Result<T, KeyManagerError>) -> Result<T, KeyManagerError> {
	catch_unwind(AssertUnwindSafe(open))
		.unwrap_or_else(|_| Err(damaged("its contents are not valid")))
}

#[cfg(test)]
mod tests {
	use super::*;
	use tempfile::TempDir;

	#[tokio::test]
	async fn test_device_key_persistence() {
		// Use a unique directory name to avoid database conflicts between test runs
		let temp_dir = TempDir::new().unwrap();
		let test_subdir = temp_dir
			.path()
			.join(format!("test_device_key_{}", uuid::Uuid::new_v4()));
		std::fs::create_dir_all(&test_subdir).unwrap();
		let fallback = test_subdir.join("device_key.txt");

		let manager1 =
			KeyManager::new_with_fallback(test_subdir.clone(), Some(fallback.clone())).unwrap();
		let key1 = manager1.get_device_key().await.unwrap();
		drop(manager1); // Explicitly drop to close the database

		let manager2 = KeyManager::new_with_fallback(test_subdir, Some(fallback)).unwrap();
		let key2 = manager2.get_device_key().await.unwrap();

		assert_eq!(key1, key2);
	}

	/// Closing leaves no file behind: the stand-in database is in memory,
	/// not a file named `:memory:` in the working directory.
	#[tokio::test]
	async fn closing_leaves_the_working_directory_alone() {
		let temp_dir = TempDir::new().unwrap();
		let manager = KeyManager::new_with_fallback(
			temp_dir.path().to_path_buf(),
			Some(temp_dir.path().join("device_key.txt")),
		)
		.unwrap();
		manager.get_device_key().await.unwrap();

		let listing = |dir: &std::path::Path| -> Vec<std::ffi::OsString> {
			let mut names: Vec<_> = std::fs::read_dir(dir)
				.unwrap()
				.map(|entry| entry.unwrap().file_name())
				.collect();
			names.sort();
			names
		};
		let cwd = std::env::current_dir().unwrap();
		let cwd_before = listing(&cwd);
		let data_before = listing(temp_dir.path());

		manager.close().await.unwrap();

		assert!(!cwd.join(":memory:").exists());
		assert_eq!(listing(&cwd), cwd_before);
		assert_eq!(listing(temp_dir.path()), data_before);
		assert!(
			manager.get_secret("anything").await.is_err(),
			"a closed manager holds nothing"
		);
	}

	#[tokio::test]
	async fn test_library_key_storage() {
		let temp_dir = TempDir::new().unwrap();
		let manager = KeyManager::new_with_fallback(
			temp_dir.path().to_path_buf(),
			Some(temp_dir.path().join("device_key.txt")),
		)
		.unwrap();

		let library_id = Uuid::new_v4();
		let key1 = manager.get_library_key(library_id).await.unwrap();
		let key2 = manager.get_library_key(library_id).await.unwrap();

		assert_eq!(key1, key2);
	}

	#[tokio::test]
	async fn test_secret_storage() {
		let temp_dir = TempDir::new().unwrap();
		let manager = KeyManager::new_with_fallback(
			temp_dir.path().to_path_buf(),
			Some(temp_dir.path().join("device_key.txt")),
		)
		.unwrap();

		let secret = b"my secret data";
		manager.set_secret("test_key", secret).await.unwrap();

		let retrieved = manager.get_secret("test_key").await.unwrap();
		assert_eq!(secret, retrieved.as_slice());
	}

	fn manager_in(dir: &TempDir) -> KeyManager {
		KeyManager::new_with_fallback(
			dir.path().to_path_buf(),
			Some(dir.path().join("device_key.txt")),
		)
		.unwrap()
	}

	#[tokio::test]
	async fn writes_work_again_once_the_disk_does() {
		let dir = TempDir::new().unwrap();
		let manager = manager_in(&dir);
		manager.set_secret("kept", b"kept").await.unwrap();
		let library_id = Uuid::new_v4();
		let library_key = manager.get_library_key(library_id).await.unwrap();

		let disk = manager.use_test_disk().await;
		disk.break_writes();
		assert!(manager.set_secret("new", b"new").await.is_err());
		assert!(manager.set_secret("new", b"new").await.is_err());

		disk.heal();
		manager.set_secret("new", b"new").await.unwrap();

		drop(manager);
		let manager = manager_in(&dir);
		assert_eq!(manager.get_secret("kept").await.unwrap(), b"kept");
		assert_eq!(manager.get_secret("new").await.unwrap(), b"new");
		assert_eq!(
			manager.get_library_key(library_id).await.unwrap(),
			library_key
		);
	}

	#[tokio::test]
	async fn reading_works_again_after_a_failed_read() {
		let dir = TempDir::new().unwrap();
		let manager = manager_in(&dir);
		manager.set_secret("kept", b"kept").await.unwrap();

		let disk = manager.use_test_disk().await;
		disk.fail_next_read();
		assert!(manager.get_secret("kept").await.is_err());
		assert_eq!(manager.get_secret("kept").await.unwrap(), b"kept");
		manager.set_secret("new", b"new").await.unwrap();
	}

	/// A key that could not be read is not a missing key.
	#[tokio::test]
	async fn a_failed_read_does_not_replace_a_library_key() {
		let dir = TempDir::new().unwrap();
		let manager = manager_in(&dir);
		let library_id = Uuid::new_v4();
		let key = manager.get_library_key(library_id).await.unwrap();

		let disk = manager.use_test_disk().await;
		disk.fail_next_read();
		assert!(manager.get_library_key(library_id).await.is_err());
		assert_eq!(manager.get_library_key(library_id).await.unwrap(), key);
	}

	/// Callers that all found no key get the one that was stored first.
	#[tokio::test]
	async fn simultaneous_first_uses_get_the_same_library_key() {
		let dir = TempDir::new().unwrap();
		let manager = manager_in(&dir);
		manager.get_device_key().await.unwrap();
		let library_id = Uuid::new_v4();

		// Each caller looks for the key, then waits here for the device key.
		let held = manager.device_key.write().await;
		let mut callers: Vec<_> = (0..4)
			.map(|_| Box::pin(manager.get_library_key(library_id)))
			.collect();
		for caller in &mut callers {
			assert!(futures::poll!(caller.as_mut()).is_pending());
		}
		drop(held);

		let keys = futures::future::join_all(callers).await;
		let stored = manager.get_library_key(library_id).await.unwrap();
		for key in keys {
			assert_eq!(key.unwrap(), stored);
		}
	}

	/// Reopening opens the database that is there. It never makes one.
	#[tokio::test]
	async fn reopening_creates_no_database() {
		let dir = TempDir::new().unwrap();
		let manager = manager_in(&dir);
		manager.set_secret("kept", b"kept").await.unwrap();
		let disk = manager.use_test_disk().await;
		disk.fail_next_write();
		assert!(manager.set_secret("new", b"new").await.is_err());

		let path = dir.path().join("secrets.redb");
		let away = dir.path().join("away.redb");
		std::fs::rename(&path, &away).unwrap();
		assert!(manager.set_secret("new", b"new").await.is_err());
		assert!(!path.exists());
		std::fs::write(&path, b"").unwrap();
		assert!(manager.set_secret("new", b"new").await.is_err());
		assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);

		std::fs::rename(&away, &path).unwrap();
		manager.set_secret("new", b"new").await.unwrap();
		assert_eq!(manager.get_secret("kept").await.unwrap(), b"kept");
	}

	/// While the file is closed after a failed reopen, someone else may open
	/// it. Reopening then waits its turn, and keeps what they wrote.
	#[tokio::test]
	async fn reopening_leaves_another_holder_alone() {
		let dir = TempDir::new().unwrap();
		let manager = manager_in(&dir);
		manager.set_secret("kept", b"kept").await.unwrap();
		let disk = manager.use_test_disk().await;
		disk.break_writes();
		assert!(manager.set_secret("new", b"new").await.is_err());
		assert!(manager.set_secret("new", b"new").await.is_err());
		disk.heal();

		let other = manager_in(&dir);
		other.set_secret("theirs", b"theirs").await.unwrap();
		assert!(manager.set_secret("new", b"new").await.is_err());
		drop(other);

		manager.set_secret("new", b"new").await.unwrap();
		assert_eq!(manager.get_secret("theirs").await.unwrap(), b"theirs");
		assert_eq!(manager.get_secret("kept").await.unwrap(), b"kept");
		assert!(
			KeyManager::new_with_fallback(dir.path().to_path_buf(), None).is_err(),
			"the reopened database is held"
		);
	}

	#[tokio::test]
	async fn closing_after_a_failure_does_not_reopen() {
		let dir = TempDir::new().unwrap();
		let manager = manager_in(&dir);
		manager.set_secret("kept", b"kept").await.unwrap();
		let disk = manager.use_test_disk().await;
		disk.fail_next_write();
		assert!(manager.set_secret("new", b"new").await.is_err());

		manager.close().await.unwrap();

		assert!(manager.get_secret("kept").await.is_err());
		drop(manager_in(&dir));
	}
}
