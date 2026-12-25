//! The search field in the top bar slot: a 32 px circle button that widens
//! to a 256 px field over 0.2 s (`ExpandableSearchButton.tsx:33-110`,
//! `search.md` R-SRCH-1). It focuses when it opens, collapses on blur while
//! empty, and drives the window's [`ExplorerSession`] into and out of search
//! mode as the text changes.

use std::collections::HashMap;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
	div, ease_out_quint, px, Animation, AnimationExt as _, App, AppContext as _, ClickEvent,
	Context, Entity, EventEmitter, Global, InteractiveElement as _, IntoElement,
	ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
	WeakEntity, Window, WindowId,
};

use sd_native_model::ExplorerSession;
use sd_native_theme::{ActiveTheme as _, Icon};
use sd_native_ui::{
	Button, ButtonRounding, ButtonSize, Glyph, InputSize, InputVariant, TextInput, TextInputEvent,
};

use super::query;
use crate::actions::Find;

/// The collapsed width: the circle button.
const COLLAPSED: f32 = 32.0;
/// The expanded width, `w-64`.
const EXPANDED: f32 = 256.0;
/// `transition={{ duration: 0.2 }}`
const WIDEN: Duration = Duration::from_millis(200);

/// What the field tells the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchFieldEvent {
	/// The field opened or closed.
	Expanded(bool),
}

impl EventEmitter<SearchFieldEvent> for SearchField {}

pub struct SearchField {
	session: Entity<ExplorerSession>,
	/// Made when the field first opens, as it needs the window.
	input: Option<Entity<TextInput>>,
	expanded: bool,
	/// Counts opens and closes, so each widening runs its own animation.
	epoch: usize,
	/// This field put the session into search mode.
	applied: bool,
	debounce: Option<Task<()>>,
	_session: Subscription,
	_input: Option<Subscription>,
}

impl SearchField {
	pub fn build(session: Entity<ExplorerSession>, cx: &mut App) -> Entity<SearchField> {
		cx.new(|cx| SearchField::new(session, cx))
	}

	pub fn new(session: Entity<ExplorerSession>, cx: &mut Context<Self>) -> Self {
		// Going somewhere else, back or forward, closes search (R-SRCH-5).
		let observed = cx.observe(&session, |this, session, cx| {
			if this.applied && !session.read(cx).is_searching() {
				this.reset(cx);
			}
		});
		SearchField {
			session,
			input: None,
			expanded: false,
			epoch: 0,
			applied: false,
			debounce: None,
			_session: observed,
			_input: None,
		}
	}

	pub fn is_expanded(&self) -> bool {
		self.expanded
	}

	/// What is typed.
	pub fn text<'a>(&'a self, cx: &'a App) -> &'a str {
		self.input
			.as_ref()
			.map_or("", |input| input.read(cx).text())
	}

