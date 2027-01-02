//! File copy action handler

use super::{
	input::FileCopyInput,
	job::{CopyOptions, FileCopyJob, CROSS_DEVICE_MOVE},
	paths,
	preflight::{
		cross_device_moves, cyclic_sources, refuse_cross_device_move, refuse_cycle, CROSS_DEVICE,
		CYCLE,
	},
};
use crate::{
	context::CoreContext,
	domain::addressing::{SdPath, SdPathBatch},
	infra::action::{
		builder::{ActionBuildError, ActionBuilder},
		error::ActionError,
		LibraryAction,
	},
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{path::PathBuf, sync::Arc};

/// The `copy.cycle` refusal, spelled the same on every path that raises it.
pub(super) fn cycle_message(source: &SdPath) -> String {
	format!("{CYCLE}: a folder cannot be copied into itself: {source}")
}

/// The `copy.cross_device` refusal of a move, spelled the same on every path
/// that raises it.
pub(super) fn cross_device_move_message(source: &SdPath) -> String {
	format!("{CROSS_DEVICE}: {}: {source}", CROSS_DEVICE_MOVE)
}

/// Internal enum for file conflict resolution strategies
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum FileConflictResolution {
	Overwrite,
	AutoModifyName,
	Skip,
	Abort,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileCopyAction {
	pub sources: SdPathBatch,
	pub destination: SdPath,
	pub options: CopyOptions,
	/// How a colliding file is handled, when the caller chose
	#[serde(skip_serializing_if = "Option::is_none")]
	pub on_conflict: Option<FileConflictResolution>,
}

/// Builder for creating FileCopyAction instances with fluent API
#[derive(Debug, Clone)]
pub struct FileCopyActionBuilder {
	input: FileCopyInput,
	errors: Vec<String>,
}

impl FileCopyActionBuilder {
	/// Create a new builder
	pub fn new() -> Self {
		Self {
			input: FileCopyInput::default(),
			errors: Vec::new(),
		}
	}

	/// Create builder from core input type (primary interface)
	pub fn from_input(input: FileCopyInput) -> Self {
		Self {
			input,
			errors: Vec::new(),
		}
	}

	/// Add multiple local source files
	pub fn sources<I, P>(mut self, sources: I) -> Self
	where
		I: IntoIterator<Item = P>,
		P: Into<PathBuf>,
	{
		let paths: Vec<SdPath> = sources
			.into_iter()
			.map(|p| SdPath::local(p.into()))
			.collect();
		self.input.sources.extend(paths);
		self
	}

	/// Add a single local source file
	pub fn source<P: Into<PathBuf>>(mut self, source: P) -> Self {
		self.input.sources.paths.push(SdPath::local(source.into()));
		self
	}

	/// Set the local destination path
	pub fn destination<P: Into<PathBuf>>(mut self, dest: P) -> Self {
		self.input.destination = SdPath::local(dest.into());
		self
	}

	/// Set whether to overwrite existing files
	pub fn overwrite(mut self, overwrite: bool) -> Self {
		self.input.overwrite = overwrite;
		self
	}

	/// Set whether to verify checksums during copy
	pub fn verify_checksum(mut self, verify: bool) -> Self {
		self.input.verify_checksum = verify;
		self
	}

	/// Set whether to preserve file timestamps
	pub fn preserve_timestamps(mut self, preserve: bool) -> Self {
		self.input.preserve_timestamps = preserve;
		self
	}

	/// Enable move mode (delete source after copy)
	pub fn move_files(mut self, enable: bool) -> Self {
		self.input.move_files = enable;
		self
	}

	/// Validate sources exist and are readable
	fn validate_sources(&mut self) {
		// Normalize any nil-device local paths to the current device before validation
		self.normalize_local_device_ids();
		// First do basic validation from input
		if let Err(basic_errors) = self.input.validate() {
			self.errors.extend(basic_errors);
			return;
		}

		// Then do filesystem validation for local paths only
		for source in &self.input.sources.paths {
			if let Some(local_path) = source.as_local_path() {
				// A move takes a link itself, so its target may be missing.
				let meta = if self.input.move_files {
					std::fs::symlink_metadata(local_path)
				} else {
					std::fs::metadata(local_path)
				};
				match meta {
					Err(_) => self.errors.push(format!(
						"Source file does not exist: {}",
						local_path.display()
					)),
					Ok(meta) if meta.is_dir() && std::fs::read_dir(local_path).is_err() => self
						.errors
						.push(format!("Cannot read directory: {}", local_path.display())),
					Ok(_) => {}
				}
			}
		}
	}

	/// Validate destination is valid
	fn validate_destination(&mut self) {
		// Ensure destination device id is normalized for local paths
		self.normalize_local_device_ids();
		if let Some(dest_path) = self.input.destination.as_local_path() {
			let dest_path = paths::normalize(dest_path);
			if let Some(parent) = dest_path.parent() {
				if !parent.exists() {
					self.errors.push(format!(
						"Destination directory does not exist: {}",
						parent.display()
					));
				}
			}
		}
	}

	/// Refuse a destination that is a source folder or sits inside one. This
	/// runs on build, which every caller of `files.copy` goes through, and
	/// shares its check with the `validate:files.copy` preflight.
	fn validate_cycle(&mut self) {
		for source in cyclic_sources(
			&self.input.sources.paths,
			&self.input.destination,
			self.input.move_files,
		) {
			self.errors.push(cycle_message(&source));
		}
	}

	/// Refuse a move with a source on another device than the destination:
	/// the transfer copies and never removes the source. Every source is
	/// checked, and a copy across devices is left alone.
	fn validate_cross_device_move(&mut self) {
		for source in cross_device_moves(
			&self.input.sources.paths,
			&self.input.destination,
			self.input.move_files,
		) {
			self.errors.push(cross_device_move_message(&source));
		}
	}

	/// Fill in the device and spell every local source the way the filesystem
	/// reads it, so a trailing separator or a `/` in a Windows path cannot fail
	/// the existence check or hide a cycle.
	fn normalize(&mut self) {
		self.normalize_local_device_ids();
		paths::normalize_sources(&mut self.input);
	}

	/// Replace nil device IDs on Physical paths with the daemon's current device ID
	fn normalize_local_device_ids(&mut self) {
		let current_slug = crate::device::get_current_device_slug();
		// Sources
		for path in &mut self.input.sources.paths {
			if let crate::domain::addressing::SdPath::Physical { device_slug, .. } = path {
				if device_slug.is_empty() {
					*device_slug = current_slug.clone();
				}
			}
		}
		// Destination
		if let crate::domain::addressing::SdPath::Physical { device_slug, .. } =
			&mut self.input.destination
		{
			if device_slug.is_empty() {
				*device_slug = current_slug;
			}
		}
	}
}

impl ActionBuilder for FileCopyActionBuilder {
	type Action = FileCopyAction;
	type Error = ActionBuildError;

	fn validate(&self) -> Result<(), Self::Error> {
		let mut builder = self.clone();
		builder.normalize();
		builder.validate_sources();
		builder.validate_destination();
		builder.validate_cycle();
		builder.validate_cross_device_move();

		if !builder.errors.is_empty() {
			return Err(ActionBuildError::validations(builder.errors));
		}

		Ok(())
	}

	fn build(self) -> Result<Self::Action, Self::Error> {
		self.validate()?;

		let mut this = self;
		this.normalize();

		let options = this.input.to_copy_options();

		Ok(FileCopyAction {
			sources: this.input.sources,
			destination: this.input.destination,
			options,
			on_conflict: this.input.on_conflict,
		})
	}
}

/// Convenience methods on FileCopyAction
impl FileCopyAction {
	/// Create a new builder
	pub fn builder() -> FileCopyActionBuilder {
		FileCopyActionBuilder::new()
	}

	/// Quick builder for copying a single file
	pub fn copy_file<S: Into<PathBuf>, D: Into<PathBuf>>(
		source: S,
		dest: D,
	) -> FileCopyActionBuilder {
		FileCopyActionBuilder::new()
			.source(source)
			.destination(dest)
	}

	/// Quick builder for copying multiple files
	pub fn copy_files<I, P, D>(sources: I, dest: D) -> FileCopyActionBuilder
	where
		I: IntoIterator<Item = P>,
		P: Into<PathBuf>,
		D: Into<PathBuf>,
	{
		FileCopyActionBuilder::new()
			.sources(sources)
			.destination(dest)
	}
}

impl LibraryAction for FileCopyAction {
	type Output = crate::infra::job::handle::JobReceipt;
	type Input = FileCopyInput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		use crate::infra::action::builder::ActionBuilder;
		FileCopyActionBuilder::from_input(input)
			.build()
			.map_err(|e| e.to_string())
	}

	async fn execute(
		self,
		library: std::sync::Arc<crate::library::Library>,
		_context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		// An action built by hand skips the builder, so check again here.
		refuse_cross_device_move(
			&self.sources.paths,
			&self.destination,
			self.options.delete_after_copy,
		)?;
		refuse_cycle(
			&self.sources.paths,
			&self.destination,
			self.options.delete_after_copy,
		)
		.await?;

		let mut options = self.options.clone();
		options.conflict_resolution = self.on_conflict;
		match self.on_conflict {
			Some(FileConflictResolution::Overwrite) => options.overwrite = true,
			Some(FileConflictResolution::AutoModifyName | FileConflictResolution::Skip) => {
				options.overwrite = false
			}
			Some(FileConflictResolution::Abort) => return Err(ActionError::Cancelled),
			None => {}
		}

		let job = FileCopyJob::new(self.sources, self.destination).with_options(options);

		let job_handle = library
			.jobs()
			.dispatch(job)
			.await
			.map_err(ActionError::Job)?;

		Ok(job_handle.into())
	}

	fn action_kind(&self) -> &'static str {
		"files.copy"
	}
}

