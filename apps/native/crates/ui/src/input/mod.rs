//! `TextInput`: the single-line field of `@spacedrive/primitives` 0.2.3
//! (`src/Input.tsx`), ported from the zed fork's `crates/gpui/examples/input.rs`.
//! It takes IME composition through gpui's `EntityInputHandler`, and has
//! selection, the clipboard, undo and redo, a placeholder, and the
//! select-name-without-extension rename starts with.
//!
//! The public surface is the [`TextInput`] entity's methods and the
//! [`TextInputEvent`]s it emits, nothing about how it draws, so a later base
//! (gpui-base's input) can back the same API.
//!
//! - Enter emits [`TextInputEvent::Confirm`]; it does not reach parents.
//! - Escape emits [`TextInputEvent::Cancel`] and keeps propagating, as a
//!   Radix dialog still sees Escape typed in a React `Input`, so an enclosing
//!   [`crate::DialogHost`] closes.
//! - Losing focus emits [`TextInputEvent::Blur`].
//! - Every edit emits [`TextInputEvent::Changed`].
//!
//! While the IME holds marked text it gets Enter and Escape first, so they
//! commit or cancel the composition instead of reaching these actions.

mod buffer;
mod element;

use std::ops::Range;

use gpui::prelude::FluentBuilder as _;
use gpui::{
	actions, div, px, App, Bounds, BoxShadow, ClipboardItem, Context, CursorStyle, EventEmitter,
	FocusHandle, Focusable, Global, InteractiveElement as _, IntoElement, KeyBinding, MouseButton,
	MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render,
	ShapedLine, SharedString, Styled as _, Subscription, UTF16Selection, Window,
};

use sd_native_theme::ActiveTheme as _;

use buffer::Buffer;
use element::TextElement;

pub use buffer::stem_end;

actions!(
	text_input,
	[
		Backspace,
		Delete,
		Left,
		Right,
		SelectLeft,
		SelectRight,
		SelectAll,
		Home,
		End,
		SelectToHome,
		SelectToEnd,
		ShowCharacterPalette,
		Paste,
		Cut,
		Copy,
		Undo,
		Redo,
		Confirm,
		Cancel,
	]
);

/// The key context every `TextInput` sets; its bindings apply only inside it.
pub const KEY_CONTEXT: &str = "TextInput";

/// The keys a field answers to. `secondary` is Command on macOS and Control
/// elsewhere.
pub fn key_bindings() -> Vec<KeyBinding> {
	let context = Some(KEY_CONTEXT);
	let mut bindings = vec![
		KeyBinding::new("backspace", Backspace, context),
		KeyBinding::new("delete", Delete, context),
		KeyBinding::new("left", Left, context),
		KeyBinding::new("right", Right, context),
		KeyBinding::new("shift-left", SelectLeft, context),
		KeyBinding::new("shift-right", SelectRight, context),
		KeyBinding::new("secondary-a", SelectAll, context),
		KeyBinding::new("home", Home, context),
		KeyBinding::new("end", End, context),
		KeyBinding::new("shift-home", SelectToHome, context),
		KeyBinding::new("shift-end", SelectToEnd, context),
		KeyBinding::new("secondary-v", Paste, context),
		KeyBinding::new("secondary-c", Copy, context),
		KeyBinding::new("secondary-x", Cut, context),
		KeyBinding::new("secondary-z", Undo, context),
		KeyBinding::new("secondary-shift-z", Redo, context),
		KeyBinding::new("enter", Confirm, context),
		KeyBinding::new("escape", Cancel, context),
	];
	if cfg!(target_os = "macos") {
		bindings.extend([
			KeyBinding::new("cmd-left", Home, context),
			KeyBinding::new("cmd-right", End, context),
			KeyBinding::new("cmd-shift-left", SelectToHome, context),
			KeyBinding::new("cmd-shift-right", SelectToEnd, context),
			KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, context),
		]);
	} else {
		bindings.push(KeyBinding::new("ctrl-y", Redo, context));
	}
	bindings
}

