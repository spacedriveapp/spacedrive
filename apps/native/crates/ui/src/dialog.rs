//! `Dialog` from `@spacedrive/primitives` 0.2.3 (`src/Dialog.tsx`), opened
//! imperatively like its `dialogManager`: a surface keeps one [`DialogHost`]
//! in its window, calls [`DialogHost::open`] and awaits the
//! [`oneshot::Receiver`] it returns for a [`DialogResult`].
//!
//! - The scrim is the app color at 50% over the whole window
//!   (Dialog.tsx:324-337); clicking it dismisses unless
//!   [`Dialog::ignore_click_outside`].
//! - Escape dismisses, including Escape typed in a [`crate::TextInput`] inside
//!   the dialog, as Radix does.
//! - Focus moves into the dialog when it opens, stays there while it is the
//!   top dialog, and goes back where it was when it closes.
//! - Dialogs stack; each has its own scrim.
//! - The panel, header, body and footer follow Dialog.tsx:346-402: Close
//!   (gray), then the CTA (accent, or `colored` when it is a danger CTA).
//!
//! Dropping the host resolves every open dialog's receiver with
//! [`oneshot::Canceled`].

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
	actions, anchored, deferred, div, ease_out_quint, point, px, Animation, AnimationExt as _,
	AnyView, App, BoxShadow, Context, FocusHandle, FontWeight, Global, InteractiveElement as _,
	IntoElement, KeyBinding, MouseButton, ParentElement as _, Pixels, Render, SharedString,
	Styled as _, Subscription, Window,
};

use sd_native_theme::{ActiveTheme as _, Icon};

use crate::{Button, ButtonSize, ButtonVariant, Glyph};

actions!(
	dialog,
	[
		Dismiss,
		Confirm,
		PressClose,
		PressCta,
		FocusNext,
		FocusPrevious,
		FocusClose,
		FocusCta
	]
);

/// The key context of an open dialog's panel.
pub const KEY_CONTEXT: &str = "Dialog";
/// The key context of the focused Close button.
pub const CLOSE_KEY_CONTEXT: &str = "DialogClose";
/// The key context of the focused CTA.
pub const CTA_KEY_CONTEXT: &str = "DialogCta";

/// `rounded-xl` (Dialog.tsx:328, 347).
const RADIUS_XL: Pixels = px(12.0);
/// `min-w-[300px] max-w-[400px]` (Dialog.tsx:347).
const MIN_WIDTH: Pixels = px(300.0);
const MAX_WIDTH: Pixels = px(400.0);
/// The open transition's `translateY(20px)` (Dialog.tsx:216-225).
const SLIDE: f32 = 20.0;

struct KeysBound;

impl Global for KeysBound {}

/// The keys a dialog answers to, scoped to [`KEY_CONTEXT`].
pub fn key_bindings() -> Vec<KeyBinding> {
	vec![
		KeyBinding::new("escape", Dismiss, Some(KEY_CONTEXT)),
		// Enter confirms a dialog whose CTA is enabled and not a danger CTA;
		// a field inside binds Enter itself, deeper, and wins.
		KeyBinding::new("enter", Confirm, Some(KEY_CONTEXT)),
		// On the focused Close button, Enter and Space press it.
		KeyBinding::new("enter", PressClose, Some(CLOSE_KEY_CONTEXT)),
		KeyBinding::new("space", PressClose, Some(CLOSE_KEY_CONTEXT)),
		// And on the focused CTA, which is the keyboard's way through a
		// danger dialog: move to it, then press it.
		KeyBinding::new("enter", PressCta, Some(CTA_KEY_CONTEXT)),
		KeyBinding::new("space", PressCta, Some(CTA_KEY_CONTEXT)),
		// Between the footer's buttons. A field inside binds the arrows
		// itself, deeper, and keeps them.
		KeyBinding::new("tab", FocusNext, Some(KEY_CONTEXT)),
		KeyBinding::new("shift-tab", FocusPrevious, Some(KEY_CONTEXT)),
		KeyBinding::new("left", FocusClose, Some(KEY_CONTEXT)),
		KeyBinding::new("right", FocusCta, Some(KEY_CONTEXT)),
	]
}

fn bind_keys(cx: &mut App) {
	if !cx.has_global::<KeysBound>() {
		cx.set_global(KeysBound);
		cx.bind_keys(key_bindings());
	}
}

