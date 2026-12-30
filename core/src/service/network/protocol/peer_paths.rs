//! Which paths a paired device may name.
//!
//! Spacedrive's own folders are not user files: the data directory, the
//! default data directory, every library folder, and the catalogs a source
//! keeps on its own drive (`.spacedrive/sources`). A peer's file operation
//! may not read, write, move or remove anything in them. Workspace spaces are
//! the exception, since `<data dir>/spaces/<id>` holds the user's files.
//!
//! A folder that contains a catalog is still the user's folder. It can be
//! copied, catalog included, and written to beside the catalog. It cannot be
//! removed or moved, and nothing may be written over the catalog. The rest of
//! `.spacedrive`, such as its trash, is not protected.
//!
//! Paths are compared by what they reach rather than by spelling: links are
//! resolved, and folders are matched by filesystem identity, which settles
//! letter case, macOS firmlinks and the Windows path forms. A path that does
//! not exist yet is judged by its deepest existing parent. A path that cannot
//! be resolved is refused.
//!
//! The check runs before the operation starts, so a refusal changes nothing.
//! Only peers are checked; a local caller never reaches this module.

use std::{
	collections::HashSet,
	path::{Component, Path, PathBuf},
	sync::Arc,
};

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{
	config::{default_data_dir, path_spellings, MANAGED_DIR, WORKSPACES_DIR},
	context::CoreContext,
	domain::addressing::SdPath,
	ops::{
		files::{
			archive::{directory, ArchiveFormat, FileArchiveInput, FileExtractInput},
			attributes_action::FileSetAttributesInput,
			copy::input::FileCopyInput,
			delete::{DeleteTargets, FileDeleteInput, Keep},
			link::FileLinkInput,
			merge::FileMergeInput,
			organize::{FileFlattenInput, FileOrganizeInput},
			rename::resolve::{resolve as resolve_names, RenameSet},
			CreateFolderInput, FileRenameBatchInput, FileRenameInput,
		},
		grants::{bucket::BucketUrl, scope::split_existing},
		libraries::backup::LibraryBackupInput,
		media::footage::FootageExportInput,
		sources::{DeleteSourceInput, RelocateSourceInput, TrackSourceInput},
		spaces::{SpaceCreateInput, SpaceExportInput, SpaceImportInput},
	},
};

/// The folder extension every library has.
const LIBRARY_EXTENSION: &str = ".sdlibrary";

const OWN_DATA: &str = "Spacedrive keeps its own data there";

/// The folder beneath `.spacedrive` that holds a drive's catalogs.
const CATALOGS: &str = "sources";

/// What an operation takes away from a folder it names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Removes {
	Nothing,
	Everything,
	/// Everything but the folder's own `.spacedrive`, as a mirror does.
	AllButManaged,
}

/// One path an operation names, and how much of what is there it touches.
enum Check {
	/// Only the entry itself: a new file, or a folder to put something in.
	Entry(PathBuf),
	/// The entry and everything beneath it, through links or not.
	Tree {
		path: PathBuf,
		links: bool,
		removes: Removes,
	},
	/// `name` placed at `into`, which may be a folder, a file to land beside,
	/// or a new name. `from` is what is placed, when it is on this device.
	Landing {
		into: PathBuf,
		name: PathBuf,
		from: Option<PathBuf>,
	},
	/// What is in `from` placed in the folder `to`.
	Onto { from: PathBuf, to: PathBuf },
	/// The entries of `archive` placed in the folder `into`.
	Extract {
		archive: PathBuf,
		into: PathBuf,
		strip: u32,
	},
}

impl Check {
	/// Read through links, and left where it is.
	fn read(path: PathBuf) -> Self {
		Self::Tree {
			path,
			links: true,
			removes: Removes::Nothing,
		}
	}

	/// Removed or renamed, links as links.
	fn removed(path: PathBuf) -> Self {
		Self::Tree {
			path,
			links: false,
			removes: Removes::Everything,
		}
	}

	/// Read through links, then removed when `removes`.
	fn taken(path: PathBuf, removes: bool) -> Self {
		Self::Tree {
			path,
			links: true,
			removes: match removes {
				true => Removes::Everything,
				false => Removes::Nothing,
			},
		}
	}

