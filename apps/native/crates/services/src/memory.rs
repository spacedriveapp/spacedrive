//! An in-memory client for unit tests, serving [`Client`] and every domain
//! trait. It is compiled only for this crate's tests and for crates that
//! enable `test-support` as a dev-dependency, so it never reaches a build of
//! the app.
//!
//! Folders hold [`File`] rows built with [`file`]; commands change them as
//! the daemon's jobs would, at once, so a test reads the result straight
//! back. Ids it makes up count up from 1, so a test can predict them.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use async_trait::async_trait;
use uuid::Uuid;

use crate::client::{
	Client, ExplorerClient, FileOpsClient, SearchClient, SidebarClient, TagsClient, ThumbsClient,
};
use crate::wire::{
	ApplyTagsOutput, ContentKind, CreateFolderInput, CreateFolderOutput, CreateTagInput,
	CreateTagOutput, DeleteTargets, Device, DirectoryListingInput, DirectoryListingOutput,
	EntryKind, File, FileCopyInput, FileDeleteInput, FileRenameInput, FileSearchOutput, JobReceipt,
	Layout, LibraryInfo, PaginationInfo, SdPath, SearchFilesInput, SearchScope, SidebarLayout,
	SourceInfo, SystemFolder, Tag, ThumbRequestOutput, TrackSourceInput, TrackSourceOutput,
	UnapplyTagsOutput, Volume,
};

#[derive(Default)]
pub struct MemoryClient {
	state: Mutex<State>,
}

#[derive(Default)]
struct State {
	online: bool,
	/// Answers pings but never answers the library list.
	stalled: bool,
	libraries: Vec<LibraryInfo>,
	/// Each folder and its rows, in no order.
	folders: Vec<(SdPath, Vec<File>)>,
	/// What a delete with `permanent: false` took.
	trash: Vec<File>,
	system_folders: Vec<SystemFolder>,
	devices: Vec<Device>,
	volumes: Vec<Volume>,
	sources: Vec<SourceInfo>,
	sidebars: Vec<SidebarLayout>,
	tags: Vec<Tag>,
	/// Every thumbnail request, in order.
	thumb_requests: Vec<Vec<SdPath>>,
	next_id: u128,
}

impl State {
	fn id(&mut self) -> Uuid {
		self.next_id += 1;
		Uuid::from_u128(self.next_id)
	}

	fn receipt(&mut self, job_name: &str) -> JobReceipt {
		JobReceipt {
			id: self.id(),
			job_name: job_name.into(),
		}
	}

	fn folder_mut(&mut self, path: &SdPath) -> &mut Vec<File> {
		let at = match self.folders.iter().position(|(p, _)| p == path) {
			Some(at) => at,
			None => {
				self.folders.push((path.clone(), Vec::new()));
				self.folders.len() - 1
			}
		};
		&mut self.folders[at].1
	}

	fn find(&self, path: &SdPath) -> Option<&File> {
		self.files().find(|file| &file.sd_path == path)
	}

	fn files(&self) -> impl Iterator<Item = &File> {
		self.folders.iter().flat_map(|(_, files)| files.iter())
	}

	/// Take the row at `path` out of its folder.
	fn take(&mut self, path: &SdPath) -> Option<File> {
		self.folders.iter_mut().find_map(|(_, files)| {
			let at = files.iter().position(|file| &file.sd_path == path)?;
			Some(files.remove(at))
		})
	}
}

impl MemoryClient {
	/// A daemon that answers and has these libraries open.
	pub fn online(libraries: Vec<LibraryInfo>) -> Self {
		let client = MemoryClient::default();
		{
			let mut state = client.lock();
			state.online = true;
			state.libraries = libraries;
		}
		client
	}

	pub fn set_online(&self, online: bool) {
		self.lock().online = online;
	}

	pub fn set_stalled(&self, stalled: bool) {
		self.lock().stalled = stalled;
	}

