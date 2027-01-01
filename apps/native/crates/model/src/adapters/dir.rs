//! The directory listing as a row source: `files.directory_listing`, paged,
//! kept live.
//!
//! [`DirListing`] is the paging state with no gpui in it: which pages are
//! held, which are on their way, and what the next request is. Pages are
//! [`PAGE_SIZE`] rows asked for by `offset` and `limit` (core's paging,
//! #3470), so a view can jump to any row of a 100k-row folder and the store
//! holds only what was looked at. Every answer carries `total_count`, so the
//! row count is exact from the first page.
//!
//! [`DirSource`] runs it in a gpui entity: views call
//! [`RowSource::request`] with their visible range, observe the entity to
//! re-render, and read index diffs through [`RowSource::on_change`]. File
//! events for the folder are applied as they arrive ([`crate::live`]); a
//! `Refresh`, or an event the held rows cannot place, refetches once,
//! [`REFRESH_SETTLE`] after the last one, as React's `useNormalizedQuery`
//! does.
//!
//! A daemon without paging answers with every row; [`Paging::Whole`] asks
//! for that on purpose (`limit: null`, React's own request), behind the same
//! source.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::future::Future;
use std::ops::Range;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui::{App, AppContext as _, Context, Entity, Global, Subscription, Task};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc, oneshot};
use uuid::Uuid;

use sd_native_services::wire::{DirectoryListingInput, DirectoryListingOutput, Event, SdPath};
use sd_native_services::ExplorerClient;

use crate::live::{self, Aliases, ListingShape, LiveEvent, LOCAL_DEVICE, REFRESH_SETTLE};
use crate::rowstore::{RowStore, MAX_LOADED_ROWS, PAGE_SIZE};
use crate::{Row, RowChange, RowId, RowSource};

/// The most pages a refetch asks for at once: the rows a view shows, which
/// replace the listing in one answer.
const MAX_RELOAD_PAGES: usize = 8;

/// When an empty listing is asked for again. A folder the daemon has not read
/// yet lists empty while it walks it; its events fill the listing, and these
/// catch what the events did not.
pub const EMPTY_RETRY: [Duration; 5] = [
	Duration::from_millis(300),
	Duration::from_millis(700),
	Duration::from_millis(1500),
	Duration::from_secs(3),
	Duration::from_secs(5),
];

/// How often a folder that waits on the OS's permission prompt is asked again.
const PERMISSION_RETRY: Duration = Duration::from_secs(2);

/// How a listing asks the daemon for rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Paging {
	/// [`PAGE_SIZE`] rows at a time, by offset.
	#[default]
	Paged,
	/// Every row in one answer, `limit: null`.
	Whole,
}

/// One request a listing wants sent.
#[derive(Clone, Debug)]
pub struct PageRequest {
	generation: u64,
	/// The first row the answer holds.
	start: usize,
	/// The answer replaces the whole listing.
	reset: bool,
	pub input: DirectoryListingInput,
}

/// What an answer did to a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Received {
	/// It answered a request the listing no longer waits on.
	Stale,
	Changed(Vec<RowChange>),
	/// The folder changed under the pages: read it again.
	Reload,
	Failed,
}

/// The paging state of one folder listing.
#[derive(Clone, Debug)]
pub struct DirListing {
	shape: ListingShape,
	paging: Paging,
	store: RowStore,
	/// Bumped on every refetch and every edit that moves rows, so an answer
	/// to an older request is dropped.
	generation: u64,
	/// First rows of the pages on their way.
	inflight: HashSet<usize>,
	/// A refetch is on its way; pages wait for it.
	resetting: bool,
	/// What the view shows.
	visible: Range<usize>,
	awaiting_permission: bool,
	error: Option<String>,
	aliases: Aliases,
	/// An answer has arrived.
	answered: bool,
}

impl DirListing {
	pub fn new(shape: ListingShape, paging: Paging) -> Self {
		DirListing {
			shape,
			paging,
			store: RowStore::new(),
			generation: 0,
			inflight: HashSet::new(),
			resetting: false,
			visible: 0..0,
			awaiting_permission: false,
			error: None,
			aliases: Aliases::default(),
			answered: false,
		}
	}

	pub fn shape(&self) -> &ListingShape {
		&self.shape
	}

	pub fn paging(&self) -> Paging {
		self.paging
	}

	/// Whether the daemon has answered this listing at all.
	pub fn answered(&self) -> bool {
		self.answered
	}

	pub fn store(&self) -> &RowStore {
		&self.store
	}

	/// Whether the listing is waiting on its first rows or a refetch.
	pub fn is_loading(&self) -> bool {
		self.resetting
	}

