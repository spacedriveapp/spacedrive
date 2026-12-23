//! Toasts from `@spacedrive/primitives` 0.2.3 (`src/Toast.tsx`) over sonner's
//! defaults, which the app's `<Toaster />` keeps (Shell.tsx:130@723724b): one
//! stack at the bottom right, each toast gone after 4 s, at most three shown.
//!
//! A window keeps one [`ToastHost`] and calls [`ToastHost::show`]. The timing
//! lives in [`ToastQueue`], which takes the time as an argument so the
//! timeout is tested without a clock.

use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
	anchored, deferred, div, point, px, svg, Anchor, AnyElement, App, BoxShadow, ClickEvent,
	Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
	Render, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
};

use sd_native_theme::{ActiveTheme as _, Theme};

/// sonner's `TOAST_LIFETIME`, and primitives' `TOAST_TIMEOUT` (Toast.tsx:24).
pub const TOAST_TIMEOUT: Duration = Duration::from_millis(4000);
/// sonner's `VISIBLE_TOASTS_AMOUNT`.
pub const VISIBLE_TOASTS: usize = 3;
/// sonner's `TOAST_WIDTH`.
const WIDTH: Pixels = px(356.0);
/// sonner's viewport offset from the window's edges.
const OFFSET: Pixels = px(32.0);
/// sonner's `GAP` between toasts.
const GAP: Pixels = px(14.0);

// Phosphor files by path: these weights are bundled but have no `Icon` case,
// and the icon list belongs to the theme crate. `warning-circle` has no
// bundled fill, so the error icon is the regular weight.
const CHECK_CIRCLE_FILL: &str = "icons/phosphor/fill/check-circle.svg";
const INFO_FILL: &str = "icons/phosphor/fill/info.svg";
const WARNING_CIRCLE: &str = "icons/phosphor/regular/warning-circle.svg";
const X_BOLD: &str = "icons/phosphor/bold/x.svg";

/// The toast's `type` (Toast.tsx:37), less `warning`, which no surface uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToastKind {
	/// `Info`, in the toast's faint ink.
	#[default]
	Info,
	/// `CheckCircle`, green.
	Success,
	/// `WarningCircle`, red.
	Error,
}

impl ToastKind {
	pub const ALL: &'static [ToastKind] = &[ToastKind::Info, ToastKind::Success, ToastKind::Error];

	/// The icon's asset path and color (Toast.tsx:101-122).
	fn icon(self, theme: &Theme) -> (&'static str, Hsla) {
		match self {
			ToastKind::Info => (INFO_FILL, theme.ink_faint),
			ToastKind::Success => (CHECK_CIRCLE_FILL, theme.status_success),
			ToastKind::Error => (WARNING_CIRCLE, theme.status_error),
		}
	}
}

/// One toast: a kind, a title and an optional body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
	pub kind: ToastKind,
	pub title: SharedString,
	pub body: Option<SharedString>,
	/// `None` keeps it until it is dismissed.
	pub duration: Option<Duration>,
}

impl Toast {
	pub fn new(kind: ToastKind, title: impl Into<SharedString>) -> Self {
		Toast {
			kind,
			title: title.into(),
			body: None,
			duration: Some(TOAST_TIMEOUT),
		}
	}

	pub fn info(title: impl Into<SharedString>) -> Self {
		Toast::new(ToastKind::Info, title)
	}

	pub fn success(title: impl Into<SharedString>) -> Self {
		Toast::new(ToastKind::Success, title)
	}

	pub fn error(title: impl Into<SharedString>) -> Self {
		Toast::new(ToastKind::Error, title)
	}

	pub fn body(mut self, body: impl Into<SharedString>) -> Self {
		self.body = Some(body.into());
		self
	}

