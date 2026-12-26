//! Reinitialization by replacement, and the writer lock that gates it.
//!
//! The writer never reinitializes a cache file in place. It builds a fresh,
//! fully initialized file at `<path>.reinit-<random>` in the same directory,
//! syncs it, and renames it over the path. Every file is therefore
//! initialized exactly once, so a reader holding the old file keeps reading
//! that file's one initialization: its tiles or misses, never bytes from two.
//!
//! A temp file is created and removed only by a writer that holds the
//! exclusive lock on `<path>.lock`, a sibling that is never replaced. The
//! writer takes the lock at open and holds it for the life of its handle, so
//! a temp file found by a writer that holds the lock was left by a writer
//! that no longer exists, and is safe to remove.

use std::{
	ffi::OsString,
	fs::{self, File, OpenOptions, TryLockError},
	io::{self, Write},
	path::{Path, PathBuf},
};

use uuid::Uuid;

use crate::{
	error::{Error, Result},
	layout::{self, Geometry, HEADER_RESERVED},
};

/// Suffix of a replacement in progress: `<path>.reinit-<random>`.
pub(crate) const REINIT_SUFFIX: &str = ".reinit-";

/// Suffix of the writer lock file: `<path>.lock`.
pub(crate) const LOCK_SUFFIX: &str = ".lock";

/// The writer's claim on a cache path, taken at open with a non-blocking
/// exclusive lock on `<path>.lock` and released when the handle drops (or
/// the process dies).
pub(crate) enum WriterLock {
	/// This handle holds the lock: no other writer of this path is live.
	Exclusive { _file: File },
	/// Another handle holds the lock: another writer is live.
	Contended,
	/// The lock file could not be opened or locked, so exclusion is unknown.
	Unavailable,
}

impl WriterLock {
	pub(crate) fn acquire(path: &Path) -> Self {
		let Ok(file) = OpenOptions::new()
			.read(true)
			.write(true)
			.create(true)
			.truncate(false)
			.open(sibling(path, LOCK_SUFFIX))
		else {
			return Self::Unavailable;
		};
		match file.try_lock() {
			Ok(()) => Self::Exclusive { _file: file },
			Err(TryLockError::WouldBlock) => Self::Contended,
			Err(TryLockError::Error(_)) => Self::Unavailable,
		}
	}

	pub(crate) fn is_exclusive(&self) -> bool {
		matches!(self, Self::Exclusive { .. })
	}

	/// Remove `<path>.reinit-*` files left by a writer that crashed mid
	/// replacement. Does nothing unless this handle holds the lock: without
	/// it, a temp file could belong to a live writer. Best effort; a file
	/// that cannot be removed is retried at the next open.
	pub(crate) fn remove_abandoned_temps(&self, path: &Path) {
		if !self.is_exclusive() {
			return;
		}
		let Some(name) = path.file_name() else {
			return;
		};
		let mut prefix = name.to_owned();
		prefix.push(REINIT_SUFFIX);
		let Ok(entries) = fs::read_dir(parent_dir(path)) else {
			return;
		};
		for entry in entries.flatten() {
			if !entry
				.file_name()
				.as_encoded_bytes()
				.starts_with(prefix.as_encoded_bytes())
			{
				continue;
			}
			if entry.file_type().is_ok_and(|kind| kind.is_file()) {
				let _ = fs::remove_file(entry.path());
			}
		}
	}
}

/// Publish a fresh, empty cache file at `path` and return a handle to it.
///
/// The caller must hold the writer lock. If anything fails before the
/// rename, or the rename itself fails, the temp file is removed and
/// [`Error::Replace`] is returned: the old file at `path` is untouched. If
/// the rename succeeds and the directory sync after it fails,
/// [`Error::ReplacedNotDurable`] is returned: the new file is already in
/// service at `path` and stays there; nothing is rolled back.
pub(crate) fn replace(path: &Path, geometry: &Geometry, capacity: u64) -> Result<File> {
	let temp = sibling(path, &format!("{REINIT_SUFFIX}{}", Uuid::now_v7().simple()));
	let file = OpenOptions::new()
		.read(true)
		.write(true)
		.create_new(true)
		.open(&temp)
		.map_err(Error::Replace)?;
	if let Err(error) = initialize(&file, geometry, capacity) {
		drop(file);
		let _ = fs::remove_file(&temp);
		return Err(Error::Replace(error));
	}
	if let Err(error) = step(Step::Rename).and_then(|()| fs::rename(&temp, path)) {
		drop(file);
		let _ = fs::remove_file(&temp);
		return Err(Error::Replace(error));
	}
	step(Step::DirSync)
		.and_then(|()| sync_dir(parent_dir(path)))
		.map_err(Error::ReplacedNotDurable)?;
	Ok(file)
}