	/// The daemon cannot read the folder yet and waits on the OS.
	pub fn awaiting_permission(&self) -> bool {
		self.awaiting_permission
	}

	/// Why the last request failed, until the next refetch.
	pub fn error(&self) -> Option<&str> {
		self.error.as_deref()
	}

	fn input(&self, offset: Option<usize>, limit: Option<usize>) -> DirectoryListingInput {
		DirectoryListingInput {
			path: self.shape.path.clone(),
			limit: limit.map(|limit| limit as u32),
			include_hidden: Some(self.shape.include_hidden),
			sort_by: self.shape.sort,
			folders_first: Some(self.shape.folders_first),
			overlay: None,
			offset: offset.map(|offset| offset as u32),
			after: None,
		}
	}

	/// Read the listing again from the top of what the view shows. The
	/// answer replaces every row.
	pub fn reload(&mut self) -> PageRequest {
		self.generation += 1;
		self.inflight.clear();
		self.error = None;
		self.resetting = true;
		let (start, input) = match self.paging {
			Paging::Paged => {
				let first = self.visible.start / PAGE_SIZE;
				let pages = self
					.visible
					.end
					.div_ceil(PAGE_SIZE)
					.saturating_sub(first)
					.clamp(1, MAX_RELOAD_PAGES);
				let start = first * PAGE_SIZE;
				(start, self.input(Some(start), Some(pages * PAGE_SIZE)))
			}
			Paging::Whole => (0, self.input(None, None)),
		};
		PageRequest {
			generation: self.generation,
			start,
			reset: true,
			input,
		}
	}

	/// The view shows `range`: the pages it needs that are neither held nor
	/// on their way.
	pub fn wants(&mut self, range: Range<usize>) -> Vec<PageRequest> {
		self.visible = range.clone();
		if self.resetting || self.error.is_some() {
			return Vec::new();
		}
		match self.paging {
			Paging::Whole => Vec::new(),
			Paging::Paged => {
				let pages: Vec<usize> = self
					.store
					.missing_pages(range)
					.into_iter()
					.map(|page| page * PAGE_SIZE)
					.filter(|start| self.inflight.insert(*start))
					.collect();
				pages
					.into_iter()
					.map(|start| PageRequest {
						generation: self.generation,
						start,
						reset: false,
						input: self.input(Some(start), Some(PAGE_SIZE)),
					})
					.collect()
			}
		}
	}

	/// Take the daemon's answer to `request`.
	pub fn receive(
		&mut self,
		request: &PageRequest,
		answer: Result<DirectoryListingOutput, String>,
	) -> Received {
		if request.generation != self.generation {
			return Received::Stale;
		}
		self.inflight.remove(&request.start);
		let output = match answer {
			Ok(output) => output,
			Err(error) => {
				self.resetting = false;
				self.error = Some(error);
				return Received::Failed;
			}
		};
		self.awaiting_permission = output.awaiting_permission;
		self.answered = true;
		// The daemon's own spelling of the folder and of this device, which
		// its events use.
		if let Some(SdPath::Physical { device_slug, path }) =
			output.files.first().map(|file| &file.sd_path)
		{
			self.aliases.daemon_dir = path.parent().map(Into::into);
			if matches!(&self.shape.path, SdPath::Physical { device_slug: asked, .. } if asked == LOCAL_DEVICE)
			{
				self.aliases.device = Some(device_slug.clone());
			}
		}
		let total = output.total_count as usize;
		let rows: Vec<Row> = output.files.iter().map(Row::from).collect();
		// A daemon without paging answers with every row whatever the limit.
		let unpaged = request
			.input
			.limit
			.is_some_and(|limit| rows.len() > limit as usize);
		if unpaged {
			self.paging = Paging::Whole;
		}
		if request.reset || unpaged {
			self.resetting = false;
			self.inflight.clear();
			self.store.clear();
			self.store.set_len(total);
			let start = if unpaged { 0 } else { request.start };
			self.store.fill(start, rows);
			self.evict();
			return Received::Changed(vec![RowChange::Reset]);
		}
		if total != self.store.len() {
			return Received::Reload;
		}
		let end = (request.start + rows.len()).min(total);
		self.store.fill(request.start, rows);
		self.evict();
		if end > request.start {
			Received::Changed(vec![RowChange::Updated(request.start..end)])
		} else {
			Received::Changed(Vec::new())
		}
	}

	/// Apply a daemon event. Rows that moved make every page on its way
	/// stale, so they are asked for again.
	pub fn apply(&mut self, event: &LiveEvent) -> live::Applied {
		let mut applied = live::apply_with(&mut self.store, &self.shape, &self.aliases, event);
		// The refetch on its way may have been answered before this change.
		if self.resetting && !applied.changes.is_empty() {
			applied.refetch = true;
		}
		if applied.shifted && !self.inflight.is_empty() {
			self.generation += 1;
			self.inflight.clear();
		}
		applied
	}

