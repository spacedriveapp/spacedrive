//! Favorite: the system `Favorite` tag, behind a set and a state op.
//!
//! A favorite is a tag assertion like any other, on the tag every install
//! names with the same deterministic uuid (`system_tags::favorite()`). That
//! keeps it in the assertion model: stamped, device-attributed, stored in the
//! source that owns the file, delivered through the outbox for remote-owned
//! sources, and carried by a drive that travels. No column, no migration.
//!
//! The definition is seeded on first use with a fixed zero stamp, so every
//! device writes the identical row and any later edit to the tag (a color, an
//! icon) wins over the seed by ordering.

pub mod set;
pub mod state;

pub use set::{SetFavoriteAction, SetFavoriteInput, SetFavoriteOutput};
pub use state::{FavoriteState, FavoriteStateInput, FavoriteStateOutput, FavoriteStateQuery};

use sd_store::{slug_for_path, TagDefinition};
use uuid::Uuid;

use crate::infra::sync::system_tags;
use crate::library::Library;
use crate::ops::indexing::VolumeIndex;
use crate::ops::tags::definitions;

/// The path the system tag is named by.
pub const FAVORITE_PATH: &str = "Favorite";

/// Most entries one call may name.
pub const MAX_ENTRIES: usize = 1000;

/// The uuid of the system Favorite tag.
pub fn favorite_tag_id() -> Uuid {
	system_tags::favorite()
}

/// The seed definition. Every field is fixed, so two devices seeding it
/// independently write the same row.
pub fn seed_definition() -> TagDefinition {
	TagDefinition {
		uuid: favorite_tag_id(),
		slug_id: slug_for_path(FAVORITE_PATH),
		path: FAVORITE_PATH.to_string(),
		color: None,
		icon: None,
		updated_hlc: format!("{:016x}-{:016x}-{}", 0u64, 0u64, Uuid::nil()),
		origin_device: Uuid::nil(),
	}
}

/// Make the definition nameable before the first assertion: stage the seed
/// unless a store or staging already carries it.
pub async fn ensure_definition(
	library: &Library,
	cache: &VolumeIndex,
) -> Result<(), sea_orm::DbErr> {
	if definitions::find_one(library, cache, favorite_tag_id())
		.await
		.is_some()
	{
		return Ok(());
	}
	definitions::stage(library, &seed_definition()).await
}

/// Entry lists are caller input: refuse an empty one, a nil id, or too many.
pub fn validate_entries(entry_ids: &[Uuid]) -> Result<(), String> {
	if entry_ids.is_empty() {
		return Err("entry_ids cannot be empty".to_string());
	}
	if entry_ids.iter().any(Uuid::is_nil) {
		return Err("entry_ids cannot contain nil values".to_string());
	}
	if entry_ids.len() > MAX_ENTRIES {
		return Err(format!(
			"cannot name more than {MAX_ENTRIES} entries at once"
		));
	}
	Ok(())
}