	/// Widen the field and focus it, as the button and ⌘F do.
	pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let input = self.ensure_input(window, cx);
		let in_folder = self.session.read(cx).path().is_some();
		input.update(cx, |input, cx| {
			input.set_placeholder(
				if in_folder {
					"Search in current folder..."
				} else {
					"Search..."
				},
				cx,
			);
			input.select_all(cx);
		});
		if !self.expanded {
			self.expanded = true;
			self.epoch += 1;
			cx.emit(SearchFieldEvent::Expanded(true));
		}
		input.update(cx, |input, cx| input.focus(window, cx));
		cx.notify();
	}

	/// Open with `text` typed, as a scene shows it.
	#[cfg(feature = "preview")]
	pub fn preview_open(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
		self.open(window, cx);
		if let Some(input) = &self.input {
			input.update(cx, |input, cx| input.set_text(text, cx));
		}
		self.applied = true;
	}

	/// Escape, or the window navigating away: empty the field, return to
	/// the folder, collapse (R-SRCH-5).
	pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if self
			.input
			.as_ref()
			.is_some_and(|i| i.read(cx).is_focused(window))
		{
			window.blur();
		}
		self.debounce = None;
		if let Some(input) = &self.input {
			input.update(cx, |input, cx| input.set_text("", cx));
		}
		if std::mem::take(&mut self.applied) {
			self.session
				.update(cx, |session, cx| session.close_search(cx));
		}
		self.collapse(cx);
	}

	/// The clear button: empty the text, keep the field open and focused.
	fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if let Some(input) = self.input.clone() {
			input.update(cx, |input, cx| input.set_text("", cx));
			input.update(cx, |input, cx| input.focus(window, cx));
		}
		self.debounce = None;
		self.apply(cx);
		cx.notify();
	}

	fn ensure_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextInput> {
		if let Some(input) = &self.input {
			return input.clone();
		}
		let input = cx.new(|cx| {
			TextInput::new(window, cx)
				.with_size(InputSize::Sm)
				.with_variant(InputVariant::Transparent)
		});
		self._input = Some(cx.subscribe_in(
			&input,
			window,
			|this: &mut SearchField, _, event: &TextInputEvent, window, cx| match event {
				TextInputEvent::Changed => this.typed(cx),
				TextInputEvent::Confirm => {
					this.debounce = None;
					this.apply(cx);
				}
				TextInputEvent::Cancel => this.close(window, cx),
				TextInputEvent::Blur => {
					if this.expanded && this.text(cx).is_empty() {
						this.collapse(cx);
					}
				}
			},
		));
		self.input = Some(input.clone());
		input
	}

	/// The text changed: under two characters applies now, else after the
	/// debounce.
	fn typed(&mut self, cx: &mut Context<Self>) {
		if query::effective(self.text(cx)).is_none() {
			self.debounce = None;
			self.apply(cx);
			return;
		}
		self.debounce = Some(cx.spawn(async move |this, cx| {
			cx.background_executor().timer(query::DEBOUNCE).await;
			this.update(cx, |this, cx| {
				this.debounce = None;
				this.apply(cx);
			})
			.ok();
		}));
	}

	/// Search for the text, or leave search when it is too short.
	fn apply(&mut self, cx: &mut Context<Self>) {
		match query::effective(self.text(cx)) {
			Some(query) => {
				self.applied = true;
				self.session
					.update(cx, |session, cx| session.search(query, true, cx));
			}
			None => {
				if std::mem::take(&mut self.applied) {
					self.session
						.update(cx, |session, cx| session.close_search(cx));
				}
			}
		}
	}

	/// The session left search without us: empty and collapse.
	fn reset(&mut self, cx: &mut Context<Self>) {
		self.applied = false;
		self.debounce = None;
		if let Some(input) = &self.input {
			input.update(cx, |input, cx| input.set_text("", cx));
		}
		self.collapse(cx);
	}

	fn collapse(&mut self, cx: &mut Context<Self>) {
		if self.expanded {
			self.expanded = false;
			self.epoch += 1;
			cx.emit(SearchFieldEvent::Expanded(false));
		}
		cx.notify();
	}
}

impl Render for SearchField {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		// ⌘F finds this window's field here.
		let me = cx.weak_entity();
		cx.default_global::<Fields>()
			.0
			.insert(window.window_handle().window_id(), me);