	/// Keep the rows around what the view shows, a page either side.
	fn evict(&mut self) {
		// A whole listing has no pages to read back: it holds every row.
		if self.paging == Paging::Whole {
			return;
		}
		let keep = self.visible.start.saturating_sub(PAGE_SIZE)..self.visible.end + PAGE_SIZE;
		self.store.evict(keep, MAX_LOADED_ROWS);
	}
}

/// A future sent to the daemon's runtime.
pub type DaemonFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Where daemon calls run. The live client talks over tokio sockets, so its
/// calls must run on a tokio runtime, not gpui's executor; the app installs
/// this with a spawner onto the services runtime. Without it, calls run on
/// [`fallback_runtime`].
#[derive(Clone)]
pub struct DaemonRuntime(pub Arc<dyn Fn(DaemonFuture) + Send + Sync>);

impl Global for DaemonRuntime {}

/// One tokio runtime for the whole process, started on first use, for daemon
/// calls made before the app installs a [`DaemonRuntime`]. It is a
/// current-thread runtime driven by one named thread for the life of the
/// process.
fn fallback_runtime() -> &'static tokio::runtime::Handle {
	static FALLBACK: OnceLock<tokio::runtime::Handle> = OnceLock::new();
	FALLBACK.get_or_init(|| {
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.expect("the fallback daemon runtime starts");
		let handle = runtime.handle().clone();
		std::thread::Builder::new()
			.name("sd-native-daemon-fallback".into())
			.spawn(move || runtime.block_on(std::future::pending::<()>()))
			.expect("the fallback daemon runtime thread starts");
		handle
	})
}

/// Run `call` where daemon calls run, and wait for its answer. `None` when
/// the runtime dropped it.
pub async fn on_daemon<T: Send + 'static>(
	runtime: Option<DaemonRuntime>,
	call: impl Future<Output = T> + Send + 'static,
) -> Option<T> {
	let (tx, rx) = oneshot::channel();
	let call = async move {
		let _ = tx.send(call.await);
	};
	match runtime {
		Some(DaemonRuntime(spawn)) => spawn(Box::pin(call)),
		None => drop(fallback_runtime().spawn(call)),
	}
	rx.await.ok()
}

/// Runs daemon calls on the test executor, so the in-memory client stays
/// deterministic under gpui's test scheduler.
#[cfg(test)]
pub(crate) fn install_test_runtime(cx: &mut gpui::TestAppContext) {
	cx.update(|cx| {
		let executor = cx.background_executor().clone();
		cx.set_global(DaemonRuntime(Arc::new(move |call| {
			executor.spawn(call).detach()
		})));
	});
}

type Callbacks = Rc<RefCell<Vec<Option<Box<dyn FnMut(&RowChange)>>>>>;

/// A folder listing as a gpui entity. See the module docs.
pub struct DirSource {
	listing: DirListing,
	library: Uuid,
	explorer: Arc<dyn ExplorerClient>,
	requests: mpsc::UnboundedSender<Range<usize>>,
	last_request: Cell<(usize, usize)>,
	callbacks: Callbacks,
	refresh: Option<Task<()>>,
	/// The next ask of an empty or permission-bound listing.
	retry: Option<Task<()>>,
	retries: usize,
	_pump: Task<()>,
	_events: Option<Task<()>>,
}

impl DirSource {
	/// List `shape` in `library`, applying `events` as they arrive.
	pub fn open(
		shape: ListingShape,
		paging: Paging,
		library: Uuid,
		explorer: Arc<dyn ExplorerClient>,
		events: Option<broadcast::Receiver<Event>>,
		cx: &mut App,
	) -> Entity<DirSource> {
		cx.new(|cx| {
			let (requests, mut rx) = mpsc::unbounded_channel::<Range<usize>>();
			let pump = cx.spawn(async move |this, cx| {
				while let Some(mut range) = rx.recv().await {
					// Only where the view is now matters.
					while let Ok(next) = rx.try_recv() {
						range = next;
					}
					let asked = this.update(cx, |source: &mut DirSource, cx| {
						let wanted = source.listing.wants(range);
						source.fetch(wanted, cx);
					});
					if asked.is_err() {
						break;
					}
				}
			});
			let events = events.map(|mut rx| {
				cx.spawn(async move |this, cx| loop {
					let event = match rx.recv().await {
						Ok(event) => live::decode(&event),
						// Events were missed: only a refetch is sure.
						Err(RecvError::Lagged(_)) => Some(LiveEvent::Refresh),
						Err(RecvError::Closed) => break,
					};
					let Some(event) = event else { continue };
					if this
						.update(cx, |source: &mut DirSource, cx| {
							source.apply_live(&event, cx)
						})
						.is_err()
					{
						break;
					}
				})
			});
			let mut source = DirSource {
				listing: DirListing::new(shape, paging),
				library,
				explorer,
				requests,
				last_request: Cell::new((0, 0)),
				callbacks: Callbacks::default(),
				refresh: None,
				retry: None,
				retries: 0,
				_pump: pump,
				_events: events,
			};
			source.reload(cx);
			source
		})
	}

