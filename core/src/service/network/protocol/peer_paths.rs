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
//! A search also applies it to what it finds: its scope may hold one of these
//! folders, and what is inside is left out. Only peers are checked.

use std::{
	borrow::Cow,
	collections::HashSet,
	ffi::OsStr,
	io::ErrorKind,
	path::{Component, Path, PathBuf},
	sync::{
		atomic::{AtomicBool, Ordering},
		Arc,
	},
};

use parking_lot::Mutex;
use same_file::Handle;
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::Value;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::{
	common::contain::Directory,
	config::{default_data_dir_path, path_spellings, MANAGED_DIR, WORKSPACES_DIR},
	context::CoreContext,
	domain::addressing::SdPath,
	infra::api::Caller,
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
			trash_view::FileTrashEmptyInput,
			CreateFolderInput, FileRenameBatchInput, FileRenameInput,
		},
		grants::{bucket::BucketUrl, scope::split_existing},
		media::footage::FootageExportInput,
		search::grep::query::CancelOnDrop,
		sources::{DeleteSourceInput, RelocateSourceInput, TrackSourceInput},
		spaces::{self, SpaceCreateInput, SpaceExportInput, SpaceImportInput},
	},
};

/// The folder extension every library has.
const LIBRARY_EXTENSION: &str = ".sdlibrary";

const OWN_DATA: &str = "Spacedrive keeps its own data there";

/// The folder beneath `.spacedrive` that holds a drive's catalogs.
const CATALOGS: &str = "sources";

/// Checks that walk folders at once, across all peers. The rest wait, so
/// peers cannot take every thread of the blocking pool.
static SCANS: Semaphore = Semaphore::const_new(4);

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
pub(crate) struct Protected {
	/// Each folder under every spelling, and whether it holds workspaces.
	roots: Vec<(PathBuf, bool)>,
	/// Set when nobody waits for the answer any more. A walk that sees it
	/// fails, since it has not looked everywhere.
	canceled: Arc<AtomicBool>,
}

/// The input of a query that opens the one file it names.
#[derive(Deserialize)]
struct NamedFile {
	path: SdPath,
}

/// Refuse a peer's call to `name` when its input names a path it may not
/// touch. The error is what follows the refusal's fixed wording. `library` is
/// the one the call will run in.
pub(super) async fn check(
	context: &Arc<CoreContext>,
	library: Option<Uuid>,
	name: &str,
	payload: &Value,
) -> Result<(), String> {
	let checks = checks(context, library, name, payload).await?;
	run(&SCANS, Protected::of(context).await, checks).await
}

/// Run `checks` off the async threads. Dropping the future stops them.
async fn run(
	scans: &'static Semaphore,
	protected: Protected,
	checks: Vec<Check>,
) -> Result<(), String> {
	let unchecked = |error: String| format!(": its paths could not be checked: {error}");
	let _stop = CancelOnDrop(protected.canceled.clone());
	// Reading one path is short, and byte reads do it for every request.
	let walks = checks.iter().any(|check| !matches!(check, Check::Entry(_)));
	let permit = match walks {
		true => Some(
			scans
				.acquire()
				.await
				.map_err(|e| unchecked(e.to_string()))?,
		),
		false => None,
	};
	tokio::task::spawn_blocking(move || {
		// Held until the walk ends, also when nobody waits for it.
		let _permit = permit;
		checks.iter().try_for_each(|check| protected.check(check))
	})
	.await
	.map_err(|e| unchecked(e.to_string()))?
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
	run(&SCANS, Protected::of(context).await, vec![check])
		.await
		.is_ok()
}

/// The input as the operation itself will read it. `None` when it does not
/// parse, which the operation then reports without running.
fn input<T: DeserializeOwned>(payload: &Value) -> Option<T> {
	serde_json::from_value(payload.clone()).ok()
}