/// Stamp the header, size the file (sparse past the header), and sync it,
/// so the file is complete on disk before its name can point at it.
fn initialize(file: &File, geometry: &Geometry, capacity: u64) -> io::Result<()> {
	step(Step::TempCreated)?;
	let mut header = vec![0u8; HEADER_RESERVED as usize];
	layout::write_header(&mut header, geometry, capacity);
	(&*file).write_all(&header)?;
	file.set_len(geometry.file_len(capacity))?;
	file.sync_all()?;
	step(Step::TempSynced)
}

/// Make the rename itself durable. Windows has no directory handle to sync
/// through std; NTFS journals the rename as metadata.
#[cfg(unix)]
fn sync_dir(dir: &Path) -> io::Result<()> {
	File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> io::Result<()> {
	Ok(())
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
	let mut name: OsString = path.as_os_str().to_owned();
	name.push(suffix);
	name.into()
}

fn parent_dir(path: &Path) -> &Path {
	path.parent()
		.filter(|parent| !parent.as_os_str().is_empty())
		.unwrap_or(Path::new("."))
}

/// Points in a replacement where tests pause, crash, or inject a failure.
/// At [`Step::Rename`] and [`Step::DirSync`] an injected error stands in for
/// the rename's or the directory sync's own failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
	TempCreated,
	TempSynced,
	Rename,
	DirSync,
}

#[cfg(test)]
type Hook = Box<dyn FnMut(Step) -> io::Result<()>>;

#[cfg(test)]
thread_local! {
	static HOOK: std::cell::RefCell<Option<Hook>> = const { std::cell::RefCell::new(None) };
}

fn step(step: Step) -> io::Result<()> {
	#[cfg(test)]
	{
		HOOK.with(|hook| hook.borrow_mut().as_mut().map_or(Ok(()), |hook| hook(step)))
	}
	#[cfg(not(test))]
	{
		let _ = step;
		Ok(())
	}
}

/// Run `f` with `hook` called at every replacement step on this thread.
#[cfg(test)]
pub(crate) fn with_hook<R>(
	hook: impl FnMut(Step) -> io::Result<()> + 'static,
	f: impl FnOnce() -> R,
) -> R {
	struct Clear;
	impl Drop for Clear {
		fn drop(&mut self) {
			HOOK.with(|hook| hook.borrow_mut().take());
		}
	}
	HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
	let _clear = Clear;
	f()
}

#[cfg(test)]
mod tests {
	use std::{
		cell::RefCell,
		panic::{self, AssertUnwindSafe},
		rc::Rc,
	};

	use super::*;
	use crate::{
		layout::SLOT_HEADER_LEN, reader::TestClock, Frame, Pvcache, PvcacheReader, TileState,
	};

	/// Envelope of the file being replaced, and of its replacement. They
	/// differ so a reader can tell which initialization it has open.
	const OLD: u32 = 16;
	const NEW: u32 = 32;
	const KEY: Uuid = Uuid::from_u128(0x5d17_4000);
	const VERSION: u64 = 1;
	const OLD_BYTE: u8 = 0xAA;
	const NEW_BYTE: u8 = 0xBB;
	/// Fits both envelopes, so the old and new records can match byte for byte.
	const FRAME: Frame = Frame {
		content_width: 8,
		content_height: 8,
		source_width: 8,
		source_height: 8,
	};
	const FRAME_LEN: usize = 8 * 8 * 4;

	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	enum OldFile {
		/// A valid file with another envelope: readers can still read it.
		OtherEnvelope,
		/// Bad magic: readers already miss on it.
		Corrupt,
	}