	pub fn listing(&self) -> &DirListing {
		&self.listing
	}

	/// Whether the listing is empty only because the daemon may still be
	/// reading the folder.
	pub fn is_settling(&self) -> bool {
		self.listing.store.is_empty()
			&& self.listing.error.is_none()
			&& (!self.listing.answered || self.retries < EMPTY_RETRY.len())
	}

	/// This device's slug, which events name it by.
	pub fn set_device(&mut self, slug: String) {
		self.listing.aliases.device = Some(slug);
	}

	fn retry_if_unread(&mut self, cx: &mut Context<Self>) {
		let wait = if self.listing.error.is_some() {
			None
		} else if self.listing.awaiting_permission {
			Some(PERMISSION_RETRY)
		} else if self.listing.store.is_empty() {
			let wait = EMPTY_RETRY.get(self.retries).copied();
			self.retries += usize::from(wait.is_some());
			wait
		} else {
			None
		};
		self.retry = wait.map(|wait| {
			cx.spawn(async move |this, cx| {
				cx.background_executor().timer(wait).await;
				this.update(cx, |source: &mut DirSource, cx| source.reload(cx))
					.ok();
			})
		});
	}

	/// Apply a daemon event to the listing.
	pub fn apply_live(&mut self, event: &LiveEvent, cx: &mut Context<Self>) {
		let applied = self.listing.apply(event);
		if !applied.changes.is_empty() {
			self.emit(&applied.changes);
			cx.notify();
		}
		if applied.refetch {
			self.schedule_refresh(cx);
		}
		if applied.shifted {
			let wanted = self.listing.wants(self.listing.visible.clone());
			self.fetch(wanted, cx);
		}
	}

	/// Refetch [`REFRESH_SETTLE`] after the last call, once.
	pub fn schedule_refresh(&mut self, cx: &mut Context<Self>) {
		// Replacing the task drops the timer before it.
		self.refresh = Some(cx.spawn(async move |this, cx| {
			cx.background_executor().timer(REFRESH_SETTLE).await;
			this.update(cx, |source: &mut DirSource, cx| source.reload(cx))
				.ok();
		}));
	}

	/// Read the listing again now.
	pub fn reload(&mut self, cx: &mut Context<Self>) {
		self.refresh = None;
		let request = self.listing.reload();
		self.fetch(vec![request], cx);
		cx.notify();
	}

	fn fetch(&mut self, requests: Vec<PageRequest>, cx: &mut Context<Self>) {
		let runtime = cx.try_global::<DaemonRuntime>().cloned();
		for request in requests {
			let explorer = self.explorer.clone();
			let library = self.library;
			let input = request.input.clone();
			let runtime = runtime.clone();
			cx.spawn(async move |this, cx| {
				let answer = on_daemon(runtime, async move {
					explorer
						.directory_listing(library, input)
						.await
						.map_err(|error| error.to_string())
				})
				.await
				.unwrap_or_else(|| Err("the daemon runtime dropped the listing".into()));
				this.update(cx, |source: &mut DirSource, cx| {
					source.receive(request, answer, cx)
				})
				.ok();
			})
			.detach();
		}
	}

	fn receive(
		&mut self,
		request: PageRequest,
		answer: Result<DirectoryListingOutput, String>,
		cx: &mut Context<Self>,
	) {
		match self.listing.receive(&request, answer) {
			Received::Stale => return,
			Received::Reload => return self.reload(cx),
			// The error shows through `DirListing::error`, which views read.
			Received::Failed => {}
			Received::Changed(changes) => self.emit(&changes),
		}
		self.retry_if_unread(cx);
		cx.notify();
		let wanted = self.listing.wants(self.listing.visible.clone());
		self.fetch(wanted, cx);
	}

	fn emit(&self, changes: &[RowChange]) {
		for change in changes {
			for callback in self.callbacks.borrow_mut().iter_mut().flatten() {
				callback(change);
			}
		}
	}
}