/// How a dialog closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogResult {
	/// The CTA, or [`DialogHost::resolve`] with this result.
	Confirmed,
	/// Close, Escape or a click on the scrim.
	Dismissed,
}

/// What a dialog shows. Build it, then hand it to [`DialogHost::open`].
pub struct Dialog {
	title: SharedString,
	icon: Option<Icon>,
	description: Option<SharedString>,
	body: Option<AnyView>,
	close_label: SharedString,
	cta_label: Option<SharedString>,
	cta_danger: bool,
	cta_disabled: bool,
	width: Option<Pixels>,
	ignore_click_outside: bool,
	initial_focus: Option<FocusHandle>,
}

impl Dialog {
	pub fn new(title: impl Into<SharedString>) -> Self {
		Dialog {
			title: title.into(),
			icon: None,
			description: None,
			body: None,
			close_label: "Close".into(),
			cta_label: None,
			cta_danger: false,
			cta_disabled: false,
			width: None,
			ignore_click_outside: false,
			initial_focus: None,
		}
	}

	/// The title and description as shown.
	pub fn text(&self) -> (&str, Option<&str>) {
		(&self.title, self.description.as_deref())
	}

	/// A 20 px glyph before the title.
	pub fn icon(mut self, icon: Icon) -> Self {
		self.icon = Some(icon);
		self
	}

	/// The `mb-2 text-sm text-ink-dull` line above the body.
	pub fn description(mut self, description: impl Into<SharedString>) -> Self {
		self.description = Some(description.into());
		self
	}

	/// The dialog's content, such as a view holding a `TextInput`.
	pub fn body(mut self, body: impl Into<AnyView>) -> Self {
		self.body = Some(body.into());
		self
	}

	/// `closeLabel`; \"Close\" when unset.
	pub fn close_label(mut self, label: impl Into<SharedString>) -> Self {
		self.close_label = label.into();
		self
	}

	/// `ctaLabel`: without one the footer has Close only.
	pub fn cta(mut self, label: impl Into<SharedString>) -> Self {
		self.cta_label = Some(label.into());
		self
	}

	/// `ctaDanger`: the CTA uses the `colored` variant.
	pub fn danger(mut self) -> Self {
		self.cta_danger = true;
		self
	}

	/// `submitDisabled`.
	pub fn cta_disabled(mut self, disabled: bool) -> Self {
		self.cta_disabled = disabled;
		self
	}

	/// A fixed width, as `formClassName` sets (480, 520 or 600).
	pub fn width(mut self, width: Pixels) -> Self {
		self.width = Some(width);
		self
	}

	pub fn ignore_click_outside(mut self) -> Self {
		self.ignore_click_outside = true;
		self
	}

	/// What to focus when the dialog opens, such as a field in the body.
	/// A danger dialog focuses its Close button otherwise, any other the
	/// panel. Focus that strays while the dialog is on top comes back here.
	pub fn initial_focus(mut self, focus: FocusHandle) -> Self {
		self.initial_focus = Some(focus);
		self
	}
}

/// One open dialog, unique within its host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DialogId(u64);

struct Open {
	dialog: Dialog,
	focus: FocusHandle,
	/// The Close button's handle; a danger dialog opens with it focused.
	close_focus: FocusHandle,
	cta_focus: FocusHandle,
	previous_focus: Option<FocusHandle>,
	_trap: Subscription,
}

/// A button of a dialog's footer.
#[derive(Clone, Copy)]
enum Footer {
	Close,
	Cta,
}

/// Holds a window's open dialogs and draws them over it. Render it anywhere
/// in the window: it draws in a deferred layer at the window's origin.
pub struct DialogHost {
	stack: Stack<Open>,
}

impl DialogHost {
	pub fn new(cx: &mut Context<Self>) -> Self {
		bind_keys(cx);
		DialogHost {
			stack: Stack::new(),
		}
	}

