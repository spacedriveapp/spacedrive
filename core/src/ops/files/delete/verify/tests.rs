//! The reasons a check gives, and when a file that stays is read again.

use std::path::PathBuf;

use sd_store::file::FileKind;

use super::*;
use crate::ops::files::fixture::{Fixture, T};

/// `a.txt` and `b.txt`, holding the same bytes and indexed with their hash.
async fn pair() -> (Fixture, Keyed, Keyed) {
	let fixture = Fixture::new().await;
	let hash = blake3::hash(b"xxxx").to_hex().to_string();
	let tree = ["a.txt", "b.txt"].map(|name| {
		let hash = Some(hash.as_str());
		(name, FileKind::File, 4, T, Some("h"), hash, None)
	});
	fixture.materialize(&fixture.source, &tree);
	fixture.index(&fixture.source, &tree).await;
	let (a, b) = (
		keyed(&fixture, "a.txt").await,
		keyed(&fixture, "b.txt").await,
	);
	(fixture, a, b)
}

async fn keyed(fixture: &Fixture, name: &str) -> Keyed {
	let store = fixture
		.core
		.context
		.volume_index()
		.store_for(&fixture.source)
		.await
		.expect("store");
	let entry = sd_store::read::entry_by_path(store.db().pool(), name)
		.await
		.expect("lookup")
		.expect("indexed");
	Keyed::in_source(entry, std::sync::Arc::new(fixture.source.clone()))
}

/// Put a new file with other bytes and the same size at `path`.
fn replace(path: &PathBuf) {
	let new = path.with_extension("new");
	std::fs::write(&new, b"yyyy").expect("written");
	std::fs::rename(&new, path).expect("replaced");
}

async fn refusal(copy: &Keyed, kept: &mut Kept) -> String {
	match check(copy, std::slice::from_mut(kept), &mut Vec::new()).await {
		Err(Refusal::Failed(error)) => error,
		other => panic!("not a failure: {other:?}"),
	}
}

#[tokio::test]
async fn a_failure_names_the_file_and_what_is_wrong() {
	let (_fixture, a, b) = pair().await;
	let path = a.path.clone();
	replace(&path);
	let error = refusal(&b, &mut Kept::new(a)).await;
	assert!(error.contains(&path.display().to_string()), "{error}");
	assert!(error.contains(CHANGED), "{error}");

	let (_fixture, a, b) = pair().await;
	std::fs::remove_file(&a.path).expect("removed");
	let error = refusal(&b, &mut Kept::new(a)).await;
	assert!(error.contains("is gone"), "{error}");

	let (_fixture, a, b) = pair().await;
	std::fs::remove_file(&b.path).expect("removed");
	std::fs::hard_link(&a.path, &b.path).expect("hard link");
	let error = refusal(&b, &mut Kept::new(a)).await;
	assert!(error.contains("the same file"), "{error}");

	let (_fixture, a, b) = pair().await;
	replace(&b.path);
	let error = refusal(&b, &mut Kept::new(a)).await;
	assert_eq!(error, format!("it {CHANGED}"));
}

/// A trashed file stands for nothing, and the reason says so.
#[tokio::test]
async fn a_file_in_the_trash_does_not_stand_for_a_copy() {
	let (fixture, mut a, b) = pair().await;
	let trash = fixture.source.join(".Trash");
	std::fs::create_dir(&trash).expect("folder");
	std::fs::rename(&a.path, trash.join("a.txt")).expect("moved");
	a.path = trash.join("a.txt");
	match check(&b, &mut [Kept::new(a)], &mut Vec::new()).await {
		Err(Refusal::Skip(SkipReason::CopyInTrash)) => {}
		other => panic!("not left because of the trash: {other:?}"),
	}
}