	/// What a reader opened at the path sees.
	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	enum Seen {
		Old,
		Corrupt,
		New,
	}

	/// A cache at `<tmp>/thumbs.pvcache` holding KEY at OLD_BYTE, envelope OLD.
	fn setup(old: OldFile) -> (tempfile::TempDir, PathBuf) {
		let dir = tempfile::tempdir().expect("tempdir");
		let path = dir.path().join("thumbs.pvcache");
		{
			let mut cache = Pvcache::open_or_create(&path, OLD, OLD).expect("create old");
			cache
				.write(KEY, VERSION, FRAME, &[OLD_BYTE; FRAME_LEN])
				.expect("write old");
		}
		if old == OldFile::Corrupt {
			let file = OpenOptions::new()
				.write(true)
				.open(&path)
				.expect("open raw");
			write_at(&file, 0, b"NOTCACHE");
		}
		(dir, path)
	}

	fn temps(path: &Path) -> Vec<PathBuf> {
		let mut prefix = path.file_name().unwrap().to_owned();
		prefix.push(REINIT_SUFFIX);
		let mut found: Vec<PathBuf> = fs::read_dir(path.parent().unwrap())
			.unwrap()
			.flatten()
			.filter(|entry| {
				entry
					.file_name()
					.as_encoded_bytes()
					.starts_with(prefix.as_encoded_bytes())
			})
			.map(|entry| entry.path())
			.collect();
		found.sort();
		found
	}

	fn assert_reads_old(reader: &mut PvcacheReader) {
		assert_eq!(
			reader.tile_width(),
			OLD,
			"handle should still be on the old file"
		);
		let mut buf = vec![0u8; reader.tile_len()];
		assert_eq!(
			reader.get(KEY, VERSION, &mut buf).expect("read old"),
			TileState::Fresh { frame: FRAME }
		);
		assert!(
			buf[..FRAME_LEN].iter().all(|b| *b == OLD_BYTE),
			"old handle returned bytes that are not the old tile"
		);
	}

	fn seen_at(path: &Path) -> Seen {
		match PvcacheReader::open(path) {
			Err(Error::Incompatible) => Seen::Corrupt,
			Err(error) => panic!("reader open at the path failed: {error}"),
			Ok(mut reader) if reader.tile_width() == OLD => {
				assert_reads_old(&mut reader);
				Seen::Old
			}
			Ok(mut reader) => {
				assert_eq!(reader.tile_width(), NEW);
				let mut buf = vec![0u8; reader.tile_len()];
				assert_eq!(
					reader.get(KEY, VERSION, &mut buf).expect("read new"),
					TileState::Absent,
					"a fresh init holds no tiles yet"
				);
				Seen::New
			}
		}
	}

	fn old_seen(old: OldFile) -> Seen {
		match old {
			OldFile::OtherEnvelope => Seen::Old,
			OldFile::Corrupt => Seen::Corrupt,
		}
	}

	fn read_at(file: &File, offset: u64, buf: &mut [u8]) {
		#[cfg(unix)]
		{
			use std::os::unix::fs::FileExt;
			file.read_exact_at(buf, offset).expect("pread");
		}
		#[cfg(windows)]
		{
			use std::os::windows::fs::FileExt;
			let mut done = 0;
			while done < buf.len() {
				let n = file
					.seek_read(&mut buf[done..], offset + done as u64)
					.expect("seek_read");
				assert!(n > 0, "short read at {}", offset + done as u64);
				done += n;
			}
		}
	}

	fn write_at(file: &File, offset: u64, bytes: &[u8]) {
		#[cfg(unix)]
		{
			use std::os::unix::fs::FileExt;
			file.write_all_at(bytes, offset).expect("pwrite");
		}
		#[cfg(windows)]
		{
			use std::os::windows::fs::FileExt;
			let mut done = 0;
			while done < bytes.len() {
				done += file
					.seek_write(&bytes[done..], offset + done as u64)
					.expect("seek_write");
			}
		}
	}