	/// Open `dialog` on top of any others. The receiver resolves when it
	/// closes.
	pub fn open(
		&mut self,
		dialog: Dialog,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> (DialogId, oneshot::Receiver<DialogResult>) {
		let focus = cx.focus_handle();
		let close_focus = cx.focus_handle();
		let cta_focus = cx.focus_handle();
		let previous_focus = window.focused(cx);
		let initial = match &dialog.initial_focus {
			Some(initial) => initial.clone(),
			// Cancel first: a danger CTA is only ever a deliberate click.
			None if dialog.cta_danger => close_focus.clone(),
			None => focus.clone(),
		};
		let trap_focus = focus.clone();
		let restore = initial.clone();
		// Focus that leaves the top dialog comes back to what it opened on,
		// such as its field.
		let trap = cx.on_focus_out(&focus, window, move |host, _, window, cx| {
			if host
				.stack
				.top()
				.is_some_and(|open| open.focus == trap_focus)
			{
				let restore = restore.clone();
				cx.defer_in(window, move |_, window, cx| window.focus(&restore, cx));
			}
		});
		window.focus(&initial, cx);
		let opened = self.stack.push(Open {
			dialog,
			focus,
			close_focus,
			cta_focus,
			previous_focus,
			_trap: trap,
		});
		cx.notify();
		opened
	}

	/// Close dialog `id` with `result`. Nothing happens if it is not open.
	pub fn resolve(
		&mut self,
		id: DialogId,
		result: DialogResult,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if let Some(open) = self.stack.resolve(id, result) {
			if let Some(previous) = open.previous_focus {
				window.focus(&previous, cx);
			}
			cx.notify();
		}
	}

	/// Dismiss every open dialog, the top one first, as when what they ask
	/// about has left the screen.
	pub fn dismiss_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		while let Some(id) = self.stack.top_id() {
			self.resolve(id, DialogResult::Dismissed, window, cx);
		}
	}

	/// The dialog on top, if any is open.
	pub fn top(&self) -> Option<(DialogId, &Dialog)> {
		let id = self.stack.top_id()?;
		Some((id, &self.stack.get(id)?.dialog))
	}

	/// Whether the top dialog's Close button has focus.
	pub fn is_close_focused(&self, window: &Window) -> bool {
		self.stack
			.top()
			.is_some_and(|open| open.close_focus.is_focused(window))
	}

	/// Whether the top dialog's CTA has focus.
	pub fn is_cta_focused(&self, window: &Window) -> bool {
		self.stack
			.top()
			.is_some_and(|open| open.cta_focus.is_focused(window))
	}

	/// Move focus between dialog `id`'s buttons. `to` picks one from
	/// whether Close and the CTA have focus now; a dialog without an
	/// enabled CTA only has Close.
	fn move_focus(
		&mut self,
		id: DialogId,
		to: impl FnOnce(bool, bool) -> Footer,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let cta = self.cta_enabled(id);
		let Some(open) = self.stack.get(id) else {
			return;
		};
		let target = match to(
			open.close_focus.is_focused(window),
			open.cta_focus.is_focused(window),
		) {
			Footer::Cta if cta => open.cta_focus.clone(),
			_ => open.close_focus.clone(),
		};
		window.focus(&target, cx);
		cx.notify();
	}

	fn cta_enabled(&self, id: DialogId) -> bool {
		self.stack
			.get(id)
			.is_some_and(|open| open.dialog.cta_label.is_some() && !open.dialog.cta_disabled)
	}

	/// Enable or disable dialog `id`'s CTA while it is open, as a field's
	/// validity changes.
	pub fn set_cta_disabled(&mut self, id: DialogId, disabled: bool, cx: &mut Context<Self>) {
		if let Some(open) = self.stack.get_mut(id) {
			if open.dialog.cta_disabled != disabled {
				open.dialog.cta_disabled = disabled;
				cx.notify();
			}
		}
	}

	/// Whether Enter may confirm dialog `id` without its CTA focused: it has
	/// an enabled CTA that is not a danger CTA. A danger CTA takes a click,
	/// or a move to it first.
	fn keyboard_confirms(&self, id: DialogId) -> bool {
		self.stack.get(id).is_some_and(|open| {
			let dialog = &open.dialog;
			dialog.cta_label.is_some() && !dialog.cta_danger && !dialog.cta_disabled
		})
	}

	pub fn is_open(&self, id: DialogId) -> bool {
		self.stack.contains(id)
	}

	pub fn has_open(&self) -> bool {
		!self.stack.is_empty()
	}