	pub fn set_libraries(&self, libraries: Vec<LibraryInfo>) {
		self.lock().libraries = libraries;
	}

	/// Put these rows in the folder at `path`, replacing what it held.
	pub fn set_folder(&self, path: SdPath, files: Vec<File>) {
		*self.lock().folder_mut(&path) = files;
	}

	pub fn set_system_folders(&self, folders: Vec<SystemFolder>) {
		self.lock().system_folders = folders;
	}

	pub fn set_devices(&self, devices: Vec<Device>) {
		self.lock().devices = devices;
	}

	pub fn set_volumes(&self, volumes: Vec<Volume>) {
		self.lock().volumes = volumes;
	}

	pub fn set_sources(&self, sources: Vec<SourceInfo>) {
		self.lock().sources = sources;
	}

	pub fn set_sidebars(&self, sidebars: Vec<SidebarLayout>) {
		self.lock().sidebars = sidebars;
	}

	pub fn set_tags(&self, tags: Vec<Tag>) {
		self.lock().tags = tags;
	}

	/// What deletes to the trash took, oldest first.
	pub fn trash(&self) -> Vec<File> {
		self.lock().trash.clone()
	}

	/// Every thumbnail request so far, oldest first.
	pub fn thumb_requests(&self) -> Vec<Vec<SdPath>> {
		self.lock().thumb_requests.clone()
	}

	fn lock(&self) -> std::sync::MutexGuard<'_, State> {
		self.state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
	}

	/// Run `f` on the state, or fail as an absent daemon does. An error of
	/// `f` is the daemon refusing.
	fn answer<T>(&self, f: impl FnOnce(&mut State) -> anyhow::Result<T>) -> anyhow::Result<T> {
		let mut state = self.lock();
		if !state.online {
			anyhow::bail!("the daemon is not answering");
		}
		f(&mut state).map_err(|error| crate::Refused(error.to_string()).into())
	}
}

/// A row named `name` in the physical folder `dir`. Ids come from the name,
/// so the same fixture always has the same id.
pub fn file(dir: &SdPath, name: &str, kind: EntryKind) -> File {
	let extension = match kind {
		EntryKind::File => Path::new(name)
			.extension()
			.map(|ext| ext.to_string_lossy().to_lowercase()),
		_ => None,
	};
	File {
		id: Uuid::from_u128(name_hash(dir, name)),
		sd_path: child(dir, name),
		kind,
		name: name.into(),
		extension,
		size: 0,
		content_identity: None,
		tags: Vec::new(),
		image_media_data: None,
		video_media_data: None,
		audio_media_data: None,
		created_at: "2026-01-01T00:00:00Z".into(),
		modified_at: "2026-01-01T00:00:00Z".into(),
		accessed_at: None,
		content_kind: ContentKind::Unknown,
		is_local: true,
		duration_seconds: None,
		thumbnail_path: None,
	}
}

/// A physical path on device `laptop`.
pub fn local(path: impl Into<PathBuf>) -> SdPath {
	SdPath::Physical {
		device_slug: "laptop".into(),
		path: path.into(),
	}
}

fn child(dir: &SdPath, name: &str) -> SdPath {
	match dir {
		SdPath::Physical { device_slug, path } => SdPath::Physical {
			device_slug: device_slug.clone(),
			path: path.join(name),
		},
		other => other.clone(),
	}
}

fn parent(path: &SdPath) -> Option<SdPath> {
	match path {
		SdPath::Physical { device_slug, path } => Some(SdPath::Physical {
			device_slug: device_slug.clone(),
			path: path.parent()?.to_path_buf(),
		}),
		_ => None,
	}
}

/// FNV-1a over the path and name, so fixture ids are stable and distinct.
fn name_hash(dir: &SdPath, name: &str) -> u128 {
	let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
	for byte in dir.to_string().bytes().chain(name.bytes()) {
		hash ^= u128::from(byte);
		hash = hash.wrapping_mul(0x0000000001000000000000000000013b);
	}
	hash
}