// Register with the action-centric registry
crate::register_library_action!(FileCopyAction, "files.copy");

#[cfg(test)]
mod cycle_tests {
	//! `files.copy` must refuse a destination inside a source folder on the
	//! path every caller uses (`LibraryAction::from_input`), not only in the
	//! `validate:files.copy` preflight. Every case here only builds the action,
	//! which does no copying, so a regression fails an assertion instead of
	//! starting a recursive copy; the fixture is a few empty files.

	use super::*;
	use std::path::{Path, MAIN_SEPARATOR_STR};

	/// A source folder with a file and a subfolder, plus a sibling folder
	/// whose name starts with the source's name.
	struct Tree {
		_root: tempfile::TempDir,
		root: PathBuf,
	}

	impl Tree {
		fn new() -> Self {
			let dir = tempfile::tempdir().expect("tempdir");
			// Canonical, so the cases do not depend on how the OS spells
			// the temp root (/var vs /private/var on macOS).
			let root = dir.path().canonicalize().expect("canonical root");
			std::fs::create_dir_all(root.join("foo/sub")).expect("foo/sub");
			std::fs::write(root.join("foo/a.txt"), b"a").expect("a.txt");
			std::fs::create_dir_all(root.join("foobar")).expect("foobar");
			Self { _root: dir, root }
		}

