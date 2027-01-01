//! Checking a copy, and the file that stays in its place, on disk before the
//! copy is removed.
//!
//! The index says which files to look at. Whether one may go is decided here,
//! one copy at a time and just before its deletion: both files must be regular
//! files, must not be the same file under two names, and must hold the same
//! bytes, read in full by this job. Where the store has an integrity hash for
//! a file, its bytes must still match that too. A file in a trash folder
//! stands for nothing, whoever chose it, and neither does one whose path now
//! leads into a trash folder through a link.
//!
//! A file that stays is read once and then used for its other copies for as
//! long as its [`Stamp`] is unchanged. A stamp only vouches for a file on Unix,
//! where the change time cannot be set back, and only when the last change is
//! clearly older than the read, since timestamps are coarse. Otherwise the file
//! is read again for each copy.
//!
//! What remains is the time from the last check to the deletion itself: a few
//! metadata calls. A change in that time, or one that leaves the stamp as it
//! was (a write through a memory map the system has not noted yet, a
//! filesystem without change times), is not seen.

use std::{
	io,
	path::Path,
	time::{Duration, SystemTime},
};

use super::{
	compared::{learn, Learned},
	job::{DeleteMode, SkipReason, Tally},
	strategy::{DeleteStrategy, LocalDeleteStrategy},
};
use crate::{
	domain::{content_identity::ContentHashGenerator, SdPath},
	infra::job::prelude::*,
	ops::{files::trash::is_in_trash, paths::compare::Keyed},
};

/// How much older than a read a file's last change must be for its stamp to
/// show a later one. FAT keeps times to two seconds.
const COARSEST_CLOCK: Duration = Duration::from_secs(3);

/// Why a copy was left in place.
#[derive(Debug)]
pub(super) enum Refusal {
	/// The copy turned out not to be one.
	Skip(SkipReason),
	/// A check failed or could not be completed.
	Failed(String),
}

/// Remove `copy` if one of the files in `kept` can stand for it.
pub(super) async fn remove(
	ctx: &JobContext<'_>,
	copy: &Keyed,
	kept: &mut [Kept],
	mode: &DeleteMode,
	tally: &mut Tally,
	learned: &mut Vec<Learned>,
) -> JobResult<()> {
	match check(copy, kept, learned).await {
		Ok(()) => {
			let results = LocalDeleteStrategy
				.execute(ctx, &[SdPath::local(copy.path.clone())], mode.clone())
				.await
				.map_err(|e| JobError::execution(format!("Strategy execution failed: {e}")))?;
			let effects = tally.record(results);
			ctx.record(effects).await;
		}
		Err(Refusal::Skip(reason)) => {
			ctx.log(format!("Left {}: {reason}", copy.path.display()));
			tally.skip(copy.path.clone(), reason);
		}
		Err(Refusal::Failed(error)) => {
			ctx.add_non_critical_error(format!("Left {}: {error}", copy.path.display()));
			tally.fail(copy.path.clone(), error);
		}
	}
	Ok(())
}

