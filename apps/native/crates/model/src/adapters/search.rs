//! Search results as a row source: `search.files`. W1-11 (SD-122).
//!
//! One [`SearchSource`] is one query in one scope. It asks the daemon for
//! pages by `offset` and `limit`, as the views scroll (`RowSource::request`),
//! and keeps at most [`MAX_PAGES`] of them, dropping those farthest from the
//! view first. The row count is the daemon's `total_found`, so a scrollbar
//! sizes to the whole result set before its rows arrive. A new query or
//! scope is a new source: React likewise starts a fresh query
//! (`useExplorerFiles.ts:56-111`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gpui::{App, AppContext as _, Context, Entity, SharedString, Subscription, Task};
use tokio::sync::mpsc;
use uuid::Uuid;

use sd_native_services::wire::{FileSearchOutput, SearchFilesInput, SearchScope};
use sd_native_services::SearchClient;

use crate::adapters::dir::{on_daemon, DaemonRuntime};
use crate::{Row, RowChange, RowId, RowSource};

/// Rows per `search.files` call.
pub const PAGE_SIZE: usize = 200;

/// The most pages kept at once.
pub const MAX_PAGES: usize = 16;

type Callbacks = Rc<RefCell<Vec<Option<Box<dyn FnMut(&RowChange)>>>>>;

pub struct SearchSource {
	query: SharedString,
	scope: SearchScope,
	library: Uuid,
	client: Arc<dyn SearchClient>,
	/// The daemon's `total_found`; zero until the first page answers.
	total: usize,
	/// False when the daemon capped its scan, so `total` is a floor.
	exact: bool,
	pages: HashMap<usize, Vec<Row>>,
	ids: HashMap<RowId, usize>,
	in_flight: HashSet<usize>,
	/// The page the view last asked for, so eviction keeps what it shows.
	focus_page: Cell<usize>,
	loaded_first: bool,
	error: Option<SharedString>,
	requests: mpsc::UnboundedSender<Range<usize>>,
	last_request: Cell<(usize, usize)>,
	callbacks: Callbacks,
	_pump: Task<()>,
}

impl SearchSource {
	/// Search `library` for `query` within `scope`, and start on its first
	/// page.
	pub fn open(
		query: SharedString,
		scope: SearchScope,
		library: Uuid,
		client: Arc<dyn SearchClient>,
		cx: &mut App,
	) -> Entity<SearchSource> {
		cx.new(|cx| {
			let (requests, mut rx) = mpsc::unbounded_channel::<Range<usize>>();
			let pump = cx.spawn(async move |this, cx| {
				while let Some(mut range) = rx.recv().await {
					// Only where the view is now matters.
					while let Ok(next) = rx.try_recv() {
						range = next;
					}
					let alive = this.update(cx, |source: &mut SearchSource, cx| {
						source.want(range, cx);
					});
					if alive.is_err() {
						break;
					}
				}
			});
			let mut source = SearchSource {
				query,
				scope,
				library,
				client,
				total: 0,
				exact: true,
				pages: HashMap::new(),
				ids: HashMap::new(),
				in_flight: HashSet::new(),
				focus_page: Cell::new(0),
				loaded_first: false,
				error: None,
				requests,
				last_request: Cell::new((0, 0)),
				callbacks: Callbacks::default(),
				_pump: pump,
			};
			source.fetch(0, cx);
			source
		})
	}

	pub fn query(&self) -> &SharedString {
		&self.query
	}

	pub fn scope(&self) -> &SearchScope {
		&self.scope
	}

	/// How many results the daemon found; a floor when [`Self::is_exact`]
	/// is false.
	pub fn total(&self) -> usize {
		self.total
	}

	pub fn is_exact(&self) -> bool {
		self.exact
	}

	/// Whether the first page has not answered yet.
	pub fn is_loading(&self) -> bool {
		!self.loaded_first && self.error.is_none()
	}

