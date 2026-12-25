//! The gallery's `Dialog` section: buttons that open a rename dialog and a
//! danger dialog, and the result each resolved with.

use gpui::{
	div, px, AnyElement, App, AppContext as _, Context, Entity, Focusable as _, IntoElement,
	ParentElement as _, Render, RenderOnce, SharedString, Styled as _, Subscription, Window,
};

use sd_native_theme::{ActiveTheme as _, Icon};

use super::Section;
use crate::{Button, Dialog, DialogHost, DialogId, DialogResult, TextInput, TextInputEvent};

pub(super) const SECTION: Section = Section {
	title: "Dialog",
	body,
};

fn body(_cx: &App) -> AnyElement {
	Sample.into_any_element()
}

#[derive(IntoElement)]
struct Sample;

impl RenderOnce for Sample {
	fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
		window.use_keyed_state("gallery-dialog", cx, DialogDemo::new)
	}
}

struct DialogDemo {
	host: Entity<DialogHost>,
	open: Option<DialogId>,
	result: SharedString,
	_subscription: Option<Subscription>,
}

impl DialogDemo {
	fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
		DialogDemo {
			host: cx.new(DialogHost::new),
			open: None,
			result: "No dialog yet".into(),
			_subscription: None,
		}
	}

	fn open_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let input = cx.new(|cx| {
			let mut input = TextInput::new(window, cx).with_text("Vacation photo.jpeg");
			input.select_name_without_extension(cx);
			input
		});
		let dialog = Dialog::new("Rename")
			.icon(Icon::Info)
			.description("Enter confirms; Escape or Close dismisses.")
			.body(input.clone())
			.cta("Rename")
			.width(px(480.0))
			.initial_focus(input.focus_handle(cx));
		self.open(dialog, Some(input), window, cx);
	}

	fn open_danger(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let dialog = Dialog::new("Delete 3 items")
			.description("They move to the Trash.")
			.cta("Delete")
			.danger();
		self.open(dialog, None, window, cx);
	}

	fn open(
		&mut self,
		dialog: Dialog,
		input: Option<Entity<TextInput>>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let (id, result) = self
			.host
			.update(cx, |host, cx| host.open(dialog, window, cx));
		self.open = Some(id);
		self._subscription = input.as_ref().map(|input| {
			cx.subscribe_in(input, window, move |demo, _, event, window, cx| {
				if *event == TextInputEvent::Confirm {
					demo.host.update(cx, |host, cx| {
						host.resolve(id, DialogResult::Confirmed, window, cx)
					});
				}
			})
		});
		cx.spawn(async move |this, cx| {
			let result = result.await;
			let _ = this.update(cx, |demo, cx| {
				let text = input
					.map(|input| format!(" with {:?}", input.read(cx).text()))
					.unwrap_or_default();
				demo.result = match result {
					Ok(result) => format!("{result:?}{text}"),
					Err(_) => "Canceled".to_owned(),
				}
				.into();
				demo.open = None;
				cx.notify();
			});
		})
		.detach();
	}
}

impl Render for DialogDemo {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		div()
			.flex()
			.items_center()
			.gap(px(12.0))
			.child(
				Button::new("gallery-dialog-rename", "Open rename dialog")
					.on_click(cx.listener(|demo, _, window, cx| demo.open_rename(window, cx))),
			)
			.child(
				Button::new("gallery-dialog-danger", "Open danger dialog")
					.on_click(cx.listener(|demo, _, window, cx| demo.open_danger(window, cx))),
			)
			.child(
				div()
					.text_size(theme.text_xs)
					.text_color(theme.ink_faint)
					.child(self.result.clone()),
			)
			.child(self.host.clone())
	}
}