/// Every path the operation `name` would touch on this device. An operation
/// limited by path with no arm here is refused.
async fn checks(
	context: &CoreContext,
	library: Option<Uuid>,
	name: &str,
	payload: &Value,
) -> Result<Vec<Check>, String> {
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
			// Checked whichever device the parent names. The action refuses
			// a parent on another one.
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
		"sources.track" => checks.extend(on_disk(parse!(TrackSourceInput).path)),
		"sources.relocate" => {
			let input = parse!(RelocateSourceInput);
			checks.push(Check::Entry(input.root));
			// What the catalog holds is checked by its path under the root, so
			// a root that holds one of these folders stays where it is. A
			// source whose drive is away has no root to look at.
			let id = Uuid::parse_str(input.source_id.trim()).ok();
			let root = id.and_then(|id| context.volume_index().source_root(id));
			checks.extend(
				root.filter(|root| !root.as_os_str().is_empty())
					.map(Check::read),
			);
		}
		"sources.delete" => {
			if parse!(DeleteSourceInput).delete_catalog {
				return Err(" with delete_catalog; run it on that device".to_string());
			}
		}
		"files.trash_empty" => {
			if parse!(FileTrashEmptyInput).os_trash {
				return Err(" with os_trash; run it on that device".to_string());
			}
		}
		"files.sidecars"
		| "media.sidecars"
		| "media.shots.list"
		| "media.footage.read"
		| "media.footage.status"
		| "decisions.get" => add!(&parse!(NamedFile).path, Check::Entry),
		"spaces.create" => checks.extend(parse!(SpaceCreateInput).path.and_then(on_disk)),
		"spaces.export" => {
			let input = parse!(SpaceExportInput);
			checks.push(Check::Entry(input.path));
			checks.extend(
				space_folder(context, library, input.id)
					.await?
					.map(Check::indexed),
			);
		}
		"spaces.import" => {
			let input = parse!(SpaceImportInput);
			checks.push(Check::Entry(input.path));
			checks.extend(on_disk(input.destination));
		}
		"media.footage.export" => {
			let input = parse!(FootageExportInput);
			// A folder stands for every video in it.
			for path in &input.paths {
				add!(path, Check::indexed);
			}
			add!(&input.destination, Check::Entry);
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

/// The folder of the space `id` in `library`, whose files an export copies.
/// `None` when that library has no such space, which the export then reports.
/// An error when it cannot be told, since the export looks again.
async fn space_folder(
	context: &CoreContext,
	library: Option<Uuid>,
	id: Uuid,
) -> Result<Option<PathBuf>, String> {
	let closed = || " while its library is not open".to_string();
	let library = library.ok_or_else(closed)?;
	let library = context.libraries().await.get_library(library).await;
	let library = library.ok_or_else(closed)?;
	let spaces = spaces::store::all(&library, context)
		.await
		.map_err(|error| format!(": its paths could not be checked: {error}"))?;
	match spaces.into_iter().find(|space| space.id == id) {
		Some(space) => match space.path {
			Some(path) => Ok(on_this_disk(path)),
			None => Err(" while the space's drive is away".to_string()),
		},
		None => {
			// The list leaves out sources whose store cannot be read.
			let index = context.volume_index();
			for source in index.sources_of(library.id()) {
				if index.read_store(source.id).await.is_none() {
					return Err(" while a source of its library cannot be read".to_string());
				}
			}
			Ok(None)
		}
	}
}

/// `path`, unless it is a bucket URL.
fn on_this_disk(path: PathBuf) -> Option<PathBuf> {
	BucketUrl::parse(&path).is_none().then_some(path)
}

/// A path field that may also be a bucket URL, which is not on this disk.
fn on_disk(path: PathBuf) -> Option<Check> {
	on_this_disk(path).map(Check::Entry)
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
	/// The folders closed to `caller`: none for a local one.
	pub(crate) async fn for_caller(context: &CoreContext, caller: Caller) -> Option<Arc<Self>> {
		match caller {
			Caller::Local => None,
			Caller::Peer(_) => Some(Arc::new(Self::of(context).await)),
		}
	}

	/// Refuse a scope that resolved to `path` when it is in one of these
	/// folders. One that holds such a folder is allowed.
	pub(crate) async fn admit(self: &Arc<Self>, what: &str, path: &Path) -> Result<(), String> {
		let (protected, real) = (self.clone(), path.to_path_buf());
		let held = tokio::task::spawn_blocking(move || protected.holds(&real))
			.await
			.unwrap_or(true);
		self.refuse(path, held)
			.map_err(|reason| format!("{what} is not allowed from a peer{reason}"))
	}

	/// The entries of `found` outside these folders. `name` gives where an
	/// entry is beneath `root`. One that is gone cannot be checked, so it is
	/// dropped.
	pub(crate) async fn keep_open<T: Send + 'static>(
		self: Arc<Self>,
		root: PathBuf,
		mut found: Vec<T>,
		name: fn(&T) -> &str,
	) -> Result<Vec<T>, String> {
		tokio::task::spawn_blocking(move || {
			found.retain(|entry| {
				native(&root.join(name(entry)))
					.canonicalize()
					.is_ok_and(|real| !self.holds(&real))
			});
			found
		})
		.await
		.map_err(|error| format!("the results could not be checked: {error}"))
	}

	/// Whether the file recorded at `path` is outside these folders and
	/// `reads` accepts it. The folder it is in is opened once: its handle says
	/// where it is, and `reads` looks the file up through it, so nothing that
	/// takes the folder's place counts. The file's own name is not followed, so
	/// a link stays one.
	///
	/// A file that is gone is not accepted. One that cannot be looked up is an
	/// error.
	pub(super) fn open_file(
		&self,
		path: &Path,
		reads: impl FnOnce(&Directory, &OsStr) -> std::io::Result<bool>,
	) -> std::io::Result<bool> {
		let path = native(path);
		let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
			return Ok(false);
		};
		if !path.is_absolute() {
			return Ok(false);
		}
		let opened = Directory::follow(parent).and_then(|folder| Ok((folder.real_path()?, folder)));
		let (real, folder) = match opened {
			Ok(opened) => opened,
			Err(error)
				if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
			{
				return Ok(false);
			}
			Err(error) => return Err(error),
		};
		if self.holds(&real.join(name)) {
			return Ok(false);
		}
		reads(&folder, name)
	}

	/// These folders as an index of `root` names what is in them. It looks at
	/// the disk once, here, so it can be asked about every entry of an index.
	pub(super) fn listed_under(&self, root: &Path) -> Listed {
		let real = root.canonicalize().ok();
		let mut roots = self.roots.clone();
		if let Some(real) = &real {
			for (own, workspaces) in &self.roots {
				let Ok(own) = own.canonicalize() else {
					continue;
				};
				// `root` may be reached by a name that resolving does not
				// settle, such as a second mount of the same folder.
				if let Some(rest) = beneath(&own, real) {
					roots.push((real.join(rest), *workspaces));
				}
			}
		}
		for (own, _) in &mut roots {
			*own = folded(own).into_owned();
		}
		roots.sort();
		roots.dedup();
		Listed {
			root: root.to_path_buf(),
			real: real.filter(|real| real != root),
			roots,
		}
	}

	/// Which entries a walk that follows no links leaves out, given each
	/// one's path and whether it is a folder. The walk must start at a scope
	/// that was admitted and ask about a folder before what is in it. The way
	/// down to the workspaces is walked, but nothing beside them is read.
	pub(crate) fn leaves_out(&self) -> impl Fn(&Path, bool) -> bool + Send + Sync {
		let on_disk: Vec<(Handle, bool)> = self
			.roots
			.iter()
			.filter(|(root, _)| root.is_dir())
			.filter_map(|(root, workspaces)| Some((Handle::from_path(root).ok()?, *workspaces)))
			.collect();
		// A folder is identified on disk once, when the walk reaches it. The
		// name it was found under then settles everything beneath it.
		let named = Mutex::new(self.roots.clone());
		move |path, is_dir| {
			if is_named_own(path) {
				return true;
			}
			let mut named = named.lock();
			if !is_dir {
				return path.parent().is_none_or(|parent| closed_in(&named, parent));
			}
			if let Ok(folder) = Handle::from_path(path) {
				if let Some((_, workspaces)) = on_disk.iter().find(|(root, _)| *root == folder) {
					let root = (path.to_path_buf(), *workspaces);
					if !named.contains(&root) {
						named.push(root);
					}
				}
			}
			let leads_to_workspaces = named.iter().any(|(root, workspaces)| {
				*workspaces && (path == root || path == root.join(WORKSPACES_DIR))
			});
			closed_in(&named, path) && !leads_to_workspaces
		}
	}

	pub(super) async fn of(context: &CoreContext) -> Self {
		let data = data_dirs(&context.data_dir);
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

	/// Only what is closed by its name.
	#[cfg(test)]
	pub(super) fn none() -> Self {
		Self::new(&[], &[])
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
		Self {
			roots,
			canceled: Arc::default(),
		}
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
					Some(from) => {
						let writes = writes_a_catalog(from, &resolve(&landing)?, &self.canceled)?;
						self.refuse(into, writes)
					}
					None => Ok(()),
				}
			}
			Check::Onto { from, to } => {
				self.refuse(to, writes_a_catalog(from, &resolve(to)?, &self.canceled)?)
			}
			Check::Extract {
				archive,
				into,
				strip,
			} => {
				let writes = extracts_a_catalog(archive, &resolve(into)?, *strip, &self.canceled)?;
				self.refuse(into, writes)
			}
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
				|| self.found_beneath(&real, through_links, removes)?,
		)
	}

	/// Whether the resolved `path` is a protected folder or inside one.
	pub(super) fn holds(&self, path: &Path) -> bool {
		if is_named_own(path) {
			return true;
		}
		self.roots.iter().any(|(root, workspaces)| {
			beneath(path, root).is_some_and(|rest| !(*workspaces && in_a_workspace(rest)))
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
	/// need no lookup. An operation that removes something is refused when a
	/// folder cannot be read, since what is in it is unknown.
	fn found_beneath(
		&self,
		root: &Path,
		through_links: bool,
		removes: Removes,
	) -> Result<bool, String> {
		if !root.is_dir() {
			return Ok(false);
		}
		let unread = |folder: &Path, error: std::io::Error| {
			let gone = error.kind() == ErrorKind::NotFound;
			match gone || removes == Removes::Nothing {
				true => Ok(()),
				false => Err(format!(
					" for {}: {} cannot be read: {error}",
					root.display(),
					folder.display()
				)),
			}
		};
		let managed = root.join(MANAGED_DIR);
		let mut seen = HashSet::from([root.to_path_buf()]);
		// Each folder, and whether it is removed with the root. What a link
		// leads to stays.
		let mut folders = vec![(root.to_path_buf(), removes != Removes::Nothing)];
		while let Some((folder, removed)) = folders.pop() {
			go_on(&self.canceled)?;
			let entries = match std::fs::read_dir(&folder) {
				Ok(entries) => entries,
				Err(error) => {
					unread(&folder, error)?;
					continue;
				}
			};
			for entry in entries {
				go_on(&self.canceled)?;
				let read = entry.and_then(|entry| Ok((entry.file_type()?, entry)));
				let (kind, entry) = match read {
					Ok(read) => read,
					Err(error) => {
						unread(&folder, error)?;
						continue;
					}
				};
				let path = entry.path();
				let kept = removes == Removes::AllButManaged && path.starts_with(&managed);
				if removed && !kept && catalog_of(&path).is_some() {
					return Ok(true);
				}
				if kind.is_dir() {
					if names_a_library(&entry.file_name().to_string_lossy()) {
						return Ok(true);
					}
					folders.push((path, removed));
				} else if kind.is_symlink() && through_links {
					let Ok(target) = path.canonicalize() else {
						continue;
					};
					if self.holds(&target) || self.is_above(&target) {
						return Ok(true);
					}
					if target.is_dir() && seen.insert(target.clone()) {
						folders.push((target, false));
					}
				}
			}
		}
		Ok(false)
	}
}

/// The protected folders as one index names them; see
/// [`Protected::listed_under`].
pub(super) struct Listed {
	root: PathBuf,
	/// Where `root` really is, when that is spelled another way.
	real: Option<PathBuf>,
	/// Each folder as [`folded`] spells it, and whether it holds workspaces.
	roots: Vec<(PathBuf, bool)>,
}

impl Listed {
	/// Whether the recorded `path` is a protected folder or inside one.
	pub(super) fn holds(&self, path: &Path) -> bool {
		// Joined to a verbatim path, `a/b` would be one name.
		match cfg!(windows) {
			true => self.holds_native(&native(path)),
			false => self.holds_native(path),
		}
	}

	fn holds_native(&self, path: &Path) -> bool {
		if may_name_own(path) && is_named_own(path) {
			return true;
		}
		if closed_in(&self.roots, &folded(path)) {
			return true;
		}
		let Some(real) = &self.real else {
			return false;
		};
		path.strip_prefix(&self.root)
			.is_ok_and(|rest| closed_in(&self.roots, &folded(&real.join(rest))))
	}

	/// The same for a path beneath the indexed root, `/`-separated.
	pub(super) fn holds_relative(&self, relative: &str) -> bool {
		self.holds(&self.root.join(relative))
	}

	/// Whether a link in the folder `folder` beneath the root that says
	/// `target` names one of these folders. The disk is not read.
	pub(super) fn holds_link(&self, folder: &str, target: &str) -> bool {
		self.holds(&self.named_by(folder, target))
	}

	/// Whether such a link names something outside the indexed root. The
	/// disk is not read.
	pub(super) fn leads_outside(&self, folder: &str, target: &str) -> bool {
		use crate::volume::spelling::index_spelling;
		let named = folded(&index_spelling(&self.named_by(folder, target))).into_owned();
		!named.starts_with(folded(&index_spelling(&self.root)))
	}

	fn named_by(&self, folder: &str, target: &str) -> PathBuf {
		let mut named = PathBuf::new();
		let at = self.root.join(folder).join(native(Path::new(target)));
		for part in native(&at).components() {
			match part {
				Component::ParentDir => {
					named.pop();
				}
				Component::CurDir => {}
				part => named.push(part),
			}
		}
		named
	}

	/// Differs when what is held does.
	pub(super) fn fingerprint(&self) -> u64 {
		let mut hasher = blake3::Hasher::new();
		for (own, workspaces) in &self.roots {
			hasher.update(own.as_os_str().as_encoded_bytes());
			hasher.update(&[0, u8::from(*workspaces)]);
		}
		let mut word = [0u8; 8];
		word.copy_from_slice(&hasher.finalize().as_bytes()[..8]);
		u64::from_le_bytes(word)
	}
}

/// `path` with letter case removed where volumes usually ignore it. An index
/// can hold the case a folder had when it was recorded.
fn folded(path: &Path) -> Cow<'_, Path> {
	match path.to_str() {
		Some(text) if cfg!(any(windows, target_os = "macos")) => {
			Cow::Owned(PathBuf::from(text.to_lowercase()))
		}
		_ => Cow::Borrowed(path),
	}
}

/// Whether `path` is worth asking [`is_named_own`] about, which takes it
/// apart. Every name it looks for has `.sd` or `.sp` in it.
fn may_name_own(path: &Path) -> bool {
	path.as_os_str().as_encoded_bytes().windows(3).any(|at| {
		at[0] == b'.'
			&& at[1].eq_ignore_ascii_case(&b's')
			&& matches!(at[2].to_ascii_lowercase(), b'd' | b'p')
	})
}

/// Fails once the check was canceled, so that a walk cut short is never read
/// as one that found nothing.
fn go_on(canceled: &AtomicBool) -> Result<(), String> {
	match canceled.load(Ordering::Relaxed) {
		true => Err(": the check of its paths was canceled".to_string()),
		false => Ok(()),
	}
}

/// Whether `rest`, a path below a data directory, is in a workspace.
fn in_a_workspace(rest: &Path) -> bool {
	let mut parts = rest.components();
	parts
		.next()
		.is_some_and(|part| part.as_os_str() == WORKSPACES_DIR)
		&& parts.next().is_some()
}

/// Whether `path` is in one of `roots` as they are spelled.
fn closed_in(roots: &[(PathBuf, bool)], path: &Path) -> bool {
	roots.iter().any(|(root, workspaces)| {
		path.strip_prefix(root)
			.is_ok_and(|rest| !(*workspaces && in_a_workspace(rest)))
	})
}

/// Every data directory to protect: this device's and the default one, which
/// a check must not create.
fn data_dirs(own: &Path) -> Vec<PathBuf> {
	let mut dirs = vec![own.to_path_buf()];
	match default_data_dir_path() {
		Ok(dir) => dirs.push(dir),
		Err(error) => tracing::warn!("no default data directory to protect: {error}"),
	}
	dirs
}

/// What is left of the resolved `path` below `root`, when it is in it.
fn beneath<'a>(path: &'a Path, root: &Path) -> Option<&'a Path> {
	path.strip_prefix(root).ok().or_else(|| {
		path.ancestors()
			.find(|ancestor| same_folder(ancestor, root))
			.and_then(|ancestor| path.strip_prefix(ancestor).ok())
	})
}

