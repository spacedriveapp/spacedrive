//! Create folder action handler

use super::input::CreateFolderInput;
use super::output::CreateFolderOutput;
use crate::{
	context::CoreContext,
	domain::addressing::{SdPath, SdPathBatch},
	infra::action::{error::ActionError, LibraryAction},
	ops::files::{
		copy::{
			job::{FileCopyJob, MoveMode},
			preflight::refuse_cycle,
		},
		rename::naming::check_portable,
	},
	volume::{LocalBackend, VolumeBackend},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::debug;

/// Action for creating a new folder
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateFolderAction {
	/// Parent directory where the folder will be created
	pub parent: SdPath,
	/// Name for the new folder
	pub name: String,
	/// Optional items to move into the new folder after creation
	pub items: Vec<SdPath>,
}

impl CreateFolderAction {
	/// Create a new folder action
	pub fn new(parent: SdPath, name: impl Into<String>) -> Self {
		Self {
			parent,
			name: name.into(),
			items: Vec::new(),
		}
	}

	/// Create a folder action with items to move
	pub fn with_items(parent: SdPath, name: impl Into<String>, items: Vec<SdPath>) -> Self {
		Self {
			parent,
			name: name.into(),
			items,
		}
	}
}

impl LibraryAction for CreateFolderAction {
	type Input = CreateFolderInput;
	type Output = CreateFolderOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		check_portable(&input.name).map_err(|e| e.to_string())?;
		match &input.parent {
			SdPath::Physical { .. } | SdPath::Cloud { .. } => {}
			SdPath::Content { .. } => {
				return Err("Cannot create folders in content-addressed storage".to_string());
			}
			SdPath::Sidecar { .. } => {
				return Err("Cannot create folders in sidecar storage".to_string());
			}
		}
		Ok(CreateFolderAction {
			parent: input.parent,
			name: input.name,
			items: input.items,
		})
	}

	async fn execute(
		self,
		library: Arc<crate::library::Library>,
		_context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		// The file operations read an empty device as this one.
		if let Some(device) = self.parent.device_slug() {
			if !device.is_empty() && !self.parent.is_local() {
				return Err(ActionError::InvalidInput(format!(
					"Cannot create a folder on another device: {}",
					self.parent
				)));
			}
		}

		// Construct the destination folder path
		let folder_path = self.parent.join(&self.name);

		// The items are moved by a job built here, which `files.copy`'s
		// builder never sees, so the cycle check runs here. It runs before
		// the folder exists: a refused request must leave nothing behind.
		// Time-of-check vs time-of-use, as in `files.copy`: the tree can
		// change before the job runs.
		if !self.items.is_empty() {
			refuse_cycle(&self.items, &folder_path, true).await?;
		}

		debug!(
			"Creating folder: {} in parent: {}",
			self.name,
			self.parent.display()
		);

		// Create the directory based on path type
		match &folder_path {
			SdPath::Physical { path, .. } => {
				// Use LocalBackend to create the directory
				let backend = LocalBackend::new(path.parent().unwrap_or(path));
				backend.create_directory(path, false).await.map_err(|e| {
					ActionError::Internal(format!("Failed to create directory: {}", e))
				})?;
			}
			SdPath::Cloud { .. } => {
				// Cloud folder creation would use CloudBackend
				// For now, return an error as cloud support needs more infrastructure
				return Err(ActionError::Internal(
					"Cloud folder creation not yet implemented".to_string(),
				));
			}
			_ => {
				return Err(ActionError::Internal(
					"Unexpected path type after validation".to_string(),
				));
			}
		}

		// If items were provided, dispatch a move job
		if !self.items.is_empty() {
			debug!(
				"Moving {} items into new folder: {}",
				self.items.len(),
				folder_path.display()
			);

			let job = FileCopyJob::new_move(
				SdPathBatch::new(self.items),
				folder_path.clone(),
				MoveMode::Move,
			);

			let job_handle = library
				.jobs()
				.dispatch(job)
				.await
				.map_err(ActionError::Job)?;

			Ok(CreateFolderOutput::with_items(
				folder_path,
				job_handle.into(),
			))
		} else {
			Ok(CreateFolderOutput::without_items(folder_path))
		}
	}

	fn action_kind(&self) -> &'static str {
		"files.createFolder"
	}
}

// Register with the action-centric registry
crate::register_library_action!(CreateFolderAction, "files.createFolder");

#[cfg(test)]
mod tests {
	use super::*;
	use std::path::PathBuf;