	/// Slot 0's 64-byte record, read by position. Slot 0 sits right after
	/// the header for every envelope.
	fn record(file: &File) -> [u8; SLOT_HEADER_LEN as usize] {
		let mut buf = [0u8; SLOT_HEADER_LEN as usize];
		read_at(file, HEADER_RESERVED, &mut buf);
		buf
	}

	/// A positional seqlock read whose record and pixel reads straddle a
	/// complete reinit and a rewrite of the same key at the same slot,
	/// version and sequence: the in-place ABA, reproduced byte for byte. The
	/// old handle's record is unchanged on both sides and its pixels are the
	/// old ones, so the read is consistent with the old init. A reader opened
	/// afterwards sees the new init.
	#[test]
	fn a_read_spanning_a_reinit_stays_on_the_old_init() {
		let (_dir, path) = setup(OldFile::OtherEnvelope);
		let positional = File::open(&path).expect("open positional");
		let mut mapped =
			PvcacheReader::open_with_clock(&path, &TestClock::default()).expect("open mapped");

		let before = record(&positional);

		let mut writer = Pvcache::open_or_create(&path, NEW, NEW).expect("reinit");
		writer
			.write(KEY, VERSION, FRAME, &[NEW_BYTE; FRAME_LEN])
			.expect("write new");
		let fresh = File::open(&path).expect("open fresh");
		assert_eq!(
			record(&fresh),
			before,
			"the new init's record matches the old one byte for byte; only a new file tells them apart"
		);

		let mut pixels = [0u8; FRAME_LEN];
		read_at(&positional, HEADER_RESERVED + SLOT_HEADER_LEN, &mut pixels);
		let after = record(&positional);
		assert_eq!(before, after, "old handle's record changed under it");
		assert!(
			pixels.iter().all(|b| *b == OLD_BYTE),
			"old handle read pixels from the new init"
		);
		assert_reads_old(&mut mapped);

		let mut reader = PvcacheReader::open(&path).expect("open after");
		assert_eq!(reader.tile_width(), NEW);
		let mut buf = vec![0u8; reader.tile_len()];
		assert_eq!(
			reader.get(KEY, VERSION, &mut buf).expect("read new"),
			TileState::Fresh { frame: FRAME }
		);
		assert!(buf[..FRAME_LEN].iter().all(|b| *b == NEW_BYTE));
	}

	/// The rename over a file that is open and mapped elsewhere succeeds,
	/// and both old handles keep the old init. This is the case Windows
	/// could refuse, so it runs everywhere, Windows included.
	#[test]
	fn reinit_replaces_a_file_held_open_and_mapped() {
		let (_dir, path) = setup(OldFile::OtherEnvelope);
		let mut mapped =
			PvcacheReader::open_with_clock(&path, &TestClock::default()).expect("open mapped");
		let positional = File::open(&path).expect("open positional");
		let before = record(&positional);

		let writer = Pvcache::open_or_create(&path, NEW, NEW)
			.unwrap_or_else(|error| panic!("rename over an open, mapped file failed: {error}"));
		assert_eq!(writer.tile_width(), NEW);
		assert!(temps(&path).is_empty(), "temp file left behind");

		assert_reads_old(&mut mapped);
		assert_eq!(record(&positional), before);
		let mut pixels = [0u8; FRAME_LEN];
		read_at(&positional, HEADER_RESERVED + SLOT_HEADER_LEN, &mut pixels);
		assert!(pixels.iter().all(|b| *b == OLD_BYTE));

		assert_eq!(seen_at(&path), Seen::New);
	}