/// Marks that [`key_bindings`] are in the keymap.
struct KeysBound;

impl Global for KeysBound {}

/// Add [`key_bindings`] to the app's keymap, once. [`TextInput::new`] calls
/// it, so a surface never has to.
pub fn bind_keys(cx: &mut App) {
	if !cx.has_global::<KeysBound>() {
		cx.set_global(KeysBound);
		cx.bind_keys(key_bindings());
	}
}

/// What a field tells its subscribers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextInputEvent {
	/// The text changed.
	Changed,
	/// Enter, outside an IME composition.
	Confirm,
	/// Escape, outside an IME composition.
	Cancel,
	/// The field lost focus.
	Blur,
}

/// `inputSizes` (Input.tsx:27-33): the field's height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputSize {
	Xs,
	Sm,
	#[default]
	Md,
	Lg,
	Xl,
}

impl InputSize {
	pub const ALL: &'static [InputSize] = &[
		InputSize::Xs,
		InputSize::Sm,
		InputSize::Md,
		InputSize::Lg,
		InputSize::Xl,
	];

	/// `h-[25px]` to `h-[48px]`.
	pub const fn height(self) -> Pixels {
		match self {
			InputSize::Xs => px(25.0),
			InputSize::Sm => px(30.0),
			InputSize::Md => px(36.0),
			InputSize::Lg => px(42.0),
			InputSize::Xl => px(48.0),
		}
	}
}

/// The `variant` prop (Input.tsx:43-52).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputVariant {
	/// `app-line` border on `app-input` at 50%.
	#[default]
	Default,
	/// No border, no fill, no focus ring.
	Transparent,
}

/// `px-3` on the inner `<input>` (Input.tsx:113).
const PADDING_X: Pixels = px(12.0);
/// `leading-4` (Input.tsx:38).
const LINE_HEIGHT: Pixels = px(16.0);
/// `focus-within:ring-2` (Input.tsx:39).
const RING_WIDTH: Pixels = px(2.0);

pub struct TextInput {
	focus_handle: FocusHandle,
	buffer: Buffer,
	placeholder: SharedString,
	size: InputSize,
	variant: InputVariant,
	error: bool,
	/// How far the text is scrolled left to keep the cursor in view.
	scroll_x: Pixels,
	last_layout: Option<ShapedLine>,
	last_bounds: Option<Bounds<Pixels>>,
	is_selecting: bool,
	_subscriptions: Vec<Subscription>,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl Focusable for TextInput {
	fn focus_handle(&self, _: &App) -> FocusHandle {
		self.focus_handle.clone()
	}
}

impl TextInput {
	/// An empty field. Create it with `cx.new(|cx| TextInput::new(window, cx))`.
	pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
		bind_keys(cx);
		let focus_handle = cx.focus_handle();
		let blur = cx.on_blur(&focus_handle, window, |input, _window, cx| {
			input.is_selecting = false;
			cx.emit(TextInputEvent::Blur);
			cx.notify();
		});
		TextInput {
			focus_handle,
			buffer: Buffer::new(""),
			placeholder: SharedString::default(),
			size: InputSize::default(),
			variant: InputVariant::default(),
			error: false,
			scroll_x: px(0.0),
			last_layout: None,
			last_bounds: None,
			is_selecting: false,
			_subscriptions: vec![blur],
		}
	}

	pub fn with_text(mut self, text: impl Into<String>) -> Self {
		self.buffer.set_text(text);
		self
	}

