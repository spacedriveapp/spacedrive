//! The toolbar along the top of the workspace, React's `TopBar`: 48px tall,
//! drawn over the content, which leaves the same room above itself. Until a
//! surface fills its sections it names the library, or the daemon's state.

use gpui::{
	div, px, App, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _,
	WindowControlArea,
};

use sd_native_services::ConnectionState;
use sd_native_theme::{ActiveTheme as _, Icon};
use sd_native_ui::Glyph;

use super::layout::{TOOLBAR_GAP, TOOLBAR_HEIGHT, TOOLBAR_PADDING_X};

pub fn render(state: &ConnectionState, cx: &App) -> impl IntoElement {
	let theme = cx.theme();
	let (icon, label, color) = match label(state) {
		Label::Library(name) => (Icon::Books, name, theme.ink),
		Label::State(text) => (Icon::HardDrives, text.to_owned(), theme.ink_faint),
		Label::Problem(text) => (Icon::WarningCircle, text.to_owned(), theme.status_error),
	};
	// `absolute top-0 h-12`, then `flex h-full items-center gap-3 px-3`
	// (`TopBar/TopBar.tsx:35,44`). `data-tauri-drag-region` is the drag area.
	div()
		.absolute()
		.top_0()
		.left_0()
		.right_0()
		.h(TOOLBAR_HEIGHT)
		.px(TOOLBAR_PADDING_X)
		.flex()
		.items_center()
		.gap(TOOLBAR_GAP)
		.window_control_area(WindowControlArea::Drag)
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
