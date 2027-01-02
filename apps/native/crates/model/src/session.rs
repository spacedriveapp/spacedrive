//! What one explorer pane is looking at and how, React's explorer context
//! (`routes/explorer/context.tsx`): the place, its history, and the view
//! settings. A pane holds it as an entity; views observe it.
//!
//! Defaults are React's: grid view (`context.tsx:1008`), grid size 120 and
//! folders not first (`defaultViewSettings`, `context.tsx:268-278`), sorted by
//! name (`context.tsx:456`).
//!
//! Once [`ExplorerSession::connect`]ed to a library, a session browsing a
//! folder serves its rows through a [`DirSource`] it opens for that folder
//! and order, and publishes where it is with `navigation.set_focus`, as
//! React's `useNavigationFocus.ts` does. Moving, or changing the sort,
//! folders-first or hidden files, opens a fresh source.

use std::sync::Arc;

use gpui::{px, App, Context, Entity, Global, Pixels, SharedString};
use tokio::sync::broadcast;
use uuid::Uuid;

use sd_native_services::wire::{
	DirectorySortBy, Event, FileSearchInput, SdPath, SearchFilters, SearchScope,
	SetNavigationFocusInput,
};
use sd_native_services::{ExplorerClient, SearchClient};

use crate::adapters::dir::{DirSource, Paging};
use crate::adapters::search::SearchSource;
use crate::history::History;
use crate::live::ListingShape;
use crate::WindowCx;

/// The explorer views wave 1 builds. React also has media, column, size and
/// knowledge views.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
	List,
	#[default]
	Grid,
}

/// Where a pane is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplorerMode {
	/// A folder.
	Browse(SdPath),
	/// A search, by its query text. `scope` is the folder it looks in, or
	/// the whole library when none.
	Search {
		query: SharedString,
		scope: Option<SdPath>,
	},
}

/// React's `gridSize` default.
pub const DEFAULT_GRID_SIZE: Pixels = px(120.0);

/// The label a window's focus rows carry, React's `ORIGIN`.
pub const FOCUS_ORIGIN: &str = "spacedrive-explorer";

/// Sends `navigation.set_focus`. No client trait carries the op yet, so the
/// app installs this with a call onto its daemon client; without it focus
/// is not published. Focus is presence: a failed publish is not retried.
#[derive(Clone)]
pub struct FocusPublisher(pub Arc<dyn Fn(SetNavigationFocusInput) + Send + Sync>);

impl Global for FocusPublisher {}

/// What a session reads its listing through.
#[derive(Clone)]
pub struct SessionLink {
	pub library: Uuid,
	pub explorer: Arc<dyn ExplorerClient>,
	/// What searches go through; without it a search lists nothing.
	pub search: Option<Arc<dyn SearchClient>>,
	/// A new receiver of the window's daemon events, from its shared
	/// subscription (`WindowCx::subscribe`, the #3496 events bus once it
	/// lands). Each listing takes its own receiver.
	pub events: Option<EventSubscriber>,
	/// The window's focus group; `None` is the daemon's default group.
	pub group: Option<String>,
	pub paging: Paging,
}

/// Hands out receivers of a window's daemon events.
pub type EventSubscriber = Arc<dyn Fn() -> broadcast::Receiver<Event>>;

impl SessionLink {
	/// The link of a window on a library; none until one is open.
	pub fn from_window(window: &WindowCx, group: Option<String>) -> Option<Self> {
		let events = window.clone();
		Some(SessionLink {
			library: window.library_id?,
			explorer: window.clients.explorer.clone(),
			search: Some(window.clients.search.clone()),
			events: Some(Arc::new(move || events.subscribe())),
			group,
			// Every row at once, React's own request: file actions and
			// select all need the whole folder.
			paging: Paging::Whole,
		})
	}
}

pub struct ExplorerSession {
	mode: ExplorerMode,
	history: History<ExplorerMode>,
	pub view_mode: ViewMode,
	pub sort: DirectorySortBy,
	pub folders_first: bool,
	pub show_hidden: bool,
	pub grid_size: Pixels,
	link: Option<SessionLink>,
	source: Option<Entity<DirSource>>,
	search: Option<Entity<SearchSource>>,
	/// The folder the current search started from.
	search_origin: Option<SdPath>,
}

impl ExplorerSession {
	pub fn new(mode: ExplorerMode) -> Self {
		ExplorerSession {
			mode,
			history: History::new(),
			view_mode: ViewMode::default(),
			sort: DirectorySortBy::Name,
			folders_first: false,
			show_hidden: false,
			grid_size: DEFAULT_GRID_SIZE,
			link: None,
			source: None,
			search: None,
			search_origin: None,
		}
	}

	pub fn mode(&self) -> &ExplorerMode {
		&self.mode
	}

