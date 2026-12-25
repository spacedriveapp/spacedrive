//! The top bar's preview scenes: the real bar over a pinned session, alone in
//! the window and as wide as it. Render at `--viewport wide` and
//! `--viewport 860x800` for the wide and narrow shapes. Dev only.

use gpui::{px, App, AppContext as _};

use sd_native_model::{ExplorerMode, ExplorerSession, ViewMode};
use sd_native_services::wire::SdPath;
use sd_native_ui::scene::{Built, Scene};

use crate::view::TopBar;

pub fn scenes() -> Vec<Scene> {
	vec![
		Scene {
			name: "topbar-browse",
			description: "The top bar mid-history in a deep folder, list view (pinned state)",
			needs_daemon: false,
			build: |_, _, cx| bar(true, cx),
		},
		Scene {
			name: "topbar-start",
			description: "The top bar with no history yet, grid view (pinned state)",
			needs_daemon: false,
			build: |_, _, cx| bar(false, cx),
		},
	]
}

fn local(path: &str) -> SdPath {
	SdPath::Physical {
		device_slug: "laptop".into(),
		path: path.into(),
	}
}

fn bar(with_history: bool, cx: &mut App) -> Built {
	let session = cx.new(|cx| {
		let mut session = ExplorerSession::new(ExplorerMode::Browse(local("/Users/demo")));
		if with_history {
			session.navigate(
				ExplorerMode::Browse(local("/Users/demo/Documents/Projects")),
				cx,
			);
			session.navigate(
				ExplorerMode::Browse(local("/Users/demo/Documents/Projects/spacedrive")),
				cx,
			);
			session.go_back(cx);
			session.view_mode = ViewMode::List;
		}
		session
	});
	let bar = cx.new(|cx| TopBar::new(session, px(0.0), cx));
	Built::still(bar)
}
