//! The title bar: the app name, and the library or the daemon's state.

use gpui::{div, px, App, FontWeight, IntoElement, ParentElement as _, Styled as _};

use sd_native_services::ConnectionState;
use sd_native_theme::{ActiveTheme as _, Icon};
use sd_native_ui::Glyph;

pub fn render(state: &ConnectionState, cx: &App) -> impl IntoElement {
	let theme = cx.theme();
	let chrome = sd_native_platform::chrome();
	let (icon, label, color) = match label(state) {
		Label::Library(name) => (Icon::Books, name, theme.ink),
		Label::State(text) => (Icon::HardDrives, text.to_owned(), theme.ink_faint),
		Label::Problem(text) => (Icon::WarningCircle, text.to_owned(), theme.status_error),
	};
	div()
		.flex_none()
		.h(chrome.titlebar_height)
		.pl(chrome.leading_inset)
		.pr(px(12.0))
		.flex()
		.items_center()
		.justify_between()
		.border_b_1()
		.border_color(theme.app_line)
		.bg(theme.app_dark_box)
		.child(
			div()
				.font_weight(FontWeight::SEMIBOLD)
				.text_color(theme.ink)
				.child("Spacedrive"),
		)
		.child(
			div()
				.flex()
				.items_center()
				.gap(px(6.0))
				.text_color(color)
				.child(Glyph::new(icon).size(px(14.0)).color(color))
				.child(label),
		)
}

#[derive(Debug, PartialEq, Eq)]
enum Label {
	Library(String),
	State(&'static str),
	Problem(&'static str),
}

fn label(state: &ConnectionState) -> Label {
	match state {
		ConnectionState::Ready {
			library: Some(name),
		} => Label::Library(name.clone()),
		ConnectionState::Ready { library: None } => Label::State("No library"),
		ConnectionState::Looking | ConnectionState::Waiting { .. } => Label::State("Not connected"),
		ConnectionState::Starting => Label::State("Starting"),
		ConnectionState::Failed(_) => Label::Problem("Could not start"),
	}
}

#[cfg(test)]
mod tests {
	use sd_native_services::Failure;

	use super::*;

	#[test]
	fn names_the_library_once_connected() {
		let ready = ConnectionState::Ready {
			library: Some("Demo".into()),
		};
		assert_eq!(label(&ready), Label::Library("Demo".into()));
		assert_eq!(
			label(&ConnectionState::Failed(Failure {
				reason: String::new(),
				log_tail: Vec::new()
			})),
			Label::Problem("Could not start")
		);
		assert_eq!(label(&ConnectionState::Starting), Label::State("Starting"));
	}
}