	/// The folder being browsed; none while searching.
	pub fn path(&self) -> Option<&SdPath> {
		match &self.mode {
			ExplorerMode::Browse(path) => Some(path),
			ExplorerMode::Search { .. } => None,
		}
	}

	/// The query being searched, while searching.
	pub fn search_query(&self) -> Option<&SharedString> {
		match &self.mode {
			ExplorerMode::Search { query, .. } => Some(query),
			ExplorerMode::Browse(_) => None,
		}
	}

	/// The folder a search is scoped to; none for the library, or when not
	/// searching.
	pub fn search_scope(&self) -> Option<&SdPath> {
		match &self.mode {
			ExplorerMode::Search { scope, .. } => scope.as_ref(),
			ExplorerMode::Browse(_) => None,
		}
	}

	pub fn is_searching(&self) -> bool {
		matches!(self.mode, ExplorerMode::Search { .. })
	}

	/// The folder the search in progress started from, which "This Folder"
	/// searches.
	pub fn search_origin(&self) -> Option<&SdPath> {
		self.search_origin.as_ref().filter(|_| self.is_searching())
	}

	/// The results of the search in progress, once connected.
	pub fn search_source(&self) -> Option<&Entity<SearchSource>> {
		self.search.as_ref()
	}

	/// Search for `query`. From a folder this is a navigation, so back
	/// returns to it, and the search looks in that folder when `in_folder`
	/// and in the whole library otherwise. While searching it only changes
	/// the query, keeping the scope and the history.
	pub fn search(&mut self, query: SharedString, in_folder: bool, cx: &mut Context<Self>) {
		match &mut self.mode {
			ExplorerMode::Search { query: current, .. } => {
				if *current != query {
					*current = query;
					self.moved(cx);
				}
			}
			ExplorerMode::Browse(path) => {
				let scope = in_folder.then(|| path.clone());
				self.search_origin = Some(path.clone());
				self.navigate(ExplorerMode::Search { query, scope }, cx);
			}
		}
	}

	/// Search the folder or the whole library, keeping the query.
	pub fn set_search_scope(&mut self, scope: Option<SdPath>, cx: &mut Context<Self>) {
		if let ExplorerMode::Search { scope: current, .. } = &mut self.mode {
			if *current != scope {
				*current = scope;
				self.moved(cx);
			}
		}
	}

	/// Leave a search for the place it started from. Nothing when not
	/// searching.
	pub fn close_search(&mut self, cx: &mut Context<Self>) {
		if self.is_searching() {
			self.go_back(cx);
		}
	}

	/// The rows of the folder being browsed, once connected.
	pub fn source(&self) -> Option<&Entity<DirSource>> {
		self.source.as_ref()
	}

	pub fn can_go_back(&self) -> bool {
		self.history.can_go_back()
	}

	pub fn can_go_forward(&self) -> bool {
		self.history.can_go_forward()
	}

	/// Whether the folder being browsed has a parent to go up to.
	pub fn can_go_up(&self) -> bool {
		self.path().and_then(parent).is_some()
	}

	/// Read the listing through `link`, and publish where the pane is.
	pub fn connect(&mut self, link: SessionLink, cx: &mut Context<Self>) {
		self.link = Some(link);
		self.moved(cx);
	}

	/// Let go of the library: nothing is listed until the next
	/// [`ExplorerSession::connect`].
	pub fn disconnect(&mut self, cx: &mut Context<Self>) {
		self.link = None;
		self.reopen(cx);
	}

	/// Open the listing again when a view setting was written straight to
	/// the field, as the top bar's sort button does.
	pub fn sync_listing(&mut self, cx: &mut Context<Self>) {
		let stale = self
			.source
			.as_ref()
			.is_some_and(|source| Some(source.read(cx).listing().shape()) != self.shape().as_ref());
		if stale {
			self.reopen(cx);
		}
	}

	/// Go to `mode`, pushing the current place onto the back stack.
	pub fn navigate(&mut self, mode: ExplorerMode, cx: &mut Context<Self>) {
		if self.history.push(&mut self.mode, mode) {
			self.moved(cx);
		}
	}

	pub fn go_back(&mut self, cx: &mut Context<Self>) {
		if self.history.back(&mut self.mode) {
			self.moved(cx);
		}
	}

	pub fn go_forward(&mut self, cx: &mut Context<Self>) {
		if self.history.forward(&mut self.mode) {
			self.moved(cx);
		}
	}

	/// Go to the parent folder, as a navigation.
	pub fn go_up(&mut self, cx: &mut Context<Self>) {
		if let Some(up) = self.path().and_then(parent) {
			self.navigate(ExplorerMode::Browse(up), cx);
		}
	}

	pub fn set_sort(&mut self, sort: DirectorySortBy, cx: &mut Context<Self>) {
		if self.sort != sort {
			self.sort = sort;
			self.reopen(cx);
		}
	}