	pub fn with_placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
		self.placeholder = placeholder.into();
		self
	}

	pub fn with_size(mut self, size: InputSize) -> Self {
		self.size = size;
		self
	}

	pub fn with_variant(mut self, variant: InputVariant) -> Self {
		self.variant = variant;
		self
	}

	pub fn text(&self) -> &str {
		self.buffer.text()
	}

	/// The selection as UTF-8 byte offsets into [`TextInput::text`].
	pub fn selection(&self) -> Range<usize> {
		self.buffer.selected()
	}

	/// Replace the text, with the cursor at its end. This clears undo, and
	/// emits no [`TextInputEvent::Changed`]: it is the program speaking.
	pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
		self.buffer.set_text(text);
		self.scroll_x = px(0.0);
		cx.notify();
	}

	pub fn set_placeholder(
		&mut self,
		placeholder: impl Into<SharedString>,
		cx: &mut Context<Self>,
	) {
		self.placeholder = placeholder.into();
		cx.notify();
	}

	/// The `error` prop: a `status_error` border.
	pub fn set_error(&mut self, error: bool, cx: &mut Context<Self>) {
		self.error = error;
		cx.notify();
	}

	pub fn select_all(&mut self, cx: &mut Context<Self>) {
		self.buffer.select_all();
		cx.notify();
	}

	/// Select the name up to its extension, as rename does
	/// (`routes/explorer/File/Title.tsx:42-56@723724b`).
	pub fn select_name_without_extension(&mut self, cx: &mut Context<Self>) {
		self.buffer.select_name_without_extension();
		cx.notify();
	}

	pub fn focus(&self, window: &mut Window, cx: &mut App) {
		window.focus(&self.focus_handle, cx);
	}

	pub fn is_focused(&self, window: &Window) -> bool {
		self.focus_handle.is_focused(window)
	}

	/// Run an edit, then notify and emit `Changed` if the text moved.
	fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Buffer)) {
		let before = self.buffer.text().len();
		let before_text = (before < 4096).then(|| self.buffer.text().to_owned());
		f(&mut self.buffer);
		let changed = match before_text {
			Some(text) => text != self.buffer.text(),
			None => true,
		};
		if changed {
			cx.emit(TextInputEvent::Changed);
		}
		cx.notify();
	}

	fn select(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Buffer)) {
		f(&mut self.buffer);
		cx.notify();
	}

	fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
		let mut deleted = false;
		self.edit(cx, |buffer| deleted = buffer.backspace());
		if !deleted {
			window.play_system_bell();
		}
	}

	fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
		let mut deleted = false;
		self.edit(cx, |buffer| deleted = buffer.delete());
		if !deleted {
			window.play_system_bell();
		}
	}

	fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
		self.select(cx, Buffer::left);
	}

	fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
		self.select(cx, Buffer::right);
	}

	fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
		self.select(cx, Buffer::select_left);
	}

	fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
		self.select(cx, Buffer::select_right);
	}

	fn on_select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
		self.select(cx, Buffer::select_all);
	}

	fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
		self.select(cx, |buffer| buffer.move_to(0));
	}

	fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
		self.select(cx, |buffer| buffer.move_to(buffer.text().len()));
	}

	fn select_to_home(&mut self, _: &SelectToHome, _: &mut Window, cx: &mut Context<Self>) {
		self.select(cx, |buffer| buffer.select_to(0));
	}

	fn select_to_end(&mut self, _: &SelectToEnd, _: &mut Window, cx: &mut Context<Self>) {
		self.select(cx, |buffer| buffer.select_to(buffer.text().len()));
	}

	fn show_character_palette(
		&mut self,
		_: &ShowCharacterPalette,
		window: &mut Window,
		_: &mut Context<Self>,
	) {
		window.show_character_palette();
	}

	fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
		if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
			self.edit(cx, |buffer| buffer.paste(&text));
		}
	}

	fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
		let selected = self.buffer.selected_text();
		if !selected.is_empty() {
			cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
		}
	}

	fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
		let selected = self.buffer.selected_text();
		if !selected.is_empty() {
			cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
			self.edit(cx, |buffer| buffer.insert(None, ""));
		}
	}

	fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
		let mut undone = false;
		self.edit(cx, |buffer| undone = buffer.undo());
		if !undone {
			window.play_system_bell();
		}
	}

	fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
		let mut redone = false;
		self.edit(cx, |buffer| redone = buffer.redo());
		if !redone {
			window.play_system_bell();
		}
	}

	fn confirm(&mut self, _: &Confirm, _: &mut Window, cx: &mut Context<Self>) {
		cx.emit(TextInputEvent::Confirm);
	}

	fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
		cx.emit(TextInputEvent::Cancel);
		cx.propagate();
	}

	fn on_mouse_down(
		&mut self,
		event: &MouseDownEvent,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		window.focus(&self.focus_handle, cx);
		let index = self.index_for_mouse_position(event.position);
		match event.click_count {
			2 => self.select(cx, |buffer| buffer.select_word_at(index)),
			3.. => self.select(cx, Buffer::select_all),
			_ => {
				self.is_selecting = true;
				if event.modifiers.shift {
					self.select(cx, |buffer| buffer.select_to(index));
				} else {
					self.select(cx, |buffer| buffer.move_to(index));
				}
			}
		}
	}

	fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
		self.is_selecting = false;
	}

	fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
		if self.is_selecting {
			let index = self.index_for_mouse_position(event.position);
			self.select(cx, |buffer| buffer.select_to(index));
		}
	}

	fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
		if self.buffer.text().is_empty() {
			return 0;
		}
		let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
		else {
			return 0;
		};
		if position.y < bounds.top() {
			return 0;
		}
		if position.y > bounds.bottom() {
			return self.buffer.text().len();
		}
		line.closest_index_for_x(position.x - bounds.left() + self.scroll_x)
	}
}