/// A folder above the kept file goes to the trash, with a link left in its
/// place, once the first checks have passed or after an earlier copy relied on
/// the file. Its bytes and stamp are unchanged.
#[cfg(unix)]
#[tokio::test]
async fn a_kept_file_that_moves_to_the_trash_behind_a_link_stands_for_nothing() {
	for read_before in [false, true] {
		let (fixture, mut a, b) = pair().await;
		let folder = fixture.source.join("Backup");
		std::fs::create_dir(&folder).expect("folder");
		std::fs::rename(&a.path, folder.join("a.txt")).expect("moved");
		a.path = folder.join("a.txt");
		let trash = fixture.source.join(".Trash");
		std::fs::create_dir(&trash).expect("trash");
		let to_trash = move || {
			std::fs::rename(&folder, trash.join("Backup")).expect("trashed");
			std::os::unix::fs::symlink(trash.join("Backup"), &folder).expect("link");
		};
		let mut kept = Kept::new(a);
		if read_before {
			let first = check(&b, std::slice::from_mut(&mut kept), &mut Vec::new()).await;
			assert!(first.is_ok(), "{first:?}");
			to_trash();
		} else {
			kept.on_confirm = Some(Box::new(to_trash));
		}
		match check(&b, &mut [kept], &mut Vec::new()).await {
			Err(Refusal::Skip(SkipReason::CopyInTrash)) => {}
			other => panic!("read before: {read_before}, {other:?}"),
		}
	}
}

/// Two spellings of one file, through a linked folder, are not two copies.
#[cfg(unix)]
#[tokio::test]
async fn an_alias_through_a_linked_folder_is_the_same_file() {
	let (fixture, a, mut b) = pair().await;
	let alias = fixture.source.parent().expect("root").join("alias");
	std::os::unix::fs::symlink(&fixture.source, &alias).expect("link");
	b.path = alias.join("a.txt");
	let error = refusal(&b, &mut Kept::new(a)).await;
	assert!(error.contains("the same file"), "{error}");
}

/// A file that failed once is not trusted again in the same job.
#[tokio::test]
async fn a_failed_file_stays_failed() {
	let (_fixture, a, b) = pair().await;
	let path = a.path.clone();
	let mut kept = Kept::new(a);
	replace(&path);
	refusal(&b, &mut kept).await;
	std::fs::write(&path, b"xxxx").expect("restored");
	refusal(&b, &mut kept).await;
}

/// The second copy relies on the first read only while the stamp both vouches
/// for the file and is unchanged. A marker in place of the hash tells the
/// remembered read from a new one.
#[cfg(unix)]
#[tokio::test]
async fn a_kept_file_is_read_again_when_its_stamp_cannot_vouch_for_it() {
	let (_fixture, a, _b) = pair().await;
	let path = a.path.clone();
	let mut kept = Kept::new(a);
	let learned = &mut Vec::new();
	let hash = kept.confirm(learned).await.expect("read");

	let reading = kept.reading.as_mut().expect("reading");
	reading.hash = "remembered".to_string();
	reading.began = SystemTime::now() + COARSEST_CLOCK * 20;
	assert_eq!(kept.confirm(learned).await.as_deref(), Ok("remembered"));

	// Changed too close to the read for a later change to show.
	kept.reading.as_mut().expect("reading").began = SystemTime::UNIX_EPOCH;
	assert_eq!(kept.confirm(learned).await, Ok(hash));

	kept.reading.as_mut().expect("reading").began = SystemTime::now() + COARSEST_CLOCK * 20;
	replace(&path);
	let error = kept.confirm(learned).await.expect_err("trusted");
	assert!(error.contains(CHANGED), "{error}");
}

/// The copy is checked once more after the file that stays was read.
#[tokio::test]
async fn a_copy_that_changes_while_the_kept_file_is_read_survives() {
	let (_fixture, a, b) = pair().await;
	let path = b.path.clone();
	let mut kept = Kept::new(a);
	kept.on_confirm = Some(Box::new(move || replace(&path)));
	assert_eq!(refusal(&b, &mut kept).await, format!("it {CHANGED}"));
}
