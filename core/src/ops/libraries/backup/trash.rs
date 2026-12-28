//! # Restore trash pruning
//!
//! A `restore --replace` parks what it displaces under
//! `restore-trash/<library>-<time>/` instead of deleting it, so a restore
//! that turned out wrong can be undone by hand. Left alone those copies
//! accumulate a whole library's stores per restore, so a successful restore
//! prunes the directory down to the newest few entries for that library.
//! The entry the restore just wrote is never pruned, whatever the limit:
//! it is the only way back from the restore that is still fresh.
//!
//! A refused replace can leave an empty entry behind. Counting one would push
//! a real recovery copy past the limit, so only an entry confirmed to hold
//! something is counted or removed.

use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Remove this library's oldest trash entries beyond `keep`, never
/// `just_created`, and return the paths removed.
///
/// Entries are `<library id>-<UTC time>` directories, so their names sort
/// in creation order. Only confirmed recovery copies are ranked: an entry that
/// is a link, holds no files or cannot be read completely neither counts
/// toward `keep` nor is removed. Other libraries' entries and anything not
/// matching the pattern are left alone.
/// A removal that fails is logged and skipped: pruning is housekeeping
/// after a restore that already succeeded, and must not turn that success
/// into an error.
pub async fn prune(
	trash_root: &Path,
	library_id: Uuid,
	keep: u32,
	just_created: Option<&Path>,
) -> Vec<PathBuf> {
	let prefix = format!("{}-", library_id.simple());
	let mut entries = Vec::new();
	let Ok(mut dir) = tokio::fs::read_dir(trash_root).await else {
		return entries;
	};
	while let Ok(Some(entry)) = dir.next_entry().await {
		let name = entry.file_name();
		let Some(name) = name.to_str() else {
			continue;
		};
		if !name.starts_with(&prefix) {
			continue;
		}
		let path = entry.path();
		// The entry's own type: a link to a directory is not a directory here.
		match entry.file_type().await {
			Ok(kind) if kind.is_dir() => {}
			Ok(_) => continue,
			Err(error) => {
				warn_unconfirmed(library_id, &path, &error);
				continue;
			}
		}
		let walked = path.clone();
		let holds_files = tokio::task::spawn_blocking(move || holds_files(&walked))
			.await
			.unwrap_or_else(|error| Err(std::io::Error::other(error)));
		match holds_files {
			Ok(true) => entries.push(path),
			Ok(false) => {}
			Err(error) => warn_unconfirmed(library_id, &path, &error),
		}
	}
	entries.sort();
	entries.reverse();

	let mut removed = Vec::new();
	for path in entries.into_iter().skip(keep as usize) {
		if just_created.is_some_and(|current| current == path) {
			continue;
		}
		match tokio::fs::remove_dir_all(&path).await {
			Ok(()) => {
				tracing::info!(
					library = %library_id,
					path = %path.display(),
					"pruned displaced library state from restore-trash"
				);
				removed.push(path);
			}
			Err(error) => tracing::warn!(
				library = %library_id,
				path = %path.display(),
				%error,
				"could not prune restore-trash entry; leaving it"
			),
		}
	}
	removed
}

/// Whether anything but directories is under `dir`, at any depth. The whole
/// tree is walked even after a file is found, so that one unreadable part
/// makes the answer an error. A link or junction is not followed and counts
/// as something held.
fn holds_files(dir: &Path) -> std::io::Result<bool> {
	let mut found = false;
	let mut pending = vec![dir.to_path_buf()];
	while let Some(dir) = pending.pop() {
		for entry in std::fs::read_dir(&dir)? {
			let entry = entry?;
			if entry.file_type()?.is_dir() {
				pending.push(entry.path());
			} else {
				found = true;
			}
		}
	}
	Ok(found)
}

fn warn_unconfirmed(library: Uuid, path: &Path, error: &std::io::Error) {
	tracing::warn!(
		library = %library,
		path = %path.display(),
		%error,
		"could not read all of a restore-trash entry; leaving it out of pruning"
	);
}

#[cfg(test)]
mod tests {
	use super::prune;
	use std::path::{Path, PathBuf};
	use uuid::Uuid;

	fn entry(root: &Path, id: Uuid, stamp: &str) -> PathBuf {
		let dir = root.join(format!("{}-{stamp}", id.simple()));
		std::fs::create_dir_all(dir.join("library")).unwrap();
		std::fs::write(dir.join("library").join("library.json"), "{}").unwrap();
		dir
	}