impl gpui::EntityInputHandler for TextInput {
	fn text_for_range(
		&mut self,
		range_utf16: Range<usize>,
		actual_range: &mut Option<Range<usize>>,
		_window: &mut Window,
		_cx: &mut Context<Self>,
	) -> Option<String> {
		let range = self.buffer.range_from_utf16(&range_utf16);
		actual_range.replace(self.buffer.range_to_utf16(&range));
		self.buffer.text().get(range).map(str::to_owned)
	}

	fn selected_text_range(
		&mut self,
		_ignore_disabled_input: bool,
		_window: &mut Window,
		_cx: &mut Context<Self>,
	) -> Option<UTF16Selection> {
		Some(UTF16Selection {
			range: self.buffer.range_to_utf16(&self.buffer.selected()),
			reversed: self.buffer.reversed(),
		})
	}

	fn marked_text_range(
		&self,
		_window: &mut Window,
		_cx: &mut Context<Self>,
	) -> Option<Range<usize>> {
		self.buffer
			.marked()
			.map(|range| self.buffer.range_to_utf16(&range))
	}

	fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
		self.buffer.unmark();
		cx.notify();
	}

	fn replace_text_in_range(
		&mut self,
		range_utf16: Option<Range<usize>>,
		new_text: &str,
		_window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let range = range_utf16.map(|range| self.buffer.range_from_utf16(&range));
		self.edit(cx, |buffer| buffer.insert(range, new_text));
	}

	fn replace_and_mark_text_in_range(
		&mut self,
		range_utf16: Option<Range<usize>>,
		new_text: &str,
		new_selected_range_utf16: Option<Range<usize>>,
		_window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let range = range_utf16.map(|range| self.buffer.range_from_utf16(&range));
		self.edit(cx, |buffer| {
			buffer.replace_and_mark(range, new_text, new_selected_range_utf16)
		});
	}

	fn bounds_for_range(
		&mut self,
		range_utf16: Range<usize>,
		bounds: Bounds<Pixels>,
		_window: &mut Window,
		_cx: &mut Context<Self>,
	) -> Option<Bounds<Pixels>> {
		let line = self.last_layout.as_ref()?;
		let range = self.buffer.range_from_utf16(&range_utf16);
		let left = bounds.left() - self.scroll_x;
		Some(Bounds::from_corners(
			gpui::point(left + line.x_for_index(range.start), bounds.top()),
			gpui::point(left + line.x_for_index(range.end), bounds.bottom()),
		))
	}

	fn character_index_for_point(
		&mut self,
		point: Point<Pixels>,
		_window: &mut Window,
		_cx: &mut Context<Self>,
	) -> Option<usize> {
		let bounds = self.last_bounds?;
		let line = self.last_layout.as_ref()?;
		let index = line.index_for_x(point.x - bounds.left() + self.scroll_x)?;
		Some(self.buffer.offset_to_utf16(index))
	}

	fn text_length_utf16(
		&mut self,
		_window: &mut Window,
		_cx: &mut Context<Self>,
	) -> Option<usize> {
		Some(self.buffer.offset_to_utf16(self.buffer.text().len()))
	}
}