		let theme = cx.theme();
		let (from, to) = if self.expanded {
			(COLLAPSED, EXPANDED)
		} else {
			(EXPANDED, COLLAPSED)
		};
		let body = match (&self.input, self.expanded) {
			(Some(input), true) => {
				let has_text = !self.text(cx).is_empty();
				div()
					.w(px(EXPANDED))
					.h(px(COLLAPSED))
					.flex()
					.flex_row()
					.items_center()
					.gap_1()
					.px_2()
					.rounded_full()
					.border_1()
					.border_color(theme.app_line)
					.bg(theme.app_dark_box)
					.child(
						Glyph::new(Icon::MagnifyingGlass)
							.size(px(14.0))
							.color(theme.ink_faint),
					)
					.child(div().flex_1().min_w_0().child(input.clone()))
					.when(has_text, |bar| {
						bar.child(
							div()
								.id("search-clear")
								.flex_none()
								.cursor_pointer()
								.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
									this.clear(window, cx)
								}))
								.child(Glyph::new(Icon::X).size(px(12.0)).color(theme.ink_faint)),
						)
					})
					.into_any_element()
			}
			_ => Button::icon_only("search", Icon::MagnifyingGlass)
				.size(ButtonSize::Icon)
				.rounding(ButtonRounding::Full)
				.on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open(window, cx)))
				.into_any_element(),
		};
		let field = div()
			.id("search-field")
			.h(px(COLLAPSED))
			.flex_none()
			.overflow_hidden()
			.child(body);
		if self.epoch == 0 {
			return field.w(px(COLLAPSED)).into_any_element();
		}
		field
			.with_animation(
				("search-width", self.epoch),
				Animation::new(WIDEN).with_easing(ease_out_quint()),
				move |field, t| field.w(px(from + (to - from) * t)),
			)
			.into_any_element()
	}
}

/// Each window's search field, so ⌘F opens the one in the window it is
/// pressed in.
#[derive(Default)]
struct Fields(HashMap<WindowId, WeakEntity<SearchField>>);

impl Global for Fields {}