impl RowSource for DirSource {
	fn len(&self) -> usize {
		self.listing.store.len()
	}

	fn row(&self, index: usize) -> Option<&Row> {
		self.listing.store.get(index)
	}

	fn request(&self, range: Range<usize>) {
		let key = (range.start, range.end);
		if self.last_request.replace(key) == key {
			return;
		}
		let _ = self.requests.send(range);
	}

	fn locate(&self, id: RowId) -> Option<usize> {
		self.listing.store.locate(id)
	}

	fn on_change(&self, callback: Box<dyn FnMut(&RowChange)>) -> Subscription {
		let slot = {
			let mut callbacks = self.callbacks.borrow_mut();
			callbacks.push(Some(callback));
			callbacks.len() - 1
		};
		let callbacks: Weak<_> = Rc::downgrade(&self.callbacks);
		Subscription::new(move || {
			if let Some(callbacks) = callbacks.upgrade() {
				if let Some(entry) = callbacks.borrow_mut().get_mut(slot) {
					*entry = None;
				}
			}
		})
	}
}

#[cfg(test)]
mod tests {
	use std::pin::pin;
	use std::sync::atomic::{AtomicUsize, Ordering};
	use std::task::{Poll, Waker};

	use async_trait::async_trait;
	use gpui::TestAppContext;
	use sd_native_services::memory::{file, local, MemoryClient};
	use sd_native_services::wire::{
		DirectorySortBy, EntryKind, File, FileDeleteInput, FileRenameInput, LibraryInfo, SdPath,
	};
	use sd_native_services::FileOpsClient;

	use super::*;

	const LIBRARY: Uuid = Uuid::from_u128(0xa);
	const ROWS: usize = 100_000;

	/// The in-memory client answers at once, so one poll runs a call.
	fn ready<F: Future>(future: F) -> F::Output {
		let mut future = pin!(future);
		match future
			.as_mut()
			.poll(&mut std::task::Context::from_waker(Waker::noop()))
		{
			Poll::Ready(output) => output,
			Poll::Pending => panic!("the in-memory client should answer at once"),
		}
	}

	fn dir() -> SdPath {
		local("/big")
	}

	fn shape() -> ListingShape {
		ListingShape {
			path: dir(),
			sort: DirectorySortBy::Name,
			folders_first: true,
			include_hidden: false,
		}
	}

	/// A folder the daemon has not read lists empty, then arrives by events,
	/// which spell the device and the data volume the daemon's way.
	#[test]
	fn events_fill_an_empty_listing() {
		let folder = SdPath::Physical {
			device_slug: LOCAL_DEVICE.into(),
			path: "/Users/me/new".into(),
		};
		let mut listing = DirListing::new(
			ListingShape {
				path: folder,
				..shape()
			},
			Paging::Whole,
		);
		let request = listing.reload();
		listing.receive(
			&request,
			Ok(DirectoryListingOutput {
				files: Vec::new(),
				total_count: 0,
				has_more: false,
				awaiting_permission: false,
				next: None,
			}),
		);
		listing.aliases.device = Some("laptop".into());
		let walked = local("/System/Volumes/Data/Users/me/new");
		let rows = vec![file(&walked, "a.txt", EntryKind::File)];
		listing.apply(&LiveEvent::Changed(rows));
		assert_eq!(listing.store().len(), 1);
		assert_eq!(listing.store().get(0).unwrap().name, "a.txt");
	}

	/// 100k rows: 100 folders, then files `f000000.txt` on.
	fn big_folder() -> Vec<File> {
		let mut files: Vec<File> = (0..100)
			.map(|i| file(&dir(), &format!("d{i:03}"), EntryKind::Directory))
			.collect();
		files.extend(
			(0..ROWS - 100).map(|i| file(&dir(), &format!("f{i:06}.txt"), EntryKind::File)),
		);
		files
	}

	fn client() -> Arc<MemoryClient> {
		let client = MemoryClient::online(vec![LibraryInfo {
			id: LIBRARY,
			name: "Demo".into(),
		}]);
		client.set_folder(dir(), big_folder());
		Arc::new(client)
	}

	fn send(listing: &mut DirListing, memory: &MemoryClient, requests: Vec<PageRequest>) {
		for request in requests {
			let answer = ready(memory.directory_listing(LIBRARY, request.input.clone()))
				.map_err(|error| error.to_string());
			listing.receive(&request, answer);
		}
	}