	pub fn set_folders_first(&mut self, folders_first: bool, cx: &mut Context<Self>) {
		if self.folders_first != folders_first {
			self.folders_first = folders_first;
			self.reopen(cx);
		}
	}

	pub fn set_show_hidden(&mut self, show_hidden: bool, cx: &mut Context<Self>) {
		if self.show_hidden != show_hidden {
			self.show_hidden = show_hidden;
			self.reopen(cx);
		}
	}

	/// The listing the session's place and settings name, if it browses.
	pub fn shape(&self) -> Option<ListingShape> {
		Some(ListingShape {
			path: self.path()?.clone(),
			sort: self.sort,
			folders_first: self.folders_first,
			include_hidden: self.show_hidden,
		})
	}

	fn moved(&mut self, cx: &mut Context<Self>) {
		self.reopen(cx);
		self.publish_focus(cx);
	}

	/// Open the listing again for the current place and settings.
	fn reopen(&mut self, cx: &mut Context<Self>) {
		self.search = match (&self.link, &self.mode) {
			(
				Some(SessionLink {
					search: Some(client),
					library,
					..
				}),
				ExplorerMode::Search { query, scope },
			) => Some(SearchSource::open(
				query.clone(),
				match scope {
					Some(path) => SearchScope::Path { path: path.clone() },
					None => SearchScope::Library,
				},
				*library,
				client.clone(),
				cx,
			)),
			_ => None,
		};
		self.source = match (&self.link, self.shape()) {
			(Some(link), Some(shape)) => Some(DirSource::open(
				shape,
				link.paging,
				link.library,
				link.explorer.clone(),
				link.events.as_ref().map(|subscribe| subscribe()),
				cx,
			)),
			_ => None,
		};
		cx.notify();
	}

