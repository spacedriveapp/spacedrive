//! # Scenes
//!
//! What the preview harness renders. Each surface registers its own scenes in
//! its own folder and adds one line to the app's scene list, so two surfaces
//! never edit the same file to be previewed. Dev only: this module exists
//! with the `preview` feature, which release builds refuse.

use std::path::PathBuf;

use gpui::{AnyView, App, FocusHandle, Window};

/// One preview: a view, and how to tell when it is ready to capture.
pub struct Scene {
	/// File-name safe and unique: `[a-z0-9-]`, starting with the surface, such
	/// as `shell-ready`. Output files are `<name>__<theme>__<viewport>.png`.
	pub name: &'static str,
	/// One line for `list` and the PR gallery.
	pub description: &'static str,
	/// Whether the scene reads the harness's daemon on the demo library.
	pub needs_daemon: bool,
	pub build: fn(&SceneEnv, &mut Window, &mut App) -> Built,
}

/// What the harness hands a scene.
pub struct SceneEnv {
	/// The running daemon, for a scene with `needs_daemon`.
	pub daemon: Option<DaemonEnv>,
}

/// A real `sd-daemon` serving a copy of the demo library.
#[derive(Clone, Debug)]
pub struct DaemonEnv {
	pub socket_addr: String,
	/// The instance's own data directory.
	pub data_dir: PathBuf,
}

/// A built scene.
pub struct Built {
	pub view: AnyView,
	/// Focused before the first frame, for a view that draws focus.
	pub focus: Option<FocusHandle>,
	/// Read every frame; the harness captures once it has been `Settled` and
	/// unchanged for a short quiet period.
	pub progress: Box<dyn Fn(&App) -> Progress>,
}

impl Built {
	/// A scene that is ready on its first frame.
	pub fn still(view: impl Into<AnyView>) -> Self {
		Built {
			view: view.into(),
			focus: None,
			progress: Box::new(|_| Progress::Settled),
		}
	}
}

/// How far a scene is from ready to capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
	/// Still loading; the string says what it waits on.
	Waiting(String),
	Settled,
	/// Settled on a state the scene is not meant to show. Capturing it would
	/// save the wrong view under the scene's name, so the run fails.
	Failed(String),
}