		/// `relative` is written with `/`, and each name is joined on its
		/// own, so the path uses the platform's separator.
		fn path(&self, relative: &str) -> PathBuf {
			relative
				.split('/')
				.fold(self.root.clone(), |path, name| path.join(name))
		}
	}

	fn build(
		sources: &[&Path],
		destination: &Path,
		move_files: bool,
	) -> Result<FileCopyAction, String> {
		let mut input = FileCopyInput::new(
			sources.iter().map(|path| path.to_path_buf()).collect(),
			destination,
		);
		input.move_files = move_files;
		<FileCopyAction as LibraryAction>::from_input(input)
	}

	/// The path with `suffix` appended as text, the way a client might send
	/// it. `Path::join` would normalize it away, so this does not use it.
	fn spelled(path: &Path, suffix: &str) -> PathBuf {
		let mut text = path.as_os_str().to_os_string();
		text.push(suffix);
		PathBuf::from(text)
	}

	fn assert_cycle(result: Result<FileCopyAction, String>) {
		match result {
			Ok(action) => panic!("a cycle was accepted: {action:?}"),
			Err(message) => assert!(message.contains(CYCLE), "not a cycle error: {message}"),
		}
	}

	#[test]
	fn a_destination_inside_the_source_is_refused() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		// An existing subfolder, and a new name beneath the source.
		assert_cycle(build(&[&foo], &tree.path("foo/sub"), false));
		assert_cycle(build(&[&foo], &tree.path("foo/sub/deeper/new"), false));
		assert_cycle(build(&[&foo], &tree.path("foo/new-name"), false));
	}

	#[test]
	fn a_folder_copied_into_itself_is_refused() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		assert_cycle(build(&[&foo], &foo, false));
	}

	#[test]
	fn a_trailing_slash_does_not_hide_the_cycle() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		let foo_slash = spelled(&foo, "/");
		let sub_slash = spelled(&tree.path("foo/sub"), "/");
		assert_cycle(build(&[&foo_slash], &sub_slash, false));
		assert_cycle(build(&[&foo], &sub_slash, false));
		assert_cycle(build(&[&foo_slash], &tree.path("foo/sub"), false));
	}

	#[test]
	fn dot_dot_segments_do_not_hide_the_cycle() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		assert_cycle(build(&[&foo], &tree.path("foobar/../foo/sub"), false));
		assert_cycle(build(&[&foo], &tree.path("foo/../foo/missing/new"), false));
	}

	#[cfg(unix)]
	#[test]
	fn a_symlink_into_the_source_does_not_hide_the_cycle() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		let link = tree.path("foobar/link");
		std::os::unix::fs::symlink(tree.path("foo/sub"), &link).expect("symlink");
		assert_cycle(build(&[&foo], &link, false));
	}

	#[test]
	fn a_sibling_that_shares_a_name_prefix_is_allowed() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		// /a/foo into /a/foobar is not inside /a/foo.
		build(&[&foo], &tree.path("foobar"), false).expect("sibling folder");
		build(&[&foo], &tree.path("foobar/new-name"), false).expect("new name in sibling");
		build(&[&foo], &tree.path("foo-copy"), false).expect("new name beside the source");
		// The same, with a trailing slash on both.
		let foo_slash = spelled(&foo, "/");
		let foobar_slash = spelled(&tree.path("foobar"), "/");
		build(&[&foo_slash], &foobar_slash, false).expect("sibling with trailing slashes");
		let foo_sep = spelled(&foo, MAIN_SEPARATOR_STR);
		let foobar_sep = spelled(&tree.path("foobar"), MAIN_SEPARATOR_STR);
		build(&[&foo_sep], &foobar_sep, false).expect("sibling with trailing separators");
	}

	/// The exact Windows CI failure: the canonical temp root is a verbatim
	/// `\\?\` path there, and a `/` or `\` suffix on it named an entry that
	/// did not exist, so the source check failed before the cycle check ran.
	/// On Unix the root is plain and the same cases run with `/`.
	#[test]
	fn a_canonical_source_with_a_slash_or_separator_suffix_is_checked() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		let sub = tree.path("foo/sub");
		for suffix in ["/", MAIN_SEPARATOR_STR, "//", "/\\"] {
			if suffix.contains('\\') && !cfg!(windows) {
				// `\` is a name character on Unix, not a separator.
				continue;
			}
			let source = spelled(&foo, suffix);
			assert_cycle(build(&[&source], &sub, false));
			assert_cycle(build(&[&source], &spelled(&sub, suffix), false));
			let action = build(&[&source], &tree.path("foobar"), false)
				.unwrap_or_else(|error| panic!("suffix {suffix:?}: {error}"));
			// The action carries the source as the filesystem spells it.
			assert_eq!(action.sources.paths[0].as_local_path(), Some(foo.as_path()));
		}
	}

	#[cfg(windows)]
	#[test]
	fn a_destination_that_differs_only_in_case_is_a_cycle_on_windows() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		assert_cycle(build(&[&foo], &tree.path("FOO/sub"), false));
		assert_cycle(build(&[&foo], &tree.path("Foo/new-name"), false));
		build(&[&foo], &tree.path("FOOBAR"), false).expect("sibling in another case");
	}

	#[test]
	fn a_file_into_its_own_folder_is_allowed() {
		let tree = Tree::new();
		let file = tree.path("foo/a.txt");
		build(&[&file], &tree.path("foo/sub"), false).expect("file into a folder");
		build(&[&file], &tree.path("foobar"), false).expect("file into a sibling folder");
	}

	#[test]
	fn a_folder_copied_into_its_own_parent_is_allowed() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		// /a/foo into /a is not a cycle: the destination is above the source.
		build(&[&foo], &tree.root, false).expect("copy into the parent");
		build(&[&foo], &tree.root, true).expect("move into the parent");
	}

	#[test]
	fn one_cyclic_source_among_several_refuses_the_batch() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		let foobar = tree.path("foobar");
		assert_cycle(build(&[&foobar, &foo], &tree.path("foo/sub"), false));
		// Without the cyclic source, the same batch is fine.
		build(&[&foobar], &tree.path("foo/sub"), false).expect("foobar into foo/sub");
	}

	#[test]
	fn a_move_into_its_own_descendant_is_refused() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		assert_cycle(build(&[&foo], &tree.path("foo/sub"), true));
		assert_cycle(build(&[&foo], &foo, true));
		build(&[&foo], &tree.path("foobar"), true).expect("move to a sibling");
	}

	/// A move takes a link itself, never the folder it points at, so moving
	/// a link into its own target is safe. A copy follows the link, reads
	/// the target while writing into it, and is refused.
	#[cfg(unix)]
	#[test]
	fn a_link_moved_into_its_own_target_is_allowed() {
		let tree = Tree::new();
		let linked = tree.path("foobar/linked");
		std::os::unix::fs::symlink(tree.path("foo"), &linked).expect("symlink");
		build(&[&linked], &tree.path("foo/sub"), true).expect("move of the link");
		build(&[&linked], &tree.path("foo"), true).expect("move of the link into its target");
		assert_cycle(build(&[&linked], &tree.path("foo/sub"), false));
	}

	/// Not following a moved source link must never hide a real cycle: a
	/// folder moved into itself through a link at the destination is still
	/// refused, on a move as on a copy.
	#[cfg(unix)]
	#[test]
	fn a_genuine_cycle_through_a_link_is_refused_on_a_move() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		let link = tree.path("foobar/link");
		std::os::unix::fs::symlink(tree.path("foo/sub"), &link).expect("symlink");
		assert_cycle(build(&[&foo], &link, true));
		assert_cycle(build(&[&foo], &link.join("new"), true));
		assert_cycle(build(&[&foo], &link, false));
	}

	#[test]
	fn the_cycle_error_names_the_source() {
		let tree = Tree::new();
		let foo = tree.path("foo");
		// Read the messages themselves: the error's own text is a debug list,
		// which escapes every `\\` in a Windows path.
		let input = FileCopyInput::new(vec![foo.clone()], tree.path("foo/sub"));
		let error = FileCopyActionBuilder::from_input(input)
			.build()
			.expect_err("refused");
		let ActionBuildError::Validation(messages) = error else {
			panic!("not a validation error: {error}");
		};
		assert_eq!(messages, vec![cycle_message(&SdPath::local(&foo))]);
	}
}
