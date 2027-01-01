//! Moving a folder into the folder it is already in, with the two ends
//! naming this device differently.
//!
//! One test in a process of its own: the device's slug and ID are
//! process-wide, and every core sets them.

use sd_core::{
	device::{get_current_device_id, get_current_device_slug},
	domain::addressing::{SdPath, SdPathBatch},
	ops::files::copy::job::{FileCopyJob, MoveMode},
	Core,
};
use std::time::Duration;

#[tokio::test]
async fn a_folder_moved_to_its_own_parent_is_refused_under_every_device_name() {
	let data = tempfile::tempdir().unwrap();
	let files = tempfile::tempdir().unwrap();
	let core = Core::new(data.path().to_path_buf()).await.unwrap();
	let library = core
		.libraries
		.create_library("Own parent", None, core.context.clone())
		.await
		.unwrap();

	let parent = files.path().canonicalize().unwrap();
	let names = [
		"local".to_string(),
		get_current_device_slug(),
		get_current_device_id().to_string(),
	];
	for (i, from) in names.iter().enumerate() {
		for (j, to) in names.iter().enumerate() {
			let folder = parent.join(format!("into-{i}-{j}"));
			std::fs::create_dir(&folder).unwrap();
			std::fs::write(folder.join("a.txt"), b"a").unwrap();

			let job = FileCopyJob::new_move(
				SdPathBatch::new(vec![SdPath::physical(from.clone(), &folder)]),
				SdPath::physical(to.clone(), &parent),
				MoveMode::Move,
			);
			let handle = library.jobs().dispatch(job).await.unwrap();
			let id = handle.id();
			let waited = tokio::time::timeout(Duration::from_secs(60), handle.wait())
				.await
				.expect("in time");

			assert_eq!(
				std::fs::read(folder.join("a.txt")).ok().as_deref(),
				Some(b"a".as_slice()),
				"{from} to {to}: the file is gone"
			);
			// The one source is refused, so nothing was moved: the job ends
			// failed and its row says so.
			assert!(waited.is_err(), "{from} to {to}: {waited:?}");
			let row = library
				.jobs()
				.database()
				.get_job(id)
				.await
				.expect("jobs database")
				.expect("job row");
			assert_eq!(row.status, "failed", "{from} to {to}");
			let error = row.error_message.unwrap_or_default();
			assert!(
				error.contains("All 1 item failed"),
				"{from} to {to}: {error}"
			);
		}
	}
}
