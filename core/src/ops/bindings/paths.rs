//! Path identity for entries and write claims.
//!
//! Two spellings of one folder must meet at one claim: a symlink and its
//! target, a macOS firmlink and the path it stands for, and two cases of a
//! name on a case-insensitive volume. Canonicalizing resolves symlinks. The
//! rest is caught by file identity: every folder from a path up to the root
//! is compared by device and inode, so an ancestor reached through another
//! spelling still counts as an ancestor.

use std::path::{Path, PathBuf};

use super::BindingError;

/// A folder an entry names, resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
	/// Canonical absolute path.
	pub path: PathBuf,
	/// `device:inode` of the folder, where the platform has one.
	pub identity: Option<String>,
}

/// Resolve the folder a caller named for entry `index`.
///
/// It must be absolute and an existing folder. The refusal names the path
/// only as the caller sent it.
pub async fn resolve(path: &Path, index: usize) -> Result<Resolved, BindingError> {
	let field = format!("entries[{index}].path");
	if !path.is_absolute() {
		return Err(BindingError::invalid(field, "the path must be absolute"));
	}
	let sent = path.display().to_string();
	let canonical = match tokio::fs::canonicalize(path).await {
		Ok(canonical) => canonical,
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
			return Err(BindingError::PathNotFound { path: sent });
		}
		Err(error) => return Err(BindingError::invalid(field, error.to_string())),
	};
	let metadata = tokio::fs::metadata(&canonical)
		.await
		.map_err(|error| BindingError::invalid(field.clone(), error.to_string()))?;
	if !metadata.is_dir() {
		return Err(BindingError::invalid(
			field,
			"a binding entry must be a folder; single files are not supported yet",
		));
	}
	if canonical.to_str().is_none() {
		return Err(BindingError::invalid(field, "the path is not valid UTF-8"));
	}
	Ok(Resolved {
		identity: identity_of(&metadata),
		path: canonical,
	})
}

#[cfg(unix)]
fn identity_of(metadata: &std::fs::Metadata) -> Option<String> {
	use std::os::unix::fs::MetadataExt;
	Some(format!("{}:{}", metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
fn identity_of(_metadata: &std::fs::Metadata) -> Option<String> {
	// Windows file indices are not stable across every filesystem, so
	// claims compare canonical paths only there.
	None
}

/// The identities of `path` and every folder above it, nearest first.
/// Folders that cannot be read are skipped. The walk runs on the blocking
/// pool, since a slow or removable volume can stall each stat.
pub async fn lineage(path: &Path) -> Vec<String> {
	let path = path.to_path_buf();
	tokio::task::spawn_blocking(move || {
		path.ancestors()
			.filter_map(|folder| std::fs::metadata(folder).ok())
			.filter_map(|metadata| identity_of(&metadata))
			.collect()
	})
	.await
	.unwrap_or_default()
}

/// Whether two resolved folders are the same folder or one holds the other.
///
/// Whole components only: `/a` holds `/a/b` and not `/ab`. Paths compare
/// first; identities catch spellings canonicalization does not join.
pub fn overlaps(a: &Resolved, a_lineage: &[String], b: &Resolved, b_lineage: &[String]) -> bool {
	if a.path.starts_with(&b.path) || b.path.starts_with(&a.path) {
		return true;
	}
	let held_by = |identity: &Option<String>, lineage: &[String]| {
		identity
			.as_ref()
			.is_some_and(|identity| lineage.iter().any(|other| other == identity))
	};
	held_by(&a.identity, b_lineage) || held_by(&b.identity, a_lineage)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn resolved(path: &str, identity: Option<&str>) -> Resolved {
		Resolved {
			path: PathBuf::from(path),
			identity: identity.map(str::to_string),
		}
	}

	#[test]
	fn ancestors_and_descendants_overlap_by_whole_components() {
		let a = resolved("/work/a", None);
		let deep = resolved("/work/a/b/c", None);
		let sibling = resolved("/work/ab", None);
		assert!(overlaps(&a, &[], &deep, &[]));
		assert!(overlaps(&deep, &[], &a, &[]));
		assert!(overlaps(&a, &[], &a, &[]));
		assert!(!overlaps(&a, &[], &sibling, &[]));
	}

	#[test]
	fn another_spelling_of_an_ancestor_overlaps_by_identity() {
		let firmlink = resolved("/Users/me/repo", Some("1:10"));
		let data = resolved("/System/Volumes/Data/Users/me/repo/src", Some("1:11"));
		let lineage = ["1:11".to_string(), "1:10".to_string(), "1:2".to_string()];
		assert!(overlaps(&firmlink, &["1:10".to_string()], &data, &lineage));
		assert!(!overlaps(
			&resolved("/elsewhere", Some("1:99")),
			&["1:99".to_string()],
			&data,
			&lineage
		));
	}

	#[tokio::test]
	async fn a_symlink_resolves_to_its_target() {
		let dir = tempfile::tempdir().unwrap();
		let target = dir.path().join("target");
		std::fs::create_dir(&target).unwrap();
		#[cfg(unix)]
		{
			let link = dir.path().join("link");
			std::os::unix::fs::symlink(&target, &link).unwrap();
			let via_link = resolve(&link, 0).await.unwrap();
			let direct = resolve(&target, 0).await.unwrap();
			assert_eq!(via_link, direct);
		}
		let missing = resolve(&dir.path().join("missing"), 0).await.unwrap_err();
		assert_eq!(missing.code(), "path_not_found");
		std::fs::write(dir.path().join("file"), "x").unwrap();
		let file = resolve(&dir.path().join("file"), 0).await.unwrap_err();
		assert_eq!(file.code(), "invalid");
	}
}
