//! The Quick Preview layer's actions and their default keys. They apply while the layer has
//! focus, which it takes when it opens, so Space and Escape close it and the arrows step through
//! files without reaching the explorer. React has no registry entries for these: Controller.tsx
//! and useZoomPan.ts listen on the window (`QuickPreview.md` R-QP-6, R-QP-8).

use gpui::KeyBinding;

/// The key context the open layer sets.
pub const KEY_CONTEXT: &str = "QuickPreview";

gpui::actions!(
	quick_preview,
	[
		ClosePreview,
		PreviousFile,
		NextFile,
		ZoomIn,
		ZoomOut,
		ZoomReset,
	]
);

/// The default key bindings for the actions above.
pub fn key_bindings() -> Vec<KeyBinding> {
	let context = Some(KEY_CONTEXT);
	vec![
		// Escape or Space closes.
		KeyBinding::new("escape", ClosePreview, context),
		KeyBinding::new("space", ClosePreview, context),
		// Arrows step through the files; in a list only Up and Down move the selection, so the
		// preview takes all four.
		KeyBinding::new("left", PreviousFile, context),
		KeyBinding::new("up", PreviousFile, context),
		KeyBinding::new("right", NextFile, context),
		KeyBinding::new("down", NextFile, context),
		// `=` or `+` zooms in, `-` or `_` zooms out, `0` resets.
		KeyBinding::new("=", ZoomIn, context),
		KeyBinding::new("shift-=", ZoomIn, context),
		KeyBinding::new("-", ZoomOut, context),
		KeyBinding::new("shift--", ZoomOut, context),
		KeyBinding::new("0", ZoomReset, context),
	]
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_binding_parses() {
		assert_eq!(key_bindings().len(), 11);
	}
}
