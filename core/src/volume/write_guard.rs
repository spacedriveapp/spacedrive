//! Which volumes Spacedrive may create files on.
//!
//! Detection creates an ID file on external volumes, and speed tests write
//! temporary files. In a shipped build every volume is fair game. A test
//! process sees the same mounted disks as the person running it, so builds
//! with the `test-volume-guard` feature only write to volumes the test
//! supplied: mount points under the system temp directory, and mount points
//! passed to `allow`.
//!
//! The feature is enabled through dev-dependencies, which cargo applies only
//! when it builds tests, examples and benches. The package's binaries built by
//! that same command carry the guard until the next plain build. So does a
//! build with `--all-features`, which nothing shipped may use.

#[cfg(not(any(test, feature = "test-volume-guard")))]
#[inline]
pub(crate) fn permits(_mount_point: &std::path::Path) -> bool {
	true
}

#[cfg(any(test, feature = "test-volume-guard"))]
pub use guarded::{allow, permits, revoke};

#[cfg(any(test, feature = "test-volume-guard"))]
mod guarded {
	use std::path::{Path, PathBuf};
	use std::sync::{PoisonError, RwLock};

	static ALLOWED: RwLock<Vec<PathBuf>> = RwLock::new(Vec::new());

	/// Permit writes to a volume the test created outside the temp directory.
	pub fn allow(mount_point: &Path) {
		ALLOWED
			.write()
			.unwrap_or_else(PoisonError::into_inner)
			.push(mount_point.to_path_buf());
	}

	/// Undo one `allow`, once the test has removed the volume.
	pub fn revoke(mount_point: &Path) {
		let mut allowed = ALLOWED.write().unwrap_or_else(PoisonError::into_inner);
		if let Some(index) = allowed.iter().position(|path| path == mount_point) {
			allowed.swap_remove(index);
		}
	}

	/// Whether files may be created on the volume mounted at `mount_point`.
	pub fn permits(mount_point: &Path) -> bool {
		if ALLOWED
			.read()
			.unwrap_or_else(PoisonError::into_inner)
			.iter()
			.any(|path| path == mount_point)
		{
			return true;
		}

		let resolve = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
		let mount_point = resolve(mount_point);
		let temp = resolve(&std::env::temp_dir());
		// The temp directory can be a mount of its own, which no test created.
		let permitted = mount_point != temp && mount_point.starts_with(&temp);
		if !permitted {
			tracing::warn!(
				"test-volume-guard: not writing to {}",
				mount_point.display()
			);
		}
		permitted
	}
}