	/// Worked on through the index, which leaves links and catalogs out.
	fn indexed(path: PathBuf) -> Self {
		Self::Tree {
			path,
			links: false,
			removes: Removes::Nothing,
		}
	}
}

/// The folders a peer may not touch.
struct Protected {
	/// Each folder under every spelling, and whether it holds workspaces.
	roots: Vec<(PathBuf, bool)>,
}

/// Refuse a peer's call to `name` when its input names a path it may not
/// touch. The error is what follows the refusal's fixed wording.
pub(super) async fn check(
	context: &Arc<CoreContext>,
	name: &str,
	payload: &Value,
) -> Result<(), String> {
	let checks = checks(context, name, payload).await?;
	let protected = Protected::of(context).await;
	tokio::task::spawn_blocking(move || checks.iter().try_for_each(|check| protected.check(check)))
		.await
		.map_err(|error| format!(": its paths could not be checked: {error}"))?
}

/// Whether a peer may read or write the single file at `path`.
pub(crate) async fn may_open(context: &CoreContext, path: &Path) -> bool {
	allowed(context, Check::Entry(path.to_path_buf())).await
}

/// Whether a peer may change the entry at `path` and all beneath it.
pub(crate) async fn may_change(context: &CoreContext, path: &Path) -> bool {
	allowed(context, Check::removed(path.to_path_buf())).await
}

async fn allowed(context: &CoreContext, check: Check) -> bool {
	let protected = Protected::of(context).await;
	tokio::task::spawn_blocking(move || protected.check(&check).is_ok())
		.await
		.unwrap_or(false)
}

/// The input as the operation itself will read it. `None` when it does not
/// parse, which the operation then reports without running.
fn input<T: DeserializeOwned>(payload: &Value) -> Option<T> {
	serde_json::from_value(payload.clone()).ok()
}