	fn render_layer(
		&self,
		id: DialogId,
		open: &Open,
		window: &Window,
		cx: &mut Context<Self>,
	) -> impl IntoElement {
		let theme = cx.theme();
		let dialog = &open.dialog;
		let ignore_click_outside = dialog.ignore_click_outside;
		let host = cx.entity().downgrade();
		let band = theme.app_input.opacity(0.6);

		let header = div()
			.flex()
			.items_center()
			.gap(px(10.0))
			.p(px(12.0))
			.border_b_1()
			.border_color(theme.app_line)
			.bg(band)
			.font_weight(FontWeight::BOLD)
			.when_some(dialog.icon, |header, icon| {
				header.child(Glyph::new(icon).size(px(20.0)).color(theme.ink))
			})
			.child(dialog.title.clone());

		let body = div()
			.flex_1()
			.p(px(20.0))
			.when_some(dialog.description.clone(), |body, description| {
				body.child(
					div()
						.mb(px(8.0))
						.text_size(theme.text_sm)
						.text_color(theme.ink_dull)
						.child(description),
				)
			})
			.when_some(dialog.body.clone(), |body, view| body.child(view));

		let close_button = Button::new(("dialog-close", id.0), dialog.close_label.clone())
			.variant(ButtonVariant::Gray)
			.size(ButtonSize::Sm)
			.on_click({
				let host = host.clone();
				move |_, window, cx| {
					let _ = host.update(cx, |host, cx| {
						host.resolve(id, DialogResult::Dismissed, window, cx)
					});
				}
			});
		// Close takes focus, so a danger dialog can open on it; a ring shows
		// it, and Enter or Space presses it.
		let close_focused = open.close_focus.is_focused(window);
		let close = div()
			.key_context(CLOSE_KEY_CONTEXT)
			.track_focus(&open.close_focus)
			.debug_selector(|| "dialog-close".into())
			.on_action(cx.listener(move |host, _: &PressClose, window, cx| {
				host.resolve(id, DialogResult::Dismissed, window, cx)
			}))
			.rounded(px(8.0))
			.border_2()
			.border_color(if close_focused {
				theme.accent
			} else {
				gpui::transparent_black()
			})
			.child(close_button);
		let cta_focused = open.cta_focus.is_focused(window);
		let cta = dialog.cta_label.clone().map(|label| {
			let button = Button::new(("dialog-cta", id.0), label)
				.variant(if dialog.cta_danger {
					ButtonVariant::Colored
				} else {
					ButtonVariant::Accent
				})
				.size(ButtonSize::Sm)
				.disabled(dialog.cta_disabled)
				.on_click({
					let host = host.clone();
					move |_, window, cx| {
						let _ = host.update(cx, |host, cx| {
							host.resolve(id, DialogResult::Confirmed, window, cx)
						});
					}
				});
			div()
				.key_context(CTA_KEY_CONTEXT)
				.track_focus(&open.cta_focus)
				.debug_selector(|| "dialog-cta".into())
				.on_action(cx.listener(move |host, _: &PressCta, window, cx| {
					if host.cta_enabled(id) {
						host.resolve(id, DialogResult::Confirmed, window, cx)
					}
				}))
				.rounded(px(8.0))
				.border_2()
				.border_color(if cta_focused {
					theme.accent
				} else {
					gpui::transparent_black()
				})
				.child(button)
		});
		let footer = div()
			.flex()
			.items_center()
			.justify_end()
			.gap(px(8.0))
			.p(px(12.0))
			.border_t_1()
			.border_color(theme.app_line)
			.bg(band)
			.child(close)
			.children(cta);

		let panel = div()
			.id(("dialog", id.0))
			.key_context(KEY_CONTEXT)
			.track_focus(&open.focus)
			.on_action(cx.listener(move |host, _: &Dismiss, window, cx| {
				host.resolve(id, DialogResult::Dismissed, window, cx)
			}))
			.on_action(cx.listener(move |host, _: &Confirm, window, cx| {
				if host.keyboard_confirms(id) {
					host.resolve(id, DialogResult::Confirmed, window, cx)
				}
			}))
			.on_action(cx.listener(move |host, _: &FocusNext, window, cx| {
				let to = |close, _| if close { Footer::Cta } else { Footer::Close };
				host.move_focus(id, to, window, cx)
			}))
			.on_action(cx.listener(move |host, _: &FocusPrevious, window, cx| {
				let to = |_, cta| if cta { Footer::Close } else { Footer::Cta };
				host.move_focus(id, to, window, cx)
			}))
			.on_action(cx.listener(move |host, _: &FocusClose, window, cx| {
				host.move_focus(id, |_, _| Footer::Close, window, cx)
			}))
			.on_action(cx.listener(move |host, _: &FocusCta, window, cx| {
				host.move_focus(id, |_, _| Footer::Cta, window, cx)
			}))
			// A click in the panel is not a click outside.
			.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
			.relative()
			.flex()
			.flex_col()
			.my(px(32.0))
			.map(|panel| match dialog.width {
				Some(width) => panel.w(width),
				None => panel.min_w(MIN_WIDTH).max_w(MAX_WIDTH),
			})
			.overflow_hidden()
			.rounded(RADIUS_XL)
			.border_1()
			.border_color(theme.app_line)
			.bg(theme.app_box)
			.text_color(theme.ink)
			.shadow(vec![BoxShadow {
				color: theme.app_shade.opacity(0.4),
				offset: point(px(0.0), px(8.0)),
				blur_radius: px(24.0),
				spread_radius: px(0.0),
				inset: false,
			}])
			.child(header)
			.child(body)
			.child(footer)
			.with_animation(
				("dialog-in", id.0),
				Animation::new(Duration::from_millis(200)).with_easing(ease_out_quint()),
				|panel, delta| panel.opacity(delta).top(px(SLIDE * (1.0 - delta))),
			);

		div()
			.id(("dialog-scrim", id.0))
			.absolute()
			.top_0()
			.left_0()
			.size_full()
			.occlude()
			.flex()
			.items_center()
			.justify_center()
			.rounded(RADIUS_XL)
			.bg(theme.app.opacity(0.5))
			.on_mouse_down(
				MouseButton::Left,
				cx.listener(move |host, _, window, cx| {
					if !ignore_click_outside {
						host.resolve(id, DialogResult::Dismissed, window, cx);
					}
				}),
			)
			.child(panel)
	}
}

