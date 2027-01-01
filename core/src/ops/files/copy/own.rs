//! What a job has put at its destination, so that it never replaces its own
//! work. Two source items can come to one name: the same name in two folders,
//! or names a volume does not tell apart, such as `A.txt` and `a.txt`. To
//! replace the first with the second would leave the first only in the trash.

use std::{
	collections::{HashMap, HashSet},
	io,
	path::{Path, PathBuf},
	sync::{Arc, Mutex},
};

use crate::service::network::protocol::staged_receive::identity;

/// Shared by everything one job run puts in place.
#[derive(Debug, Clone, Default)]
pub(crate) struct OwnItems(Arc<Mutex<Items>>);

#[derive(Debug, Default)]
struct Items {
	/// A volume that takes two names for one answers with one identity.
	identities: HashSet<(u64, u64)>,
	/// For a volume whose identities are missing or not stable: each path
	/// without regard to case, and as it was written.
	paths: HashMap<String, PathBuf>,
}

impl OwnItems {
	/// Note that this job put the item at `path`. A folder stands for
	/// everything in it.
	pub(crate) async fn add(&self, path: &Path) {
		let (items, path) = (self.0.clone(), path.to_path_buf());
		let _ = tokio::task::spawn_blocking(move || {
			let identity = identity(&path);
			let mut items = items.lock().unwrap();
			items.identities.extend(identity);
			items.paths.insert(folded(&path), path);
		})
		.await;
	}

	/// Whether this job put what is at `path` there.
	pub(crate) async fn has(&self, path: &Path) -> bool {
		let (items, path) = (self.0.clone(), path.to_path_buf());
		tokio::task::spawn_blocking(move || {
			path.ancestors()
				.filter(|path| !path.as_os_str().is_empty())
				.any(|path| items.lock().unwrap().holds(path))
		})
		.await
		// Unknown, so leave what is there alone.
		.unwrap_or(true)
	}
}

impl Items {
	fn holds(&self, path: &Path) -> bool {
		let there = identity(path);
		if there.is_some_and(|there| self.identities.contains(&there)) {
			return true;
		}
		self.paths
			.get(&folded(path))
			.is_some_and(|ours| ours == path || (there.is_some() && identity(ours) == there))
	}
}

fn folded(path: &Path) -> String {
	path.to_string_lossy().to_lowercase()
}

/// The refusal of an item whose name another item of the same job has.
pub(crate) fn taken_by_own(path: &Path) -> io::Error {
	io::Error::new(
		io::ErrorKind::AlreadyExists,
		format!(
			"another item of this job is already at {}, and it was not replaced",
			path.display()
		),
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Two names for one file are one item, whatever the volume makes of
	/// case. A hard link stands in for the second name.
	#[tokio::test]
	async fn another_name_for_an_own_item_is_recognized() {
		let dir = tempfile::tempdir().expect("tempdir");
		let at = |name: &str| dir.path().join(name);
		std::fs::write(at("ours.txt"), b"12").unwrap();
		std::fs::write(at("theirs.txt"), b"12").unwrap();
		std::fs::hard_link(at("ours.txt"), at("alias.txt")).unwrap();
		let own = OwnItems::default();
		own.add(&at("ours.txt")).await;

		assert!(own.has(&at("ours.txt")).await);
		assert!(own.has(&at("alias.txt")).await);
		assert!(!own.has(&at("theirs.txt")).await);
	}

	/// Names that differ only by case are one item only where the volume says
	/// so. The answer is right on either kind of volume.
	#[tokio::test]
	async fn names_that_differ_by_case_follow_the_volume() {
		let dir = tempfile::tempdir().expect("tempdir");
		let (upper, lower) = (dir.path().join("A.txt"), dir.path().join("a.txt"));
		std::fs::write(&upper, b"12").unwrap();
		let one_name = lower.exists();
		if !one_name {
			std::fs::write(&lower, b"12").unwrap();
		}
		let own = OwnItems::default();
		own.add(&upper).await;
		assert_eq!(own.has(&lower).await, one_name);
	}

	/// Without stable identities the path alone decides.
	#[test]
	fn a_path_is_enough_without_an_identity() {
		let path = Path::new("/nowhere/at/all/A.txt");
		let mut items = Items::default();
		items.paths.insert(folded(path), path.to_path_buf());
		assert!(items.holds(path));
		assert!(!items.holds(Path::new("/nowhere/at/all/b.txt")));
	}

	#[tokio::test]
	async fn a_folder_stands_for_what_is_in_it() {
		let dir = tempfile::tempdir().expect("tempdir");
		let folder = dir.path().join("f");
		std::fs::create_dir(&folder).unwrap();
		std::fs::write(folder.join("a.txt"), b"12").unwrap();
		let own = OwnItems::default();
		own.add(&folder).await;
		assert!(own.has(&folder.join("a.txt")).await);
		assert!(!own.has(dir.path()).await);
	}
}