/// Every path the operation `name` would touch on this device. An operation
/// limited by path with no arm here is refused.
async fn checks(context: &CoreContext, name: &str, payload: &Value) -> Result<Vec<Check>, String> {
	macro_rules! parse {
		($input:ty) => {
			match input::<$input>(payload) {
				Some(input) => input,
				None => return Ok(Vec::new()),
			}
		};
	}
	let mut checks = Vec::new();
	// Adds `$check` for each place `$path` is on this device.
	macro_rules! add {
		($path:expr, $check:expr) => {
			checks.extend(paths_of(context, $path).await.into_iter().map($check))
		};
	}
	match name {
		"files.copy" => {
			let input = parse!(FileCopyInput);
			let destinations = paths_of(context, &input.destination).await;
			checks.extend(destinations.iter().cloned().map(Check::Entry));
			for source in &input.sources.paths {
				let here = paths_of(context, source).await;
				let mut placed: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
				for path in &here {
					let Some(name) = path.file_name() else {
						return Err(format!(" for {}: name a file or folder", path.display()));
					};
					placed.push((name.into(), Some(path.clone())));
				}
				if here.is_empty() {
					// Another device or a bucket holds it; it lands by name.
					placed.extend(source.file_name().map(|name| (name.into(), None)));
				}
				for into in &destinations {
					for (name, from) in &placed {
						checks.push(Check::Landing {
							into: into.clone(),
							name: name.clone(),
							from: from.clone(),
						});
					}
				}
				checks.extend(
					here.into_iter()
						.map(|path| Check::taken(path, input.move_files)),
				);
			}
		}
		"files.merge" => {
			let input = parse!(FileMergeInput);
			let destinations = paths_of(context, &input.destination).await;
			for source in &input.sources.paths {
				for from in paths_of(context, source).await {
					for to in &destinations {
						checks.push(Check::Onto {
							from: from.clone(),
							to: to.clone(),
						});
					}
					checks.push(Check::taken(from, input.consume_sources));
				}
			}
			checks.extend(destinations.into_iter().map(|path| Check::Tree {
				path,
				links: true,
				removes: match input.remove_extras {
					true => Removes::AllButManaged,
					false => Removes::Nothing,
				},
			}));
		}
		"files.delete" => match parse!(FileDeleteInput).targets {
			DeleteTargets::Paths { paths } => {
				for path in &paths {
					add!(path, Check::removed);
				}
			}
			DeleteTargets::Comparison { comparison } => {
				add!(&comparison.a, Check::indexed);
				add!(&comparison.b, Check::indexed);
			}
			DeleteTargets::Duplicates { duplicates } => {
				let Some(scope) = &duplicates.scope else {
					return Err(" without a folder to look in".to_string());
				};
				add!(scope, Check::indexed);
				if let Keep::These { paths } = &duplicates.keep {
					for path in paths {
						add!(path, Check::Entry);
					}
				}
			}
		},
		"files.rename" => {
			let input = parse!(FileRenameInput);
			for path in paths_of(context, &input.target).await {
				checks.push(Check::Entry(path.with_file_name(&input.new_name)));
				checks.push(Check::removed(path));
			}
		}
		"files.rename_batch" => {
			let input = parse!(FileRenameBatchInput);
			for path in &input.targets {
				add!(path, Check::removed);
			}
			// The names the rules give, as the job will work them out.
			let set = RenameSet::Ruled {
				targets: input.targets,
				rules: input.rules,
			};
			let named = resolve_names(&context.volume_manager, context.volume_index(), &set).await;
			checks.extend(
				named
					.renames
					.into_iter()
					.filter(|rename| !rename.refused)
					.map(|rename| Check::Entry(rename.to)),
			);
		}
		"files.organize" => add!(&parse!(FileOrganizeInput).scope, Check::read),
		// Flattening also removes the folders it finds empty, indexed or not.
		"files.flatten" => add!(&parse!(FileFlattenInput).scope, |path| Check::taken(
			path, true
		)),
		"files.archive" => {
			let input = parse!(FileArchiveInput);
			for path in &input.sources {
				match input.remove_sources {
					true => add!(path, Check::removed),
					false => add!(path, Check::indexed),
				}
			}
			add!(&input.destination, Check::Entry);
		}
		"files.extract" => {
			let input = parse!(FileExtractInput);
			let destinations = paths_of(context, &input.destination).await;
			for archive in paths_of(context, &input.archive).await {
				checks.push(Check::Entry(archive.clone()));
				for into in &destinations {
					checks.push(Check::read(into.clone()));
					checks.push(Check::Extract {
						archive: archive.clone(),
						into: into.clone(),
						strip: input.strip_components,
					});
				}
			}
		}
		"files.set_attributes" => {
			for path in &parse!(FileSetAttributesInput).paths {
				add!(path, Check::Entry);
			}
		}
		"files.link" => {
			let input = parse!(FileLinkInput);
			add!(&input.at, Check::Entry);
			add!(&input.target, Check::read);
		}
		"files.createFolder" => {
			let input = parse!(CreateFolderInput);
			// The folder is made here whichever device the parent names.
			let folder = input.parent.path().map(|parent| parent.join(&input.name));
			checks.extend(folder.clone().map(Check::Entry));
			for item in &input.items {
				for path in paths_of(context, item).await {
					if let (Some(folder), Some(name)) = (&folder, path.file_name()) {
						checks.push(Check::Entry(folder.join(name)));
					}
					checks.push(Check::taken(path, true));
				}
			}
		}
		"libraries.backup" => checks.push(Check::Entry(parse!(LibraryBackupInput).destination)),
		"sources.track" => checks.extend(on_disk(parse!(TrackSourceInput).path)),
		"sources.relocate" => checks.push(Check::Entry(parse!(RelocateSourceInput).root)),
		"sources.delete" => {
			if parse!(DeleteSourceInput).delete_catalog {
				return Err(" with delete_catalog; run it on that device".to_string());
			}
		}
		"spaces.create" => checks.extend(parse!(SpaceCreateInput).path.and_then(on_disk)),
		"spaces.export" => checks.push(Check::Entry(parse!(SpaceExportInput).path)),
		"spaces.import" => {
			let input = parse!(SpaceImportInput);
			checks.push(Check::Entry(input.path));
			checks.extend(on_disk(input.destination));
		}
		"media.footage.export" => {
			let input = parse!(FootageExportInput);
			for path in input.paths.iter().chain([&input.destination]) {
				add!(path, Check::Entry);
			}
		}
		#[cfg(feature = "footage-clips")]
		"media.timeline.export" => {
			let input = parse!(crate::ops::media::clips::TimelineExportInput);
			let clips = input.clips.iter().map(|clip| &clip.path);
			for path in clips.chain(&input.destination) {
				add!(path, Check::Entry);
			}
		}
		_ => return Err("; run it on that device".to_string()),
	}
	Ok(checks)
}