	/// A crash at each step of a replacement: the path names a valid old or
	/// new file throughout, a reader opened at the path never sees a mix, a
	/// handle on the old file keeps reading it, and the stray temp file is
	/// removed at the next open.
	#[test]
	fn a_reinit_interrupted_at_each_step_leaves_the_old_or_the_new_file() {
		let steps = [
			Step::TempCreated,
			Step::TempSynced,
			Step::Rename,
			Step::DirSync,
		];
		for old in [OldFile::OtherEnvelope, OldFile::Corrupt] {
			for crash_at in steps {
				let (_dir, path) = setup(old);
				let mut held = (old == OldFile::OtherEnvelope).then(|| {
					PvcacheReader::open_with_clock(&path, &TestClock::default()).expect("open held")
				});

				let observed = Rc::new(RefCell::new(Vec::new()));
				let hook = {
					let observed = Rc::clone(&observed);
					let path = path.clone();
					move |step: Step| {
						observed
							.borrow_mut()
							.push((step, seen_at(&path), temps(&path).len()));
						if step == crash_at {
							panic!("simulated crash at {step:?}");
						}
						Ok(())
					}
				};
				let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
					with_hook(hook, || Pvcache::open_or_create(&path, NEW, NEW).map(drop))
				}));
				assert!(
					outcome.is_err(),
					"{old:?}/{crash_at:?}: the crash did not happen"
				);

				let crashed = steps.iter().position(|s| *s == crash_at).unwrap();
				let observed = observed.borrow();
				assert_eq!(observed.len(), crashed + 1, "{old:?}/{crash_at:?}");
				for (step, seen, temp_count) in observed.iter() {
					let renamed = *step == Step::DirSync;
					let expected = if renamed { Seen::New } else { old_seen(old) };
					assert_eq!(*seen, expected, "{old:?}: path at {step:?}");
					assert_eq!(
						*temp_count,
						usize::from(!renamed),
						"{old:?}: temps at {step:?}"
					);
				}

				let renamed = crash_at == Step::DirSync;
				let expected = if renamed { Seen::New } else { old_seen(old) };
				assert_eq!(
					seen_at(&path),
					expected,
					"{old:?}/{crash_at:?}: after the crash"
				);
				assert_eq!(
					temps(&path).len(),
					usize::from(!renamed),
					"{old:?}/{crash_at:?}"
				);
				if let Some(held) = held.as_mut() {
					assert_reads_old(held);
				}

