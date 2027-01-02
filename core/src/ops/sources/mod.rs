//! Source operations for archive data.
//!
//! Sources are library-scoped archive data stores that index external content
//! like emails, notes, bookmarks, etc. from various adapters.

pub mod create;
pub mod delete;
pub mod freeze;
pub mod get;
pub mod list;
pub mod list_items;
pub mod list_records;
pub mod media_listing;
pub mod registry;
pub mod relocate;
pub mod rescan;
pub mod search;
pub mod sync;
pub mod track;
pub mod update;
pub mod validate_path;
pub mod verify;

pub use create::*;
pub use delete::*;
pub use freeze::*;
pub use get::*;
pub use list::*;
pub use list_items::*;
pub use relocate::*;
pub use sync::*;
pub use track::*;
pub use update::*;
pub use verify::*;

/// Rows `offset..offset + limit` of a filesystem source's, counted over those
/// a paired device is shown, so what is left out neither shortens a page nor
/// shows in an offset. `fetch` reads rows by limit and offset, and answers
/// how many it read and each row with its path on this device.
pub(crate) async fn shown_page<T, F, Fut>(
	shown: &std::sync::Arc<crate::service::network::protocol::peer_paths::Shown>,
	limit: usize,
	offset: usize,
	fetch: F,
) -> Result<Vec<T>, String>
where
	T: Send + 'static,
	F: Fn(usize, usize) -> Fut,
	Fut: std::future::Future<Output = Result<(usize, Vec<(T, std::path::PathBuf)>), String>>,
{
	let batch = limit.clamp(256, 2000);
	let (mut page, mut skip, mut read) = (Vec::new(), offset, 0);
	while page.len() < limit {
		let (found, rows) = fetch(batch, read).await?;
		read += found;
		for (row, _) in shown
			.retain(rows, |(_, path)| Some((path.clone(), false)))
			.await?
		{
			if skip > 0 {
				skip -= 1;
			} else if page.len() < limit {
				page.push(row);
			}
		}
		if found < batch {
			break;
		}
	}
	Ok(page)
}

/// `rows` of a filesystem source's store, each with where its file is. A
/// store names a record's file by the record, so a row with no file entry has
/// no path to check and is left out.
pub(crate) async fn with_paths<T>(
	db: &sd_store::SourceDb,
	root: &std::path::Path,
	rows: Vec<T>,
	record: impl Fn(&T) -> Option<uuid::Uuid>,
) -> Result<Vec<(T, std::path::PathBuf)>, String> {
	let ids: Vec<uuid::Uuid> = rows.iter().filter_map(&record).collect();
	let paths: std::collections::HashMap<uuid::Uuid, String> =
		sd_store::read::entries_by_uuids(db.pool(), &ids)
			.await
			.map_err(|error| error.to_string())?
			.into_iter()
			.map(|entry| (entry.uuid, entry.relative_path))
			.collect();
	Ok(rows
		.into_iter()
		.filter_map(|row| {
			let path = root.join(paths.get(&record(&row)?)?);
			Some((row, path))
		})
		.collect())
}