	#[test]
	fn test_action_creation() {
		let parent = SdPath::local(PathBuf::from("/test"));
		let action = CreateFolderAction::new(parent, "new_folder");
		assert_eq!(action.name, "new_folder");
		assert!(action.items.is_empty());
	}

	#[test]
	fn test_action_with_items() {
		let parent = SdPath::local(PathBuf::from("/test"));
		let items = vec![
			SdPath::local(PathBuf::from("/test/file1.txt")),
			SdPath::local(PathBuf::from("/test/file2.txt")),
		];
		let action = CreateFolderAction::with_items(parent, "new_folder", items);
		assert_eq!(action.name, "new_folder");
		assert_eq!(action.items.len(), 2);
	}

	/// `files.createFolder` with items builds its own move job, so it must
	/// refuse a cycle itself rather than lean on `files.copy`'s builder.
	mod items {
		use super::*;
		use crate::ops::files::fixture::Fixture;
		use std::time::Duration;

		fn folder_with_items(
			parent: &std::path::Path,
			name: &str,
			items: &[&std::path::Path],
		) -> CreateFolderAction {
			CreateFolderAction::with_items(
				SdPath::local(parent),
				name,
				items.iter().map(|path| SdPath::local(path)).collect(),
			)
		}

		async fn run(
			fixture: &Fixture,
			action: CreateFolderAction,
		) -> Result<CreateFolderOutput, ActionError> {
			action
				.execute(fixture.library.clone(), fixture.core.context.clone())
				.await
		}

		#[tokio::test]
		async fn a_new_folder_inside_an_item_is_refused() {
			let fixture = Fixture::new().await;
			let foo = fixture.source.join("foo");
			std::fs::create_dir_all(foo.join("sub")).expect("foo/sub");
			std::fs::write(foo.join("a.txt"), b"a").expect("a.txt");

			// /a/foo/new with items [/a/foo] would move foo into itself.
			let refused = run(&fixture, folder_with_items(&foo, "new", &[&foo])).await;
			match refused {
				Err(ActionError::InvalidInput(message)) => {
					assert!(
						message.contains("copy.cycle"),
						"not a cycle error: {message}"
					)
				}
				other => panic!("a cyclic move was not refused: {other:?}"),
			}
			assert!(
				!foo.join("new").exists(),
				"the refused request made a folder"
			);
			assert!(foo.join("a.txt").exists(), "the source was touched");

			// The same through a deeper existing parent, with a sibling item
			// alongside: one cyclic item refuses the batch.
			let other = fixture.source.join("other-folder");
			std::fs::create_dir_all(&other).expect("other");
			let sub = foo.join("sub");
			let refused = run(&fixture, folder_with_items(&sub, "new", &[&other, &foo])).await;
			assert!(
				matches!(refused, Err(ActionError::InvalidInput(_))),
				"{refused:?}"
			);
			assert!(!sub.join("new").exists());
			assert!(other.exists(), "the sibling was moved");
		}

		#[tokio::test]
		async fn items_move_into_a_new_folder_that_is_not_inside_them() {
			let fixture = Fixture::new().await;
			let foo = fixture.source.join("foo");
			let foobar = fixture.source.join("foobar");
			std::fs::create_dir_all(foo.join("sub")).expect("foo/sub");
			std::fs::write(foo.join("a.txt"), b"a").expect("a.txt");
			std::fs::create_dir_all(&foobar).expect("foobar");

			// A new folder beside the item (a sibling whose name starts with
			// the item's name), and one in an unrelated folder.
			let output = run(
				&fixture,
				folder_with_items(&fixture.source, "boxed", &[&foo]),
			)
			.await
			.expect("a sibling folder is allowed");
			assert!(output.job_receipt.is_some());
			let output = run(
				&fixture,
				folder_with_items(&fixture.destination, "kept", &[&foobar]),
			)
			.await
			.expect("an unrelated folder is allowed");
			assert!(output.job_receipt.is_some());

			let moved = [
				fixture.source.join("boxed/foo/a.txt"),
				fixture.destination.join("kept/foobar"),
			];
			for _ in 0..200 {
				if moved.iter().all(|path| path.exists()) {
					break;
				}
				tokio::time::sleep(Duration::from_millis(50)).await;
			}
			for path in &moved {
				assert!(path.exists(), "not moved: {}", path.display());
			}
			assert!(!foo.exists(), "the item stayed behind");
		}
	}
}
