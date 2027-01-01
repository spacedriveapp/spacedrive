//! What the pane shows while the session searches: a bar with the scope
//! toggle and the result count (`SearchToolbar.tsx`, scope only), over the
//! list view on the session's [`SearchSource`]. Results come in the daemon's
//! relevance order, so the list's sort headers do not reorder them.
//!
//! Opening a result navigates the session: a folder opens, a file's folder
//! opens. Either ends the search (R-SRCH-5).

use gpui::{
	div, px, App, AppContext as _, ClickEvent, Context, Entity, InteractiveElement as _,
	IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
	Styled as _, Subscription, Window,
};

use sd_native_model::adapters::search::SearchSource;
use sd_native_model::{ExplorerMode, ExplorerSession, RowId, RowSource as _, Selection};
use sd_native_services::wire::SdPath;
use sd_native_theme::ActiveTheme as _;

use sd_native_model::ViewMode;

use crate::grid::{GridEvent, GridView};
use crate::list::{ListEvent, ListView};
use crate::surface::{Surface, SurfaceSource};

/// The views of one [`SearchSource`], and what keeps them live.
struct Shown {
	source: Entity<SearchSource>,
	list: Entity<ListView<SearchSource>>,
	grid: Entity<GridView<SearchSource>>,
	_list_events: Subscription,
	_grid_events: Subscription,
	_source: Subscription,
}

pub struct SearchResults {
	session: Entity<ExplorerSession>,
	pub(crate) selection: Entity<Selection>,
	shown: Option<Shown>,
	_session: Subscription,
}

impl SearchResults {
	pub fn build(session: Entity<ExplorerSession>, cx: &mut App) -> Entity<SearchResults> {
		cx.new(|cx| {
			let _session = cx.observe(&session, |this: &mut SearchResults, _, cx| this.sync(cx));
			let selection = cx.new(|_| Selection::default());
			let mut results = SearchResults {
				session,
				selection,
				shown: None,
				_session,
			};
			results.sync(cx);
			results
		})
	}

	/// Follow the session's search: a new query or scope is a new source, and
	/// so a new list scrolled to the top.
	fn sync(&mut self, cx: &mut Context<Self>) {
		let source = self.session.read(cx).search_source().cloned();
		if self.shown.as_ref().map(|shown| &shown.source) == source.as_ref() {
			cx.notify();
			return;
		}
		self.shown = source.map(|source| {
			self.selection.update(cx, |selection, cx| {
				selection.clear();
				cx.notify();
			});
			let list = cx.new(|cx| ListView::new(source.clone(), self.selection.clone(), cx));
			let _list_events = cx.subscribe(
				&list,
				|this: &mut SearchResults, _, event: &ListEvent, cx| {
					if let ListEvent::Open(id) = event {
						this.open(*id, cx);
					}
				},
			);
			let grid = cx.new(|cx| {
				GridView::new(
					source.clone(),
					self.session.clone(),
					self.selection.clone(),
					cx,
				)
			});
			let _grid_events = cx.subscribe(
				&grid,
				|this: &mut SearchResults, _, event: &GridEvent, cx| {
					if let GridEvent::Open(id) = event {
						this.open(*id, cx);
					}
				},
			);
			// The header shows the count, which changes as pages answer.
			let _source = cx.observe(&source, |_, _, cx| cx.notify());
			Shown {
				source,
				list,
				grid,
				_list_events,
				_grid_events,
				_source,
			}
		});
		cx.notify();
	}

	/// The results on screen in `view`, once there is a search.
	pub(crate) fn surface(&self, view: ViewMode, cx: &App) -> Option<Surface> {
		let shown = self.shown.as_ref()?;
		let (geometry, scroll): (Box<dyn crate::ViewGeometry>, _) = match view {
			ViewMode::List => {
				let list = shown.list.read(cx);
				(Box::new(list.geometry(cx)), list.scroll_handle())
			}
			ViewMode::Grid => {
				let grid = shown.grid.read(cx);
				(Box::new(grid.geometry()), grid.scroll_handle())
			}
		};
		Some(Surface {
			source: SurfaceSource::Search(shown.source.clone()),
			selection: self.selection.clone(),
			geometry,
			scroll,
		})
	}