fn contains(scope: &SdPath, path: &SdPath) -> bool {
	match (scope, path) {
		(
			SdPath::Physical {
				device_slug: a,
				path: root,
			},
			SdPath::Physical {
				device_slug: b,
				path,
			},
		) => a == b && path != root && path.starts_with(root),
		_ => false,
	}
}

#[async_trait]
impl Client for MemoryClient {
	async fn ping(&self) -> bool {
		self.lock().online
	}

	async fn libraries(&self) -> anyhow::Result<Vec<LibraryInfo>> {
		let (stalled, answer) = {
			let state = self.lock();
			let answer = if state.online {
				Ok(state.libraries.clone())
			} else {
				Err(anyhow::anyhow!("the daemon is not answering"))
			};
			(state.stalled, answer)
		};
		if stalled {
			std::future::pending::<()>().await;
		}
		answer
	}
}

/// Lists sort by name, folders first when asked; other sort keys are not
/// modeled. A page's `next` is its last name, which `after` resumes past.
#[async_trait]
impl ExplorerClient for MemoryClient {
	async fn directory_listing(
		&self,
		_library: Uuid,
		input: DirectoryListingInput,
	) -> anyhow::Result<DirectoryListingOutput> {
		self.answer(|state| {
			let Some((_, files)) = state.folders.iter().find(|(p, _)| *p == input.path) else {
				anyhow::bail!("no folder at {}", input.path);
			};
			let hidden = input.include_hidden.unwrap_or(false);
			let mut files: Vec<File> = files
				.iter()
				.filter(|file| hidden || !file.name.starts_with('.'))
				.cloned()
				.collect();
			let folders_first = input.folders_first.unwrap_or(false);
			files.sort_by(|a, b| {
				let rank = |file: &File| !(folders_first && file.is_dir());
				rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name))
			});
			let total_count = files.len() as u32;
			let start = match &input.after {
				Some(after) => files
					.iter()
					.position(|file| &file.name == after)
					.map_or(0, |at| at + 1),
				None => input.offset.unwrap_or(0) as usize,
			};
			let limit = input.limit.map_or(usize::MAX, |limit| limit as usize);
			let page: Vec<File> = files.iter().skip(start).take(limit).cloned().collect();
			let has_more = start + page.len() < files.len();
			let next = if has_more {
				page.last().map(|file| file.name.clone())
			} else {
				None
			};
			Ok(DirectoryListingOutput {
				files: page,
				total_count,
				has_more,
				awaiting_permission: false,
				next,
			})
		})
	}

	async fn by_id(&self, _library: Uuid, file_id: Uuid) -> anyhow::Result<Option<File>> {
		self.answer(|state| Ok(state.files().find(|file| file.id == file_id).cloned()))
	}

	async fn local_path(&self, path: SdPath) -> anyhow::Result<PathBuf> {
		self.answer(|_| match path {
			SdPath::Physical { path, .. } => Ok(path),
			other => anyhow::bail!("{other} is not on this disk"),
		})
	}
}

#[async_trait]
impl FileOpsClient for MemoryClient {
	async fn rename(&self, _library: Uuid, input: FileRenameInput) -> anyhow::Result<JobReceipt> {
		self.answer(|state| {
			let Some(mut row) = state.take(&input.target) else {
				anyhow::bail!("nothing at {}", input.target);
			};
			let dir = parent(&input.target).unwrap_or_else(|| input.target.clone());
			row.sd_path = child(&dir, &input.new_name);
			row.name = input.new_name;
			state.folder_mut(&dir).push(row);
			Ok(state.receipt("file_rename"))
		})
	}