impl Render for DialogHost {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		if self.stack.is_empty() {
			return div();
		}
		let viewport = window.viewport_size();
		let layers: Vec<_> = self
			.stack
			.iter()
			.map(|(id, open)| self.render_layer(id, open, window, cx).into_any_element())
			.collect();
		div().child(
			deferred(
				anchored().position(point(px(0.0), px(0.0))).child(
					div()
						.relative()
						.w(viewport.width)
						.h(viewport.height)
						.children(layers),
				),
			)
			.with_priority(2),
		)
	}
}

/// Open dialogs in stacking order, each with the sender of its result.
struct Stack<T> {
	next_id: u64,
	entries: Vec<(DialogId, T, oneshot::Sender<DialogResult>)>,
}

impl<T> Stack<T> {
	fn new() -> Self {
		Stack {
			next_id: 0,
			entries: Vec::new(),
		}
	}

	fn push(&mut self, item: T) -> (DialogId, oneshot::Receiver<DialogResult>) {
		let id = DialogId(self.next_id);
		self.next_id += 1;
		let (sender, receiver) = oneshot::channel();
		self.entries.push((id, item, sender));
		(id, receiver)
	}

	/// Remove `id` and send it `result`.
	fn resolve(&mut self, id: DialogId, result: DialogResult) -> Option<T> {
		let index = self.entries.iter().position(|(entry, ..)| *entry == id)?;
		let (_, item, sender) = self.entries.remove(index);
		sender.send(result);
		Some(item)
	}

	fn get(&self, id: DialogId) -> Option<&T> {
		self.entries
			.iter()
			.find(|(entry, ..)| *entry == id)
			.map(|(_, item, _)| item)
	}

	fn get_mut(&mut self, id: DialogId) -> Option<&mut T> {
		self.entries
			.iter_mut()
			.find(|(entry, ..)| *entry == id)
			.map(|(_, item, _)| item)
	}

	fn top(&self) -> Option<&T> {
		self.entries.last().map(|(_, item, _)| item)
	}

	fn top_id(&self) -> Option<DialogId> {
		self.entries.last().map(|(id, ..)| *id)
	}

	fn contains(&self, id: DialogId) -> bool {
		self.entries.iter().any(|(entry, ..)| *entry == id)
	}

	fn is_empty(&self) -> bool {
		self.entries.is_empty()
	}

