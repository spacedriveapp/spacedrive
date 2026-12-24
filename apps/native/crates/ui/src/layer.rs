//! # Layer
//!
//! The window's overlay stack: popovers, menus and submenus draw here, above
//! everything else, in the order they opened. Each layer is a view placed
//! with `anchored` at a window point and drawn with `deferred`, so it escapes
//! every clip and paints over the window, and a later layer paints over an
//! earlier one. Every layer keeps `WINDOW_MARGIN` from the window edge, as
//! Radix's `collisionPadding` 8 does.
//!
//! A layer closes on Escape and on a mouse down outside it and outside every
//! layer above it, so a click in a submenu keeps its menu open. Closing a
//! layer closes every layer above it and gives focus back to whatever held it
//! when the layer opened.
//!
//! A window hosts its stack once: its root renders [`slot`] as its last
//! child. Code anywhere in the window then opens a layer with [`open`].

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
	anchored, canvas, deferred, div, hsla, point, px, Anchor, AnyView, App, AppContext as _,
	Bounds, BoxShadow, Context, Entity, FocusHandle, Global, InteractiveElement as _, IntoElement,
	KeyDownEvent, ParentElement as _, Pixels, Point, Render, Styled as _, WeakEntity, Window,
	WindowId,
};

/// The gap a layer keeps from the window edge (`collisionPadding` 8).
pub const WINDOW_MARGIN: Pixels = px(8.0);

/// `shadow-2xl`: `0 25px 50px -12px rgb(0 0 0 / 0.25)` (tailwindcss 4.1).
pub(crate) fn shadow_2xl() -> Vec<BoxShadow> {
	vec![BoxShadow {
		color: hsla(0.0, 0.0, 0.0, 0.25),
		offset: point(px(0.0), px(25.0)),
		blur_radius: px(50.0),
		spread_radius: px(-12.0),
		inset: false,
	}]
}

/// One open layer, for closing it later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayerId(u64);

/// What takes focus when a layer opens.
#[derive(Clone, Default)]
pub enum LayerFocus {
	/// The layer itself, so Escape reaches it.
	#[default]
	Layer,
	/// A handle inside the layer's view, such as a menu's.
	Handle(FocusHandle),
	/// Nothing moves: a submenu opened by hover leaves focus in its menu.
	Keep,
}

/// Where a layer opens and how it behaves.
#[derive(Clone)]
pub struct LayerOptions {
	position: Point<Pixels>,
	anchor: Anchor,
	offset: Point<Pixels>,
	focus: LayerFocus,
	trigger: Option<Bounds<Pixels>>,
	dismiss_on_outside: bool,
}

impl LayerOptions {
	/// A layer whose top left corner sits at `position`, in window
	/// coordinates.
	pub fn at(position: Point<Pixels>) -> Self {
		LayerOptions {
			position,
			anchor: Anchor::TopLeft,
			offset: Point::default(),
			focus: LayerFocus::default(),
			trigger: None,
			dismiss_on_outside: true,
		}
	}

	/// Which point of the layer sits at the position.
	pub fn anchor(mut self, anchor: Anchor) -> Self {
		self.anchor = anchor;
		self
	}

	/// Moves the layer by this much from the position.
	pub fn offset(mut self, offset: Point<Pixels>) -> Self {
		self.offset = offset;
		self
	}

	pub fn focus(mut self, focus: LayerFocus) -> Self {
		self.focus = focus;
		self
	}

	/// The bounds of what opened the layer. A mouse down there does not
	/// close it, so the trigger can toggle it with its own click.
	pub fn trigger(mut self, trigger: Bounds<Pixels>) -> Self {
		self.trigger = Some(trigger);
		self
	}

	/// Whether a mouse down outside closes the layer. On by default.
	pub fn dismiss_on_outside(mut self, dismiss: bool) -> Self {
		self.dismiss_on_outside = dismiss;
		self
	}
}

struct Layer {
	id: LayerId,
	view: AnyView,
	options: LayerOptions,
	/// The layer's own handle, tracked by its frame.
	focus: FocusHandle,
	/// What held focus when the layer opened.
	restore: Option<FocusHandle>,
	/// Where the layer drew last frame, for outside clicks.
	bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

/// One window's layers, bottom first.
pub struct LayerStack {
	layers: Vec<Layer>,
	next_id: u64,
}

impl LayerStack {
	pub fn len(&self) -> usize {
		self.layers.len()
	}

	pub fn is_empty(&self) -> bool {
		self.layers.is_empty()
	}

	/// Where the layer at `index` drew last frame.
	pub fn bounds(&self, index: usize) -> Option<Bounds<Pixels>> {
		self.layers.get(index).and_then(|layer| layer.bounds.get())
	}

	fn index_of(&self, id: LayerId) -> Option<usize> {
		self.layers.iter().position(|layer| layer.id == id)
	}

