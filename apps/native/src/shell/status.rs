//! The content pane before any surface exists: what the daemon is doing, or
//! which library the app is connected to.

use gpui::IntoElement;

use sd_native_services::ConnectionState;
use sd_native_theme::Icon;
use sd_native_ui::{Notice, NoticeTone};

pub fn render(state: &ConnectionState) -> impl IntoElement {
	match state {
		ConnectionState::Looking => Notice::new(Icon::CircleNotch, "Looking for Spacedrive")
			.body("Checking whether the Spacedrive daemon is running."),
		ConnectionState::Waiting { addr } => {
			Notice::new(Icon::HardDrives, "Waiting for Spacedrive").body(format!(
				"No daemon is running. Start sd-daemon and this window connects to it at {addr}."
			))
		}
		ConnectionState::Starting => Notice::new(Icon::CircleNotch, "Starting Spacedrive")
			.body("The daemon is starting and opening your library."),
		ConnectionState::Ready {
			library: Some(name),
		} => Notice::new(Icon::Books, name.clone()).body("Connected."),
		ConnectionState::Ready { library: None } => Notice::new(Icon::Books, "No library")
			.body("The daemon is running but has no library open."),
		ConnectionState::Failed(failure) => {
			Notice::new(Icon::WarningCircle, "Spacedrive could not start")
				.tone(NoticeTone::Error)
				.body(failure.reason.clone())
				.detail(failure.log_tail.clone())
		}
	}
}