	/// Go to a result: into a folder, or to the folder holding a file.
	fn open(&mut self, id: RowId, cx: &mut Context<Self>) {
		let Some(shown) = &self.shown else {
			return;
		};
		let target = {
			let source = shown.source.read(cx);
			let Some(row) = source.locate(id).and_then(|index| source.row(index)) else {
				return;
			};
			if row.is_dir {
				Some(row.sd_path.clone())
			} else {
				parent(&row.sd_path)
			}
		};
		if let Some(path) = target {
			self.session.update(cx, |session, cx| {
				session.navigate(ExplorerMode::Browse(path), cx)
			});
		}
	}

	fn scope_button(
		&self,
		id: &'static str,
		label: &'static str,
		active: bool,
		scope: Option<SdPath>,
		cx: &mut Context<Self>,
	) -> impl IntoElement {
		let theme = cx.theme();
		let (ink, fill) = if active {
			(theme.ink, theme.app_overlay)
		} else {
			(theme.ink_dull, gpui::transparent_black())
		};
		div()
			.id(id)
			.h(px(28.0))
			.px(px(10.0))
			.flex()
			.items_center()
			.rounded_full()
			.cursor_pointer()
			.text_size(theme.text_xs)
			.text_color(ink)
			.bg(fill)
			.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
				let scope = scope.clone();
				this.session
					.update(cx, |session, cx| session.set_search_scope(scope, cx));
			}))
			.child(label)
	}
}

/// `1,234`, as `toLocaleString` writes it in English.
fn thousands(n: usize) -> String {
	let digits = n.to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3);
	for (i, ch) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(ch);
	}
	out
}

/// The count text: "12 results", "1,000+ results" when the daemon capped its
/// scan, and so on.
pub fn count_label(total: usize, exact: bool, loading: bool) -> SharedString {
	if loading {
		return "Searching...".into();
	}
	let plus = if exact { "" } else { "+" };
	let noun = if total == 1 && exact {
		"result"
	} else {
		"results"
	};
	format!("{}{plus} {noun}", thousands(total)).into()
}

/// The folder holding `path`, when it names a place on disk.
fn parent(path: &SdPath) -> Option<SdPath> {
	match path {
		SdPath::Physical { device_slug, path } => Some(SdPath::Physical {
			device_slug: device_slug.clone(),
			path: path.parent()?.to_path_buf(),
		}),
		_ => None,
	}
}

impl Render for SearchResults {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let session = self.session.read(cx);
		let origin = session.search_origin().cloned();
		let in_folder = session.search_scope().is_some();
		let theme = cx.theme();
		let (ink_faint, line, text_xs, ink_dull) = (
			theme.ink_faint,
			theme.app_line,
			theme.text_xs,
			theme.ink_dull,
		);

		let status: SharedString = match &self.shown {
			Some(shown) => {
				let source = shown.source.read(cx);
				match source.error() {
					Some(error) => format!("Search failed: {error}").into(),
					None => count_label(source.total(), source.is_exact(), source.is_loading()),
				}
			}
			None => SharedString::default(),
		};
		let empty = self.shown.as_ref().is_some_and(|shown| {
			let source = shown.source.read(cx);
			!source.is_loading() && source.total() == 0 && source.error().is_none()
		});

		let mut bar = div()
			.flex()
			.flex_row()
			.flex_wrap()
			.items_center()
			.gap(px(8.0))
			.px(px(12.0))
			.py(px(6.0))
			.border_b_1()
			.border_color(line.opacity(0.5));
		if let Some(origin) = origin {
			bar = bar.child(self.scope_button(
				"scope-folder",
				"This Folder",
				in_folder,
				Some(origin),
				cx,
			));
		}
		bar = bar
			.child(self.scope_button("scope-library", "Library", !in_folder, None, cx))
			.child(div().flex_1())
			.child(div().text_size(text_xs).text_color(ink_faint).child(status));