/// Whether `path` is in a library or a catalogs folder, by name.
fn is_named_own(path: &Path) -> bool {
	catalog_of(path).is_some()
		|| path
			.components()
			.any(|part| names_a_library(&part.as_os_str().to_string_lossy()))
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
fn writes_a_catalog(from: &Path, to: &Path, canceled: &AtomicBool) -> Result<bool, String> {
	let mut seen = HashSet::new();
	let mut folders = vec![(from.to_path_buf(), to.to_path_buf())];
	while let Some((from, to)) = folders.pop() {
		go_on(canceled)?;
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
			go_on(canceled)?;
			// What does not resolve cannot be written through either.
			let Ok(landing) = resolve(&to.join(entry.file_name())) else {
				continue;
			};
			if in_a_catalog(&landing) {
				return Ok(true);
			}
			folders.push((entry.path(), landing));
		}
	}
	Ok(false)
}

/// Whether extracting `archive` in the resolved folder `into` reaches a
/// catalog already there. An archive that cannot be read is refused.
fn extracts_a_catalog(
	archive: &Path,
	into: &Path,
	strip: u32,
	canceled: &AtomicBool,
) -> Result<bool, String> {
	if !into.is_dir() {
		return Ok(false);
	}
	let unread = |reason: String| format!(" for {}: {reason}", archive.display());
	let name = archive.file_name().unwrap_or_default().to_string_lossy();
	let format = ArchiveFormat::of_name(&name)
		.ok_or_else(|| unread("only .zip and .tar.zst are read".to_string()))?;
	let entries = directory::read(archive, format)
		.map_err(|error| unread(format!("it cannot be read: {error}")))?;
	for landing in entries.iter().filter_map(|entry| entry.landing(strip)) {
		go_on(canceled)?;
		if resolve(&into.join(landing)).is_ok_and(|landing| in_a_catalog(&landing)) {
			return Ok(true);
		}
	}
	Ok(false)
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

	/// Runs itself again with a home folder of its own, since the default
	/// data directory follows the process's.
	#[cfg(unix)]
	#[test]
	fn a_check_does_not_create_the_default_data_directory() {
		const HOME_FOR_CHILD: &str = "SD_TEST_PEER_PATHS_HOME";
		if let Some(home) = std::env::var_os(HOME_FOR_CHILD) {
			let default = Path::new(&home).join(MANAGED_DIR);
			assert!(data_dirs(Path::new("/elsewhere")).contains(&default));
			assert!(!default.exists());
			assert_eq!(crate::config::default_data_dir().unwrap(), default);
			assert!(default.is_dir());
			return;
		}
		let home = tempfile::tempdir().unwrap();
		let (_, module) = module_path!().split_once("::").unwrap();
		let name = format!("{module}::a_check_does_not_create_the_default_data_directory");
		let child = std::process::Command::new(std::env::current_exe().unwrap())
			.args(["--exact", &name])
			.env("HOME", home.path())
			.env(HOME_FOR_CHILD, home.path())
			.output()
			.unwrap();
		assert!(child.status.success(), "{child:?}");
		assert!(
			home.path().join(MANAGED_DIR).is_dir(),
			"the child ran nothing"
		);
	}

	#[test]
	fn a_file_is_opened_under_every_spelling() {
		let tree = tree();
		let files = [
			("home/files/a.txt", true),
			("home/data/spaces/one/b.txt", true),
			("home/data/adapters/c.txt", false),
			("opened/d.txt", false),
		];
		let open = |path: PathBuf| {
			let read = |folder: &Directory, name: &OsStr| {
				Ok(folder.stat(name)?.kind == crate::common::contain::Kind::File)
			};
			tree.protected.open_file(&path, read).unwrap()
		};
		// On Windows only the second is a verbatim path.
		for base in [tree._temp.path(), &tree.base] {
			for (path, expected) in files {
				std::fs::write(base.join(path), "text").unwrap();
				assert_eq!(open(base.join(path)), expected, "{path}");
				let (folder, name) = path.rsplit_once('/').unwrap();
				let folder = base.join(folder.to_uppercase());
				if folder.exists() {
					assert_eq!(open(folder.join(name)), expected, "{path} in capitals");
				}
			}
		}
		#[cfg(unix)]
		for (path, expected) in files {
			let (folder, name) = path.rsplit_once('/').unwrap();
			let link = tree.base.join("link");
			std::os::unix::fs::symlink(tree.base.join(folder), &link).unwrap();
			assert_eq!(open(link.join(name)), expected, "{path} through a link");
			std::fs::remove_file(link).unwrap();
		}
		// A source whose root is a link.
		#[cfg(unix)]
		for (root, files) in [
			("home/files", &[("a.txt", true)][..]),
			(
				"home",
				&[("files/a.txt", true), ("data/adapters/c.txt", false)],
			),
			(
				"home/data",
				&[("spaces/one/b.txt", true), ("adapters/c.txt", false)],
			),
		] {
			let link = tree.base.join("source");
			std::os::unix::fs::symlink(tree.base.join(root), &link).unwrap();
			for (path, expected) in files {
				assert_eq!(
					open(link.join(path)),
					*expected,
					"{path} in a linked {root}"
				);
			}
			std::fs::remove_file(link).unwrap();
		}
	}

	/// The folder that was opened is the one that counts, whatever has its
	/// name while the file is looked up.
	#[cfg(unix)]
	#[test]
	fn a_file_is_looked_up_in_the_folder_that_was_opened() {
		use std::os::unix::fs::symlink;
		let tree = tree();
		let folder = tree.base.join("home/files/folder");
		let aside = tree.base.join("home/files/aside");
		std::fs::write(tree.base.join("home/data/adapters/b.txt"), "own").unwrap();
		let found = tree
			.protected
			.open_file(&folder.join("b.txt"), |opened, name| {
				std::fs::rename(&folder, &aside).unwrap();
				symlink(tree.base.join("home/data/adapters"), &folder).unwrap();
				let found = opened.stat(name);
				std::fs::remove_file(&folder).unwrap();
				std::fs::rename(&aside, &folder).unwrap();
				match found {
					Ok(_) => Ok(true),
					Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
					Err(error) => Err(error),
				}
			});
		assert!(!found.unwrap());
	}

	/// What an index lists is matched by name alone, under each spelling its
	/// root can have.
	#[test]
	fn an_index_is_matched_by_name() {
		let tree = tree();
		let cases = [
			("home", true, false),
			("home/files/a.txt", true, false),
			("home/files/gone.txt", true, false),
			("home/data-other", true, false),
			("home/data", false, false),
			("home/data/gone/x", false, false),
			("home/data/spaces", false, false),
			("home/data/spaces/one/note.md", true, false),
			("opened/library.db", false, false),
			("away/Old.sdlibrary/library.db", false, true),
			("away/.spacedrive/sources/one/data.db", false, true),
			("away/.spacedrive/trash/a.txt", true, true),
			("away/my.sdk/a.txt", true, true),
		];
		let mut bases = vec![tree._temp.path().to_path_buf(), tree.base.clone()];
		// How an index spells paths on the macOS data volume.
		let on_data = Path::new("/System/Volumes/Data")
			.join(tree.base.strip_prefix("/").unwrap_or(&tree.base));
		if cfg!(target_os = "macos") && on_data.exists() {
			bases.push(on_data);
		}
		for base in &bases {
			let listed = tree.protected.listed_under(base);
			for (path, open, _) in cases {
				assert_eq!(!listed.holds(&base.join(path)), open, "{path}");
				assert_eq!(!listed.holds_relative(path), open, "{path}");
			}
			assert!(listed.holds_link("home/files", "../data/adapters"));
			assert!(!listed.holds_link("home/files", "../files/a.txt"));
			let own = tree.base.join("home/data/key").display().to_string();
			assert!(listed.holds_link("", &own));
		}
		// A drive that is away is matched by the names on it.
		let away = tree.base.join("not mounted");
		let listed = tree.protected.listed_under(&away);
		for (path, open, named) in cases {
			if named {
				assert_eq!(!listed.holds(&away.join(path)), open, "{path}");
			}
		}
		// Each root has an answer of its own.
		let all = tree.protected.listed_under(&tree.base);
		let fewer = Protected::new(&[], &[]).listed_under(&tree.base);
		assert_ne!(all.fingerprint(), fewer.fingerprint());
		assert_eq!(
			all.fingerprint(),
			tree.protected.listed_under(&tree.base).fingerprint()
		);
	}

	#[test]
	fn a_canceled_walk_is_not_an_answer() {
		let tree = drives();
		let at = |path: &str| tree.base.join(path);
		let checks = [
			Check::read(at("home/files")),
			Check::removed(at("home/files")),
			Check::Onto {
				from: at("plain"),
				to: at("drive"),
			},
		];
		for check in &checks {
			assert!(tree.protected.check(check).is_ok());
		}
		tree.protected.canceled.store(true, Ordering::Relaxed);
		for check in &checks {
			let error = tree.protected.check(check).unwrap_err();
			assert!(error.contains("canceled"), "{error}");
		}
	}

	#[tokio::test]
	async fn walks_wait_for_a_turn_and_stop_when_dropped() {
		static ONE: Semaphore = Semaphore::const_new(1);
		let Tree {
			_temp,
			base,
			protected,
		} = tree();
		let files = base.join("home/files");
		let again = || Protected {
			roots: protected.roots.clone(),
			canceled: Arc::default(),
		};
		let turn = ONE.acquire().await.unwrap();

		let waiting = again();
		let canceled = waiting.canceled.clone();
		let mut dropped = Box::pin(run(&ONE, waiting, vec![Check::read(files.clone())]));
		assert!(futures::poll!(dropped.as_mut()).is_pending());
		assert!(!canceled.load(Ordering::Relaxed));
		drop(dropped);
		assert!(canceled.load(Ordering::Relaxed));

		// One path is looked up without a turn.
		let entry = vec![Check::Entry(files.clone())];
		assert!(run(&ONE, again(), entry).await.is_ok());

		let mut walk = Box::pin(run(&ONE, again(), vec![Check::read(files.clone())]));
		assert!(futures::poll!(walk.as_mut()).is_pending());
		drop(turn);
		assert!(walk.await.is_ok());

		// With no turns left to give, only a walk fails.
		ONE.close();
		let entry = vec![Check::Entry(files.clone())];
		assert!(run(&ONE, again(), entry).await.is_ok());
		assert!(run(&ONE, again(), vec![Check::read(files)]).await.is_err());
	}

	#[cfg(unix)]
	#[test]
	fn a_folder_that_cannot_be_read_is_not_removed() {
		use std::os::unix::fs::PermissionsExt;
		let tree = tree();
		let shut = tree.base.join("home/files/folder/shut");
		std::fs::create_dir(&shut).unwrap();
		assert!(tree.removes("home/files/folder"));
		let mode = |mode| std::fs::set_permissions(&shut, PermissionsExt::from_mode(mode)).unwrap();
		mode(0o000);
		// Root reads it anyway.
		let unreadable = std::fs::read_dir(&shut).is_err();
		let (removes, reads) = (
			tree.removes("home/files/folder"),
			tree.reads("home/files/folder"),
		);
		mode(0o700);
		assert_eq!(removes, !unreadable);
		assert!(reads);
	}

	#[tokio::test]
	async fn results_in_own_folders_are_dropped() {
		let tree = drives();
		let found = [
			"home/files/a.txt",
			"home/data/adapters/x",
			"home/data/spaces/one/note.md",
			"elsewhere/Mine.sdlibrary/x",
			"drive/.spacedrive/sources/one/x",
			"drive/photos/x",
			"drive/photos/gone",
			"gone/x",
		];
		for (path, kept) in [
			("home/data/adapters/x", false),
			("home/data/spaces/one/note.md", true),
			("elsewhere/Mine.sdlibrary/x", false),
			("drive/.spacedrive/sources/one/x", false),
			("drive/photos/x", true),
		] {
			std::fs::write(tree.base.join(path), kept.to_string()).unwrap();
		}
		let kept = Arc::new(tree.protected)
			.keep_open(tree.base.clone(), found.to_vec(), |name| name)
			.await
			.unwrap();
		assert_eq!(
			kept,
			[
				"home/files/a.txt",
				"home/data/spaces/one/note.md",
				"drive/photos/x"
			]
		);
	}

	/// A walk can meet a folder under a name the list does not have.
	#[cfg(unix)]
	#[test]
	fn a_walk_knows_an_own_folder_by_what_it_is() {
		let tree = tree();
		let other = tree.base.join("other name");
		std::os::unix::fs::symlink(tree.base.join("home/data"), &other).unwrap();
		let leaves_out = tree.protected.leaves_out();
		for (path, is_dir, left) in [
			("", true, false),
			("adapters", true, true),
			("key", false, true),
			("spaces", true, false),
			("spaces/loose", false, true),
			("spaces/one", true, false),
			("spaces/one/note.md", false, false),
		] {
			assert_eq!(leaves_out(&other.join(path), is_dir), left, "{path}");
		}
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
