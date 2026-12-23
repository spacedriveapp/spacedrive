//! `Popover` from `@spacedrive/primitives` 0.2.3 (`src/Popover.tsx`): a
//! trigger, and a panel that opens centered under it in the window's
//! [`layer`](crate::layer). The trigger's click toggles it; Escape and a click
//! outside close it. The panel is `flex flex-col rounded-2xl text-sm text-ink
//! bg-app-overlay border border-app-line shadow-2xl`, `sideOffset` 8.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
	canvas, div, point, px, Anchor, AnyElement, App, AppContext as _, Bounds, Context, ElementId,
	InteractiveElement as _, IntoElement, ParentElement, Pixels, Render, RenderOnce,
	StatefulInteractiveElement as _, Styled as _, Window,
};
use smallvec::SmallVec;

use sd_native_theme::ActiveTheme as _;

use crate::layer::{self, LayerId, LayerOptions};

/// `sideOffset = 8` (Popover.tsx:22).
pub const SIDE_OFFSET: Pixels = px(8.0);
/// `rounded-2xl`: `--radius-2xl: 1rem` (tailwindcss 4.1 theme.css).
const RADIUS_2XL: Pixels = px(16.0);

type Content = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// Opens a popover panel centered under `trigger`, in window coordinates.
pub fn open_popover(
	window: &mut Window,
	cx: &mut App,
	trigger: Bounds<Pixels>,
	content: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
) -> Option<LayerId> {
	open_with(window, cx, trigger, Rc::new(content))
}

fn open_with(
	window: &mut Window,
	cx: &mut App,
	trigger: Bounds<Pixels>,
	content: Content,
) -> Option<LayerId> {
	let panel = cx.new(|_| Panel { content });
	let options = LayerOptions::at(point(trigger.center().x, trigger.bottom()))
		.anchor(Anchor::TopCenter)
		.offset(point(px(0.0), SIDE_OFFSET))
		.trigger(trigger);
	layer::open(window, cx, panel, options)
}

/// A trigger that opens `content` in a popover under it.
#[derive(IntoElement)]
pub struct Popover {
	id: ElementId,
	trigger: AnyElement,
	content: Content,
}

impl Popover {
	pub fn new(
		id: impl Into<ElementId>,
		trigger: impl IntoElement,
		content: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
	) -> Self {
		Popover {
			id: id.into(),
			trigger: trigger.into_any_element(),
			content: Rc::new(content),
		}
	}
}

#[derive(Default)]
struct PopoverState {
	trigger: Rc<Cell<Option<Bounds<Pixels>>>>,
	layer: Option<LayerId>,
}

impl RenderOnce for Popover {
	fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
		let state = window.use_keyed_state(self.id.clone(), cx, |_, _| PopoverState::default());
		let trigger = state.read(cx).trigger.clone();
		let content = self.content;
		div()
			.id(self.id)
			.relative()
			.child(self.trigger)
			.child(
				canvas(move |frame, _, _| trigger.set(Some(frame)), |_, _, _, _| {})
					.absolute()
					.top_0()
					.left_0()
					.size_full(),
			)
			.on_click(move |_, window, cx| {
				let open = state
					.read(cx)
					.layer
					.filter(|id| layer::is_open(*id, window, cx));
				if let Some(id) = open {
					layer::dismiss(id, window, cx);
					state.update(cx, |state, _| state.layer = None);
					return;
				}
				let Some(trigger) = state.read(cx).trigger.get() else {
					return;
				};
				let id = open_with(window, cx, trigger, content.clone());
				state.update(cx, |state, _| state.layer = id);
			})
	}
}

/// The popover's panel, drawn where it is placed. A popover opens one in
/// the layer; the gallery draws one in place.
#[derive(IntoElement, Default)]
pub struct PopoverPanel {
	children: SmallVec<[AnyElement; 2]>,
}

impl PopoverPanel {
	pub fn new() -> Self {
		PopoverPanel::default()
	}
}

impl ParentElement for PopoverPanel {
	fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
		self.children.extend(elements);
	}
}

impl RenderOnce for PopoverPanel {
	fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
		let theme = cx.theme();
		div()
			.flex()
			.flex_col()
			.rounded(RADIUS_2XL)
			.text_size(theme.text_sm)
			.text_color(theme.ink)
			.bg(theme.app_overlay)
			.border_1()
			.border_color(theme.app_line)
			.shadow(layer::shadow_2xl())
			.children(self.children)
	}
}

/// What a popover opens in the layer.
struct Panel {
	content: Content,
}

impl Render for Panel {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		PopoverPanel::new().child((self.content)(window, cx))
	}
}
