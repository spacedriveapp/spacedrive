//! The gallery's `TextInput` section: a rename field with the stem selected,
//! a placeholder, the error state, every size, and the last event seen, so
//! typing, IME composition, the clipboard and undo can be tried live.

use gpui::{
	div, px, AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _,
	Render, RenderOnce, SharedString, Styled as _, Subscription, Window,
};

use sd_native_theme::ActiveTheme as _;

use super::Section;
use crate::{InputSize, InputVariant, TextInput, TextInputEvent};

pub(super) const SECTION: Section = Section {
	title: "Input",
	body,
};

fn body(_cx: &App) -> AnyElement {
	Sample.into_any_element()
}

/// Keeps the demo's fields alive across frames.
#[derive(IntoElement)]
struct Sample;

impl RenderOnce for Sample {
	fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
		window.use_keyed_state("gallery-input", cx, InputDemo::new)
	}
}

struct InputDemo {
	rename: Entity<TextInput>,
	empty: Entity<TextInput>,
	error: Entity<TextInput>,
	transparent: Entity<TextInput>,
	sizes: Vec<Entity<TextInput>>,
	last_event: SharedString,
	_subscriptions: Vec<Subscription>,
}

impl InputDemo {
	fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
		let rename = cx.new(|cx| {
			let mut input = TextInput::new(window, cx).with_text("Vacation photo.jpeg");
			input.select_name_without_extension(cx);
			input
		});
		let empty = cx.new(|cx| TextInput::new(window, cx).with_placeholder("Type here…"));
		let error = cx.new(|cx| {
			let mut input = TextInput::new(window, cx).with_text("name/with/slashes");
			input.set_error(true, cx);
			input
		});
		let transparent = cx.new(|cx| {
			TextInput::new(window, cx)
				.with_variant(InputVariant::Transparent)
				.with_placeholder("Transparent")
		});
		let sizes = InputSize::ALL
			.iter()
			.map(|size| {
				cx.new(|cx| {
					TextInput::new(window, cx)
						.with_size(*size)
						.with_placeholder(format!("{size:?}"))
				})
			})
			.collect();
		let subscriptions = [&rename, &empty]
			.into_iter()
			.map(|input| {
				cx.subscribe(input, |demo, input, event: &TextInputEvent, cx| {
					demo.last_event = format!("{event:?}: {:?}", input.read(cx).text()).into();
					cx.notify();
				})
			})
			.collect();
		InputDemo {
			rename,
			empty,
			error,
			transparent,
			sizes,
			last_event: "No event yet".into(),
			_subscriptions: subscriptions,
		}
	}
}

impl Render for InputDemo {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		let row = |label: &'static str, input: Entity<TextInput>| {
			div()
				.flex()
				.items_center()
				.gap(px(12.0))
				.child(
					div()
						.w(px(96.0))
						.text_size(theme.text_xs)
						.text_color(theme.ink_dull)
						.child(label),
				)
				.child(div().w(px(280.0)).child(input))
		};
		div()
			.flex()
			.flex_col()
			.gap(px(10.0))
			.child(row("Rename", self.rename.clone()))
			.child(row("Placeholder", self.empty.clone()))
			.child(row("Error", self.error.clone()))
			.child(row("Transparent", self.transparent.clone()))
			.child(
				div().flex().items_center().gap(px(8.0)).children(
					self.sizes
						.iter()
						.map(|input| div().w(px(96.0)).child(input.clone())),
				),
			)
			.child(
				div()
					.text_size(theme.text_xs)
					.text_color(theme.ink_faint)
					.child(self.last_event.clone()),
			)
	}
}