	/// Why the search failed, if it did.
	pub fn error(&self) -> Option<&SharedString> {
		self.error.as_ref()
	}

	/// The `search.files` input for the page starting at `offset`.
	pub fn input(&self, offset: usize) -> SearchFilesInput {
		let mut input = SearchFilesInput::new(self.query.to_string(), self.scope.clone());
		input.pagination.limit = PAGE_SIZE as u32;
		input.pagination.offset = offset as u32;
		input
	}

	/// Fetch the pages `range` covers that are neither held nor on the way.
	fn want(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
		if !self.loaded_first || range.is_empty() {
			return;
		}
		let first = range.start / PAGE_SIZE;
		let last = range.end.saturating_sub(1) / PAGE_SIZE;
		self.focus_page.set(first);
		for page in first..=last {
			if page * PAGE_SIZE < self.total {
				self.fetch(page, cx);
			}
		}
	}

	fn fetch(&mut self, page: usize, cx: &mut Context<Self>) {
		if self.pages.contains_key(&page) || !self.in_flight.insert(page) {
			return;
		}
		let client = self.client.clone();
		let library = self.library;
		let input = self.input(page * PAGE_SIZE);
		let runtime = cx.try_global::<DaemonRuntime>().cloned();
		cx.spawn(async move |this, cx| {
			let answer = on_daemon(runtime, async move {
				client
					.files(library, input)
					.await
					.map_err(|error| error.to_string())
			})
			.await
			.unwrap_or_else(|| Err("the daemon runtime dropped the search".into()));
			this.update(cx, |source: &mut SearchSource, cx| {
				source.receive(page, answer, cx)
			})
			.ok();
		})
		.detach();
	}

	fn receive(
		&mut self,
		page: usize,
		answer: Result<FileSearchOutput, String>,
		cx: &mut Context<Self>,
	) {
		self.in_flight.remove(&page);
		let output = match answer {
			Ok(output) => output,
			Err(error) => {
				self.error = Some(error.into());
				cx.notify();
				return;
			}
		};
		let first = !self.loaded_first;
		self.loaded_first = true;
		self.error = None;
		let total = usize::try_from(output.total_found).unwrap_or(usize::MAX);
		let resized = total != self.total;
		self.total = total;
		self.exact = output.total_is_exact;
		let rows: Vec<Row> = output.files.iter().map(Row::from).collect();
		let start = page * PAGE_SIZE;
		for (i, row) in rows.iter().enumerate() {
			self.ids.insert(row.id, start + i);
		}
		let end = start + rows.len();
		self.pages.insert(page, rows);
		self.evict();
		if first || resized {
			self.emit(&RowChange::Reset);
		} else {
			self.emit(&RowChange::Updated(start..end));
		}
		cx.notify();
		if first {
			// Whatever the view asked for before the first answer.
			let (start, end) = self.last_request.get();
			if end > start {
				self.want(start..end, cx);
			}
		}
	}

	/// Drop the pages beyond [`MAX_PAGES`], farthest from the view first.
	fn evict(&mut self) {
		let focus = self.focus_page.get();
		while self.pages.len() > MAX_PAGES {
			let Some(far) = self
				.pages
				.keys()
				.copied()
				.max_by_key(|page| page.abs_diff(focus))
			else {
				break;
			};
			if let Some(rows) = self.pages.remove(&far) {
				for row in rows {
					if self
						.ids
						.get(&row.id)
						.is_some_and(|index| index / PAGE_SIZE == far)
					{
						self.ids.remove(&row.id);
					}
				}
			}
		}
	}

	fn emit(&self, change: &RowChange) {
		for callback in self.callbacks.borrow_mut().iter_mut().flatten() {
			callback(change);
		}
	}
}

impl RowSource for SearchSource {
	fn len(&self) -> usize {
		self.total
	}