	/// Every held row matches the daemon's listing at its index.
	fn assert_matches_daemon(listing: &DirListing, memory: &MemoryClient) {
		let mut whole = DirectoryListingInput {
			limit: None,
			offset: None,
			..listing.input(None, None)
		};
		whole.after = None;
		let truth = ready(memory.directory_listing(LIBRARY, whole)).unwrap();
		assert_eq!(listing.store().len(), truth.total_count as usize);
		let mut checked = 0;
		for index in 0..listing.store().len() {
			if let Some(row) = listing.store().get(index) {
				assert_eq!(row.name, truth.files[index].name, "row {index}");
				checked += 1;
			}
		}
		assert!(checked > 0);
	}

	#[test]
	fn scrolls_a_100k_folder_by_pages_with_bounded_memory() {
		let memory = client();
		let mut listing = DirListing::new(shape(), Paging::Paged);
		let first = listing.reload();
		assert_eq!(first.input.limit, Some(PAGE_SIZE as u32));
		assert_eq!(first.input.folders_first, Some(true));
		assert_eq!(first.input.sort_by, DirectorySortBy::Name);
		send(&mut listing, &memory, vec![first]);
		assert_eq!(listing.store().len(), ROWS);
		assert_eq!(listing.store().loaded(), PAGE_SIZE);
		assert_eq!(listing.store().get(0).unwrap().name, "d000");
		assert!(listing.store().get(PAGE_SIZE).is_none());

		// Scroll down a screen at a time, then jump far.
		for top in (0..20 * PAGE_SIZE).step_by(PAGE_SIZE) {
			let wanted = listing.wants(top..top + 60);
			send(&mut listing, &memory, wanted);
		}
		// A page already held or on its way is not asked for again.
		assert!(listing.wants(100..160).is_empty());
		let wanted = listing.wants(90_000..90_060);
		assert_eq!(wanted.len(), 1);
		assert_eq!(
			wanted[0].input.offset,
			Some(90_000 / PAGE_SIZE as u32 * PAGE_SIZE as u32)
		);
		assert!(listing.wants(90_000..90_060).is_empty());
		send(&mut listing, &memory, wanted);
		assert_eq!(listing.store().get(90_010).unwrap().name, "f089910.txt");
		assert!(listing.store().loaded() <= MAX_LOADED_ROWS);
		assert_matches_daemon(&listing, &memory);
	}

	#[test]
	fn keeps_order_under_insert_delete_and_rename() {
		let memory = client();
		let mut listing = DirListing::new(shape(), Paging::Paged);
		let first = listing.reload();
		send(&mut listing, &memory, vec![first]);
		let wanted = listing.wants(51_200..51_260);
		send(&mut listing, &memory, wanted);

		// Insert: a new file the daemon lists inside the held page 200.
		let new = file(&dir(), "f051150a.txt", EntryKind::File);
		let mut files = big_folder();
		files.push(new.clone());
		memory.set_folder(dir(), files);
		let applied = listing.apply(&LiveEvent::Changed(vec![new]));
		assert!(!applied.refetch);
		assert_eq!(listing.store().len(), ROWS + 1);
		assert_eq!(listing.store().get(51_251).unwrap().name, "f051150a.txt");
		assert_matches_daemon(&listing, &memory);

		// Delete: a held row of page 0; every later row moves up.
		let gone = file(&dir(), "f000010.txt", EntryKind::File);
		ready(memory.delete(
			LIBRARY,
			FileDeleteInput {
				targets: sd_native_services::wire::DeleteTargets::Paths {
					paths: vec![gone.sd_path.clone()],
				},
				permanent: true,
				recursive: false,
			},
		))
		.unwrap();
		listing.apply(&LiveEvent::Removed(vec![gone.id]));
		assert_eq!(listing.store().len(), ROWS);
		assert_matches_daemon(&listing, &memory);

		// Rename: a row of page 0 to a name inside page 200; same id.
		let moving = file(&dir(), "f000020.txt", EntryKind::File);
		ready(memory.rename(
			LIBRARY,
			FileRenameInput {
				target: moving.sd_path.clone(),
				new_name: "f051140z.txt".into(),
			},
		))
		.unwrap();
		let renamed = ready(memory.by_id(LIBRARY, moving.id)).unwrap().unwrap();
		let applied = listing.apply(&LiveEvent::Changed(vec![renamed]));
		assert!(!applied.refetch);
		// Two earlier rows are gone (f000010, and f000020 itself), so
		// f051140.txt sits at 51_238 and the renamed row right after it.
		assert_eq!(listing.store().locate(moving.id), Some(51_239));
		assert_matches_daemon(&listing, &memory);

		// An insert in a page not held cannot be placed: refetch.
		let far = file(&dir(), "f070000a.txt", EntryKind::File);
		assert!(listing.apply(&LiveEvent::Changed(vec![far])).refetch);
	}

