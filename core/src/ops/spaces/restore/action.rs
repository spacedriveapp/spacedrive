//! `spaces.restore`: write an earlier version of a file, a snapshot of a
//! folder, or files from the space's backup drive back into a space.
//!
//! A restore goes through the write path like any other change: it is
//! refused if the file changes under it, the bytes it replaces go to the
//! trash, it appears in the space's changes as a restore by the person, and
//! `files.undo` reverses it.
//!
//! A version or snapshot whose content local retention already pruned is
//! read from the space's backup instead, when one is set up, and checked in
//! full against its hash before it is written.

use std::sync::Arc;

use sd_backup::format::{
	b64,
	ids::{FileVersionId, Version},
};
use sd_backup::restore::{timestamp_of, RootSelector};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::{
	context::CoreContext,
	infra::action::{error::ActionError, LibraryAction},
	library::Library,
	ops::{
		actors,
		spaces::{
			events::{Attribution, Origin},
			restore::backup::{self, LazyBackup},
			store,
			versioning::{self, ContentSource, RestoreFrom},
		},
	},
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SpaceRestoreInput {
	pub id: Uuid,
	/// One version, by the id `spaces.history` gave it.
	#[serde(default)]
	pub version: Option<i64>,
	/// A snapshot, by id or name.
	#[serde(default)]
	pub snapshot: Option<String>,
	/// A root of the space's backup drive.
	#[serde(default)]
	pub backup: Option<BackupRestoreRef>,
	/// With `version`, where to write it, its own path by default. With
	/// `snapshot` or `backup`, the file or folder to restore, the whole
	/// space by default. Relative to the space root, `/`-separated.
	#[serde(default)]
	pub path: Option<String>,
}

/// Which backup root, and optionally which file version, to restore from.
#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
pub struct BackupRestoreRef {
	/// The backup drive, when the space has more than one.
	#[serde(default)]
	pub drive: Option<Uuid>,
	/// A root version. The head when neither this nor `at` is set.
	#[serde(default)]
	pub root_version: Option<u32>,
	/// The newest root at or before this moment.
	#[serde(default)]
	pub at: Option<chrono::DateTime<chrono::Utc>>,
	/// One version from the history of the file `path` names, as the
	/// backup lists it (base64url). Older retained roots are searched when
	/// the chosen root no longer holds it.
	#[serde(default)]
	pub file_version: Option<String>,
}

impl BackupRestoreRef {
	fn selector(&self) -> Result<RootSelector, String> {
		match (self.root_version, self.at) {
			(Some(_), Some(_)) => Err("name a root version or a time, not both".to_string()),
			(Some(version), None) => Ok(RootSelector::Version(Version(version))),
			(None, Some(at)) => Ok(RootSelector::At(timestamp_of(at.into()))),
			(None, None) => Ok(RootSelector::Head),
		}
	}

	fn file_version(&self) -> Result<Option<FileVersionId>, String> {
		self.file_version
			.as_deref()
			.map(|text| {
				b64::decode_array::<16>(text)
					.map(FileVersionId)
					.map_err(|_| format!("{text} is not a file version id"))
			})
			.transpose()
	}
}

/// One file a restore wrote.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RestoredFile {
	/// Relative to the space root.
	pub path: String,
	/// Where it landed: the path, or a conflict name beside it when
	/// something took the name during the restore.
	pub landed: String,
	pub conflict: bool,
	/// Pass to `files.undo` to reverse it.
	pub undo: Option<Uuid>,
}