	fn publish_focus(&self, cx: &App) {
		let (Some(link), Some(FocusPublisher(publish))) =
			(&self.link, cx.try_global::<FocusPublisher>())
		else {
			return;
		};
		// A search publishes its input and no folder.
		let search = match &self.mode {
			ExplorerMode::Search { query, scope } => Some(FileSearchInput {
				query: query.to_string(),
				scope: match scope {
					Some(path) => SearchScope::Path { path: path.clone() },
					None => SearchScope::Library,
				},
				filters: SearchFilters::default(),
			}),
			ExplorerMode::Browse(_) => None,
		};
		publish(SetNavigationFocusInput {
			group: link.group.clone(),
			path: self.path().cloned(),
			search,
			library_id: Some(link.library),
			origin: Some(FOCUS_ORIGIN.into()),
		});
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

#[cfg(test)]
mod tests {
	use std::sync::Mutex;

	use gpui::{AppContext as _, TestAppContext};
	use sd_native_services::memory::{file, local, MemoryClient};
	use sd_native_services::wire::{EntryKind, LibraryInfo};

	use super::*;
	use crate::RowSource as _;

	const LIBRARY: Uuid = Uuid::from_u128(0xa);

	#[test]
	fn opens_with_react_defaults() {
		let session = ExplorerSession::new(ExplorerMode::Browse(local("/")));
		assert_eq!(session.view_mode, ViewMode::Grid);
		assert_eq!(session.sort, DirectorySortBy::Name);
		assert_eq!(session.grid_size, px(120.0));
		assert!(!session.folders_first);
		assert!(!session.show_hidden);
		assert_eq!(session.path(), Some(&local("/")));
	}

	fn names(source: &Entity<DirSource>, cx: &mut TestAppContext) -> Vec<String> {
		source.read_with(cx, |source, _| {
			(0..source.len())
				.filter_map(|i| source.row(i).map(|row| row.name.to_string()))
				.collect()
		})
	}

	#[gpui::test]
	fn browses_back_forward_and_up_publishing_focus(cx: &mut TestAppContext) {
		crate::adapters::dir::install_test_runtime(cx);
		let memory = MemoryClient::online(vec![LibraryInfo {
			id: LIBRARY,
			name: "Demo".into(),
		}]);
		let home = local("/Users/me");
		let docs = local("/Users/me/Documents");
		memory.set_folder(
			home.clone(),
			vec![
				file(&home, "b.txt", EntryKind::File),
				file(&home, "Documents", EntryKind::Directory),
			],
		);
		memory.set_folder(docs.clone(), vec![file(&docs, "cv.pdf", EntryKind::File)]);
		memory.set_folder(
			local("/Users"),
			vec![file(&local("/Users"), "me", EntryKind::Directory)],
		);
		let published = Arc::new(Mutex::new(Vec::new()));
		let record = published.clone();
		cx.update(|cx| {
			cx.set_global(FocusPublisher(Arc::new(move |input| {
				record.lock().unwrap().push(input);
			})))
		});
		let memory = Arc::new(memory);
		let link = SessionLink {
			library: LIBRARY,
			explorer: memory.clone(),
			search: Some(memory),
			events: None,
			group: Some("window-1".into()),
			paging: Paging::Paged,
		};
		let session = cx.new(|_| ExplorerSession::new(ExplorerMode::Browse(home.clone())));
		session.update(cx, |session, cx| session.connect(link, cx));
		cx.run_until_parked();
		let source = session.read_with(cx, |s, _| s.source().cloned()).unwrap();
		assert_eq!(names(&source, cx), ["Documents", "b.txt"]);

		// Folders first goes to the daemon.
		session.update(cx, |session, cx| session.set_folders_first(true, cx));
		cx.run_until_parked();
		let source = session.read_with(cx, |s, _| s.source().cloned()).unwrap();
		assert_eq!(names(&source, cx), ["Documents", "b.txt"]);

		session.update(cx, |s, cx| {
			s.navigate(ExplorerMode::Browse(docs.clone()), cx)
		});
		cx.run_until_parked();
		let source = session.read_with(cx, |s, _| s.source().cloned()).unwrap();
		assert_eq!(names(&source, cx), ["cv.pdf"]);

		session.update(cx, |s, cx| s.go_back(cx));
		assert_eq!(
			session.read_with(cx, |s, _| s.path().cloned()),
			Some(home.clone())
		);
		session.update(cx, |s, cx| s.go_forward(cx));
		assert_eq!(
			session.read_with(cx, |s, _| s.path().cloned()),
			Some(docs.clone())
		);
		session.update(cx, |s, cx| {
			s.go_up(cx);
			s.go_up(cx);
		});
		cx.run_until_parked();
		assert_eq!(
			session.read_with(cx, |s, _| s.path().cloned()),
			Some(local("/Users"))
		);
		let source = session.read_with(cx, |s, _| s.source().cloned()).unwrap();
		assert_eq!(names(&source, cx), ["me"]);
		assert!(session.read_with(cx, |s, _| s.can_go_back()));

		// A search serves no folder rows and publishes a null path.
		session.update(cx, |s, cx| s.search("cat".into(), true, cx));
		assert!(session.read_with(cx, |s, _| s.source().is_none()));
		assert!(session.read_with(cx, |s, _| s.search_source().is_some()));

		let published = published.lock().unwrap();
		let paths: Vec<Option<SdPath>> = published.iter().map(|p| p.path.clone()).collect();
		assert_eq!(
			paths,
			[
				Some(home.clone()),
				Some(docs.clone()),
				Some(home),
				Some(docs),
				Some(local("/Users/me")),
				Some(local("/Users")),
				None,
			]
		);
		assert!(published
			.iter()
			.all(|p| p.group.as_deref() == Some("window-1")
				&& p.library_id == Some(LIBRARY)
				&& p.origin.as_deref() == Some(FOCUS_ORIGIN)));
	}

	#[gpui::test]
	fn searching_keeps_one_history_entry_and_close_returns(cx: &mut TestAppContext) {
		crate::adapters::dir::install_test_runtime(cx);
		let memory = MemoryClient::online(vec![LibraryInfo {
			id: LIBRARY,
			name: "Demo".into(),
		}]);
		let home = local("/Users/me");
		memory.set_folder(home.clone(), vec![file(&home, "cat.jpg", EntryKind::File)]);
		let memory = Arc::new(memory);
		let link = SessionLink {
			library: LIBRARY,
			explorer: memory.clone(),
			search: Some(memory),
			events: None,
			group: None,
			paging: Paging::Paged,
		};
		let session = cx.new(|_| ExplorerSession::new(ExplorerMode::Browse(home.clone())));
		session.update(cx, |s, cx| s.connect(link, cx));
		cx.run_until_parked();

		session.update(cx, |s, cx| s.search("ca".into(), true, cx));
		session.update(cx, |s, cx| s.search("cat".into(), true, cx));
		cx.run_until_parked();
		session.read_with(cx, |s, cx| {
			assert_eq!(s.search_query().map(|q| q.as_ref()), Some("cat"));
			assert_eq!(s.search_scope(), Some(&home));
			assert!(s.source().is_none());
			assert_eq!(s.search_source().unwrap().read(cx).len(), 1);
		});

		session.update(cx, |s, cx| s.set_search_scope(None, cx));
		cx.run_until_parked();
		session.read_with(cx, |s, _| assert_eq!(s.search_scope(), None));

		// One entry was pushed, so closing returns to the folder.
		session.update(cx, |s, cx| s.close_search(cx));
		cx.run_until_parked();
		session.read_with(cx, |s, _| {
			assert_eq!(s.path(), Some(&home));
			assert!(s.search_source().is_none());
			assert!(s.source().is_some());
			assert!(!s.can_go_back());
		});
	}
}