	#[tokio::test]
	async fn keeps_newest_per_library_and_the_current_entry() {
		let tmp = tempfile::tempdir().unwrap();
		let a = Uuid::now_v7();
		let b = Uuid::now_v7();
		let a1 = entry(tmp.path(), a, "20261001T000000Z");
		let a2 = entry(tmp.path(), a, "20261002T000000Z");
		let a3 = entry(tmp.path(), a, "20261003T000000Z");
		let a4 = entry(tmp.path(), a, "20261004T000000Z");
		let b1 = entry(tmp.path(), b, "20260901T000000Z");
		let stray_file = tmp.path().join(format!("{}-notadir", a.simple()));
		std::fs::write(&stray_file, "x").unwrap();
		let unrelated = tmp.path().join("something-else");
		std::fs::create_dir(&unrelated).unwrap();

		let removed = prune(tmp.path(), a, 2, Some(&a4)).await;

		assert_eq!(removed, vec![a2.clone(), a1.clone()]);
		assert!(!a1.exists());
		assert!(!a2.exists());
		assert!(a3.exists());
		assert!(a4.exists());
		assert!(b1.exists(), "another library's entries are untouched");
		assert!(stray_file.exists());
		assert!(unrelated.exists());
	}

	#[tokio::test]
	async fn zero_keeps_only_the_current_entry() {
		let tmp = tempfile::tempdir().unwrap();
		let a = Uuid::now_v7();
		let old = entry(tmp.path(), a, "20261001T000000Z");
		let current = entry(tmp.path(), a, "20261002T000000Z");

		let removed = prune(tmp.path(), a, 0, Some(&current)).await;

		assert_eq!(removed, vec![old.clone()]);
		assert!(!old.exists());
		assert!(current.exists());
	}

	#[tokio::test]
	async fn missing_trash_dir_and_nothing_to_prune_are_quiet() {
		let tmp = tempfile::tempdir().unwrap();
		let a = Uuid::now_v7();
		assert!(prune(&tmp.path().join("absent"), a, 2, None)
			.await
			.is_empty());
		let only = entry(tmp.path(), a, "20261001T000000Z");
		assert!(prune(tmp.path(), a, 2, Some(&only)).await.is_empty());
		assert!(only.exists());
	}

	/// An entry holding only directories, some of them nested.
	fn hollow(root: &Path, id: Uuid, stamp: &str) -> PathBuf {
		let dir = root.join(format!("{}-{stamp}", id.simple()));
		std::fs::create_dir_all(dir.join("sources").join("nested").join("deeper")).unwrap();
		std::fs::create_dir(dir.join("library")).unwrap();
		dir
	}

	#[tokio::test]
	async fn nested_empty_folders_neither_count_nor_get_removed() {
		let tmp = tempfile::tempdir().unwrap();
		let a = Uuid::now_v7();
		let hollow_old = hollow(tmp.path(), a, "20261001T000000Z");
		let a1 = entry(tmp.path(), a, "20261002T000000Z");
		let a2 = entry(tmp.path(), a, "20261003T000000Z");
		let a3 = entry(tmp.path(), a, "20261004T000000Z");
		let hollow_new = hollow(tmp.path(), a, "20261005T000000Z");
		let empty = tmp.path().join(format!("{}-20261006T000000Z", a.simple()));
		std::fs::create_dir(&empty).unwrap();

		let removed = prune(tmp.path(), a, 2, None).await;

		assert_eq!(removed, vec![a1.clone()], "only the one beyond the limit");
		assert!(!a1.exists());
		assert!(a2.exists());
		assert!(a3.exists());
		for kept in [&hollow_old, &hollow_new] {
			assert!(kept.join("sources").join("nested").join("deeper").is_dir());
			assert!(kept.join("library").is_dir());
		}
		assert!(empty.is_dir());
	}

	#[tokio::test]
	async fn another_librarys_entries_are_untouched_at_any_limit() {
		let tmp = tempfile::tempdir().unwrap();
		let a = Uuid::now_v7();
		let b = Uuid::now_v7();
		let a1 = entry(tmp.path(), a, "20261001T000000Z");
		let others = [
			entry(tmp.path(), b, "20260901T000000Z"),
			entry(tmp.path(), b, "20260902T000000Z"),
			entry(tmp.path(), b, "20261101T000000Z"),
			hollow(tmp.path(), b, "20261102T000000Z"),
		];

		assert!(prune(tmp.path(), a, 1, None).await.is_empty());
		assert_eq!(prune(tmp.path(), a, 0, None).await, vec![a1]);

		for other in &others[..3] {
			assert_eq!(
				std::fs::read(other.join("library").join("library.json")).unwrap(),
				b"{}"
			);
		}
		assert!(others[3].join("library").is_dir());
	}