	#[test]
	fn a_count_change_under_a_page_reloads() {
		let memory = client();
		let mut listing = DirListing::new(shape(), Paging::Paged);
		let first = listing.reload();
		send(&mut listing, &memory, vec![first]);
		let wanted = listing.wants(1000..1060);
		memory.set_folder(dir(), big_folder().into_iter().skip(1).collect());
		let answer = ready(memory.directory_listing(LIBRARY, wanted[0].input.clone()))
			.map_err(|e| e.to_string());
		assert_eq!(listing.receive(&wanted[0], answer), Received::Reload);
	}

	#[test]
	fn whole_listing_and_unpaged_daemons() {
		let memory = client();
		let mut listing = DirListing::new(shape(), Paging::Whole);
		let request = listing.reload();
		assert_eq!(request.input.limit, None);
		send(&mut listing, &memory, vec![request]);
		assert!(listing.store().is_complete());
		assert!(listing.wants(0..100).is_empty());

		// A daemon that ignores the limit is read as whole from then on.
		let mut listing = DirListing::new(shape(), Paging::Paged);
		let mut request = listing.reload();
		let mut input = request.input.clone();
		input.limit = None;
		let answer = ready(memory.directory_listing(LIBRARY, input)).map_err(|e| e.to_string());
		request.input.limit = Some(PAGE_SIZE as u32);
		listing.receive(&request, answer);
		assert_eq!(listing.paging(), Paging::Whole);
		assert!(listing.store().is_complete());
	}

	#[test]
	fn a_failure_stops_asking_until_a_reload() {
		let memory = client();
		memory.set_online(false);
		let mut listing = DirListing::new(shape(), Paging::Paged);
		let first = listing.reload();
		send(&mut listing, &memory, vec![first]);
		assert!(listing.error().is_some());
		assert!(listing.wants(0..10).is_empty());
		memory.set_online(true);
		let again = listing.reload();
		assert!(listing.error().is_none());
		send(&mut listing, &memory, vec![again]);
		assert_eq!(listing.store().len(), ROWS);
	}

	/// The in-memory client, counting listings.
	struct Counting {
		inner: Arc<MemoryClient>,
		listings: AtomicUsize,
	}

	#[async_trait]
	impl ExplorerClient for Counting {
		async fn directory_listing(
			&self,
			library: Uuid,
			input: DirectoryListingInput,
		) -> anyhow::Result<DirectoryListingOutput> {
			self.listings.fetch_add(1, Ordering::SeqCst);
			self.inner.directory_listing(library, input).await
		}

		async fn by_id(&self, library: Uuid, file_id: Uuid) -> anyhow::Result<Option<File>> {
			self.inner.by_id(library, file_id).await
		}

		async fn local_path(&self, path: SdPath) -> anyhow::Result<std::path::PathBuf> {
			self.inner.local_path(path).await
		}
	}

	fn small() -> Arc<Counting> {
		let memory = MemoryClient::online(Vec::new());
		memory.set_folder(
			dir(),
			vec![
				file(&dir(), "b.txt", EntryKind::File),
				file(&dir(), "a.txt", EntryKind::File),
			],
		);
		Arc::new(Counting {
			inner: Arc::new(memory),
			listings: AtomicUsize::new(0),
		})
	}

	#[gpui::test]
	fn a_refresh_storm_costs_one_refetch(cx: &mut TestAppContext) {
		install_test_runtime(cx);
		let client = small();
		let (events, rx) = broadcast::channel(16);
		let source = cx.update(|cx| {
			DirSource::open(
				shape(),
				Paging::Paged,
				LIBRARY,
				client.clone(),
				Some(rx),
				cx,
			)
		});
		cx.run_until_parked();
		assert_eq!(client.listings.load(Ordering::SeqCst), 1);
		assert_eq!(source.read_with(cx, |source, _| source.len()), 2);

		for _ in 0..10 {
			source.update(cx, |source, cx| source.apply_live(&LiveEvent::Refresh, cx));
			cx.executor().advance_clock(REFRESH_SETTLE / 2);
			cx.run_until_parked();
		}
		assert_eq!(client.listings.load(Ordering::SeqCst), 1);
		cx.executor().advance_clock(REFRESH_SETTLE);
		cx.run_until_parked();
		assert_eq!(client.listings.load(Ordering::SeqCst), 2);

		// A file event through the window's channel lands in order.
		let c = file(&dir(), "c.txt", EntryKind::File);
		let seen = Rc::new(RefCell::new(Vec::new()));
		let record = seen.clone();
		let _subscription = source.read_with(cx, |source, _| {
			source.on_change(Box::new(move |change| {
				record.borrow_mut().push(change.clone())
			}))
		});
		events
			.send(Event::ResourceChanged {
				resource_type: File::RESOURCE_TYPE.into(),
				resource: serde_json::to_value(&c).unwrap(),
				metadata: None,
			})
			.unwrap();
		cx.run_until_parked();
		assert_eq!(*seen.borrow(), vec![RowChange::Inserted(2..3)]);
		let names: Vec<String> = source.read_with(cx, |source, _| {
			(0..source.len())
				.map(|i| source.row(i).unwrap().name.to_string())
				.collect()
		});
		assert_eq!(names, ["a.txt", "b.txt", "c.txt"]);
	}