/// A path field that may also be a bucket URL, which is not on this disk.
fn on_disk(path: PathBuf) -> Option<Check> {
	BucketUrl::parse(&path)
		.is_none()
		.then_some(Check::Entry(path))
}

/// Where `path` is on this device: nowhere for another device or a bucket,
/// and every known copy for content, since a job may pick any of them.
async fn paths_of(context: &CoreContext, path: &SdPath) -> Vec<PathBuf> {
	match path {
		SdPath::Physical { device_slug, path } => {
			// The file operations read an empty device as this one.
			let here = device_slug.is_empty() || SdPath::same_device(device_slug, "local");
			here.then(|| path.clone()).into_iter().collect()
		}
		SdPath::Content { content_id } => context
			.volume_index()
			.copies_of_content(*content_id)
			.await
			.into_iter()
			.map(|copy| copy.path)
			.collect(),
		SdPath::Cloud { .. } | SdPath::Sidecar { .. } => Vec::new(),
	}
}

impl Protected {
	async fn of(context: &CoreContext) -> Self {
		let mut data = vec![context.data_dir.clone()];
		match default_data_dir() {
			Ok(dir) => data.push(dir),
			Err(error) => tracing::warn!("no default data directory to protect: {error}"),
		}
		let mut libraries = Vec::new();
		let manager = context.library_manager.read().await.clone();
		if let Some(manager) = manager {
			libraries.extend(manager.libraries_dir().map(Path::to_path_buf));
			for library in manager.get_open_libraries().await {
				libraries.push(library.path().to_path_buf());
			}
		}
		Self::new(&data, &libraries)
	}

	fn new(data: &[PathBuf], libraries: &[PathBuf]) -> Self {
		let spelled = |dirs: &[PathBuf], workspaces: bool| -> Vec<_> {
			dirs.iter()
				.flat_map(|dir| path_spellings(dir))
				.map(|dir| (dir, workspaces))
				.collect()
		};
		let mut roots = spelled(data, true);
		roots.extend(spelled(libraries, false));
		roots.sort();
		roots.dedup();
		Self { roots }
	}

	fn check(&self, check: &Check) -> Result<(), String> {
		match check {
			Check::Entry(path) => {
				let real = resolve(path)?;
				self.refuse(path, self.holds(&real))
			}
			Check::Tree {
				path,
				links,
				removes,
			} => self.check_tree(path, *links, *removes),
			Check::Landing { into, name, from } => {
				let real = resolve(into)?;
				self.refuse(into, self.holds(&real))?;
				let landing = if real.is_file() {
					real.with_file_name(name)
				} else {
					real.join(name)
				};
				self.check_tree(&landing, true, Removes::Nothing)?;
				match from {
					Some(from) => self.refuse(into, writes_a_catalog(from, &resolve(&landing)?)),
					None => Ok(()),
				}
			}
			Check::Onto { from, to } => self.refuse(to, writes_a_catalog(from, &resolve(to)?)),
			Check::Extract {
				archive,
				into,
				strip,
			} => self.refuse(into, extracts_a_catalog(archive, &resolve(into)?, *strip)?),
		}
	}

	fn refuse(&self, path: &Path, refused: bool) -> Result<(), String> {
		match refused {
			true => Err(format!(" for {}: {OWN_DATA}", path.display())),
			false => Ok(()),
		}
	}