	async fn delete(&self, _library: Uuid, input: FileDeleteInput) -> anyhow::Result<JobReceipt> {
		self.answer(|state| {
			let DeleteTargets::Paths { paths } = input.targets;
			for path in &paths {
				let Some(row) = state.take(path) else {
					anyhow::bail!("nothing at {path}");
				};
				if !input.permanent {
					state.trash.push(row);
				}
			}
			Ok(state.receipt("delete_files"))
		})
	}

	async fn create_folder(
		&self,
		_library: Uuid,
		input: CreateFolderInput,
	) -> anyhow::Result<CreateFolderOutput> {
		self.answer(|state| {
			let folder_path = child(&input.parent, &input.name);
			if state.find(&folder_path).is_some() {
				anyhow::bail!("Failed to create directory: {folder_path} already exists");
			}
			let row = file(&input.parent, &input.name, EntryKind::Directory);
			state.folder_mut(&input.parent).push(row);
			Ok(CreateFolderOutput {
				folder_path,
				job_receipt: None,
			})
		})
	}

	async fn copy(&self, _library: Uuid, input: FileCopyInput) -> anyhow::Result<JobReceipt> {
		self.answer(|state| {
			let mut copies = Vec::new();
			for source in &input.sources.paths {
				let Some(row) = state.find(source).cloned() else {
					anyhow::bail!("nothing at {source}");
				};
				copies.push(row);
			}
			for mut row in copies {
				if input.move_files {
					state.take(&row.sd_path);
				} else {
					row.id = state.id();
				}
				row.sd_path = child(&input.destination, &row.name);
				state.folder_mut(&input.destination).push(row);
			}
			let job = if input.move_files {
				"file_move"
			} else {
				"file_copy"
			};
			Ok(state.receipt(job))
		})
	}
}

#[async_trait]
impl SidebarClient for MemoryClient {
	async fn system_folders(&self, _library: Uuid) -> anyhow::Result<Vec<SystemFolder>> {
		self.answer(|state| Ok(state.system_folders.clone()))
	}

	async fn devices(&self, _library: Uuid) -> anyhow::Result<Vec<Device>> {
		self.answer(|state| Ok(state.devices.clone()))
	}

	async fn volumes(&self, _library: Uuid) -> anyhow::Result<Vec<Volume>> {
		self.answer(|state| Ok(state.volumes.clone()))
	}

	async fn track_source(
		&self,
		_library: Uuid,
		input: TrackSourceInput,
	) -> anyhow::Result<TrackSourceOutput> {
		self.answer(|state| {
			let id = state.id();
			let name = input
				.path
				.file_name()
				.map(|name| name.to_string_lossy().into_owned())
				.unwrap_or_else(|| input.path.display().to_string());
			state.sources.push(SourceInfo {
				id,
				name: name.clone(),
				data_type: "filesystem".into(),
				adapter_id: None,
				item_count: 0,
				status: "idle".into(),
				root: Some(input.path.to_string_lossy().into_owned()),
				volume_uuid: None,
				attached: true,
				device_id: None,
			});
			Ok(TrackSourceOutput { id, name })
		})
	}

	async fn sources(&self, _library: Uuid) -> anyhow::Result<Vec<SourceInfo>> {
		self.answer(|state| Ok(state.sources.clone()))
	}

	async fn layouts(&self, _library: Uuid) -> anyhow::Result<Vec<Layout>> {
		self.answer(|state| Ok(state.sidebars.iter().map(|s| s.layout.clone()).collect()))
	}

	async fn sidebar_layout(
		&self,
		_library: Uuid,
		layout_id: Uuid,
	) -> anyhow::Result<SidebarLayout> {
		self.answer(|state| {
			state
				.sidebars
				.iter()
				.find(|sidebar| sidebar.id == layout_id)
				.cloned()
				.ok_or_else(|| anyhow::anyhow!("no layout {layout_id}"))
		})
	}
}