impl Render for TextInput {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		let focused = self.focus_handle.is_focused(window);
		let (border, fill, ring) = match self.variant {
			InputVariant::Default => (
				if self.error {
					theme.status_error
				} else {
					theme.app_line
				},
				theme.app_input.opacity(0.5),
				Some(if self.error {
					theme.status_error.opacity(0.3)
				} else {
					theme.accent
				}),
			),
			InputVariant::Transparent => {
				(gpui::transparent_black(), gpui::transparent_black(), None)
			}
		};
		div()
			.key_context(KEY_CONTEXT)
			.track_focus(&self.focus_handle)
			.cursor(CursorStyle::IBeam)
			.on_action(cx.listener(Self::backspace))
			.on_action(cx.listener(Self::delete))
			.on_action(cx.listener(Self::left))
			.on_action(cx.listener(Self::right))
			.on_action(cx.listener(Self::select_left))
			.on_action(cx.listener(Self::select_right))
			.on_action(cx.listener(Self::on_select_all))
			.on_action(cx.listener(Self::home))
			.on_action(cx.listener(Self::end))
			.on_action(cx.listener(Self::select_to_home))
			.on_action(cx.listener(Self::select_to_end))
			.on_action(cx.listener(Self::show_character_palette))
			.on_action(cx.listener(Self::paste))
			.on_action(cx.listener(Self::cut))
			.on_action(cx.listener(Self::copy))
			.on_action(cx.listener(Self::undo))
			.on_action(cx.listener(Self::redo))
			.on_action(cx.listener(Self::confirm))
			.on_action(cx.listener(Self::cancel))
			.on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
			.on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
			.on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
			.on_mouse_move(cx.listener(Self::on_mouse_move))
			.flex()
			.items_center()
			.w_full()
			.h(self.size.height())
			.px(PADDING_X)
			.rounded(theme.radius_lg)
			.border_1()
			.border_color(border)
			.bg(fill)
			.text_size(theme.text_sm)
			.line_height(LINE_HEIGHT)
			.text_color(theme.ink)
			.when_some(ring.filter(|_| focused), |field, ring| {
				field.shadow(vec![BoxShadow {
					color: ring,
					offset: gpui::point(px(0.0), px(0.0)),
					blur_radius: px(0.0),
					spread_radius: RING_WIDTH,
					inset: false,
				}])
			})
			.child(TextElement::new(cx.entity()))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_binding_is_scoped_to_the_field() {
		for binding in key_bindings() {
			assert!(
				binding.predicate().is_some(),
				"{:?} is not scoped to {KEY_CONTEXT}",
				binding.keystrokes()
			);
		}
	}

	#[test]
	fn sizes_follow_input_tsx() {
		let heights: Vec<f32> = InputSize::ALL
			.iter()
			.map(|size| f32::from(size.height()))
			.collect();
		assert_eq!(heights, [25.0, 30.0, 36.0, 42.0, 48.0]);
		assert_eq!(InputSize::default(), InputSize::Md);
	}
}
