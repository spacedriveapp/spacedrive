//! The gallery's `Toast` section: one card per kind, drawn in place, and
//! buttons that raise live toasts at the window's bottom right.

use gpui::{
	div, px, AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _,
	Render, RenderOnce, Styled as _, Window,
};

use super::Section;
use crate::{Button, Toast, ToastCard, ToastHost, ToastKind};

pub(super) const SECTION: Section = Section {
	title: "Toast",
	body,
};

/// The sample for a kind. The match has no wildcard, so a new kind stops
/// this compiling until it has one.
fn sample(kind: ToastKind) -> Toast {
	match kind {
		ToastKind::Info => Toast::info("Nothing to undo"),
		ToastKind::Success => Toast::success("Renaming 3 items"),
		ToastKind::Error => Toast::error("Cannot Share")
			.body("This file cannot be shared from its current location"),
	}
}

fn body(_cx: &App) -> AnyElement {
	Sample.into_any_element()
}

#[derive(IntoElement)]
struct Sample;

impl RenderOnce for Sample {
	fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
		window.use_keyed_state("gallery-toast", cx, |_, cx| ToastDemo {
			host: cx.new(ToastHost::new),
		})
	}
}

struct ToastDemo {
	host: Entity<ToastHost>,
}

impl Render for ToastDemo {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		div()
			.flex()
			.flex_col()
			.gap(px(10.0))
			.child(
				div().flex().flex_col().gap(px(8.0)).w(px(356.0)).children(
					ToastKind::ALL
						.iter()
						.enumerate()
						.map(|(key, kind)| ToastCard::new(key as u64, sample(*kind))),
				),
			)
			.child(
				div()
					.flex()
					.gap(px(8.0))
					.children(ToastKind::ALL.iter().map(|kind| {
						let kind = *kind;
						Button::new(("gallery-toast", kind as usize), format!("Show {kind:?}"))
							.on_click(cx.listener(move |demo, _, _, cx| {
								demo.host.update(cx, |host, cx| host.show(sample(kind), cx));
							}))
					})),
			)
			.child(self.host.clone())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_kind_has_a_sample() {
		for kind in ToastKind::ALL {
			assert_eq!(sample(*kind).kind, *kind);
		}
	}
}