#[async_trait]
impl TagsClient for MemoryClient {
	async fn search(&self, _library: Uuid, query: String) -> anyhow::Result<Vec<Tag>> {
		let query = query.to_lowercase();
		self.answer(|state| {
			let mut tags: Vec<Tag> = state
				.tags
				.iter()
				.filter(|tag| tag.path.to_lowercase().contains(&query))
				.cloned()
				.collect();
			tags.sort_by(|a, b| a.path.cmp(&b.path));
			Ok(tags)
		})
	}

	async fn apply(
		&self,
		_library: Uuid,
		file_ids: Vec<Uuid>,
		tag_ids: Vec<Uuid>,
	) -> anyhow::Result<ApplyTagsOutput> {
		self.answer(|state| {
			let tags: Vec<Tag> = state
				.tags
				.iter()
				.filter(|tag| tag_ids.contains(&tag.id))
				.cloned()
				.collect();
			let mut targets_tagged = 0;
			for (_, files) in &mut state.folders {
				for row in files.iter_mut().filter(|row| file_ids.contains(&row.id)) {
					for tag in &tags {
						if !row.tags.contains(tag) {
							row.tags.push(tag.clone());
						}
					}
					targets_tagged += 1;
				}
			}
			Ok(ApplyTagsOutput {
				targets_tagged,
				targets_pending: 0,
				warnings: Vec::new(),
			})
		})
	}

	async fn unapply(
		&self,
		_library: Uuid,
		file_ids: Vec<Uuid>,
		tag_ids: Vec<Uuid>,
	) -> anyhow::Result<UnapplyTagsOutput> {
		self.answer(|state| {
			let mut targets_untagged = 0;
			for (_, files) in &mut state.folders {
				for row in files.iter_mut().filter(|row| file_ids.contains(&row.id)) {
					row.tags.retain(|tag| !tag_ids.contains(&tag.id));
					targets_untagged += 1;
				}
			}
			Ok(UnapplyTagsOutput {
				targets_untagged,
				targets_pending: 0,
				warnings: Vec::new(),
			})
		})
	}

	async fn create(
		&self,
		_library: Uuid,
		input: CreateTagInput,
	) -> anyhow::Result<CreateTagOutput> {
		self.answer(|state| {
			if let Some(tag) = state.tags.iter().find(|tag| tag.path == input.path) {
				return Ok(CreateTagOutput {
					tag: tag.clone(),
					created: false,
				});
			}
			let name = input.path.rsplit('/').next().unwrap_or_default().to_owned();
			let tag = Tag {
				id: state.id(),
				path: input.path,
				name,
				color: input.color,
				icon: input.icon,
			};
			state.tags.push(tag.clone());
			Ok(CreateTagOutput { tag, created: true })
		})
	}
}

/// Matches names containing the query, ignoring case, by name.
#[async_trait]
impl SearchClient for MemoryClient {
	async fn files(
		&self,
		_library: Uuid,
		input: SearchFilesInput,
	) -> anyhow::Result<FileSearchOutput> {
		let query = input.query.to_lowercase();
		self.answer(|state| {
			let mut found: Vec<File> = state
				.files()
				.filter(|file| file.name.to_lowercase().contains(&query))
				.filter(|file| match &input.scope {
					SearchScope::Library => true,
					SearchScope::Path { path } => contains(path, &file.sd_path),
				})
				.cloned()
				.collect();
			found.sort_by(|a, b| a.name.cmp(&b.name));
			let total_found = found.len() as u64;
			let limit = input.pagination.limit;
			let offset = input.pagination.offset;
			let files: Vec<File> = found
				.into_iter()
				.skip(offset as usize)
				.take(limit as usize)
				.collect();
			let has_next = u64::from(offset) + (files.len() as u64) < total_found;
			Ok(FileSearchOutput {
				files,
				total_found,
				total_is_exact: true,
				search_id: state.id(),
				pagination: PaginationInfo {
					current_page: offset.checked_div(limit).unwrap_or(0),
					total_pages: (total_found as u32).div_ceil(limit.max(1)),
					has_next,
					has_previous: offset > 0,
					limit,
					offset,
				},
			})
		})
	}
}

