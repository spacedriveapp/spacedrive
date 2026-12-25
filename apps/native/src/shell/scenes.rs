//! The shell's preview scenes. `shell-ready` follows the harness's real
//! daemon on the demo library. The other states pass by too fast, or depend
//! too much on the machine, to catch live, so their scenes pin the state and
//! render the real view over it.

use gpui::{App, AppContext as _, Entity};

use sd_native_services::{Connection, ConnectionState, Failure};
use sd_native_ui::scene::{Built, Progress, Scene, SceneEnv};

use super::Shell;
use crate::state;

pub fn scenes() -> Vec<Scene> {
	vec![
		Scene {
			name: "shell-skeleton",
			description: "The inset shell, connected, with the sidebar empty (pinned state)",
			needs_daemon: false,
			build: |_, _, cx| {
				pinned(
					ConnectionState::Ready {
						library: Some("Demo".into()),
					},
					cx,
				)
			},
		},
		Scene {
			name: "shell-ready",
			description: "The shell connected to the demo library",
			needs_daemon: true,
			build: |env, _, cx| ready(env, cx),
		},
		Scene {
			name: "shell-starting",
			description: "The shell while the bundled daemon starts (pinned state)",
			needs_daemon: false,
			build: |_, _, cx| pinned(ConnectionState::Starting, cx),
		},
		Scene {
			name: "shell-waiting",
			description: "A dev build with no daemon running yet (pinned state)",
			needs_daemon: false,
			build: |_, _, cx| {
				pinned(
					ConnectionState::Waiting {
						addr: "127.0.0.1:6969".into(),
					},
					cx,
				)
			},
		},
		Scene {
			name: "shell-failed",
			description: "The bundled daemon exited while starting (pinned state)",
			needs_daemon: false,
			build: |_, _, cx| pinned(ConnectionState::Failed(failure()), cx),
		},
	]
}

fn ready(env: &SceneEnv, cx: &mut App) -> Built {
	let Some(daemon) = env.daemon.clone() else {
		let shell = Shell::build(cx.new(|_| ConnectionState::Looking), cx);
		return Built {
			view: shell.into(),
			focus: None,
			progress: Box::new(|_| Progress::Failed("the harness gave no daemon".into())),
		};
	};
	let connection = Connection::attach(daemon.socket_addr, daemon.data_dir);
	let state = state::mirror(connection.state(), cx);
	let shell = Shell::build(state.clone(), cx);
	Built {
		focus: None,
		view: shell.into(),
		progress: Box::new(move |cx| progress(&state, cx)),
	}
}

fn progress(state: &Entity<ConnectionState>, cx: &App) -> Progress {
	match state.read(cx) {
		ConnectionState::Ready { library: Some(_) } => Progress::Settled,
		ConnectionState::Ready { library: None } => {
			Progress::Failed("the daemon has no library open".into())
		}
		ConnectionState::Failed(failure) => Progress::Failed(failure.reason.clone()),
		other => Progress::Waiting(format!("the daemon ({other:?})")),
	}
}

fn pinned(state: ConnectionState, cx: &mut App) -> Built {
	let state = cx.new(|_| state);
	Built::still(Shell::build(state, cx))
}

/// What a daemon that cannot open its data directory leaves behind.
fn failure() -> Failure {
	Failure {
		reason: "The daemon exited while starting (exit status: 1).".into(),
		log_tail: vec![
			"INFO sd_daemon: starting daemon instance=native-test".into(),
			"ERROR sd_daemon: could not open the data directory: Permission denied (os error 13)"
				.into(),
		],
	}
}
