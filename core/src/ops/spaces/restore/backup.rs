//! How a restore reaches a space's backup drive.
//!
//! Which drive backs a space, where its store lives and which keys this
//! device holds are the backup ops' business. They install a
//! [`BackupReaders`] once at startup; a restore asks it for a reader pinned
//! at the root it wants. Without one installed, restores from a backup
//! refuse with a clear reason and version restores run without a fallback.

use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use sd_backup::restore::{DriveReader, PinnedReader, ReaderDeps, RootSelector};
use tokio::sync::OnceCell;
use uuid::Uuid;

/// A reader pinned to one root of a space's backup drive, and what it was
/// opened with, so older roots can be read for a file's history.
#[derive(Clone)]
pub struct OpenedBackup {
	pub deps: ReaderDeps,
	pub reader: Arc<PinnedReader>,
}

impl std::fmt::Debug for OpenedBackup {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("OpenedBackup")
			.field("reader", &self.reader)
			.finish()
	}
}

#[async_trait]
pub trait BackupReaders: Send + Sync {
	/// Opens the backup drive of `space` pinned at `at`. `drive` picks one
	/// when the space has several. `Ok(None)` when the space has no backup
	/// this device can read.
	async fn open(
		&self,
		library: Uuid,
		space: Uuid,
		drive: Option<Uuid>,
		at: RootSelector,
	) -> Result<Option<OpenedBackup>, String>;
}

static READERS: RwLock<Option<Arc<dyn BackupReaders>>> = RwLock::new(None);

/// Installs the reader source, replacing any earlier one.
pub fn install(readers: Arc<dyn BackupReaders>) {
	*READERS.write().unwrap_or_else(|e| e.into_inner()) = Some(readers);
}

pub fn readers() -> Option<Arc<dyn BackupReaders>> {
	READERS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// A space's head backup, opened on first use. Version restores carry one
/// so content that local retention already pruned can still be found, and
/// the backup is only contacted when that happens.
pub struct LazyBackup {
	library: Uuid,
	space: Uuid,
	cell: OnceCell<Option<Arc<dyn DriveReader>>>,
}

impl LazyBackup {
	pub fn new(library: Uuid, space: Uuid) -> Self {
		Self {
			library,
			space,
			cell: OnceCell::new(),
		}
	}

	/// The head reader, or `None` when no backup can be opened. A failure
	/// to open is not retried for the life of this value.
	pub async fn get(&self) -> Option<Arc<dyn DriveReader>> {
		self.cell
			.get_or_init(|| async {
				let readers = readers()?;
				match readers
					.open(self.library, self.space, None, RootSelector::Head)
					.await
				{
					Ok(opened) => opened.map(|o| o.reader as Arc<dyn DriveReader>),
					Err(error) => {
						tracing::warn!(space = %self.space, %error, "could not open the space's backup");
						None
					}
				}
			})
			.await
			.clone()
	}
}