	/// Stay until dismissed, as the update offer does.
	pub fn sticky(mut self) -> Self {
		self.duration = None;
		self
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ToastId(u64);

struct Entry {
	id: ToastId,
	toast: Toast,
	deadline: Option<Instant>,
}

/// The toasts and when each goes, oldest first.
#[derive(Default)]
pub struct ToastQueue {
	next_id: u64,
	entries: Vec<Entry>,
}

impl ToastQueue {
	pub fn push(&mut self, toast: Toast, now: Instant) -> ToastId {
		let id = ToastId(self.next_id);
		self.next_id += 1;
		let deadline = toast.duration.map(|duration| now + duration);
		self.entries.push(Entry {
			id,
			toast,
			deadline,
		});
		id
	}

	/// Replace toast `id` in place, as the download progress does, and
	/// restart its timeout. False if it is gone.
	pub fn update(&mut self, id: ToastId, toast: Toast, now: Instant) -> bool {
		let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
			return false;
		};
		entry.deadline = toast.duration.map(|duration| now + duration);
		entry.toast = toast;
		true
	}

	pub fn dismiss(&mut self, id: ToastId) -> bool {
		let before = self.entries.len();
		self.entries.retain(|entry| entry.id != id);
		self.entries.len() != before
	}

	/// Remove every toast whose time is up at `now`; how many went.
	pub fn expire(&mut self, now: Instant) -> usize {
		let before = self.entries.len();
		self.entries
			.retain(|entry| entry.deadline.is_none_or(|deadline| deadline > now));
		before - self.entries.len()
	}

	/// When the next toast goes.
	pub fn next_deadline(&self) -> Option<Instant> {
		self.entries.iter().filter_map(|entry| entry.deadline).min()
	}

	/// The newest [`VISIBLE_TOASTS`], oldest first.
	pub fn visible(&self) -> impl Iterator<Item = (ToastId, &Toast)> {
		let skip = self.entries.len().saturating_sub(VISIBLE_TOASTS);
		self.entries
			.iter()
			.skip(skip)
			.map(|entry| (entry.id, &entry.toast))
	}

	pub fn len(&self) -> usize {
		self.entries.len()
	}

	pub fn is_empty(&self) -> bool {
		self.entries.is_empty()
	}
}

/// A window's toasts, drawn in a deferred layer at its bottom right. Render
/// it anywhere in the window.
#[derive(Default)]
pub struct ToastHost {
	queue: ToastQueue,
	/// Bumped on every reschedule, so only the latest timer acts.
	epoch: u64,
}

impl ToastHost {
	pub fn new(_cx: &mut Context<Self>) -> Self {
		ToastHost::default()
	}

	pub fn show(&mut self, toast: Toast, cx: &mut Context<Self>) -> ToastId {
		let id = self.queue.push(toast, Instant::now());
		self.schedule(cx);
		cx.notify();
		id
	}

	pub fn update(&mut self, id: ToastId, toast: Toast, cx: &mut Context<Self>) -> bool {
		let updated = self.queue.update(id, toast, Instant::now());
		self.schedule(cx);
		cx.notify();
		updated
	}

	pub fn dismiss(&mut self, id: ToastId, cx: &mut Context<Self>) {
		if self.queue.dismiss(id) {
			self.schedule(cx);
			cx.notify();
		}
	}

	pub fn len(&self) -> usize {
		self.queue.len()
	}

	pub fn is_empty(&self) -> bool {
		self.queue.is_empty()
	}

	/// Wake at the next deadline, expire what is due and schedule again.
	fn schedule(&mut self, cx: &mut Context<Self>) {
		self.epoch += 1;
		let epoch = self.epoch;
		let Some(deadline) = self.queue.next_deadline() else {
			return;
		};
		cx.spawn(async move |this, cx| {
			let wait = deadline.saturating_duration_since(Instant::now());
			cx.background_executor().timer(wait).await;
			let _ = this.update(cx, |host, cx| {
				if host.epoch == epoch {
					host.queue.expire(Instant::now());
					host.schedule(cx);
					cx.notify();
				}
			});
		})
		.detach();
	}
}

impl Render for ToastHost {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		if self.queue.is_empty() {
			return div();
		}
		let viewport = window.viewport_size();
		let cards: Vec<AnyElement> = self
			.queue
			.visible()
			.map(|(id, toast)| {
				ToastCard::new(id.0, toast.clone())
					.on_dismiss(cx.listener(move |host, _, _, cx| host.dismiss(id, cx)))
					.into_any_element()
			})
			.collect();
		div().child(
			deferred(
				anchored()
					.position(point(viewport.width - OFFSET, viewport.height - OFFSET))
					.anchor(Anchor::BottomRight)
					.child(div().flex().flex_col().gap(GAP).w(WIDTH).children(cards)),
			)
			.with_priority(3),
		)
	}
}

type DismissHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// One toast as drawn (Toast.tsx:28-34, 101-228). [`ToastHost`] draws these;
/// the gallery draws them on their own.
#[derive(IntoElement)]
pub struct ToastCard {
	key: u64,
	toast: Toast,
	on_dismiss: Option<DismissHandler>,
}

impl ToastCard {
	/// `key` tells cards apart within a window.
	pub fn new(key: u64, toast: Toast) -> Self {
		ToastCard {
			key,
			toast,
			on_dismiss: None,
		}
	}

	/// What the close X does.
	pub fn on_dismiss(
		mut self,
		handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
	) -> Self {
		self.on_dismiss = Some(Box::new(handler));
		self
	}
}