	/// Check an entry and what is beneath it. The entry is checked where it
	/// sits and, when it is a link, where it leads, since an operation may
	/// act on either.
	fn check_tree(&self, path: &Path, through_links: bool, removes: Removes) -> Result<(), String> {
		let path = &native(path);
		if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
			let entry = resolve(parent)?.join(name);
			self.refuse(path, self.holds(&entry))?;
			let link = entry
				.symlink_metadata()
				.is_ok_and(|meta| meta.file_type().is_symlink());
			// A link to nothing leads nowhere, so only its own place counts.
			if link && !through_links && !entry.exists() {
				return Ok(());
			}
		}
		let real = resolve(path)?;
		self.refuse(
			path,
			self.holds(&real)
				|| self.is_above(&real)
				|| self.found_beneath(&real, through_links, removes),
		)
	}

	/// Whether the resolved `path` is a protected folder or inside one.
	fn holds(&self, path: &Path) -> bool {
		if catalog_of(path).is_some() {
			return true;
		}
		if path
			.components()
			.any(|part| names_a_library(&part.as_os_str().to_string_lossy()))
		{
			return true;
		}
		self.roots.iter().any(|(root, workspaces)| {
			let within = path.strip_prefix(root).ok().or_else(|| {
				path.ancestors()
					.find(|ancestor| same_folder(ancestor, root))
					.and_then(|ancestor| path.strip_prefix(ancestor).ok())
			});
			within.is_some_and(|rest| {
				let mut parts = rest.components();
				let in_a_workspace = *workspaces
					&& parts
						.next()
						.is_some_and(|part| part.as_os_str() == WORKSPACES_DIR)
					&& parts.next().is_some();
				!in_a_workspace
			})
		})
	}

	/// Whether a protected folder is somewhere beneath the resolved `path`.
	fn is_above(&self, path: &Path) -> bool {
		self.roots.iter().any(|(root, _)| {
			root.starts_with(path) || root.ancestors().any(|above| same_folder(above, path))
		})
	}

	/// Whether walking the resolved `root` finds a library, a catalog the
	/// operation would remove, or a link that leads to a protected folder. The
	/// roots themselves are settled by [`Self::is_above`], so ordinary entries
	/// need no lookup.
	fn found_beneath(&self, root: &Path, through_links: bool, removes: Removes) -> bool {
		let managed = root.join(MANAGED_DIR);
		let mut seen = HashSet::from([root.to_path_buf()]);
		// Each folder, and whether it is removed with the root. What a link
		// leads to stays.
		let mut folders = vec![(root.to_path_buf(), removes != Removes::Nothing)];
		while let Some((folder, removed)) = folders.pop() {
			let Ok(entries) = std::fs::read_dir(&folder) else {
				continue;
			};
			for entry in entries.flatten() {
				let Ok(kind) = entry.file_type() else {
					continue;
				};
				let path = entry.path();
				let kept = removes == Removes::AllButManaged && path.starts_with(&managed);
				if removed && !kept && catalog_of(&path).is_some() {
					return true;
				}
				if kind.is_dir() {
					if names_a_library(&entry.file_name().to_string_lossy()) {
						return true;
					}
					folders.push((path, removed));
				} else if kind.is_symlink() && through_links {
					let Ok(target) = path.canonicalize() else {
						continue;
					};
					if self.holds(&target) || self.is_above(&target) {
						return true;
					}
					if target.is_dir() && seen.insert(target.clone()) {
						folders.push((target, false));
					}
				}
			}
		}
		false
	}
}

/// The catalogs folder `path` is or sits in, by name.
fn catalog_of(path: &Path) -> Option<PathBuf> {
	let named = |part: &Component, name: &str| {
		// As in `names_a_library`.
		let part = part.as_os_str().to_string_lossy();
		part.trim_end_matches(['.', ' ']).eq_ignore_ascii_case(name)
	};
	let parts: Vec<Component> = path.components().collect();
	let at = parts
		.windows(2)
		.position(|pair| named(&pair[0], MANAGED_DIR) && named(&pair[1], CATALOGS))?;
	Some(parts[..at + 2].iter().collect())
}

/// Whether the resolved `path` is in a catalogs folder that is there now.
fn in_a_catalog(path: &Path) -> bool {
	catalog_of(path).is_some_and(|catalog| catalog.exists())
}

/// Whether placing the folder `from` over the resolved folder `to` reaches a
/// catalog already there. Only folders on both sides can hold one, so the
/// walk stops where `to` has nothing.
fn writes_a_catalog(from: &Path, to: &Path) -> bool {
	let mut seen = HashSet::new();
	let mut folders = vec![(from.to_path_buf(), to.to_path_buf())];
	while let Some((from, to)) = folders.pop() {
		let Ok(from) = from.canonicalize() else {
			continue;
		};
		if !from.is_dir() || !to.is_dir() || !seen.insert((from.clone(), to.clone())) {
			continue;
		}
		let Ok(entries) = std::fs::read_dir(&from) else {
			continue;
		};
		for entry in entries.flatten() {
			// What does not resolve cannot be written through either.
			let Ok(landing) = resolve(&to.join(entry.file_name())) else {
				continue;
			};
			if in_a_catalog(&landing) {
				return true;
			}
			folders.push((entry.path(), landing));
		}
	}
	false
}