/// Whether `copy` may go because one of `kept` holds its bytes.
async fn check(copy: &Keyed, kept: &mut [Kept], learned: &mut Vec<Learned>) -> Result<(), Refusal> {
	if kept.is_empty() {
		return Err(Refusal::Skip(SkipReason::NoCopy));
	}
	// Nothing to read the copy for when no file is there to stand for it.
	let mut failure = None;
	let mut standing = Vec::new();
	for file in kept.iter_mut() {
		match file.may_stand().await {
			Ok(true) => standing.push(file),
			Ok(false) => {}
			Err(error) => failure = Some(error),
		}
	}
	if standing.is_empty() {
		return Err(match failure {
			Some(error) => Refusal::Failed(error),
			None => Refusal::Skip(SkipReason::CopyInTrash),
		});
	}

	let ours = Reading::of(&copy.path)
		.await
		.map_err(|error| Refusal::Failed(format!("it {error}")))?;
	match &copy.entry.integrity_hash {
		Some(stored) if *stored != ours.hash => {
			return Err(Refusal::Failed(format!("it {CHANGED}")));
		}
		_ => {}
	}
	// Empty files have no content identity and are never copies of each other.
	let unhashed = copy.entry.integrity_hash.is_none();
	if unhashed && copy.entry.sampled_hash.is_none() && ours.stamp.size == 0 {
		return Err(Refusal::Skip(SkipReason::Unreadable(
			"the file is empty".to_string(),
		)));
	}

	// The copy is read first, so that what stays is checked last.
	let mut trashed = false;
	for file in standing {
		match file.confirm(learned).await {
			Ok(hash) if hash == ours.hash => {}
			Ok(_) => continue,
			Err(error) => {
				failure = Some(error);
				continue;
			}
		}
		// Reading takes time, and a folder above the file can move meanwhile
		// without the file's stamp showing it.
		match file.may_stand().await {
			Ok(true) => {}
			Ok(false) => {
				trashed = true;
				continue;
			}
			Err(error) => {
				failure = Some(error);
				continue;
			}
		}
		match same_file(&copy.path, &file.file.path).await {
			Ok(false) => {}
			Ok(true) => {
				failure = Some(format!(
					"it is the same file as the one that stays, {}",
					file.file.path.display()
				));
				continue;
			}
			Err(error) => {
				failure = Some(format!(
					"it could not be told apart from the file that stays, {}: {error}",
					file.file.path.display()
				));
				continue;
			}
		}
		return match Stamp::at(&copy.path).await {
			Ok(stamp) if stamp == ours.stamp => Ok(()),
			Ok(_) => Err(Refusal::Failed(format!("it {CHANGED}"))),
			Err(error) => Err(Refusal::Failed(format!("it {error}"))),
		};
	}

	// The copy stays, so what was read of it is worth keeping.
	if unhashed {
		learned.extend(learn(copy, &ours.hash).await.ok());
	}
	Err(match failure {
		Some(error) => Refusal::Failed(error),
		None if trashed => Refusal::Skip(SkipReason::CopyInTrash),
		None => Refusal::Skip(SkipReason::Differs),
	})
}

const CHANGED: &str = "no longer holds the content it was matched on";

/// A file that stays, and what this job has read of it.
pub(super) struct Kept {
	pub(super) file: Keyed,
	/// The content it was matched on: the store's integrity hash, or what the
	/// first read found.
	expected: Option<String>,
	reading: Option<Reading>,
	/// Why no copy may rely on it. Once set it stands for the whole job.
	failed: Option<String>,
	/// Runs once when the file is confirmed, for a test to change a file
	/// between two checks.
	#[cfg(test)]
	on_confirm: Option<Box<dyn FnOnce() + Send>>,
}

impl Kept {
	pub(super) fn new(file: Keyed) -> Self {
		Self {
			expected: file.entry.integrity_hash.clone(),
			file,
			reading: None,
			failed: None,
			#[cfg(test)]
			on_confirm: None,
		}
	}

	/// Whether the file is there and outside every trash folder, both by the
	/// path the index has for it and by where that path leads now. Asked anew
	/// for each copy.
	async fn may_stand(&mut self) -> Result<bool, String> {
		if is_in_trash(&self.file.path) {
			return Ok(false);
		}
		if let Some(error) = &self.failed {
			return Err(error.clone());
		}
		if let Err(error) = Stamp::at(&self.file.path).await {
			return Err(self.fail(error));
		}
		match tokio::fs::canonicalize(&self.file.path).await {
			Ok(leads_to) => Ok(!is_in_trash(&leads_to)),
			Err(error) => Err(self.fail(format!("could not be located: {error}"))),
		}
	}

	/// The hash of the bytes the file holds now, if they are the expected ones.
	async fn confirm(&mut self, learned: &mut Vec<Learned>) -> Result<String, String> {
		#[cfg(test)]
		if let Some(change) = self.on_confirm.take() {
			change();
		}
		if let Some(error) = &self.failed {
			return Err(error.clone());
		}
		match self.current(learned).await {
			Ok(hash) => Ok(hash),
			Err(error) => Err(self.fail(error)),
		}
	}