/// One file a restore could not write.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RestoreFailure {
	pub path: String,
	pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SpaceRestoreOutput {
	pub restored: Vec<RestoredFile>,
	/// Files a snapshot restore left because they already match.
	pub unchanged: u32,
	pub failed: Vec<RestoreFailure>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaceRestoreAction {
	input: SpaceRestoreInput,
}

impl LibraryAction for SpaceRestoreAction {
	type Input = SpaceRestoreInput;
	type Output = SpaceRestoreOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		let named = [
			input.version.is_some(),
			input.snapshot.is_some(),
			input.backup.is_some(),
		];
		if named.iter().filter(|n| **n).count() != 1 {
			return Err("name one version, snapshot or backup to restore".to_string());
		}
		if let Some(backup) = &input.backup {
			backup.selector()?;
			backup.file_version()?;
		}
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let space = store::find(&library, &context, self.input.id)
			.await
			.map_err(ActionError::InvalidInput)?;
		let versions =
			versioning::kept(&context, space.source_id, space.id, space.versioning).await;
		let from = match (self.input.version, self.input.snapshot, &self.input.backup) {
			(Some(version), _, _) => RestoreFrom::Version(version),
			(None, Some(snapshot), _) => RestoreFrom::Snapshot(snapshot),
			(None, None, Some(reference)) => {
				let readers = backup::readers().ok_or_else(|| {
					ActionError::InvalidInput("backups are not set up on this device".to_string())
				})?;
				let selector = reference.selector().map_err(ActionError::InvalidInput)?;
				let opened = readers
					.open(library.id(), space.id, reference.drive, selector)
					.await
					.map_err(ActionError::InvalidInput)?
					.ok_or_else(|| {
						ActionError::InvalidInput(format!(
							"{} has no backup this device can read",
							space.name
						))
					})?;
				RestoreFrom::Backup {
					backup: opened,
					file_version: reference
						.file_version()
						.map_err(ActionError::InvalidInput)?,
				}
			}
			(None, None, None) => unreachable!("checked in from_input"),
		};
		if versions.is_none() && !matches!(from, RestoreFrom::Backup { .. }) {
			return Err(ActionError::InvalidInput(format!(
				"{} has no versions to restore",
				space.name
			)));
		}
		let plan = versioning::plan_in(versions.as_deref(), &from, self.input.path.as_deref())
			.await
			.map_err(ActionError::InvalidInput)?;
		let fallback = backup::readers().map(|_| Arc::new(LazyBackup::new(library.id(), space.id)));
		let person = actors::this_person(&library, &context)
			.await
			.map_err(ActionError::Internal)?;
		let who = Attribution {
			origin: Origin::Restore,
			actor: person,
			grant: None,
			undo: None,
			library: Some(library.id()),
		};
		let mut output = SpaceRestoreOutput {
			restored: Vec::new(),
			unchanged: 0,
			failed: Vec::new(),
		};
		for planned in plan {
			let path = planned.path;
			let source = match (planned.backup, &versions) {
				(Some((reader, view)), _) => ContentSource::Backup(reader, view),
				(None, Some(versions)) => ContentSource::Versions {
					versions: versions.clone(),
					fallback: fallback.clone(),
				},
				(None, None) => unreachable!("a local plan needs local versions"),
			};
			let written = match versioning::person_scope(library.id(), &space, person, &path).await
			{
				Ok(scope) => {
					versioning::restore_content(&context, source, &scope, who, planned.hash)
						.await
						.map_err(|e| e.to_string())
				}
				Err(error) => Err(error),
			};
			match written {
				Ok(None) => output.unchanged += 1,
				Ok(Some(outcome)) => output.restored.push(RestoredFile {
					path,
					landed: outcome.state.path,
					conflict: outcome.conflict,
					undo: outcome.undo,
				}),
				Err(error) => output.failed.push(RestoreFailure { path, error }),
			}
		}
		if output.restored.is_empty() && !output.failed.is_empty() {
			let failure = &output.failed[0];
			return Err(ActionError::InvalidInput(format!(
				"could not restore {}: {}",
				failure.path, failure.error
			)));
		}
		Ok(output)
	}

	fn action_kind(&self) -> &'static str {
		"spaces.restore"
	}
}

crate::register_library_action!(SpaceRestoreAction, "spaces.restore");