				let cache = Pvcache::open_or_create(&path, NEW, NEW).expect("next open");
				assert!(cache.is_empty());
				assert!(
					temps(&path).is_empty(),
					"{old:?}/{crash_at:?}: stray not removed"
				);
				assert_eq!(seen_at(&path), Seen::New);
				if let Some(held) = held.as_mut() {
					assert_reads_old(held);
				}
			}
		}
	}

	/// A failed rename removes the temp file, surfaces the error, and leaves
	/// the old file at the path, valid.
	#[test]
	fn a_failed_rename_leaves_the_old_file() {
		let (_dir, path) = setup(OldFile::OtherEnvelope);
		let mut held =
			PvcacheReader::open_with_clock(&path, &TestClock::default()).expect("open held");

		let result = with_hook(
			|step| match step {
				Step::Rename => Err(io::Error::other("injected rename failure")),
				_ => Ok(()),
			},
			|| Pvcache::open_or_create(&path, NEW, NEW),
		);
		match result {
			Err(Error::Replace(error)) => {
				assert_eq!(error.to_string(), "injected rename failure")
			}
			Err(error) => panic!("expected Error::Replace, got {error}"),
			Ok(_) => panic!("the injected rename failure was not surfaced"),
		}
		assert!(temps(&path).is_empty(), "temp file not removed");
		assert_eq!(seen_at(&path), Seen::Old);
		assert_reads_old(&mut held);

		// The failure released the lock: the next open replaces the file.
		Pvcache::open_or_create(&path, NEW, NEW).expect("retry");
		assert_eq!(seen_at(&path), Seen::New);
	}

	/// A directory sync that fails after the rename is a durability failure,
	/// not a rollback: the new file stays in service at the path and the old
	/// one is not restored.
	#[test]
	fn a_failed_directory_sync_keeps_the_new_file() {
		let (_dir, path) = setup(OldFile::OtherEnvelope);
		let mut held =
			PvcacheReader::open_with_clock(&path, &TestClock::default()).expect("open held");

		let result = with_hook(
			|step| match step {
				Step::DirSync => Err(io::Error::other("injected directory sync failure")),
				_ => Ok(()),
			},
			|| Pvcache::open_or_create(&path, NEW, NEW),
		);
		let error = match result {
			Err(error @ Error::ReplacedNotDurable(_)) => error,
			Err(error) => panic!("expected Error::ReplacedNotDurable, got {error}"),
			Ok(_) => panic!("the injected directory sync failure was not surfaced"),
		};
		assert!(error.to_string().contains("may not survive a power loss"));
		assert!(temps(&path).is_empty());
		assert_eq!(
			seen_at(&path),
			Seen::New,
			"the new file must stay in service"
		);
		assert_reads_old(&mut held);

		// The next open adopts the new file rather than replacing it again.
		let cache = Pvcache::open_or_create(&path, NEW, NEW).expect("adopt");
		assert!(cache.is_empty());
		assert_eq!(seen_at(&path), Seen::New);
	}

	/// Cleanup runs only under the writer lock, and only on this path's own
	/// `.reinit-*` files. While another handle holds the lock, nothing is
	/// removed and no replacement is attempted.
	#[test]
	fn abandoned_temps_are_removed_only_under_the_writer_lock() {
		let (dir, path) = setup(OldFile::OtherEnvelope);
		let stray = sibling(&path, ".reinit-abandoned");
		let unrelated = [
			dir.path().join("thumbs.pvcache.reinitx"),
			dir.path().join("other.pvcache.reinit-1"),
			dir.path().join("thumbs.reinit-1"),
		];
		for file in std::iter::once(&stray).chain(&unrelated) {
			fs::write(file, b"x").expect("create");
		}

		let other_writer = OpenOptions::new()
			.write(true)
			.create(true)
			.truncate(false)
			.open(sibling(&path, LOCK_SUFFIX))
			.expect("open lock");
		other_writer
			.try_lock()
			.expect("take the lock as another writer");

		match Pvcache::open_or_create(&path, OLD, OLD) {
			Err(Error::NotExclusive) => {}
			Err(error) => panic!("expected Error::NotExclusive, got {error}"),
			Ok(_) => panic!("adopted the file while another writer held the lock"),
		}
		assert!(stray.exists(), "cleanup ran without the lock");
		match Pvcache::open_or_create(&path, NEW, NEW) {
			Err(Error::NotExclusive) => {}
			Err(error) => panic!("expected Error::NotExclusive, got {error}"),
			Ok(_) => panic!("replaced the file while another writer held the lock"),
		}
		assert_eq!(
			temps(&path),
			vec![stray.clone()],
			"a temp was created without the lock"
		);
		assert_eq!(seen_at(&path), Seen::Old);

		drop(other_writer);
		drop(Pvcache::open_or_create(&path, OLD, OLD).expect("adopt with the lock"));
		assert!(!stray.exists(), "abandoned temp not removed under the lock");
		for file in &unrelated {
			assert!(
				file.exists(),
				"{} is not this path's temp file",
				file.display()
			);
		}
	}

	/// The lock file's identity, so a test can show it is never replaced.
	fn lock_identity(path: &Path) -> (u64, u64) {
		file_identity(&sibling(path, LOCK_SUFFIX))
	}

	/// A file's identity. Windows std exposes no stable file id, so there it
	/// is the length, and the tests show only that the file stays.
	fn file_identity(path: &Path) -> (u64, u64) {
		let meta = fs::metadata(path).expect("file exists");
		#[cfg(unix)]
		{
			use std::os::unix::fs::MetadataExt;
			(meta.dev(), meta.ino())
		}
		#[cfg(not(unix))]
		{
			(meta.len(), 0)
		}
	}

	/// A second writer of the same path, while the first is live: it cannot
	/// reinitialize the file, it creates and removes nothing, and the first
	/// writer's file stays in service and writable. The lock file is the
	/// same file throughout.
	#[test]
	fn a_competing_writer_cannot_reinitialize_under_a_live_writer() {
		let (_dir, path) = setup(OldFile::OtherEnvelope);
		let mut first = Pvcache::open_or_create(&path, NEW, NEW).expect("first writer");
		let lock = lock_identity(&path);
		let stray = sibling(&path, ".reinit-of-the-first-writer");
		fs::write(&stray, b"x").expect("create");

		match Pvcache::open_or_create(&path, OLD, OLD) {
			Err(Error::NotExclusive) => {}
			Err(error) => panic!("expected Error::NotExclusive, got {error}"),
			Ok(_) => panic!("a second writer replaced a live writer's file"),
		}
		assert!(stray.exists(), "a competing writer removed a temp file");
		assert_eq!(temps(&path), vec![stray.clone()]);
		assert_eq!(lock_identity(&path), lock, "the lock file was replaced");

		first
			.write(KEY, VERSION, FRAME, &[NEW_BYTE; FRAME_LEN])
			.expect("the first writer still writes");
		let mut reader = PvcacheReader::open(&path).expect("open");
		assert_eq!(reader.tile_width(), NEW);
		let mut buf = vec![0u8; reader.tile_len()];
		assert_eq!(
			reader.get(KEY, VERSION, &mut buf).expect("read"),
			TileState::Fresh { frame: FRAME }
		);
		assert!(buf[..FRAME_LEN].iter().all(|b| *b == NEW_BYTE));
	}

	/// A second writer of a valid file the first writer owns: it would adopt
	/// the file, but the lock is held, so it gets `Error::NotExclusive`
	/// before it opens a writable handle or cleans up. No file is removed,
	/// and the file's bytes and identity are unchanged. Once the first
	/// writer drops, the next writer adopts the file and writes to it.
	#[test]
	fn a_competing_writer_cannot_adopt_under_a_live_writer() {
		let (_dir, path) = setup(OldFile::OtherEnvelope);
		let mut first = Pvcache::open_or_create(&path, OLD, OLD).expect("first writer adopts");
		first
			.write(KEY, VERSION, FRAME, &[OLD_BYTE; FRAME_LEN])
			.expect("first writer writes");
		first.flush().expect("flush");
		let stray = sibling(&path, ".reinit-of-the-first-writer");
		fs::write(&stray, b"x").expect("create");
		let identity = file_identity(&path);
		let lock = lock_identity(&path);
		let bytes = fs::read(&path).expect("read the file");

		match Pvcache::open_or_create(&path, OLD, OLD) {
			Err(Error::NotExclusive) => {}
			Err(error) => panic!("expected Error::NotExclusive, got {error}"),
			Ok(_) => panic!("a second writer adopted a live writer's file"),
		}
		assert!(stray.exists(), "a competing writer removed a temp file");
		assert_eq!(temps(&path), vec![stray.clone()]);
		assert_eq!(file_identity(&path), identity, "the file was replaced");
		assert_eq!(lock_identity(&path), lock, "the lock file was replaced");
		assert_eq!(
			fs::read(&path).expect("read the file"),
			bytes,
			"a refused writer changed the file"
		);

		drop(first);
		let mut next = Pvcache::open_or_create(&path, OLD, OLD).expect("adopt after the drop");
		assert_eq!(file_identity(&path), identity, "adopted, not replaced");
		assert_eq!(next.tile_width(), OLD);
		assert!(next.contains(KEY));
		next.write(KEY, VERSION + 1, FRAME, &[NEW_BYTE; FRAME_LEN])
			.expect("the next writer writes");
		let mut reader = PvcacheReader::open(&path).expect("open");
		let mut buf = vec![0u8; reader.tile_len()];
		assert_eq!(
			reader.get(KEY, VERSION + 1, &mut buf).expect("read"),
			TileState::Fresh { frame: FRAME }
		);
		assert!(buf[..FRAME_LEN].iter().all(|b| *b == NEW_BYTE));
	}

	/// What the child prints once it holds the lock. libtest prints the test
	/// name on the same line first, so the parent matches it anywhere.
	const LOCKED_MARKER: &str = "SD_PVCACHE_CHILD_HOLDS_THE_LOCK";

	/// The test binary runs this in a child process: open a writer, which
	/// takes the lock, say so on stdout, and block on stdin until the parent
	/// kills the process. Ignored, and a no-op without its variable.
	#[test]
	#[ignore = "run only as the child of the_lock_is_released_when_its_writer_process_dies"]
	fn lock_holder_child() {
		let Some(path) = std::env::var_os("SD_PVCACHE_LOCK_CHILD") else {
			return;
		};
		let _writer = Pvcache::open_or_create(Path::new(&path), OLD, OLD).expect("child writer");
		println!("{LOCKED_MARKER}");
		io::Write::flush(&mut io::stdout()).expect("flush");
		let mut line = String::new();
		let _ = io::stdin().read_line(&mut line);
		std::process::abort();
	}

	/// Restart and reacquisition. A writer process takes the lock and is
	/// killed while holding it, with no chance to drop its handle. While it
	/// lives, another writer is refused; once it is dead, the OS has released
	/// the lock, and the next writer takes it, removes the dead writer's
	/// stray temp file and reinitializes the file. The lock file is never
	/// removed or recreated. Then a writer dropped normally also releases it.
	/// The parent blocks on the child's output and on its exit. Windows may
	/// release the lock slightly after the exit, so the reacquisition retries
	/// while the lock is contended, up to a deadline; success is always the
	/// lock being taken, never a sleep.
	#[test]
	fn the_lock_is_released_when_its_writer_process_dies() {
		use std::io::BufRead;
		use std::process::{Command, Stdio};
		use std::time::{Duration, Instant};

		let (_dir, path) = setup(OldFile::OtherEnvelope);
		let mut child = Command::new(std::env::current_exe().expect("test binary"))
			.args([
				"--ignored",
				"--exact",
				"reinit::tests::lock_holder_child",
				"--nocapture",
				"--test-threads=1",
			])
			.env("SD_PVCACHE_LOCK_CHILD", &path)
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::null())
			.spawn()
			.expect("spawn the lock holder");
		let stdout = child.stdout.take().expect("child stdout");
		let locked = io::BufReader::new(stdout)
			.lines()
			.map_while(std::result::Result::ok)
			.any(|line| line.contains(LOCKED_MARKER));
		assert!(locked, "the child exited before it took the lock");
		let lock = lock_identity(&path);

		let stray = sibling(&path, ".reinit-left-by-a-crash");
		fs::write(&stray, b"x").expect("create");
		match Pvcache::open_or_create(&path, NEW, NEW) {
			Err(Error::NotExclusive) => {}
			Err(error) => panic!("expected Error::NotExclusive, got {error}"),
			Ok(_) => panic!("replaced the file while a live process held the lock"),
		}
		assert!(stray.exists());

		child.kill().expect("kill the lock holder");
		let status = child.wait().expect("wait for the lock holder");
		assert!(!status.success(), "the child was killed, not finished");

		// Windows may release a dead process's lock shortly after `wait`
		// returns, so retry while the lock is still contended, up to a
		// deadline. A refused open touches nothing, so a retry is safe. Any
		// other error fails at once.
		let started = Instant::now();
		let deadline = started + Duration::from_secs(10);
		let mut attempts = 0u32;
		let restarted = loop {
			attempts += 1;
			match Pvcache::open_or_create(&path, NEW, NEW) {
				Ok(cache) => break cache,
				Err(Error::NotExclusive) if Instant::now() < deadline => {
					std::thread::sleep(Duration::from_millis(10));
				}
				Err(error @ Error::NotExclusive) => panic!(
					"the dead writer's lock was not released after {attempts} attempts in {:?}: last result {error}",
					started.elapsed()
				),
				Err(error) => panic!("reopening after the writer died failed: {error}"),
			}
		};
		assert!(!stray.exists(), "the dead writer's temp was not removed");
		assert!(temps(&path).is_empty());
		assert_eq!(seen_at(&path), Seen::New);
		assert_eq!(lock_identity(&path), lock, "the lock file was replaced");

		drop(restarted);
		// A drop releases the lock too: the next writer takes it and
		// replaces the file with a fresh one at the other envelope.
		let reacquired = Pvcache::open_or_create(&path, OLD, OLD).expect("reacquired after a drop");
		assert_eq!(reacquired.tile_width(), OLD);
		assert!(reacquired.is_empty());
		assert_eq!(
			PvcacheReader::open(&path).expect("open").tile_width(),
			OLD,
			"the path names the reacquiring writer's file"
		);
		assert_eq!(lock_identity(&path), lock, "the lock file was replaced");
	}
}