	fn row(&self, index: usize) -> Option<&Row> {
		self.pages.get(&(index / PAGE_SIZE))?.get(index % PAGE_SIZE)
	}

	fn request(&self, range: Range<usize>) {
		let key = (range.start, range.end);
		if self.last_request.replace(key) == key {
			return;
		}
		let _ = self.requests.send(range);
	}

	fn locate(&self, id: RowId) -> Option<usize> {
		self.ids.get(&id).copied()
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
	use gpui::TestAppContext;
	use sd_native_services::memory::{file, local, MemoryClient};
	use sd_native_services::wire::{EntryKind, LibraryInfo};

	use super::*;

	const LIBRARY: Uuid = Uuid::from_u128(0xa);

	fn client(photos: usize) -> Arc<MemoryClient> {
		let memory = MemoryClient::online(vec![LibraryInfo {
			id: LIBRARY,
			name: "Demo".into(),
		}]);
		let docs = local("/Users/me/Documents");
		let pics = local("/Users/me/Pictures");
		memory.set_folder(
			docs.clone(),
			vec![
				file(&docs, "taxes.pdf", EntryKind::File),
				file(&docs, "photo-notes.txt", EntryKind::File),
			],
		);
		memory.set_folder(
			pics.clone(),
			(0..photos)
				.map(|i| file(&pics, &format!("photo-{i:04}.jpg"), EntryKind::File))
				.collect(),
		);
		Arc::new(memory)
	}

	fn names(source: &Entity<SearchSource>, cx: &mut TestAppContext, n: usize) -> Vec<String> {
		source.read_with(cx, |source, _| {
			(0..n)
				.filter_map(|i| source.row(i).map(|row| row.name.to_string()))
				.collect()
		})
	}

	#[gpui::test]
	fn pages_by_offset_as_the_view_scrolls(cx: &mut TestAppContext) {
		crate::adapters::dir::install_test_runtime(cx);
		let source = cx.update(|cx| {
			SearchSource::open(
				"photo".into(),
				SearchScope::Library,
				LIBRARY,
				client(450),
				cx,
			)
		});
		cx.run_until_parked();
		// 450 photos and the notes file; the first page is loaded, the rest
		// only counted.
		source.read_with(cx, |source, _| {
			assert_eq!(source.len(), 451);
			assert!(source.is_exact());
			assert!(!source.is_loading());
			assert!(source.row(0).is_some());
			assert!(source.row(PAGE_SIZE).is_none());
		});
		source.read_with(cx, |source, _| source.request(430..451));
		cx.run_until_parked();
		source.read_with(cx, |source, _| {
			let last = source.row(450).expect("the last page loaded");
			assert!(last.name.starts_with("photo"));
			let id = last.id;
			assert_eq!(source.locate(id), Some(450));
		});
		assert_eq!(names(&source, cx, 1).len(), 1);
	}

	#[gpui::test]
	fn scope_narrows_to_a_folder(cx: &mut TestAppContext) {
		crate::adapters::dir::install_test_runtime(cx);
		let scope = SearchScope::Path {
			path: local("/Users/me/Documents"),
		};
		let source =
			cx.update(|cx| SearchSource::open("photo".into(), scope, LIBRARY, client(450), cx));
		cx.run_until_parked();
		assert_eq!(names(&source, cx, 5), ["photo-notes.txt"]);
		source.read_with(cx, |source, _| assert_eq!(source.len(), 1));
	}

	#[gpui::test]
	fn no_match_is_an_empty_list_not_an_error(cx: &mut TestAppContext) {
		crate::adapters::dir::install_test_runtime(cx);
		let source = cx.update(|cx| {
			SearchSource::open("zzz".into(), SearchScope::Library, LIBRARY, client(3), cx)
		});
		cx.run_until_parked();
		source.read_with(cx, |source, _| {
			assert_eq!(source.len(), 0);
			assert!(!source.is_loading());
			assert!(source.error().is_none());
		});
	}

	#[gpui::test]
	fn keeps_a_bounded_number_of_pages(cx: &mut TestAppContext) {
		crate::adapters::dir::install_test_runtime(cx);
		let rows = PAGE_SIZE * (MAX_PAGES + 4);
		let source = cx.update(|cx| {
			SearchSource::open(
				"photo".into(),
				SearchScope::Library,
				LIBRARY,
				client(rows),
				cx,
			)
		});
		cx.run_until_parked();
		for page in 0..(MAX_PAGES + 4) {
			let range = page * PAGE_SIZE..(page + 1) * PAGE_SIZE;
			source.read_with(cx, |source, _| source.request(range));
			cx.run_until_parked();
		}
		source.read_with(cx, |source, _| {
			assert!(source.pages.len() <= MAX_PAGES);
			// The page the view is on is kept.
			assert!(source.row((MAX_PAGES + 3) * PAGE_SIZE).is_some());
		});
	}

	/// Searches the real library of the daemon this build would reach, by
	/// `SD_SEARCH_QUERY` (default "report"). Run beside a daemon with
	/// `SD_NATIVE_DATA_DIR` and `SD_NATIVE_INSTANCE` set:
	/// `cargo test -p sd-native-model live_search -- --ignored --nocapture`.
	#[gpui::test]
	#[ignore = "needs a running daemon"]
	#[allow(clippy::print_stderr)]
	fn live_search_against_a_running_daemon(cx: &mut TestAppContext) {
		use sd_native_services::{Client as _, LiveClient, Target};

		let runtime = tokio::runtime::Builder::new_multi_thread()
			.worker_threads(2)
			.enable_all()
			.build()
			.unwrap();
		let target = Target::resolve();
		let client = Arc::new(LiveClient::new(target.socket_addr(), target.data_dir()));
		let library = {
			let client = client.clone();
			runtime.block_on(async move {
				assert!(client.ping().await, "no daemon answers");
				client.libraries().await.unwrap().remove(0).id
			})
		};
		// Answers arrive from another thread.
		cx.executor().allow_parking();
		let handle = runtime.handle().clone();
		cx.update(|cx| {
			cx.set_global(DaemonRuntime(Arc::new(move |future| {
				handle.spawn(future);
			})))
		});
		let query = std::env::var("SD_SEARCH_QUERY").unwrap_or_else(|_| "report".into());
		let source = cx.update(|cx| {
			SearchSource::open(
				query.clone().into(),
				SearchScope::Library,
				library,
				client,
				cx,
			)
		});
		for _ in 0..200 {
			cx.run_until_parked();
			if !source.read_with(cx, |source, _| source.is_loading()) {
				break;
			}
			std::thread::sleep(std::time::Duration::from_millis(50));
		}
		source.read_with(cx, |source, _| {
			assert!(source.error().is_none(), "{:?}", source.error());
			assert!(source.total() > 0, "no match for {query:?}");
			eprintln!(
				"{query:?}: {} results (exact: {})",
				source.total(),
				source.is_exact()
			);
			for index in 0..source.len().min(10) {
				let row = source.row(index).expect("the first page is loaded");
				eprintln!(
					"  {index}: {} ({})",
					row.name,
					if row.is_dir { "folder" } else { "file" }
				);
			}
		});
		// A page beyond the first answers too.
		if source.read_with(cx, |source, _| source.len()) > PAGE_SIZE {
			source.read_with(cx, |source, _| source.request(PAGE_SIZE..PAGE_SIZE + 10));
			for _ in 0..200 {
				cx.run_until_parked();
				if source.read_with(cx, |source, _| source.row(PAGE_SIZE).is_some()) {
					break;
				}
				std::thread::sleep(std::time::Duration::from_millis(50));
			}
			source.read_with(cx, |source, _| {
				assert!(source.row(PAGE_SIZE).is_some(), "the second page loaded");
			});
		}
	}
}
