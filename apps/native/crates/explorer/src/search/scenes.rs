//! The search preview scene: the field open with a query beside the results
//! it found, over an in-memory library, so it needs no daemon. Dev only.

use std::sync::Arc;

use gpui::{
	div, px, App, AppContext as _, Entity, IntoElement, ParentElement as _, Render, Styled as _,
	Window,
};

use sd_native_model::adapters::dir::Paging;
use sd_native_model::session::SessionLink;
use sd_native_model::{ExplorerMode, ExplorerSession, ViewMode};
use sd_native_services::memory::{file, local, MemoryClient};
use sd_native_services::wire::{EntryKind, LibraryInfo};
use sd_native_theme::ActiveTheme as _;
use sd_native_ui::scene::{Built, Progress, Scene, SceneEnv};

use super::{SearchField, SearchResults};

pub fn scenes() -> Vec<Scene> {
	vec![
		Scene {
			name: "search-results",
			description:
				"The search field open on \"report\" over its results, with the scope toggle",
			needs_daemon: false,
			build: |_, window, cx| results(window, cx),
		},
		Scene {
			name: "search-live",
			description: "Searching a real library for \"sqlite\" through a real daemon",
			needs_daemon: true,
			build: |env, window, cx| live(env, window, cx),
		},
	]
}

/// The top bar's right end and the results under it.
struct Frame {
	field: Entity<SearchField>,
	results: Entity<SearchResults>,
}

impl Render for Frame {
	fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		div()
			.size_full()
			.flex()
			.flex_col()
			.bg(theme.app)
			.child(
				div()
					.h(px(48.0))
					.flex_none()
					.flex()
					.items_center()
					.justify_end()
					.px(px(12.0))
					.child(self.field.clone()),
			)
			.child(div().flex_1().min_h_0().child(self.results.clone()))
	}
}

fn results(window: &mut Window, cx: &mut App) -> Built {
	// Any id will do; the in-memory client has one library.
	let library = Default::default();
	let memory = MemoryClient::online(vec![LibraryInfo {
		id: library,
		name: "Demo".into(),
	}]);
	let docs = local("/Users/demo/Documents");
	let work = local("/Users/demo/Documents/Work");
	let archive = local("/Users/demo/Archive/2023");
	memory.set_folder(
		docs.clone(),
		vec![
			file(&docs, "Annual report.pdf", EntryKind::File),
			file(&docs, "Reports", EntryKind::Directory),
			file(&docs, "report-draft.md", EntryKind::File),
			file(&docs, "Budget.xlsx", EntryKind::File),
		],
	);
	memory.set_folder(
		work.clone(),
		vec![
			file(&work, "Q3 report.docx", EntryKind::File),
			file(&work, "Q4 report.docx", EntryKind::File),
			file(&work, "report-template.docx", EntryKind::File),
			file(&work, "notes.txt", EntryKind::File),
		],
	);
	memory.set_folder(
		archive.clone(),
		(1..=12)
			.map(|month| {
				file(
					&archive,
					&format!("monthly-report-{month:02}.pdf"),
					EntryKind::File,
				)
			})
			.collect(),
	);
	let memory = Arc::new(memory);
	let session = cx.new(|cx| {
		let mut session = ExplorerSession::new(ExplorerMode::Browse(local("/Users/demo")));
		session.view_mode = ViewMode::List;
		session.connect(
			SessionLink {
				library,
				explorer: memory.clone(),
				search: Some(memory),
				events: None,
				group: None,
				paging: Paging::Paged,
			},
			cx,
		);
		// The scene searches the whole library, so the folder has the
		// results from every folder above.
		session.search("report".into(), false, cx);
		session
	});
	let field = SearchField::build(session.clone(), cx);
	field.update(cx, |field, cx| field.preview_open("report", window, cx));
	let results = SearchResults::build(session, cx);
	Built::still(cx.new(|_| Frame { field, results }))
}

/// A runtime for the live scene's daemon calls, as the app will install.
fn runtime() -> &'static tokio::runtime::Runtime {
	static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
	RUNTIME.get_or_init(|| {
		tokio::runtime::Builder::new_multi_thread()
			.worker_threads(2)
			.enable_all()
			.build()
			.expect("a tokio runtime")
	})
}

/// The real views over the real daemon: search the library for "sqlite".
fn live(env: &SceneEnv, window: &mut Window, cx: &mut App) -> Built {
	use sd_native_model::adapters::dir::DaemonRuntime;
	use sd_native_services::{Client as _, Clients, LiveClient};

	let Some(daemon) = env.daemon.clone() else {
		return failed("the harness gave no daemon", cx);
	};
	let client = Arc::new(LiveClient::new(daemon.socket_addr, daemon.data_dir));
	let library = {
		let client = client.clone();
		runtime().block_on(async move { client.libraries().await.ok()?.into_iter().next() })
	};
	let Some(library) = library else {
		return failed("the daemon has no library", cx);
	};
	let handle = runtime().handle().clone();
	cx.set_global(DaemonRuntime(Arc::new(move |future| {
		handle.spawn(future);
	})));
	let clients = Clients::from_one(client);
	let session = cx.new(|cx| {
		let mut session = ExplorerSession::new(ExplorerMode::Browse(local("/")));
		session.view_mode = ViewMode::List;
		session.connect(
			SessionLink {
				library: library.id,
				explorer: clients.explorer.clone(),
				search: Some(clients.search.clone()),
				events: None,
				group: None,
				paging: Paging::Paged,
			},
			cx,
		);
		session.search("sqlite".into(), false, cx);
		session
	});
	let field = SearchField::build(session.clone(), cx);
	field.update(cx, |field, cx| field.preview_open("sqlite", window, cx));
	let results = SearchResults::build(session.clone(), cx);
	Built {
		view: cx.new(|_| Frame { field, results }).into(),
		focus: None,
		progress: Box::new(move |cx| {
			let session = session.read(cx);
			match session.search_source().map(|source| source.read(cx)) {
				Some(source) if source.error().is_some() => {
					Progress::Failed("the search failed".into())
				}
				Some(source) if !source.is_loading() && source.total() > 0 => Progress::Settled,
				_ => Progress::Waiting("the search results".into()),
			}
		}),
	}
}

/// A blank window for a scene that cannot start.
struct Blank;

impl Render for Blank {
	fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
		div()
	}
}

fn failed(reason: &'static str, cx: &mut App) -> Built {
	Built {
		view: cx.new(|_| Blank).into(),
		focus: None,
		progress: Box::new(move |_| Progress::Failed(reason.into())),
	}
}