		let body = match &self.shown {
			Some(shown) if !empty => {
				let view = match self.session.read(cx).view_mode {
					ViewMode::List => shown.list.clone().into_any_element(),
					ViewMode::Grid => shown.grid.clone().into_any_element(),
				};
				div().flex_1().min_h_0().child(view)
			}
			_ => div()
				.flex_1()
				.flex()
				.items_center()
				.justify_center()
				.text_size(theme_text(cx))
				.text_color(ink_dull)
				.child(if empty { "No results" } else { "" }),
		};
		div().size_full().flex().flex_col().child(bar).child(body)
	}
}

fn theme_text(cx: &App) -> gpui::Pixels {
	cx.theme().text_sm
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn counts_read_like_react() {
		assert_eq!(count_label(1, true, false), "1 result");
		assert_eq!(count_label(0, true, false), "0 results");
		assert_eq!(count_label(1234, true, false), "1,234 results");
		assert_eq!(count_label(1000, false, false), "1,000+ results");
		assert_eq!(count_label(0, true, true), "Searching...");
	}

	#[gpui::test]
	fn opening_a_result_navigates(cx: &mut gpui::TestAppContext) {
		use std::sync::Arc;

		use sd_native_model::session::SessionLink;
		use sd_native_services::memory::{file, local, MemoryClient};
		use sd_native_services::wire::{EntryKind, LibraryInfo};

		crate::search::install_test_runtime(cx);
		let library = uuid::Uuid::from_u128(0xa);
		let memory = MemoryClient::online(vec![LibraryInfo {
			id: library,
			name: "Demo".into(),
		}]);
		let home = local("/Users/me");
		let docs = local("/Users/me/Documents");
		memory.set_folder(
			home.clone(),
			vec![
				file(&home, "Documents", EntryKind::Directory),
				file(&home, "Docs.txt", EntryKind::File),
			],
		);
		memory.set_folder(docs.clone(), vec![file(&docs, "cv.pdf", EntryKind::File)]);
		let memory = Arc::new(memory);
		let session = cx.new(|_| ExplorerSession::new(ExplorerMode::Browse(home.clone())));
		session.update(cx, |session, cx| {
			session.connect(
				SessionLink {
					library,
					explorer: memory.clone(),
					search: Some(memory),
					events: None,
					group: None,
					paging: sd_native_model::adapters::dir::Paging::Paged,
				},
				cx,
			)
		});
		let results = cx.update(|cx| SearchResults::build(session.clone(), cx));
		session.update(cx, |session, cx| session.search("doc".into(), true, cx));
		cx.run_until_parked();

		// A file result opens the folder that holds it, ending the search.
		let id = results.read_with(cx, |results, cx| {
			let source = results.shown.as_ref().expect("a list").source.read(cx);
			(0..source.len())
				.filter_map(|i| source.row(i))
				.find(|row| !row.is_dir)
				.map(|row| row.id)
				.expect("a file")
		});
		results.update(cx, |results, cx| results.open(id, cx));
		cx.run_until_parked();
		session.read_with(cx, |session, _| {
			assert_eq!(session.path(), Some(&home));
			assert!(!session.is_searching());
		});
		results.read_with(cx, |results, _| assert!(results.shown.is_none()));

		// A folder result opens the folder.
		session.update(cx, |session, cx| session.search("doc".into(), true, cx));
		cx.run_until_parked();
		let id = results.read_with(cx, |results, cx| {
			let source = results.shown.as_ref().expect("a list").source.read(cx);
			(0..source.len())
				.filter_map(|i| source.row(i))
				.find(|row| row.is_dir)
				.map(|row| row.id)
				.expect("a folder")
		});
		results.update(cx, |results, cx| results.open(id, cx));
		cx.run_until_parked();
		session.read_with(cx, |session, _| assert_eq!(session.path(), Some(&docs)));
	}
}