/// Records each request and answers that nothing is baked yet.
#[async_trait]
impl ThumbsClient for MemoryClient {
	async fn request(&self, paths: Vec<SdPath>) -> anyhow::Result<ThumbRequestOutput> {
		self.answer(|state| {
			let tiles = vec![None; paths.len()];
			state.thumb_requests.push(paths);
			Ok(ThumbRequestOutput {
				sources: Vec::new(),
				tiles,
			})
		})
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::*;
	use crate::client::Clients;
	use crate::wire::{DirectorySortBy, FileCopyInput, FileDeleteInput};

	const LIBRARY: Uuid = Uuid::from_u128(0xa);

	fn home() -> SdPath {
		local("/Users/me")
	}

	fn client() -> Arc<MemoryClient> {
		let client = MemoryClient::online(vec![LibraryInfo {
			id: LIBRARY,
			name: "Demo".into(),
		}]);
		client.set_folder(
			home(),
			vec![
				file(&home(), "b.txt", EntryKind::File),
				file(&home(), "Documents", EntryKind::Directory),
				file(&home(), "a.jpg", EntryKind::File),
				file(&home(), ".hidden", EntryKind::File),
			],
		);
		client.set_folder(home_child("Documents"), Vec::new());
		Arc::new(client)
	}

	fn home_child(name: &str) -> SdPath {
		child(&home(), name)
	}

	fn listing(after: Option<String>, limit: Option<u32>) -> DirectoryListingInput {
		DirectoryListingInput {
			path: home(),
			limit,
			include_hidden: Some(false),
			sort_by: DirectorySortBy::Name,
			folders_first: Some(true),
			overlay: None,
			offset: None,
			after,
		}
	}

	fn names(files: &[File]) -> Vec<&str> {
		files.iter().map(|file| file.name.as_str()).collect()
	}

	#[tokio::test]
	async fn lists_folders_first_and_pages_by_after() {
		let clients = Clients::from_one(client());
		let first = clients
			.explorer
			.directory_listing(LIBRARY, listing(None, Some(2)))
			.await
			.unwrap();
		assert_eq!(names(&first.files), ["Documents", "a.jpg"]);
		assert_eq!(first.total_count, 3);
		assert!(first.has_more);
		let second = clients
			.explorer
			.directory_listing(LIBRARY, listing(first.next, Some(2)))
			.await
			.unwrap();
		assert_eq!(names(&second.files), ["b.txt"]);
		assert!(!second.has_more);
		assert_eq!(second.next, None);
	}

	#[tokio::test]
	async fn reads_a_file_by_id_and_its_local_path() {
		let clients = Clients::from_one(client());
		let jpg = file(&home(), "a.jpg", EntryKind::File);
		let found = clients.explorer.by_id(LIBRARY, jpg.id).await.unwrap();
		assert_eq!(
			found.as_ref().map(|f| f.extension.as_deref()),
			Some(Some("jpg"))
		);
		assert_eq!(
			clients.explorer.by_id(LIBRARY, Uuid::nil()).await.unwrap(),
			None
		);
		assert_eq!(
			clients.explorer.local_path(jpg.sd_path).await.unwrap(),
			PathBuf::from("/Users/me/a.jpg")
		);
	}

	#[tokio::test]
	async fn rename_trash_copy_and_move_change_the_folders() {
		let memory = client();
		let clients = Clients::from_one(memory.clone());
		clients
			.file_ops
			.rename(
				LIBRARY,
				FileRenameInput {
					target: home_child("b.txt"),
					new_name: "c.txt".into(),
				},
			)
			.await
			.unwrap();
		clients
			.file_ops
			.copy(
				LIBRARY,
				FileCopyInput::new(vec![home_child("c.txt")], home_child("Documents"), false),
			)
			.await
			.unwrap();
		let receipt = clients
			.file_ops
			.copy(
				LIBRARY,
				FileCopyInput::new(vec![home_child("a.jpg")], home_child("Documents"), true),
			)
			.await
			.unwrap();
		assert_eq!(receipt.job_name, "file_move");
		clients
			.file_ops
			.delete(LIBRARY, FileDeleteInput::trash(vec![home_child("c.txt")]))
			.await
			.unwrap();

		let list = |path: SdPath| {
			let clients = clients.clone();
			async move {
				let mut input = listing(None, None);
				input.path = path;
				clients
					.explorer
					.directory_listing(LIBRARY, input)
					.await
					.unwrap()
			}
		};
		assert_eq!(names(&list(home()).await.files), ["Documents"]);
		assert_eq!(
			names(&list(home_child("Documents")).await.files),
			["a.jpg", "c.txt"]
		);
		assert_eq!(names(&memory.trash()), ["c.txt"]);
	}

	#[tokio::test]
	async fn tags_are_created_listed_applied_and_removed() {
		let clients = Clients::from_one(client());
		let made = clients
			.tags
			.create(
				LIBRARY,
				CreateTagInput {
					path: "Work/Acme".into(),
					color: None,
					icon: None,
				},
			)
			.await
			.unwrap();
		assert!(made.created);
		assert_eq!(made.tag.name, "Acme");
		let again = clients
			.tags
			.create(
				LIBRARY,
				CreateTagInput {
					path: "Work/Acme".into(),
					color: None,
					icon: None,
				},
			)
			.await
			.unwrap();
		assert!(!again.created);
		assert_eq!(again.tag.id, made.tag.id);
		assert_eq!(
			clients
				.tags
				.search(LIBRARY, String::new())
				.await
				.unwrap()
				.len(),
			1
		);

		let jpg = file(&home(), "a.jpg", EntryKind::File).id;
		let applied = clients
			.tags
			.apply(LIBRARY, vec![jpg], vec![made.tag.id])
			.await
			.unwrap();
		assert_eq!(applied.targets_tagged, 1);
		let tagged = clients.explorer.by_id(LIBRARY, jpg).await.unwrap().unwrap();
		assert_eq!(tagged.tags, std::slice::from_ref(&made.tag));
		clients
			.tags
			.unapply(LIBRARY, vec![jpg], vec![made.tag.id])
			.await
			.unwrap();
		let untagged = clients.explorer.by_id(LIBRARY, jpg).await.unwrap().unwrap();
		assert!(untagged.tags.is_empty());
	}

	#[tokio::test]
	async fn search_matches_names_within_its_scope() {
		let clients = Clients::from_one(client());
		let found = clients
			.search
			.files(LIBRARY, SearchFilesInput::new("A", SearchScope::Library))
			.await
			.unwrap();
		assert_eq!(names(&found.files), ["a.jpg"]);
		assert_eq!(found.total_found, 1);
		let none = clients
			.search
			.files(
				LIBRARY,
				SearchFilesInput::new(
					"a",
					SearchScope::Path {
						path: home_child("Documents"),
					},
				),
			)
			.await
			.unwrap();
		assert!(none.files.is_empty());
	}

	#[tokio::test]
	async fn sidebar_reads_its_fixtures_and_thumbs_are_recorded() {
		let memory = client();
		memory.set_system_folders(vec![SystemFolder {
			name: "me".into(),
			path: "/Users/me".into(),
			sd_path: home(),
		}]);
		let clients = Clients::from_one(memory.clone());
		let folders = clients.sidebar.system_folders(LIBRARY).await.unwrap();
		assert_eq!(folders[0].sd_path, home());
		assert!(clients.sidebar.devices(LIBRARY).await.unwrap().is_empty());
		assert!(clients
			.sidebar
			.sidebar_layout(LIBRARY, Uuid::nil())
			.await
			.is_err());

		let thumbs = clients
			.thumbs
			.request(vec![home_child("a.jpg")])
			.await
			.unwrap();
		assert_eq!(thumbs.tiles, [None]);
		assert_eq!(memory.thumb_requests(), [vec![home_child("a.jpg")]]);
	}

	#[tokio::test]
	async fn only_an_answer_from_the_daemon_is_a_refusal() {
		use crate::CommandError;
		let client = client();
		let input = || FileRenameInput {
			target: home_child("no such file"),
			new_name: "x".into(),
		};
		let error = client.rename(Uuid::nil(), input()).await.unwrap_err();
		assert!(matches!(error.into(), CommandError::Refused(_)));
		client.set_online(false);
		let error = client.rename(Uuid::nil(), input()).await.unwrap_err();
		assert!(matches!(error.into(), CommandError::Unconfirmed(_)));
	}

	#[tokio::test]
	async fn an_absent_daemon_fails_every_domain() {
		let memory = client();
		memory.set_online(false);
		let clients = Clients::from_one(memory);
		assert!(clients
			.explorer
			.directory_listing(LIBRARY, listing(None, None))
			.await
			.is_err());
		assert!(clients.tags.search(LIBRARY, String::new()).await.is_err());
		assert!(clients.sidebar.volumes(LIBRARY).await.is_err());
	}

	/// A row written as the daemon writes it reads back as the mirror, and a
	/// mirror encodes to the JSON it was read from.
	#[test]
	fn a_daemon_file_row_round_trips() {
		let json = serde_json::json!({
			"id": Uuid::from_u128(7),
			"sd_path": {"Physical": {"device_slug": "laptop", "path": "/a/b.jpg"}},
			"kind": "File",
			"name": "b.jpg",
			"extension": "jpg",
			"size": 42,
			"content_identity": null,
			"alternate_paths": [],
			"tags": [{"id": Uuid::from_u128(8), "path": "Places/Home", "name": "Home", "color": null, "icon": null}],
			"image_media_data": {"uuid": Uuid::from_u128(9), "width": 640, "height": 480, "date_taken": null, "latitude": null, "longitude": null, "camera_make": null, "camera_model": null, "lens_model": null, "orientation": null},
			"video_media_data": null,
			"audio_media_data": null,
			"created_at": "2026-01-01T00:00:00Z",
			"modified_at": "2026-01-02T00:00:00Z",
			"accessed_at": null,
			"content_kind": "image",
			"content_kind_name": null,
			"is_local": true,
			"duration_seconds": null,
			"thumbnail_path": "/cache/b.webp"
		});
		let row: File = serde_json::from_value(json).unwrap();
		assert_eq!(row.kind, EntryKind::File);
		assert_eq!(row.content_kind, ContentKind::Image);
		assert_eq!(
			row.image_media_data.as_ref().and_then(|m| m.width),
			Some(640)
		);
		assert_eq!(row.thumbnail_path, Some(PathBuf::from("/cache/b.webp")));
		let back: File = serde_json::from_value(serde_json::to_value(&row).unwrap()).unwrap();
		assert_eq!(back, row);
	}

	#[test]
	fn file_commands_encode_as_core_reads_them() {
		let trash = serde_json::to_value(FileDeleteInput::trash(vec![local("/a")])).unwrap();
		assert_eq!(trash["targets"]["kind"], "paths");
		assert_eq!(trash["permanent"], false);
		let copy =
			serde_json::to_value(FileCopyInput::new(vec![local("/a")], local("/b"), true)).unwrap();
		assert_eq!(copy["sources"]["paths"][0]["Physical"]["path"], "/a");
		assert_eq!(copy["move_files"], true);
		assert_eq!(copy["copy_method"], "Auto");
		assert_eq!(copy["on_conflict"], serde_json::Value::Null);
	}
}