	#[tokio::test]
	async fn zero_removes_recovery_copies_but_not_empty_entries() {
		let tmp = tempfile::tempdir().unwrap();
		let a = Uuid::now_v7();
		let old = entry(tmp.path(), a, "20261001T000000Z");
		let empty = hollow(tmp.path(), a, "20261002T000000Z");
		let current = entry(tmp.path(), a, "20261003T000000Z");

		let removed = prune(tmp.path(), a, 0, Some(&current)).await;

		assert_eq!(removed, vec![old.clone()]);
		assert!(!old.exists());
		assert!(empty.join("library").is_dir());
		assert!(current.join("library").join("library.json").is_file());
	}

	#[cfg(unix)]
	#[tokio::test]
	async fn a_linked_entry_is_neither_ranked_nor_removed() {
		let tmp = tempfile::tempdir().unwrap();
		let elsewhere = tempfile::tempdir().unwrap();
		let a = Uuid::now_v7();
		let real = entry(tmp.path(), a, "20261001T000000Z");
		let target = entry(elsewhere.path(), a, "20261002T000000Z");
		let link = tmp.path().join(format!("{}-20261002T000000Z", a.simple()));
		std::os::unix::fs::symlink(&target, &link).unwrap();

		// Ranked, the link would be the newest and push the real entry out.
		assert!(prune(tmp.path(), a, 1, None).await.is_empty());
		assert!(real.join("library").join("library.json").is_file());

		assert_eq!(prune(tmp.path(), a, 0, None).await, vec![real]);
		assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
		assert!(target.join("library").join("library.json").is_file());
	}

	#[cfg(unix)]
	#[tokio::test]
	async fn a_link_inside_an_entry_counts_but_is_not_followed() {
		let tmp = tempfile::tempdir().unwrap();
		let elsewhere = tempfile::tempdir().unwrap();
		let a = Uuid::now_v7();
		let empty_target = elsewhere.path().join("empty");
		std::fs::create_dir(&empty_target).unwrap();
		let full_target = entry(elsewhere.path(), a, "20260901T000000Z");
		// Following the first link would find nothing and leave its entry
		// uncounted.
		let first = hollow(tmp.path(), a, "20261001T000000Z");
		std::os::unix::fs::symlink(&empty_target, first.join("library").join("link")).unwrap();
		let second = hollow(tmp.path(), a, "20261002T000000Z");
		std::os::unix::fs::symlink(&full_target, second.join("library").join("link")).unwrap();

		let removed = prune(tmp.path(), a, 0, None).await;

		assert_eq!(removed, vec![second.clone(), first.clone()]);
		assert!(!first.exists());
		assert!(!second.exists());
		assert!(empty_target.is_dir());
		assert_eq!(
			std::fs::read(full_target.join("library").join("library.json")).unwrap(),
			b"{}"
		);
	}

	#[cfg(unix)]
	#[tokio::test]
	async fn an_entry_that_cannot_be_read_completely_is_left_out() {
		use std::{fs::Permissions, os::unix::fs::PermissionsExt};

		struct Unlock(PathBuf);
		impl Drop for Unlock {
			fn drop(&mut self) {
				let _ = std::fs::set_permissions(&self.0, Permissions::from_mode(0o755));
			}
		}

		// Root reads any directory, and a pass there would prove nothing.
		assert_ne!(
			unsafe { libc::geteuid() },
			0,
			"this test cannot run as root"
		);
		let tmp = tempfile::tempdir().unwrap();
		let a = Uuid::now_v7();
		let old = entry(tmp.path(), a, "20261001T000000Z");
		let partial = entry(tmp.path(), a, "20261002T000000Z");
		let locked = partial.join("locked");
		std::fs::create_dir(&locked).unwrap();
		std::fs::write(locked.join("data.db"), "unseen").unwrap();
		let unlock = Unlock(locked.clone());
		std::fs::set_permissions(&locked, Permissions::from_mode(0o000)).unwrap();
		assert!(std::fs::read_dir(&locked).is_err());

		// Counted, the unreadable entry would push the older one out.
		let within = prune(tmp.path(), a, 1, None).await;
		let old_survived = old.exists();
		let beyond = prune(tmp.path(), a, 0, None).await;
		drop(unlock);

		assert!(within.is_empty());
		assert!(old_survived);
		assert_eq!(beyond, vec![old]);
		assert!(partial.join("library").join("library.json").is_file());
		assert_eq!(std::fs::read(locked.join("data.db")).unwrap(), b"unseen");
	}
}
