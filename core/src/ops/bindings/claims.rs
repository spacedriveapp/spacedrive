//! One writer per path.
//!
//! A `read_write` entry of an active binding is a write claim on its folder.
//! A claim conflicts with another binding's claim on the same folder, on a
//! folder that holds it, or on one it holds. `read` entries claim nothing.
//! Every declare runs its check and its write under [`DECLARES`], so two
//! declares for one path cannot both pass.

use uuid::Uuid;

use super::{paths, store, BindingError};
use crate::{
	library::Library,
	ops::clients::{self, RootMode},
};

/// Held from a declare's first claim check to its commit, and by release,
/// so the claims a check reads are the claims that stand when it writes.
pub(crate) static DECLARES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A folder a declare wants to write.
pub struct Wanted<'a> {
	pub resolved: &'a paths::Resolved,
	pub lineage: &'a [String],
}

/// Refuse when another binding holds a write claim overlapping any folder
/// in `wanted`. `binding` is the declaring binding, which never conflicts
/// with its own claims. The refusal names the holder's client only.
pub async fn check(
	library: &Library,
	binding: Option<Uuid>,
	wanted: &[Wanted<'_>],
) -> Result<(), BindingError> {
	if wanted.is_empty() {
		return Ok(());
	}
	let db = library.db().conn();
	for (holder, entry) in store::live_entries(db).await? {
		if Some(holder.uuid) == binding || RootMode::parse(&entry.mode) != Some(RootMode::ReadWrite)
		{
			continue;
		}
		let held = store::resolved(&entry);
		let held_lineage = paths::lineage(&held.path).await;
		let conflict = wanted
			.iter()
			.any(|want| paths::overlaps(want.resolved, want.lineage, &held, &held_lineage));
		if conflict {
			let name = clients::store::find(db, holder.client_id)
				.await?
				.map(|client| client.name)
				.unwrap_or_else(|| "another client".to_string());
			return Err(BindingError::PathClaimed { holder: name });
		}
	}
	Ok(())
}