impl RenderOnce for ToastCard {
	fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
		let theme = cx.theme();
		let (icon, icon_color) = self.toast.kind.icon(theme);
		let has_body = self.toast.body.is_some();
		// `shadow-lg`: 0 10px 15px -3px and 0 4px 6px -4px, black at 10%.
		let shadow = gpui::black().opacity(0.1);
		div()
			.w_full()
			.flex()
			.gap(px(8.0))
			.map(|card| {
				if has_body {
					card.items_start()
				} else {
					card.items_center()
				}
			})
			.overflow_hidden()
			.p(px(12.0))
			.rounded(theme.radius_md)
			.border_1()
			.border_color(theme.app_line)
			.bg(theme.app_dark_box.opacity(0.9))
			.shadow(vec![
				BoxShadow {
					color: shadow,
					offset: point(px(0.0), px(10.0)),
					blur_radius: px(15.0),
					spread_radius: px(-3.0),
					inset: false,
				},
				BoxShadow {
					color: shadow,
					offset: point(px(0.0), px(4.0)),
					blur_radius: px(6.0),
					spread_radius: px(-4.0),
					inset: false,
				},
			])
			.text_size(theme.text_sm)
			.text_color(theme.ink_faint)
			.cursor_default()
			.child(
				div().when(has_body, |slot| slot.mt(px(1.0))).child(
					svg()
						.path(icon)
						.size(px(16.0))
						.flex_none()
						.text_color(icon_color),
				),
			)
			.child(
				div()
					.flex()
					.flex_col()
					.flex_grow(1.0)
					.min_w(px(0.0))
					.child(
						div()
							.font_weight(FontWeight::MEDIUM)
							.text_color(theme.ink)
							.child(self.toast.title),
					)
					.when_some(self.toast.body, |text, body| {
						text.child(div().mt(px(2.0)).child(body))
					}),
			)
			.child(
				div()
					.id(("toast-close", self.key))
					.flex_none()
					.cursor_pointer()
					.child(
						svg()
							.path(X_BOLD)
							.size(theme.text_sm)
							.text_color(theme.ink_faint),
					)
					.when_some(self.on_dismiss, |close, handler| close.on_click(handler)),
			)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_toast_goes_after_four_seconds() {
		let start = Instant::now();
		let mut queue = ToastQueue::default();
		queue.push(Toast::success("Renaming 3 items"), start);
		assert_eq!(queue.next_deadline(), Some(start + TOAST_TIMEOUT));
		assert_eq!(queue.expire(start + Duration::from_millis(3999)), 0);
		assert_eq!(queue.len(), 1);
		assert_eq!(queue.expire(start + TOAST_TIMEOUT), 1);
		assert!(queue.is_empty());
		assert_eq!(queue.next_deadline(), None);
	}

	#[test]
	fn each_toast_keeps_its_own_clock() {
		let start = Instant::now();
		let mut queue = ToastQueue::default();
		queue.push(Toast::info("first"), start);
		let second = queue.push(Toast::info("second"), start + Duration::from_secs(1));
		assert_eq!(queue.expire(start + TOAST_TIMEOUT), 1);
		assert_eq!(
			queue.visible().map(|(id, _)| id).collect::<Vec<_>>(),
			[second]
		);
		assert_eq!(queue.next_deadline(), Some(start + Duration::from_secs(5)));
	}

	#[test]
	fn a_sticky_toast_stays_until_dismissed() {
		let start = Instant::now();
		let mut queue = ToastQueue::default();
		let id = queue.push(Toast::info("Spacedrive 2.1 is available").sticky(), start);
		assert_eq!(queue.next_deadline(), None);
		assert_eq!(queue.expire(start + Duration::from_secs(3600)), 0);
		assert!(queue.dismiss(id));
		assert!(!queue.dismiss(id));
	}

	#[test]
	fn an_update_replaces_in_place_and_restarts_the_clock() {
		let start = Instant::now();
		let mut queue = ToastQueue::default();
		let id = queue.push(Toast::info("Downloading..."), start);
		let later = start + Duration::from_secs(3);
		assert!(queue.update(id, Toast::info("Downloading... 50%"), later));
		assert_eq!(queue.expire(start + TOAST_TIMEOUT), 0);
		assert_eq!(
			queue.visible().next().unwrap().1.title,
			"Downloading... 50%"
		);
		assert_eq!(queue.expire(later + TOAST_TIMEOUT), 1);
	}

	#[test]
	fn three_newest_are_visible() {
		let now = Instant::now();
		let mut queue = ToastQueue::default();
		let ids: Vec<_> = (0..5)
			.map(|n| queue.push(Toast::info(format!("toast {n}")), now))
			.collect();
		let visible: Vec<_> = queue.visible().map(|(id, _)| id).collect();
		assert_eq!(visible, ids[2..]);
		queue.dismiss(ids[4]);
		let visible: Vec<_> = queue.visible().map(|(id, _)| id).collect();
		assert_eq!(visible, ids[1..4]);
	}
}
