//! How a restore reaches a space's backup drive.
//!
//! Which drive backs a space, where its store lives and which keys this
//! device holds are the backup ops' business, so the daemon's own source is
//! [`crate::ops::backup::restore::DaemonReaders`]. Tests and embedders can
//! install another with [`install`]. A space with no backup drive on this
//! device opens as `None`, and version restores then run without a
//! fallback.

use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use sd_backup::lease::Lease;
use sd_backup::restore::{PinnedReader, ReaderDeps, RootSelector};
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::{context::CoreContext, library::Library, ops::backup::restore::DaemonReaders};

/// A reader pinned to one root of a space's backup drive, and what it was
/// opened with, so older roots can be read for a file's history.
#[derive(Clone)]
pub struct OpenedBackup {
	pub deps: ReaderDeps,
	pub reader: Arc<PinnedReader>,
	/// Held while the reader is open, so garbage collection on another
	/// device defers instead of deleting a root this reader pinned.
	pub lease: Option<Arc<Lease>>,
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
		context: &Arc<CoreContext>,
		library: &Arc<Library>,
		space: Uuid,
		drive: Option<Uuid>,
		at: RootSelector,
	) -> Result<Option<OpenedBackup>, String>;
}

static READERS: RwLock<Option<Arc<dyn BackupReaders>>> = RwLock::new(None);

/// Installs a reader source in place of the daemon's, replacing any earlier
/// one.
pub fn install(readers: Arc<dyn BackupReaders>) {
	*READERS.write().unwrap_or_else(|e| e.into_inner()) = Some(readers);
}

/// The installed reader source, or the daemon's.
pub fn readers() -> Arc<dyn BackupReaders> {
	READERS
		.read()
		.unwrap_or_else(|e| e.into_inner())
		.clone()
		.unwrap_or_else(|| Arc::new(DaemonReaders))
}

/// A space's head backup, opened on first use. Version restores carry one
/// so content that local retention already pruned can still be found, and
/// the backup is only contacted when that happens.
pub struct LazyBackup {
	context: Arc<CoreContext>,
	library: Arc<Library>,
	space: Uuid,
	cell: OnceCell<Option<OpenedBackup>>,
}

impl LazyBackup {
	pub fn new(context: Arc<CoreContext>, library: Arc<Library>, space: Uuid) -> Self {
		Self {
			context,
			library,
			space,
			cell: OnceCell::new(),
		}
	}

	/// The head reader, or `None` when no backup can be opened. A failure
	/// to open is not retried for the life of this value.
	pub async fn get(&self) -> Option<OpenedBackup> {
		self.cell
			.get_or_init(|| async {
				match readers()
					.open(
						&self.context,
						&self.library,
						self.space,
						None,
						RootSelector::Head,
					)
					.await
				{
					Ok(opened) => opened,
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