pub(super) fn register(cx: &mut App) {
	cx.default_global::<Fields>();
	cx.on_action(|_: &Find, cx| {
		let Some(window) = cx.active_window() else {
			return;
		};
		let field = cx
			.try_global::<Fields>()
			.and_then(|fields| fields.0.get(&window.window_id()))
			.and_then(WeakEntity::upgrade);
		let Some(field) = field else {
			return;
		};
		// The window is mid-dispatch now; open once it is free.
		cx.defer(move |cx| {
			window
				.update(cx, |_, window, cx| {
					field.update(cx, |field, cx| field.open(window, cx))
				})
				.ok();
		});
	});
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use gpui::{TestAppContext, VisualTestContext};
	use sd_native_model::adapters::dir::Paging;
	use sd_native_model::session::SessionLink;
	use sd_native_model::{ExplorerMode, RowSource as _};
	use sd_native_services::memory::{file, local, MemoryClient};
	use sd_native_services::wire::{EntryKind, LibraryInfo};
	use uuid::Uuid;

	use super::*;

	const LIBRARY: Uuid = Uuid::from_u128(0xa);

	struct Fixture {
		session: Entity<ExplorerSession>,
		field: Entity<SearchField>,
		cx: VisualTestContext,
	}

	fn fixture(cx: &mut TestAppContext) -> Fixture {
		crate::search::install_test_runtime(cx);
		let memory = MemoryClient::online(vec![LibraryInfo {
			id: LIBRARY,
			name: "Demo".into(),
		}]);
		let home = local("/Users/me");
		let docs = local("/Users/me/Documents");
		memory.set_folder(
			home.clone(),
			vec![
				file(&home, "cat.jpg", EntryKind::File),
				file(&home, "Documents", EntryKind::Directory),
			],
		);
		memory.set_folder(
			docs.clone(),
			vec![file(&docs, "cat-notes.txt", EntryKind::File)],
		);
		let memory = Arc::new(memory);
		let session = cx.new(|_| ExplorerSession::new(ExplorerMode::Browse(home)));
		session.update(cx, |session, cx| {
			session.connect(
				SessionLink {
					library: LIBRARY,
					explorer: memory.clone(),
					search: Some(memory),
					events: None,
					group: None,
					paging: Paging::Paged,
				},
				cx,
			)
		});
		cx.update(|cx| cx.set_global(sd_native_theme::Theme::dark()));
		let (field, vcx) = cx.add_window_view({
			let session = session.clone();
			|_, cx| SearchField::new(session, cx)
		});
		Fixture {
			session,
			field,
			cx: vcx.clone(),
		}
	}

	impl Fixture {
		fn open(&mut self) {
			let field = self.field.clone();
			self.cx
				.update(|window, cx| field.update(cx, |f, cx| f.open(window, cx)));
		}

		fn type_text(&mut self, text: &str) {
			let field = self.field.clone();
			let text = text.to_owned();
			self.cx.update(|_, cx| {
				field.update(cx, |field, cx| {
					let input = field.input.clone().expect("opened");
					input.update(cx, |input, cx| input.set_text(text, cx));
					field.typed(cx);
				})
			});
		}

		fn searching(&mut self) -> Option<String> {
			self.session
				.read_with(&self.cx, |s, _| s.search_query().map(|q| q.to_string()))
		}
	}

	#[gpui::test]
	fn typing_searches_after_the_pause_and_two_characters(cx: &mut TestAppContext) {
		let mut f = fixture(cx);
		f.open();
		assert!(f.field.read_with(&f.cx, |field, _| field.is_expanded()));

		// One character is no search.
		f.type_text("c");
		cx.executor().advance_clock(query::DEBOUNCE);
		cx.run_until_parked();
		assert_eq!(f.searching(), None);

		// Two wait for the pause.
		f.type_text("ca");
		cx.executor().advance_clock(query::DEBOUNCE / 2);
		cx.run_until_parked();
		assert_eq!(f.searching(), None);
		f.type_text("cat");
		cx.executor()
			.advance_clock(query::DEBOUNCE / 2 + Duration::from_millis(1));
		cx.run_until_parked();
		assert_eq!(f.searching(), None, "typing restarts the pause");
		cx.executor().advance_clock(query::DEBOUNCE);
		cx.run_until_parked();
		assert_eq!(f.searching().as_deref(), Some("cat"));

		// The results are what the daemon found in this folder.
		let source = f
			.session
			.read_with(&f.cx, |s, _| s.search_source().cloned())
			.expect("searching");
		let names: Vec<String> = source.read_with(&f.cx, |source, _| {
			(0..source.len())
				.filter_map(|i| source.row(i).map(|row| row.name.to_string()))
				.collect()
		});
		assert_eq!(names, ["cat-notes.txt", "cat.jpg"]);

		// Back under two characters leaves search at once, field still open.
		f.type_text("c");
		cx.run_until_parked();
		assert_eq!(f.searching(), None);
		assert!(f.field.read_with(&f.cx, |field, _| field.is_expanded()));
	}

	#[gpui::test]
	fn escape_closes_and_returns_to_the_folder(cx: &mut TestAppContext) {
		let mut f = fixture(cx);
		f.open();
		f.type_text("cat");
		cx.executor().advance_clock(query::DEBOUNCE);
		cx.run_until_parked();
		assert!(f.searching().is_some());

		let field = f.field.clone();
		f.cx.update(|window, cx| field.update(cx, |field, cx| field.close(window, cx)));
		cx.run_until_parked();
		assert_eq!(f.searching(), None);
		f.session.read_with(&f.cx, |s, _| {
			assert_eq!(s.path(), Some(&local("/Users/me")));
		});
		f.field.read_with(&f.cx, |field, cx| {
			assert!(!field.is_expanded());
			assert_eq!(field.text(cx), "");
		});
	}

	#[gpui::test]
	fn navigating_away_closes_the_field(cx: &mut TestAppContext) {
		let mut f = fixture(cx);
		f.open();
		f.type_text("cat");
		cx.executor().advance_clock(query::DEBOUNCE);
		cx.run_until_parked();

		// Opening a result: the session goes to a folder.
		let docs = local("/Users/me/Documents");
		f.session.update(&mut f.cx, |s, cx| {
			s.navigate(ExplorerMode::Browse(docs), cx)
		});
		cx.run_until_parked();
		f.field.read_with(&f.cx, |field, cx| {
			assert!(!field.is_expanded());
			assert_eq!(field.text(cx), "");
		});
	}
}
