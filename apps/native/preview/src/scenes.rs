//! The scenes `sd-native-preview` can render. A scene names a view and, where the view
//! shows a folder, a path in the snapshot's library. `PREVIEWS.md` explains
//! how to add one.

/// A view a scene renders. Each is the app's own view, built the way the app
/// builds it and fed by a real data plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
	/// The Photos window: toolbar, grid and status bar, following a focus
	/// group the way it follows an explorer window.
	Photos,
}

pub struct Scene {
	/// File-name safe: `[a-z0-9-]`. Output files are `<name>__<theme>.png`.
	pub name: &'static str,
	/// One line on what the scene shows, for `--list`.
	pub description: &'static str,
	pub view: View,
	/// The folder the view is pointed at, relative to the root of the
	/// library's first filesystem source. `None` points it nowhere.
	pub path: Option<&'static str>,
}

pub const SCENES: &[Scene] = &[
	Scene {
		name: "photos-grid",
		description: "Photos following the Photos folder, every visible tile drawn",
		view: View::Photos,
		path: Some("Photos"),
	},
	Scene {
		name: "photos-no-media",
		description: "Photos following a folder of notes, with no photos or videos",
		view: View::Photos,
		path: Some("Documents/Notes"),
	},
	Scene {
		name: "photos-no-folder",
		description: "Photos before any explorer window has named a folder",
		view: View::Photos,
		path: None,
	},
];

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn scene_names_are_unique_and_file_safe() {
		for (index, scene) in SCENES.iter().enumerate() {
			assert!(
				!scene.name.is_empty()
					&& scene
						.name
						.chars()
						.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
				"scene name {:?} is not [a-z0-9-]",
				scene.name
			);
			assert!(
				SCENES[..index].iter().all(|other| other.name != scene.name),
				"scene name {:?} is used twice",
				scene.name
			);
			assert!(
				scene.path.is_none_or(|path| !path.starts_with('/')),
				"scene {:?} names an absolute path",
				scene.name
			);
		}
	}
}
