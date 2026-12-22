//! `tags.favorite.set` and `tags.favorite.state`: the favorite is the system
//! Favorite tag, so it is set, cleared, and read back through the daemon's
//! wire methods, and it survives a restart because the assertion lives in the
//! source store that owns the file.

use sd_core::{
	infra::{action::LibraryAction, api::Caller, daemon::rpc::execute_json_operation_with_context},
	ops::sources::track::{TrackSourceAction, TrackSourceInput},
	Core,
};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::time::{sleep, Instant};
use uuid::Uuid;

type Error = Box<dyn std::error::Error + Send + Sync>;

async fn call(core: &Core, library: Uuid, method: &str, payload: Value) -> Result<Value, String> {
	execute_json_operation_with_context(
		method,
		Some(library),
		payload,
		&core.context,
		Caller::Local,
		None,
	)
	.await
}

async fn set(core: &Core, library: Uuid, entry: Uuid, favorite: bool) -> Value {
	call(
		core,
		library,
		"action:tags.favorite.set.input",
		json!({ "entry_ids": [entry], "favorite": favorite }),
	)
	.await
	.expect("favorite set")
}

/// `(found, favorite)` for one entry.
async fn state(core: &Core, library: Uuid, entry: Uuid) -> (bool, bool) {
	let output = call(
		core,
		library,
		"query:tags.favorite.state",
		json!({ "entry_ids": [entry] }),
	)
	.await
	.expect("favorite state");
	let row = &output["entries"][0];
	assert_eq!(row["entry_id"], json!(entry));
	(
		row["found"].as_bool().expect("found"),
		row["favorite"].as_bool().expect("favorite"),
	)
}

/// Track a folder of files and wait for the walk to record one.
async fn tracked_entry(
	core: &Core,
	library: &Arc<sd_core::library::Library>,
	root: PathBuf,
) -> Result<Uuid, Error> {
	tokio::fs::create_dir_all(&root).await?;
	for file in 0..3 {
		tokio::fs::write(root.join(format!("file_{file}.txt")), format!("{file}")).await?;
	}
	let tracked = TrackSourceAction::from_input(TrackSourceInput {
		path: root,
		name: None,
		overrides: Default::default(),
	})?
	.execute(library.clone(), core.context.clone())
	.await?;
	let store = core
		.context
		.volume_index()
		.store_for(&tracked.root)
		.await
		.ok_or("the tracked source has no store")?;

	let deadline = Instant::now() + Duration::from_secs(30);
	loop {
		let items = store.db().list_items(1, 0).await?;
		if let Some(row) = items.into_iter().next() {
			return Ok(row.id);
		}
		assert!(Instant::now() < deadline, "the walk recorded nothing");
		sleep(Duration::from_millis(50)).await;
	}
}

/// Wait for the restarted daemon to answer for an entry it tracked before.
async fn state_after_restart(core: &Core, library: Uuid, entry: Uuid) -> (bool, bool) {
	let deadline = Instant::now() + Duration::from_secs(30);
	loop {
		let answer = state(core, library, entry).await;
		if answer.0 {
			return answer;
		}
		assert!(
			Instant::now() < deadline,
			"the restarted daemon never found the entry"
		);
		sleep(Duration::from_millis(100)).await;
	}
}

#[tokio::test]
async fn favorite_sets_clears_and_survives_a_restart() -> Result<(), Error> {
	let temp = TempDir::new()?;
	let data_dir = temp.path().join("core");

	let core = Core::new(data_dir.clone()).await?;
	let library = core
		.libraries
		.create_library("Favorites", None, core.context.clone())
		.await?;
	let library_id = library.id();
	let entry = tracked_entry(&core, &library, temp.path().join("source")).await?;

	// A fresh entry is found and not a favorite.
	assert_eq!(state(&core, library_id, entry).await, (true, false));

	// Set.
	let output = set(&core, library_id, entry, true).await;
	assert_eq!(output["favorite"], json!(true));
	assert_eq!(output["entries_updated"], json!(1));
	assert_eq!(state(&core, library_id, entry).await, (true, true));

	// Setting again is idempotent.
	set(&core, library_id, entry, true).await;
	assert_eq!(state(&core, library_id, entry).await, (true, true));

	// Unset.
	let output = set(&core, library_id, entry, false).await;
	assert_eq!(output["favorite"], json!(false));
	assert_eq!(output["entries_updated"], json!(1));
	assert_eq!(state(&core, library_id, entry).await, (true, false));

	// Set once more, then restart: the claim lives in the source store.
	set(&core, library_id, entry, true).await;
	for store in core.context.volume_index().stores().await {
		store.flush().await?;
	}
	drop(library);
	core.shutdown().await?;
	drop(core);

	let core = Core::new(data_dir).await?;
	assert!(
		core.libraries.get_library(library_id).await.is_some(),
		"the library reloads"
	);
	assert_eq!(
		state_after_restart(&core, library_id, entry).await,
		(true, true)
	);

	// And it still clears after the restart.
	set(&core, library_id, entry, false).await;
	assert_eq!(state(&core, library_id, entry).await, (true, false));

	core.shutdown().await?;
	Ok(())
}

#[tokio::test]
async fn favorite_on_a_missing_entry() -> Result<(), Error> {
	let temp = TempDir::new()?;
	let core = Core::new(temp.path().join("core")).await?;
	let library = core
		.libraries
		.create_library("Favorites", None, core.context.clone())
		.await?;
	let library_id = library.id();
	let missing = Uuid::new_v4();

	// The read answers, and says the entry is not there.
	assert_eq!(state(&core, library_id, missing).await, (false, false));

	// The write refuses, naming the entry.
	let error = call(
		&core,
		library_id,
		"action:tags.favorite.set.input",
		json!({ "entry_ids": [missing], "favorite": true }),
	)
	.await
	.expect_err("a missing entry is refused");
	assert!(
		error.contains(&missing.to_string()),
		"the error names the entry: {error}"
	);

	// Malformed input is refused before it runs.
	for payload in [
		json!({ "entry_ids": [], "favorite": true }),
		json!({ "entry_ids": [Uuid::nil()], "favorite": true }),
	] {
		call(&core, library_id, "action:tags.favorite.set.input", payload)
			.await
			.expect_err("invalid input is refused");
	}
	call(
		&core,
		library_id,
		"query:tags.favorite.state",
		json!({ "entry_ids": [] }),
	)
	.await
	.expect_err("an empty read is refused");

	core.shutdown().await?;
	Ok(())
}