/// Whether extracting `archive` in the resolved folder `into` reaches a
/// catalog already there. An archive that cannot be read is refused.
fn extracts_a_catalog(archive: &Path, into: &Path, strip: u32) -> Result<bool, String> {
	if !into.is_dir() {
		return Ok(false);
	}
	let unread = |reason: String| format!(" for {}: {reason}", archive.display());
	let name = archive.file_name().unwrap_or_default().to_string_lossy();
	let format = ArchiveFormat::of_name(&name)
		.ok_or_else(|| unread("only .zip and .tar.zst are read".to_string()))?;
	let entries = directory::read(archive, format)
		.map_err(|error| unread(format!("it cannot be read: {error}")))?;
	Ok(entries
		.iter()
		.filter_map(|entry| entry.landing(strip))
		.filter_map(|landing| resolve(&into.join(landing)).ok())
		.any(|landing| in_a_catalog(&landing)))
}

fn names_a_library(name: &str) -> bool {
	// Windows drops trailing dots and spaces from a name.
	name.trim_end_matches(['.', ' '])
		.to_lowercase()
		.ends_with(LIBRARY_EXTENSION)
}

/// Whether both paths are the same folder on disk. Only folders are opened:
/// opening anything else could block or download it.
fn same_folder(a: &Path, b: &Path) -> bool {
	a.is_dir() && b.is_dir() && same_file::is_same_file(a, b).unwrap_or(false)
}

/// On Windows, `/` read as a separator everywhere. The file operations read
/// it so even in a verbatim path, where the system would not.
fn native(path: &Path) -> PathBuf {
	match path.to_str() {
		Some(text) if cfg!(windows) => PathBuf::from(text.replace('/', "\\")),
		_ => path.to_path_buf(),
	}
}

/// `path` with every link followed. What does not exist yet keeps its name
/// beneath the deepest folder that does.
fn resolve(path: &Path) -> Result<PathBuf, String> {
	let path = native(path);
	if !path.is_absolute() {
		return Err(format!(" for {}: give an absolute path", path.display()));
	}
	let (existing, missing) = split_existing(&path)
		.map_err(|error| format!(" for {}: it cannot be resolved: {error}", path.display()))?;
	Ok(missing
		.iter()
		.fold(existing, |resolved, name| resolved.join(name)))
}

#[cfg(test)]
mod tests {
	use super::*;

	struct Tree {
		_temp: tempfile::TempDir,
		base: PathBuf,
		protected: Protected,
	}

	fn tree() -> Tree {
		let temp = tempfile::tempdir().unwrap();
		let base = temp.path().canonicalize().unwrap();
		for dir in [
			"home/data/adapters",
			"home/data/spaces/one",
			"home/files/folder",
			"elsewhere/Mine.sdlibrary",
			"opened",
		] {
			std::fs::create_dir_all(base.join(dir)).unwrap();
		}
		std::fs::write(base.join("home/files/a.txt"), "a").unwrap();
		let protected = Protected::new(&[base.join("home/data")], &[base.join("opened")]);
		Tree {
			_temp: temp,
			base,
			protected,
		}
	}

	impl Tree {
		fn entry(&self, path: &str) -> bool {
			let check = Check::Entry(self.base.join(path));
			self.protected.check(&check).is_ok()
		}

		fn removes(&self, path: &str) -> bool {
			let check = Check::removed(self.base.join(path));
			self.protected.check(&check).is_ok()
		}

		fn reads(&self, path: &str) -> bool {
			let check = Check::read(self.base.join(path));
			self.protected.check(&check).is_ok()
		}

		fn lands(&self, into: &str, name: &str) -> bool {
			let check = Check::Landing {
				into: self.base.join(into),
				name: name.into(),
				from: None,
			};
			self.protected.check(&check).is_ok()
		}
	}