	async fn current(&mut self, learned: &mut Vec<Learned>) -> Result<String, String> {
		if let Some(reading) = &self.reading {
			if reading.shows_changes() && Stamp::at(&self.file.path).await? == reading.stamp {
				return Ok(reading.hash.clone());
			}
		}
		let reading = Reading::of(&self.file.path).await?;
		match &self.expected {
			Some(expected) if *expected != reading.hash => return Err(CHANGED.to_string()),
			Some(_) => {}
			None => {
				learned.extend(learn(&self.file, &reading.hash).await.ok());
				self.expected = Some(reading.hash.clone());
			}
		}
		let hash = reading.hash.clone();
		self.reading = Some(reading);
		Ok(hash)
	}

	fn fail(&mut self, error: String) -> String {
		let error = format!("the file that stays, {}, {error}", self.file.path.display());
		self.failed = Some(error.clone());
		error
	}
}

/// The bytes of a regular file, read in full.
struct Reading {
	hash: String,
	stamp: Stamp,
	began: SystemTime,
}

impl Reading {
	async fn of(path: &Path) -> Result<Self, String> {
		let began = SystemTime::now();
		let stamp = Stamp::at(path).await?;
		let hash = ContentHashGenerator::generate_integrity_hash(path)
			.await
			.map_err(|error| format!("could not be read: {error}"))?;
		if Stamp::at(path).await? != stamp {
			return Err("changed while it was read".to_string());
		}
		Ok(Self { hash, stamp, began })
	}

	/// Whether a change since the read would show in the file's stamp.
	fn shows_changes(&self) -> bool {
		self.stamp
			.changed()
			.and_then(|changed| changed.checked_add(COARSEST_CLOCK))
			.is_some_and(|settled| settled < self.began)
	}
}

/// What the filesystem says of a regular file without reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
	size: u64,
	modified: Option<SystemTime>,
	/// Device, inode, and change time in seconds and nanoseconds.
	#[cfg(unix)]
	inode: (u64, u64, i64, i64),
	#[cfg(not(unix))]
	created: Option<SystemTime>,
}

impl Stamp {
	/// The stamp of the regular file at `path` itself, never of what a link
	/// there points to.
	async fn at(path: &Path) -> Result<Self, String> {
		let metadata = tokio::fs::symlink_metadata(path)
			.await
			.map_err(|error| describe(&error))?;
		if !metadata.is_file() {
			return Err("is no longer a regular file".to_string());
		}
		#[cfg(unix)]
		use std::os::unix::fs::MetadataExt;
		Ok(Self {
			size: metadata.len(),
			modified: metadata.modified().ok(),
			#[cfg(unix)]
			inode: (
				metadata.dev(),
				metadata.ino(),
				metadata.ctime(),
				metadata.ctime_nsec(),
			),
			#[cfg(not(unix))]
			created: metadata.created().ok(),
		})
	}

	/// When the file last changed, by a clock its owner cannot set back.
	fn changed(&self) -> Option<SystemTime> {
		#[cfg(unix)]
		{
			let seconds = u64::try_from(self.inode.2).ok()?;
			SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
		}
		#[cfg(not(unix))]
		{
			None
		}
	}
}

/// Whether two paths lead to one file, by a hard link or another spelling.
async fn same_file(a: &Path, b: &Path) -> io::Result<bool> {
	let (a, b) = (a.to_path_buf(), b.to_path_buf());
	tokio::task::spawn_blocking(move || same_file::is_same_file(a, b))
		.await
		.map_err(io::Error::other)?
}

fn describe(error: &io::Error) -> String {
	match error.kind() {
		io::ErrorKind::NotFound => "is gone".to_string(),
		_ => format!("could not be read: {error}"),
	}
}

#[cfg(test)]
mod tests;