	/// Whether a mouse down at `position` closes layer `id`: it is outside
	/// the layer, its trigger and every layer above it.
	fn closes_on(&self, id: LayerId, position: Point<Pixels>) -> bool {
		let Some(index) = self.index_of(id) else {
			return false;
		};
		let layer = &self.layers[index];
		if !layer.options.dismiss_on_outside
			|| layer
				.options
				.trigger
				.is_some_and(|trigger| trigger.contains(&position))
		{
			return false;
		}
		!self.layers[index + 1..].iter().any(|above| {
			above
				.bounds
				.get()
				.is_some_and(|bounds| bounds.contains(&position))
		})
	}
}

/// Each window's stack, by window.
#[derive(Default)]
struct Registry(HashMap<WindowId, Entity<LayerStack>>);

impl Global for Registry {}

/// The window's layer stack, created on first use. The window's root
/// renders it once, as its last child; the stack draws nothing in place.
pub fn slot(window: &mut Window, cx: &mut App) -> Entity<LayerStack> {
	let id = window.window_handle().window_id();
	if let Some(stack) = cx.default_global::<Registry>().0.get(&id) {
		return stack.clone();
	}
	let stack = cx.new(|_| LayerStack {
		layers: Vec::new(),
		next_id: 0,
	});
	cx.default_global::<Registry>().0.insert(id, stack.clone());
	stack
}

fn stack(window: &Window, cx: &App) -> Option<Entity<LayerStack>> {
	cx.try_global::<Registry>()?
		.0
		.get(&window.window_handle().window_id())
		.cloned()
}

/// Opens `view` as the window's top layer. `None` when the window hosts no
/// [`slot`].
pub fn open(
	window: &mut Window,
	cx: &mut App,
	view: impl Into<AnyView>,
	options: LayerOptions,
) -> Option<LayerId> {
	let stack = stack(window, cx)?;
	let restore = window.focused(cx);
	let view = view.into();
	let (id, focus) = stack.update(cx, |stack, cx| {
		let id = LayerId(stack.next_id);
		stack.next_id += 1;
		let own = cx.focus_handle();
		let focus = match &options.focus {
			LayerFocus::Layer => Some(own.clone()),
			LayerFocus::Handle(handle) => Some(handle.clone()),
			LayerFocus::Keep => None,
		};
		stack.layers.push(Layer {
			id,
			view,
			options,
			focus: own,
			restore,
			bounds: Rc::default(),
		});
		cx.notify();
		(id, focus)
	});
	if let Some(focus) = focus {
		window.focus(&focus, cx);
	}
	Some(id)
}

/// Closes layer `id` and every layer above it, and gives focus back to what
/// held it when `id` opened. Closing a closed layer does nothing.
pub fn dismiss(id: LayerId, window: &mut Window, cx: &mut App) {
	let Some(stack) = stack(window, cx) else {
		return;
	};
	let restore = stack.update(cx, |stack, cx| {
		let index = stack.index_of(id)?;
		let closed = stack.layers.split_off(index);
		cx.notify();
		closed.into_iter().next().and_then(|layer| layer.restore)
	});
	if let Some(restore) = restore {
		window.focus(&restore, cx);
	}
}

/// Closes every layer in the window.
pub fn dismiss_all(window: &mut Window, cx: &mut App) {
	let first = stack(window, cx).and_then(|stack| stack.read(cx).layers.first().map(|l| l.id));
	if let Some(first) = first {
		dismiss(first, window, cx);
	}
}

pub fn is_open(id: LayerId, window: &Window, cx: &App) -> bool {
	stack(window, cx).is_some_and(|stack| stack.read(cx).index_of(id).is_some())
}

/// How many layers the window has open.
pub fn count(window: &Window, cx: &App) -> usize {
	stack(window, cx).map_or(0, |stack| stack.read(cx).len())
}

fn on_outside(
	stack: &WeakEntity<LayerStack>,
	id: LayerId,
	position: Point<Pixels>,
	window: &mut Window,
	cx: &mut App,
) {
	let Some(stack) = stack.upgrade() else {
		return;
	};
	if stack.read(cx).closes_on(id, position) {
		dismiss(id, window, cx);
	}
}

impl Render for LayerStack {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let stack = cx.entity().downgrade();
		div().children(self.layers.iter().enumerate().map(|(index, layer)| {
			let id = layer.id;
			let bounds = layer.bounds.clone();
			let outside = stack.clone();
			deferred(
				anchored()
					.position(layer.options.position)
					.anchor(layer.options.anchor)
					.offset(layer.options.offset)
					.snap_to_window_with_margin(WINDOW_MARGIN)
					.child(
						div()
							.id(("layer", id.0))
							.relative()
							.track_focus(&layer.focus)
							.occlude()
							.on_mouse_down_out(move |event, window, cx| {
								on_outside(&outside, id, event.position, window, cx)
							})
							.on_key_down(move |event: &KeyDownEvent, window, cx| {
								if event.keystroke.key == "escape" {
									dismiss(id, window, cx);
									cx.stop_propagation();
								}
							})
							.child(layer.view.clone())
							.child(
								canvas(move |frame, _, _| bounds.set(Some(frame)), |_, _, _, _| {})
									.absolute()
									.top_0()
									.left_0()
									.size_full(),
							),
					),
			)
			.with_priority(index + 1)
		}))
	}
}