	#[test]
	fn own_folders_are_closed_and_user_files_are_open() {
		let tree = tree();
		for path in [
			"home/data",
			"home/data/adapters/new/adapter.toml",
			"home/data/spaces",
			"home/files/../data/adapters",
			"opened/library.db",
			"elsewhere/Mine.sdlibrary/library.db",
			"elsewhere/MINE.SDLIBRARY/library.db",
		] {
			assert!(!tree.entry(path), "{path}");
			assert!(!tree.removes(path), "{path}");
		}
		for path in [
			"home/files/a.txt",
			"home/files/new/deeper.txt",
			"home/data-other",
			"home/data/spaces/one/note.md",
		] {
			assert!(tree.entry(path), "{path}");
			assert!(tree.removes(path), "{path}");
		}
	}

	#[test]
	fn a_folder_above_an_own_folder_takes_new_files_but_does_not_move() {
		let tree = tree();
		assert!(tree.entry("home"));
		assert!(tree.lands("home", "a.txt"));
		assert!(!tree.removes("home"));
		assert!(!tree.reads("home"));
		assert!(!tree.removes("elsewhere"));
	}

	#[test]
	fn a_landing_is_judged_by_where_the_source_ends_up() {
		let tree = tree();
		assert!(tree.lands("home/files", "data"));
		assert!(tree.lands("home/files/a.txt", "b.txt"));
		assert!(!tree.lands("home", "data"));
		assert!(!tree.lands("", "home"));
		assert!(!tree.lands("home/data/adapters", "x"));
	}

	/// A drive with a catalog and trash beside the user's photos, and another
	/// with the same layout.
	fn drives() -> Tree {
		let tree = tree();
		for dir in [
			"drive/.spacedrive/sources/one",
			"drive/.spacedrive/trash/job",
			"drive/photos",
			"other/.spacedrive/sources/two",
			"other/photos",
			"plain/photos",
			"shelf/drive/.spacedrive/sources/one",
		] {
			std::fs::create_dir_all(tree.base.join(dir)).unwrap();
		}
		tree
	}

	#[test]
	fn a_catalog_is_closed_and_the_trash_beside_it_is_open() {
		let tree = drives();
		for path in [
			"drive/.spacedrive/sources",
			"drive/.spacedrive/sources/one/data.db",
			"drive/.SPACEDRIVE/Sources/one",
			"plain/.spacedrive/sources",
		] {
			assert!(!tree.entry(path), "{path}");
			assert!(!tree.removes(path), "{path}");
			assert!(!tree.reads(path), "{path}");
		}
		assert!(!tree.lands("drive/.spacedrive", "sources"));
		for path in [
			"drive/photos",
			"drive/.spacedrive/trash/job",
			"drive/.spacedrive/trash/job/a.txt",
			"drive/sources",
		] {
			assert!(tree.entry(path), "{path}");
			assert!(tree.removes(path), "{path}");
		}
	}

	#[test]
	fn a_folder_with_a_catalog_is_read_and_filled_but_not_removed() {
		let tree = drives();
		for path in ["drive", "drive/.spacedrive", "shelf"] {
			assert!(tree.entry(path), "{path}");
			assert!(tree.reads(path), "{path}");
			assert!(!tree.removes(path), "{path}");
		}
		let mirror = |path: &str| {
			let check = Check::Tree {
				path: tree.base.join(path),
				links: true,
				removes: Removes::AllButManaged,
			};
			tree.protected.check(&check).is_ok()
		};
		assert!(mirror("drive"));
		assert!(!mirror("shelf"));
	}

	#[test]
	fn nothing_is_placed_over_a_catalog() {
		let tree = drives();
		let at = |path: &str| tree.base.join(path);
		let onto = |from: &str, to: &str| {
			let (from, to) = (at(from), at(to));
			tree.protected.check(&Check::Onto { from, to }).is_ok()
		};
		assert!(!onto("other", "drive"));
		assert!(onto("other", "plain"));
		assert!(onto("plain", "drive"));
		assert!(!onto("other/.spacedrive", "drive/.spacedrive"));

		let copy = |from: &str, into: &str| {
			let check = Check::Landing {
				into: at(into),
				name: at(from).file_name().unwrap().into(),
				from: Some(at(from)),
			};
			tree.protected.check(&check).is_ok()
		};
		assert!(!copy("drive", "shelf"));
		assert!(copy("drive", "plain"));
		assert!(copy("other", "shelf"));
		assert!(!copy("other/.spacedrive", "drive"));
	}

