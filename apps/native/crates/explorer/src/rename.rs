//! Inline rename, React's `InlineNameEdit`
//! (`routes/explorer/components/InlineNameEdit.tsx@723724b`, R-FOP-8 to
//! R-FOP-13): a transparent [`TextInput`] over the name in a list row or a
//! grid card. The field holds the name without its extension, which shows
//! after it, dimmed, and opens with the whole stem selected.
//!
//! Enter commits, Escape cancels, and losing focus commits (the ITEM-9
//! verdict, as Finder does; React cancels, G-FOP-6). An empty or unchanged
//! name cancels. The field reports what to do as a [`RenameEvent`]; the pane
//! sends `files.rename` and keeps the field open if the daemon refuses
//! (R-FOP-11).

use gpui::prelude::*;
use gpui::{div, px, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Window};

use sd_native_model::{Row, RowId};
use sd_native_theme::ActiveTheme as _;
use sd_native_ui::{InputSize, InputVariant, TextInput, TextInputEvent};

use crate::ops::{rename_outcome, stem, RenameOutcome};

/// What the field asks of the pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameEvent {
	/// Rename the row to this full name.
	Commit { row: RowId, new_name: String },
	/// End rename mode without renaming.
	Cancel,
	/// A name the daemon would refuse; the field stays open.
	Invalid(&'static str),
}

pub struct RenameField {
	row: Row,
	input: Entity<TextInput>,
	/// A rename is in flight: the field is dimmed and ignores commits.
	saving: bool,
	/// The field has answered; later blurs are ignored.
	done: bool,
	_subscription: gpui::Subscription,
}

impl EventEmitter<RenameEvent> for RenameField {}

impl Focusable for RenameField {
	fn focus_handle(&self, cx: &App) -> FocusHandle {
		self.input.focus_handle(cx)
	}
}

impl RenameField {
	/// A field for `row`, focused with its stem selected.
	pub fn new(row: Row, window: &mut Window, cx: &mut Context<Self>) -> Self {
		let text = stem(&row.name, row.ext.as_deref()).to_string();
		let input = cx.new(|cx| {
			TextInput::new(window, cx)
				.with_text(text)
				.with_size(InputSize::Xs)
				.with_variant(InputVariant::Transparent)
		});
		input.update(cx, |input, cx| {
			input.select_all(cx);
			input.focus(window, cx);
		});
		let subscription =
			cx.subscribe(&input, |field, _, event: &TextInputEvent, cx| match event {
				TextInputEvent::Confirm | TextInputEvent::Blur => field.commit(cx),
				TextInputEvent::Cancel => field.cancel(cx),
				TextInputEvent::Changed => {}
			});
		RenameField {
			row,
			input,
			saving: false,
			done: false,
			_subscription: subscription,
		}
	}

	pub fn row_id(&self) -> RowId {
		self.row.id
	}

	pub fn row(&self) -> &Row {
		&self.row
	}

	/// What the field's text commits to.
	pub fn outcome(&self, cx: &App) -> RenameOutcome {
		rename_outcome(
			self.input.read(cx).text(),
			self.row.ext.as_deref(),
			&self.row.name,
		)
	}

	fn commit(&mut self, cx: &mut Context<Self>) {
		if self.done || self.saving {
			return;
		}
		match self.outcome(cx) {
			RenameOutcome::Cancel => self.cancel(cx),
			RenameOutcome::Invalid(why) => cx.emit(RenameEvent::Invalid(why)),
			RenameOutcome::Rename(new_name) => {
				self.saving = true;
				cx.notify();
				cx.emit(RenameEvent::Commit {
					row: self.row.id,
					new_name,
				});
			}
		}
	}

	fn cancel(&mut self, cx: &mut Context<Self>) {
		if self.done {
			return;
		}
		self.done = true;
		cx.emit(RenameEvent::Cancel);
	}

	/// A rename is on its way to the daemon.
	pub fn is_saving(&self) -> bool {
		self.saving
	}

	/// The daemon accepted the rename.
	pub fn finished(&mut self) {
		self.done = true;
	}

	/// The daemon refused: re-enable the field and focus it again for a
	/// correction (R-FOP-11).
	pub fn refused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		self.saving = false;
		self.input.update(cx, |input, cx| input.focus(window, cx));
		cx.notify();
	}
}

impl Render for RenameField {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		div()
			.flex()
			.items_center()
			.min_w(px(60.0))
			.max_w_full()
			.rounded(px(4.0))
			.bg(theme.app_input)
			.border_1()
			.border_color(theme.accent)
			.when(self.saving, |field| field.opacity(0.5))
			// A press in the field stays in the field.
			.on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
			.on_mouse_down(gpui::MouseButton::Right, |_, _, cx| cx.stop_propagation())
			.child(div().flex_1().min_w(px(40.0)).child(self.input.clone()))
			.when_some(
				self.row.ext.clone().filter(|ext| !ext.is_empty()),
				|field, ext| {
					field.child(
						div()
							.flex_none()
							.pr(px(4.0))
							.text_size(theme.text_sm)
							.text_color(theme.ink_dull)
							.child(format!(".{ext}")),
					)
				},
			)
	}
}