	#[gpui::test]
	fn views_request_pages_by_range(cx: &mut TestAppContext) {
		install_test_runtime(cx);
		let memory = client();
		let source =
			cx.update(|cx| DirSource::open(shape(), Paging::Paged, LIBRARY, memory, None, cx));
		cx.run_until_parked();
		assert!(source.read_with(cx, |source, _| source.row(5000).is_none()));
		source.read_with(cx, |source, _| source.request(5000..5040));
		cx.run_until_parked();
		let name = source.read_with(cx, |source, _| source.row(5000).map(|r| r.name.clone()));
		assert_eq!(name.as_deref(), Some("f004900.txt"));
	}

	/// With no hook installed, the live client's calls run on the fallback
	/// runtime: a daemon that is not there is an error, not a panic for
	/// want of a tokio reactor.
	#[gpui::test]
	fn a_live_client_without_a_hook_fails_without_panicking(cx: &mut TestAppContext) {
		use sd_native_services::LiveClient;
		// The answer arrives from the fallback runtime's thread.
		cx.executor().allow_parking();
		let client = Arc::new(LiveClient::new("127.0.0.1:1".into(), std::env::temp_dir()));
		let source =
			cx.update(|cx| DirSource::open(shape(), Paging::Paged, LIBRARY, client, None, cx));
		let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
		let error = loop {
			cx.run_until_parked();
			let error =
				source.read_with(cx, |source, _| source.listing().error().map(str::to_owned));
			if let Some(error) = error {
				break error;
			}
			assert!(
				std::time::Instant::now() < deadline,
				"no answer from the fallback runtime"
			);
			std::thread::sleep(std::time::Duration::from_millis(10));
		};
		assert!(!error.is_empty());
		assert!(!source.read_with(cx, |source, _| source.listing().is_loading()));
	}

	/// Pages the real home folder through the daemon this build would
	/// reach. Run with `cargo test -p sd-native-model -- --ignored --nocapture`
	/// beside a daemon.
	#[test]
	#[ignore = "needs a running daemon"]
	fn pages_home_against_a_running_daemon() {
		use sd_native_services::{Client as _, LiveClient, SidebarClient as _, Target};
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.unwrap();
		runtime.block_on(async {
			let target = Target::resolve();
			let client = LiveClient::new(target.socket_addr(), target.data_dir());
			assert!(client.ping().await, "no daemon answers");
			let library = client.libraries().await.unwrap().remove(0).id;
			let device = client
				.devices(library)
				.await
				.unwrap()
				.into_iter()
				.find(|device| device.is_current)
				.expect("the daemon knows this device");
			let home = std::env::var_os("HOME").expect("HOME is set");
			let shape = ListingShape {
				path: SdPath::Physical {
					device_slug: device.slug,
					path: home.into(),
				},
				sort: DirectorySortBy::Name,
				folders_first: true,
				include_hidden: false,
			};
			let mut listing = DirListing::new(shape, Paging::Paged);
			// A folder no index covers is walked on demand and answers
			// shortly after the first look, as core's own test polls.
			for _ in 0..300 {
				let mut requests = vec![listing.reload()];
				while let Some(request) = requests.pop() {
					let answer = client
						.directory_listing(library, request.input.clone())
						.await
						.map_err(|error| error.to_string());
					listing.receive(&request, answer);
					requests.extend(listing.wants(0..listing.store().len()));
				}
				if !listing.store().is_empty() || listing.error().is_some() {
					break;
				}
				tokio::time::sleep(std::time::Duration::from_millis(100)).await;
			}
			assert!(listing.error().is_none(), "{:?}", listing.error());
			assert!(!listing.store().is_empty(), "the home folder lists nothing");
			assert!(listing.store().is_complete());
			let names: Vec<String> = (0..listing.store().len())
				.map(|i| listing.store().get(i).unwrap().name.to_string())
				.collect();
			// Visible proof for the PR: the listing as the explorer reads it.
			#[allow(clippy::print_stdout)]
			{
				println!("~ lists {} rows: {names:?}", names.len());
			}
		});
	}
}
