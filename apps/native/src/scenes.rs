//! # Scene registry
//!
//! Every preview scene, one line per surface. A surface keeps its scenes in
//! its own folder (`<surface>/scenes.rs`) and adds its line here; the UI kit's
//! gallery is a surface too. `PREVIEWS.md` explains how to add one.

use sd_native_ui::scene::Scene;

pub fn all() -> Vec<Scene> {
	[
		crate::shell::scenes::scenes(),
		sd_native_topbar::scenes::scenes(),
		sd_native_explorer::list::scenes::scenes(),
		sd_native_explorer::search::scenes::scenes(),
		sd_native_sidebar::scenes::scenes(),
		sd_native_inspector::scenes::scenes(),
		sd_native_ui::gallery::scenes(),
	]
	.into_iter()
	.flatten()
	.collect()
}