	fn iter(&self) -> impl Iterator<Item = (DialogId, &T)> {
		self.entries.iter().map(|(id, item, _)| (*id, item))
	}
}

/// A single-value channel: the dialog's result, awaited on any executor.
pub mod oneshot {
	use std::future::Future;
	use std::pin::Pin;
	use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
	use std::task::{Context, Poll, Waker};

	struct Shared<T> {
		value: Option<T>,
		closed: bool,
		waker: Option<Waker>,
	}

	fn lock<T>(shared: &Mutex<Shared<T>>) -> MutexGuard<'_, Shared<T>> {
		shared.lock().unwrap_or_else(PoisonError::into_inner)
	}

	/// The sender went away without sending.
	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	pub struct Canceled;

	pub struct Sender<T>(Arc<Mutex<Shared<T>>>);

	pub struct Receiver<T>(Arc<Mutex<Shared<T>>>);

	pub fn channel<T>() -> (Sender<T>, Receiver<T>) {
		let shared = Arc::new(Mutex::new(Shared {
			value: None,
			closed: false,
			waker: None,
		}));
		(Sender(shared.clone()), Receiver(shared))
	}

	impl<T> Sender<T> {
		pub fn send(self, value: T) {
			lock(&self.0).value = Some(value);
			// Drop wakes the receiver.
		}
	}

	impl<T> Drop for Sender<T> {
		fn drop(&mut self) {
			let waker = {
				let mut shared = lock(&self.0);
				shared.closed = true;
				shared.waker.take()
			};
			if let Some(waker) = waker {
				waker.wake();
			}
		}
	}

	impl<T> Receiver<T> {
		/// The result if it has arrived, without waiting.
		pub fn try_recv(&mut self) -> Option<Result<T, Canceled>> {
			let mut shared = lock(&self.0);
			match shared.value.take() {
				Some(value) => Some(Ok(value)),
				None if shared.closed => Some(Err(Canceled)),
				None => None,
			}
		}
	}

	impl<T> Future for Receiver<T> {
		type Output = Result<T, Canceled>;

		fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
			if let Some(result) = self.try_recv() {
				return Poll::Ready(result);
			}
			lock(&self.0).waker = Some(cx.waker().clone());
			// The sender may have finished between the two locks.
			match self.try_recv() {
				Some(result) => Poll::Ready(result),
				None => Poll::Pending,
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use std::future::Future as _;
	use std::pin::Pin;
	use std::task::{Context, Poll, Waker};

	use super::*;

	fn poll<T>(receiver: &mut oneshot::Receiver<T>) -> Poll<Result<T, oneshot::Canceled>> {
		Pin::new(receiver).poll(&mut Context::from_waker(Waker::noop()))
	}

	#[test]
	fn a_dialog_opens_resolves_and_closes() {
		let mut stack = Stack::new();
		let (id, mut result) = stack.push("rename");
		assert!(stack.contains(id));
		assert_eq!(stack.top(), Some(&"rename"));
		assert!(poll(&mut result).is_pending());
		assert_eq!(stack.resolve(id, DialogResult::Confirmed), Some("rename"));
		assert!(stack.is_empty());
		assert_eq!(poll(&mut result), Poll::Ready(Ok(DialogResult::Confirmed)));
		assert_eq!(stack.resolve(id, DialogResult::Dismissed), None);
	}

	#[test]
	fn dialogs_stack_and_close_in_any_order() {
		let mut stack = Stack::new();
		let (first, mut first_result) = stack.push(1);
		let (second, _) = stack.push(2);
		assert_ne!(first, second);
		assert_eq!(stack.top(), Some(&2));
		stack.resolve(first, DialogResult::Dismissed);
		assert_eq!(stack.top(), Some(&2));
		assert_eq!(first_result.try_recv(), Some(Ok(DialogResult::Dismissed)));
	}

	#[test]
	fn dropping_the_host_cancels_open_dialogs() {
		let mut stack = Stack::new();
		let (_, mut result) = stack.push(());
		drop(stack);
		assert_eq!(poll(&mut result), Poll::Ready(Err(oneshot::Canceled)));
	}

	#[test]
	fn escape_is_scoped_to_the_dialog() {
		for binding in key_bindings() {
			assert!(binding.predicate().is_some());
		}
	}
}