	#[test]
	fn an_archive_is_not_extracted_over_a_catalog() {
		let tree = drives();
		let zip = |name: &str, entry: &str| {
			let path = tree.base.join(name);
			let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
			let options = zip::write::SimpleFileOptions::default();
			writer.start_file(entry, options).unwrap();
			writer.finish().unwrap();
			path
		};
		let extracts = |archive: &Path, into: &str, strip: u32| {
			let check = Check::Extract {
				archive: archive.to_path_buf(),
				into: tree.base.join(into),
				strip,
			};
			tree.protected.check(&check).is_ok()
		};
		let own = zip("own.zip", ".spacedrive/sources/one/data.db");
		assert!(!extracts(&own, "drive", 0));
		assert!(extracts(&own, "drive", 1));
		assert!(extracts(&own, "plain", 0));
		assert!(!extracts(
			&zip("deep.zip", "sources/one"),
			"drive/.spacedrive",
			0
		));
		assert!(extracts(&zip("photos.zip", "photos/a.txt"), "drive", 0));
		assert!(!extracts(&tree.base.join("missing.zip"), "drive", 0));
	}

	#[test]
	fn relative_paths_are_refused() {
		let tree = tree();
		for path in ["data", "./data", ""] {
			let check = Check::Entry(PathBuf::from(path));
			assert!(tree.protected.check(&check).is_err(), "{path:?}");
		}
	}

	#[cfg(unix)]
	#[test]
	fn links_are_judged_by_where_they_lead() {
		use std::os::unix::fs::symlink;
		let tree = tree();
		let at = |path: &str| tree.base.join(path);
		symlink(at("home/data"), at("home/files/folder/own")).unwrap();
		symlink(at("home/files/folder"), at("home/files/ordinary")).unwrap();
		symlink(at("home/nowhere"), at("home/files/dangling")).unwrap();

		assert!(!tree.entry("home/files/folder/own/adapters/x"));
		assert!(!tree.removes("home/files/folder/own"));
		// Copying follows the link; deleting the folder removes only the link.
		assert!(!tree.reads("home/files/folder"));
		assert!(!tree.reads("home/files/ordinary"));
		assert!(tree.removes("home/files/folder"));
		assert!(!tree.lands("home/files", "folder"));
		// Writing through a dangling link would create its target.
		assert!(!tree.entry("home/files/dangling"));
		assert!(tree.removes("home/files/dangling"));
	}

	#[cfg(unix)]
	#[test]
	fn a_link_cycle_ends() {
		let tree = tree();
		let folder = tree.base.join("home/files/folder");
		std::os::unix::fs::symlink(&folder, folder.join("again")).unwrap();
		assert!(tree.reads("home/files/folder"));
	}

	/// Skipped on a volume that keeps letter case apart.
	#[test]
	fn letter_case_does_not_matter_where_the_volume_ignores_it() {
		let tree = tree();
		if !tree.base.join("HOME/DATA").exists() {
			return;
		}
		assert!(!tree.entry("HOME/Data/Adapters/x"));
		assert!(!tree.removes("Home/DATA"));
		assert!(!tree.lands("HOME", "DATA"));
	}

	#[cfg(target_os = "macos")]
	#[test]
	fn the_data_volume_spelling_is_the_same_folder() {
		let tree = tree();
		let spelled = Path::new("/System/Volumes/Data").join(
			tree.base
				.join("home/data/adapters/x")
				.strip_prefix("/")
				.unwrap(),
		);
		if !spelled.parent().unwrap().exists() {
			return;
		}
		assert!(tree.protected.check(&Check::Entry(spelled)).is_err());
		let volume = Check::removed(PathBuf::from("/System/Volumes/Data"));
		assert!(tree.protected.check(&volume).is_err());
	}

	#[cfg(windows)]
	#[test]
	fn every_windows_spelling_is_the_same_folder() {
		let tree = tree();
		let verbatim = tree.base.join(r"home\data").display().to_string();
		let plain = verbatim.trim_start_matches(r"\\?\").to_string();
		for path in [
			format!(r"{verbatim}\adapters\x"),
			format!("{verbatim}/adapters/x"),
			format!(r"{plain}\adapters\x"),
			format!(r"{plain}.\adapters\x"),
			plain.replace('\\', "/"),
			plain.to_uppercase(),
		] {
			let check = Check::Entry(PathBuf::from(&path));
			assert!(tree.protected.check(&check).is_err(), "{path}");
		}
	}
}
