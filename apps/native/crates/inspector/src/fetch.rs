//! `files.by_id`, off the UI thread. A live client's futures need tokio's
//! reactor and gpui's executor has none, so each read runs on a short runtime
//! of its own on a thread of its own, and the answer comes back on a oneshot
//! the UI task awaits. One read per selection change, so the runtime is cheap
//! next to the round trip it waits on.

use std::sync::Arc;

use tokio::sync::oneshot;

use sd_native_model::RowId;
use sd_native_services::wire::File;
use sd_native_services::ExplorerClient;

/// What a read answers: the file, none when the library has no such file, or
/// the failure as text.
pub type Answer = Result<Option<File>, String>;

/// Read `file_id` in `library`. The receiver resolves once the daemon
/// answers.
pub fn by_id(
	client: Arc<dyn ExplorerClient>,
	library: RowId,
	file_id: RowId,
) -> oneshot::Receiver<Answer> {
	let (tx, rx) = oneshot::channel();
	// When the thread cannot start, the sender drops with the closure and the
	// receiver reads as closed: the inspector keeps what the row gave it.
	let _ = std::thread::Builder::new()
		.name("inspector-by-id".into())
		.spawn(move || {
			let answer = match tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build()
			{
				Ok(runtime) => runtime
					.block_on(client.by_id(library, file_id))
					.map_err(|error| error.to_string()),
				Err(error) => Err(error.to_string()),
			};
			let _ = tx.send(answer);
		});
	rx
}

#[cfg(test)]
mod tests {
	use sd_native_services::memory::{file, local, MemoryClient};
	use sd_native_services::wire::EntryKind;

	use super::*;

	#[test]
	fn reads_a_file_by_its_id() {
		let dir = local("/Users/demo");
		let photo = file(&dir, "beach.jpg", EntryKind::File);
		let client = Arc::new(MemoryClient::online(Vec::new()));
		client.set_folder(dir, vec![photo.clone()]);
		let library = RowId::from_u128(9);

		let answer = by_id(client.clone(), library, photo.id)
			.blocking_recv()
			.expect("an answer");
		assert_eq!(answer, Ok(Some(photo)));

		let missing = by_id(client, library, RowId::from_u128(404))
			.blocking_recv()
			.expect("an answer");
		assert_eq!(missing, Ok(None));
	}
}
